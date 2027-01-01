import AVFoundation
import Combine
import CoreImage
import Foundation
import UIKit
import TVERustBuffer

@MainActor
final class TVEPlayerController: ObservableObject {
    enum State: Equatable {
        case idle
        case loading
        case playing
        case stopping
        case failed(String)

        var label: String {
            switch self {
            case .idle: return "Idle"
            case .loading: return "Loading"
            case .playing: return "Playing"
            case .stopping: return "Stopping"
            case .failed(let message): return "Error: \(message)"
            }
        }
    }

    @Published private(set) var renderer = TVEPlaybackRenderer()

    @Published var urlText: String = "http://127.0.0.1:18080/master.m3u8"
    @Published private(set) var state: State = .idle
    @Published private(set) var stats = TVEPlaybackStats()
    private var latestRendererStats = TVEPlaybackStats()
    private var lastStatsPublicationNs: UInt64 = 0
    @Published private(set) var lastTerminalSummary: String = "—"

    private var activeHost: TVERustMediaHost?
    var liveAudioDelay: TVELiveAudioDelay = .off
    var requiresCaptionStartup = false
    var translationCacheBytes: UInt64 = 500 * 1024 * 1024
    private(set) var translationCacheLimitReached = false
    private var recoverySpeechDelay: UInt32?

    func beginInPlaceTranslationHold(deadlineNs: UInt64, minHoldNs: UInt64 = 0) -> Bool {
        guard state == .playing, let host = activeHost, !host.isCancelled else { return false }
        guard host.beginInPlaceTranslationHold(deadlineNs: deadlineNs, minHoldNs: minHoldNs) else { return false }
        liveAudioDelay = .translation(deadlineNs: deadlineNs)
        // The Rust clock starts at first use. The display watchdog measures
        // system uptime, so only the remaining duration crosses clock domains.
        let rustNow = clockNowNs()
        let remaining = deadlineNs - min(deadlineNs, rustNow)
        let resumeBy = DispatchTime.now().uptimeNanoseconds.addingReportingOverflow(remaining)
        let watchdog = resumeBy.partialValue.addingReportingOverflow(Self.stallNs)
        if !resumeBy.overflow && !watchdog.overflow {
            displayDeadlineNs = max(displayDeadlineNs, watchdog.partialValue)
        }
        return true
    }

    func endInPlaceTranslationPreroll() {
        activeHost?.endInPlaceTranslationPreroll()
        liveAudioDelay = .off
        displayDeadlineNs = max(displayDeadlineNs, DispatchTime.now().uptimeNanoseconds + Self.stallNs)
    }

    func captionStartupReady() { activeHost?.captionStartupReady() }

    func releaseTranslationPreroll(stabilizing: Bool) {
        activeHost?.releaseTranslationPreroll(stabilizing: stabilizing)
    }

    var durationMs: UInt64 {
        var ms: UInt64 = 0
        guard let host = activeHost, !host.isCancelled,
              tve_rust_media_duration_ms(1, host.scopeHandle, &ms) == 0 else { return 0 }
        return ms
    }

    var localAnchor: TimeInterval? {
        var ms: UInt64 = 0
        guard let host = activeHost, !host.isCancelled,
              tve_rust_local_seekable(1, host.scopeHandle, &ms) == 0 else { return nil }
        return Double(ms) / 1000
    }

    func reopenLocal(at ms: UInt64) -> Bool {
        guard let source = currentSource, source.url.isFileURL, localAnchor != nil, ms < durationMs else { return false }
        var headers = source.headers
        headers.startAtMs = ms
        play(url: source.url, headers: headers)
        return true
    }

    func subtitleSource() -> String? {
        guard state == .playing, let host = activeHost, !host.isCancelled else { return nil }
        var bytes = [UInt8](repeating: 0, count: 40_960)
        let code = bytes.withUnsafeMutableBufferPointer {
            tve_rust_subtitle_source(1, host.scopeHandle, $0.baseAddress, UInt64($0.count))
        }
        guard code == 0, let end = bytes.firstIndex(of: 0) else { return nil }
        return String(decoding: bytes[..<end], as: UTF8.self)
    }

    func audioTracks() -> String? {
        guard state == .playing, let host = activeHost, !host.isCancelled else { return nil }
        var bytes = [UInt8](repeating: 0, count: 40_960)
        let code = bytes.withUnsafeMutableBufferPointer {
            tve_rust_audio_tracks(1, host.scopeHandle, $0.baseAddress, UInt64($0.count))
        }
        guard code == 0, let end = bytes.firstIndex(of: 0) else { return nil }
        return String(decoding: bytes[..<end], as: UTF8.self)
    }

    func selectAudioTrack(index: Int) -> Bool {
        guard index >= 0, state == .playing, let host = activeHost, !host.isCancelled else { return false }
        return tve_rust_select_audio_track(1, host.scopeHandle, UInt32(index)) == 0
    }
    private var pendingPlayback: (url: URL, headers: TVERequestHeaders)?
    private var currentSource: (url: URL, headers: TVERequestHeaders)?
    private(set) var completedNormally = false
    private var userRequestedStop = false
    private var reconnectAttempts = 0
    private var retriedInvalidObservation = false
    private(set) var generation: UInt64 = 0
    private var historyAtNs: UInt64 = TVEPlayerController.stablePlaybackResetNs
    private var playingStartedNs: UInt64 = 0
    private var lastDisplayNs: UInt64 = 0
    private var sessionStartedNs: UInt64 = 0
    private var displayDeadlineNs: UInt64 = 0
    private var displayWatch: Task<Void, Never>?
    private var startupNs: UInt64 {
        let base: UInt64 = 11_000_000_000
        if case .translation = liveAudioDelay { return base + 15_000_000_000 }
        guard case .fixed(let milliseconds) = liveAudioDelay else { return base }
        return base + UInt64(min(milliseconds, 10_000)) * 1_000_000
    }
    private static let stallNs: UInt64 = 9_000_000_000
    private static let retryRunwayNs: UInt64 = 2_000_000_000
    private var reconnectTask: Task<Void, Never>?
    private static let maxReconnectAttempts = 2
    private static let stablePlaybackResetNs: UInt64 = 10_000_000_000

    private var hasUnreturnedSession = false
    private var playbackBlocked = false
    private var renewRendererOnPlay = false
    private var resumeHint: TVERustMediaTransport.PlaylistHint?

    private var backgroundObservation: AnyCancellable?
    var onWillRenewRendererForRecovery: (() -> Void)?

    init(notifications: NotificationCenter = .default) {
        observe(renderer)
        // The host app can be using AVPlayer when suspended. Its active
        // player alone receives stopForBackground, leaving TVE idle.
        backgroundObservation = notifications.publisher(for: UIApplication.didEnterBackgroundNotification)
            .sink { [weak self] _ in
                guard let self, self.generation > 0, !self.renewRendererOnPlay else { return }
                self.renewRendererOnPlay = true
                TVEFlightRecorder.shared.record("CTRL", "background invalidated renderer idle=\(self.activeHost == nil)")
            }
    }

    // Sleep to the previous deadline and re-read it on wake. A displayed frame
    // extends the window without allocating a new timer for every stats sample.
    private func expireDisplay(_ host: TVERustMediaHost) {
        host.fail(CoreError.Expired)
    }

    private func watchDisplay(_ host: TVERustMediaHost) {
        displayWatch?.cancel()
        displayWatch = Task { @MainActor [weak self, weak host] in
            while !Task.isCancelled {
                guard let self, let host, self.activeHost === host, !host.isCancelled else { return }
                let now = DispatchTime.now().uptimeNanoseconds
                if now >= self.displayDeadlineNs {
                    self.expireDisplay(host)
                    return
                }
                do { try await Task.sleep(nanoseconds: self.displayDeadlineNs - now) }
                catch { return }
            }
        }
    }

    private func observe(_ renderer: TVEPlaybackRenderer) {
        renderer.onStatsUpdate = { [weak self] key, newStats in
            Task { @MainActor [weak self] in
                guard let self, let host = self.activeHost, host.key == key, !host.isCancelled,
                      self.state == .loading || self.state == .playing,
                      newStats.videoFrames >= self.latestRendererStats.videoFrames else { return }
                let progressed = newStats.progressCount > self.latestRendererStats.progressCount
                let now = DispatchTime.now().uptimeNanoseconds
                guard now < self.displayDeadlineNs else { self.expireDisplay(host); return }
                self.latestRendererStats = newStats
                self.publishStats(newStats, now: now)
                guard progressed, newStats.status == "playing", newStats.rate == 1,
                      newStats.outputReady, newStats.currentTimeSeconds.isFinite else { return }
                if self.lastDisplayNs == 0 || now - self.lastDisplayNs > Self.retryRunwayNs {
                    self.playingStartedNs = now
                }
                if self.lastDisplayNs == 0 {
                    TVEFlightRecorder.shared.record("DISPLAY", "gen=\(self.generation) firstFrameMS=\((now - min(now, self.sessionStartedNs)) / 1_000_000)")
                }
                self.lastDisplayNs = now
                self.displayDeadlineNs = now + Self.stallNs
                if self.state == .loading { self.state = .playing }
                let stable = now - self.playingStartedNs
                if stable >= Self.stablePlaybackResetNs { self.reconnectAttempts = 0 }
                if stable >= self.historyAtNs {
                    TVEPlaybackHistory.update(ticket: host.tuningTicket, scope: host.scopeHandle, stableSeconds: stable / 1_000_000_000)
                    self.historyAtNs = self.historyAtNs == Self.stablePlaybackResetNs
                        ? 60_000_000_000 : stable + 300_000_000_000
                }
            }
        }
    }

    private func publishStats(_ sample: TVEPlaybackStats, now: UInt64) {
        let steady = sample.status == "playing" && stats.status == "playing"
            && sample.rate == 1 && stats.rate == 1 && sample.outputReady && stats.outputReady
            && stats.progressCount > 0 && sample.audioOnly == stats.audioOnly
            && sample.errorMessage == nil && stats.errorMessage == nil
        if steady && now &- lastStatsPublicationNs < 500_000_000 { return }
        lastStatsPublicationNs = now
        stats = sample
    }

    func playCurrentURL() {
        let trimmed = urlText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let rawURL = URL(string: trimmed),
              let url = TVELiveProtocol.validateLiveURL(rawURL) else {
            state = .failed("INVALID_URL")
            return
        }
        play(url: url)
    }

    func offerRecoverySpeechDelay(milliseconds: UInt32) {
        guard activeHost != nil, case .fixed(let current) = liveAudioDelay else { return }
        let proposed = min(milliseconds, 10_000)
        guard proposed > current else { return }
        recoverySpeechDelay = max(recoverySpeechDelay ?? 0, proposed)
    }

    func play(url: URL, headers: TVERequestHeaders = .init()) {
        recoverySpeechDelay = nil
        reconnectTask?.cancel()
        reconnectTask = nil
        reconnectAttempts = 0
        retriedInvalidObservation = false
        displayWatch?.cancel()
        displayDeadlineNs = 0
        completedNormally = false
        userRequestedStop = false
        currentSource = (url, headers)
        urlText = url.absoluteString
        if let current = activeHost {
            pendingPlayback = (url, headers)
            renderer.muteOutput()
            state = .stopping
            current.requestStop()
            return
        }
        startSession(url: url, headers: headers)
    }

    func stop(forBackground: Bool = false) {
        resumeHint = forBackground && state == .playing ? activeHost?.playlistHint() : nil
        if let expiry = resumeHint?.expires {
            Task { @MainActor [weak self] in
                try? await Task.sleep(until: expiry, clock: .continuous)
                if self?.resumeHint?.expires == expiry { self?.resumeHint = nil }
            }
        }
        if forBackground { renewRendererOnPlay = true }
        reconnectTask?.cancel()
        reconnectTask = nil
        reconnectAttempts = 0
        displayWatch?.cancel()
        displayDeadlineNs = 0
        userRequestedStop = true
        currentSource = nil
        pendingPlayback = nil
        guard let current = activeHost else {
            state = .idle
            return
        }
        renderer.muteOutput()
        state = .stopping
        current.requestStop()
    }

    private func startSession(url: URL, headers: TVERequestHeaders, recoveringPlayback: Bool = false,
                              retryStartRate: UInt64? = nil) {
        translationCacheLimitReached = false
        guard !playbackBlocked else {
            state = .failed("release-failed")
            return
        }
        do {
            TVEFlightRecorder.shared.record("CTRL", "startSession")
            let now = DispatchTime.now().uptimeNanoseconds
            if displayDeadlineNs == 0 { displayDeadlineNs = now + startupNs }
            guard now < displayDeadlineNs else { state = .failed("display-timeout"); return }
            // Only replace after the previous host returned. Keep the existing
            // controller, recovery limits and monotonic caption session IDs.
            if renewRendererOnPlay {
                if recoveringPlayback {
                    onWillRenewRendererForRecovery?()
                }
                let replacement = TVEPlaybackRenderer(previousGeneration: Int(generation))
                observe(replacement)
                renderer = replacement
                renewRendererOnPlay = false
                TVEFlightRecorder.shared.record("CTRL", "renew renderer before session")
            }
            generation += 1
            sessionStartedNs = now
            TVEFlightRecorder.shared.record("CTRL", "session gen=\(generation) recovering=\(recoveringPlayback)")
            lastDisplayNs = 0
            historyAtNs = Self.stablePlaybackResetNs
            let hint = resumeHint
            resumeHint = nil
            // An expired startup is never extended on retries or recovery.
            if recoveringPlayback, case .translation = liveAudioDelay {
                liveAudioDelay = .translation(deadlineNs: clockNowNs())
            }
            let host = try TVERustMediaHost(renderer: renderer, headers: headers, generation: generation, hint: hint, liveAudioDelay: liveAudioDelay,
                                            recoveringPlayback: recoveringPlayback, translationCacheBytes: translationCacheBytes,
                                            requiresCaptionStartup: requiresCaptionStartup)
            activeHost = host
            latestRendererStats = TVEPlaybackStats()
            lastStatsPublicationNs = 0
            stats = latestRendererStats
            state = .loading
            lastTerminalSummary = "—"
            watchDisplay(host)
            host.start(url: url, retryStartRate: retryStartRate) { [weak self] result in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    guard self.activeHost === host else { return }
                    self.displayWatch?.cancel()
                    self.displayWatch = nil
                    self.activeHost = nil
                    let physicalOK = (result.scope?.physicalReturned ?? false)
                        && (result.media?.physicalReturned ?? false)
                    self.lastTerminalSummary = "physicalReturned=\(physicalOK) retirement=\(result.retirement) err=\(result.error ?? "nil")"
                    if let err = result.error {
                        // Do not reuse stalled native queues after a failed host,
                        // including when another playback engine takes over.
                        self.renewRendererOnPlay = true
                        TVEFlightRecorder.shared.triggerIncident("TVE_ERROR", detail: "err=\(err) physical=\(physicalOK) retirement=\(result.retirement)")
                    } else {
                        TVEFlightRecorder.shared.record("CTRL", "terminal physical=\(physicalOK) retirement=\(result.retirement)")
                    }
                    let next = self.pendingPlayback
                    self.pendingPlayback = nil
                    if !physicalOK {
                        let mayIsolate = !self.hasUnreturnedSession && result.retirement == .succeeded
                            && result.scope != nil && result.media != nil
                        self.hasUnreturnedSession = true
                        NSLog("TVEngine: playback resources did not fully return (retirement: %@)",
                              String(describing: result.retirement))
                        guard mayIsolate else {
                            self.playbackBlocked = true
                            self.state = .failed("release-failed")
                            return
                        }
                        let replacement = TVEPlaybackRenderer()
                        self.observe(replacement)
                        self.renderer = replacement
                        self.renewRendererOnPlay = false
                    }
                    if let next {
                        self.startSession(url: next.url, headers: next.headers)
                    } else if let error = result.error {
                        if case .translation = self.liveAudioDelay {
                            self.translationCacheLimitReached = result.scope?.firstError == .Budget || error == "Budget" || error == "native-7"
                        }
                        // A fetch deadline may fire just before the display watchdog.
                        // Only a session that actually displayed frames earns a fresh budget.
                        let freshStart = self.lastDisplayNs != 0 && result.retryable
                        let retryRate = result.retryRate
                        let playlistHint = freshStart && retryRate == nil && self.reconnectAttempts == 0
                            ? host.playlistHint(forReconnect: true) : nil
                        let retryDelay: UInt64 = freshStart ? 100_000_000 : 500_000_000
                        let incompatibleStartup = self.lastDisplayNs == 0 && TVELiveProtocol.isNonRetryableStartupError(error)
                        if !incompatibleStartup, result.retryable, !self.userRequestedStop,
                           !result.observationInvalidState || (freshStart && !self.retriedInvalidObservation),
                           freshStart || retryRate != nil || DispatchTime.now().uptimeNanoseconds + retryDelay + Self.retryRunwayNs < self.displayDeadlineNs,
                           let source = self.currentSource,
                           self.reconnectAttempts < Self.maxReconnectAttempts {
                            self.reconnectAttempts += 1
                            if result.observationInvalidState { self.retriedInvalidObservation = true }
                            let previousGeneration = self.generation
                            self.state = .loading
                            self.reconnectTask?.cancel()
                            self.reconnectTask = Task { @MainActor [weak self] in
                                try? await Task.sleep(nanoseconds: retryDelay)
                                guard let self, !Task.isCancelled, !self.userRequestedStop,
                                      self.generation == previousGeneration, self.activeHost == nil else { return }
                                if freshStart {
                                    self.resumeHint = playlistHint
                                    if let delay = self.recoverySpeechDelay {
                                        self.liveAudioDelay = .fixed(milliseconds: delay)
                                        self.recoverySpeechDelay = nil
                                    }
                                }
                                if freshStart || retryRate != nil {
                                    self.displayDeadlineNs = DispatchTime.now().uptimeNanoseconds + self.startupNs
                                }
                                TVEFlightRecorder.shared.record("CTRL", "reconnect live=\(freshStart) delayMS=\(retryDelay / 1_000_000) rateCap=\(retryRate ?? 0) observationInvalidState=\(result.observationInvalidState)")
                                self.startSession(url: source.url, headers: source.headers, recoveringPlayback: freshStart,
                                                  retryStartRate: retryRate)
                            }
                        } else {
                            self.state = .failed(error)
                        }
                    } else {
                        self.completedNormally = host.reachedEnd && !self.userRequestedStop
                        self.state = .idle
                    }
                }
            }
        } catch {
            state = .failed(tveDiagnosticError(error))
        }
    }
}

/// Main-actor playback surface for tvOS hosts.
@MainActor
public final class TVEnginePlayer: ObservableObject {
    public enum State: Equatable {
        case idle, preparing, playing, stopping
        case failed
    }

    public enum SourceError: Error {
        case invalidURL
        case unsupportedRequestHeaders
    }

    public enum Presentation: Equatable {
        case opening, decoding, buffering, playing
    }

    @Published public private(set) var state: State = .idle
    @Published public private(set) var presentation: Presentation = .opening
    @Published public private(set) var currentTime: TimeInterval = 0
    public var renderingView: UIView { surface }

    private let surface = TVEVideoSurface()
    private let controller = TVEPlayerController()
    private var observations = Set<AnyCancellable>()
    @Published public private(set) var sessionGeneration: UInt64 = 0
    private var elapsedBase: TimeInterval = 0
    private var startTime: TimeInterval?
    private var lastReportedFrame: UInt64 = 0
    public var droppedVideoFrames: UInt64 { controller.stats.droppedVideoFrames }
    public var submittedVideoFrames: UInt64 { controller.stats.submittedVideoFrames }
    public var displayedVideoFrames: UInt64 { controller.stats.videoFrames }
    public private(set) var lastError: String?

    /// Optional read-only compressed audio tap (ahead of presentation) for real-time ASR/translation.
    public var onAudioPacket: (@Sendable (TVEAudioTapPacket) -> Void)? {
        didSet { controller.renderer.setAudioTap(onAudioPacket) }
    }

    /// A throttled, read-only sample of native A/V enqueue timing for captions.
    public var onCaptionTiming: (@Sendable (TVECaptionTimingSample) -> Void)? {
        didSet { controller.renderer.setCaptionTimingTap(onCaptionTiming) }
    }

    /// Apply on the next play. A shared clock holds both audio and video.
    public var liveCaptionPreroll: Bool {
        get { liveAudioDelay != .off }
        set { liveAudioDelay = newValue ? .fixed(milliseconds: 4_000) : .off }
    }

    public var liveAudioDelay: TVELiveAudioDelay {
        get { controller.liveAudioDelay }
        set { controller.liveAudioDelay = newValue }
    }

    public var requiresCaptionStartup: Bool {
        get { controller.requiresCaptionStartup }
        set { controller.requiresCaptionStartup = newValue }
    }

    public func captionStartupReady() {
        controller.captionStartupReady()
    }

    public var translationCacheBytes: UInt64 {
        get { controller.translationCacheBytes }
        set { controller.translationCacheBytes = newValue }
    }

    public var completedNormally: Bool { controller.completedNormally }
    public var translationCacheLimitReached: Bool { controller.translationCacheLimitReached }

    /// Raise the preroll of a future internal reconnect. The active host and
    /// its render clock retain their current timing.
    public func offerRecoverySpeechDelay(milliseconds: UInt32) {
        controller.offerRecoverySpeechDelay(milliseconds: milliseconds)
    }

    public func beginInPlaceTranslationHold(deadlineNs: UInt64, minHoldNs: UInt64 = 0) -> Bool {
        controller.beginInPlaceTranslationHold(deadlineNs: deadlineNs, minHoldNs: minHoldNs)
    }

    public func endInPlaceTranslationPreroll() {
        controller.endInPlaceTranslationPreroll()
    }

    public func releaseTranslationPreroll(stabilizing: Bool = false) {
        controller.releaseTranslationPreroll(stabilizing: stabilizing)
    }

    /// Compressed audio access units read ahead from the retained playback source.
    public var onPreviewAudioPacket: (@Sendable (TVEAudioTapPacket) -> Void)? {
        didSet { controller.renderer.setPreviewAudioTap(onPreviewAudioPacket) }
    }

    /// Only request on selection or a timeline change. Never persist or log rendition URLs.
    public func subtitleSource() -> String? { controller.subtitleSource() }

    /// JSON snapshot of available HLS audio tracks and the currently selected rendition URL.
    public var durationMilliseconds: UInt64 { controller.durationMs }
    public var canSeek: Bool { controller.localAnchor != nil && controller.durationMs > 0 }
    @discardableResult public func seek(toMilliseconds ms: UInt64) -> Bool {
        guard controller.reopenLocal(at: ms) else { return false }
        surface.clearHeldFrame()
        startTime = nil
        elapsedBase = 0
        currentTime = 0
        return true
    }
    public func audioTracks() -> String? { controller.audioTracks() }

    /// Switch the active HLS audio track by 0-based index within the active variant's audio group.
    @discardableResult
    public func selectAudioTrack(index: Int) -> Bool { controller.selectAudioTrack(index: index) }

    /// Audio channel routing: 0 = auto, 1 = stereo, 2 = left only (L->L+R), 3 = right only (R->L+R).
    public var audioChannelMode: Int = 0 {
        didSet {
            let clamped = max(0, min(3, audioChannelMode))
            if audioChannelMode != clamped { audioChannelMode = clamped }
            controller.renderer.setAudioChannelMode(clamped)
        }
    }

    /// Synchronous, non-blocking snapshot of the active render clock for 60Hz subtitle alignment.
    public func currentRenderClock() -> TVERenderClockSnapshot {
        controller.renderer.currentRenderClock()
    }

    /// Best-effort snapshot of the currently displayed video pixel buffer for on-screen OCR.
    public func copyDisplayedPixelBuffer() -> CVPixelBuffer? {
        controller.renderer.copyDisplayedPixelBuffer()
    }

    /// Freezes the currently displayed video frame on the surface across an in-place restart.
    public func holdCurrentFrame() {
        surface.holdCurrentFrame()
    }

    public init() {
        controller.onWillRenewRendererForRecovery = { [weak self] in
            self?.surface.holdCurrentFrame()
        }
        controller.$renderer.sink { [weak self] renderer in
            guard let self else { return }
            renderer.setAudioTap(self.onAudioPacket)
            renderer.setPreviewAudioTap(self.onPreviewAudioPacket)
            renderer.setCaptionTimingTap(self.onCaptionTiming)
            renderer.setAudioChannelMode(self.audioChannelMode)
            self.surface.display(renderer.displayLayer)
        }.store(in: &observations)
        controller.$state.sink { [weak self] state in
            guard let self else { return }
            // Published calls subscribers in willSet. Capture the delivered failure
            // before forwarding the state so a synchronous observer sees this host.
            if case .failed(let code) = state {
                self.lastError = TVELiveProtocol.playbackFailureCode(code)
            } else {
                self.lastError = nil
            }
            switch state {
            case .idle: self.state = .idle
            case .loading:
                if self.presentation != .opening { self.presentation = .opening }
                self.startTime = nil
                self.lastReportedFrame = 0
                self.elapsedBase = self.currentTime
                self.sessionGeneration = self.controller.generation
                self.state = .preparing
            case .playing: self.state = .playing
            case .stopping: self.state = .stopping
            case .failed: self.state = .failed
            }
        }.store(in: &observations)
        controller.$stats.sink { [weak self] stats in
            guard let self else { return }
            let next: Presentation?
            switch stats.status {
            case "formats-ready": next = .decoding
            case "buffering": next = .buffering
            case "playing" where stats.outputReady && stats.rate == 1: next = .playing
            default: next = nil
            }
            if let next, next != self.presentation { self.presentation = next }
            guard self.state == .playing, stats.status == "playing", stats.rate == 1,
                  stats.outputReady, stats.progressCount > self.lastReportedFrame,
                  stats.currentTimeSeconds.isFinite else { return }
            self.surface.clearHeldFrame()
            self.lastReportedFrame = stats.progressCount
            if self.startTime == nil, let anchor = self.controller.localAnchor { self.elapsedBase = anchor }
            let start = self.startTime ?? stats.currentTimeSeconds
            self.startTime = start
            let elapsed = self.elapsedBase + max(0, stats.currentTimeSeconds - start)
            if elapsed > self.currentTime { self.currentTime = elapsed }
        }.store(in: &observations)
    }

    public static func validateSource(url: URL, headers: [String: String]) throws {
        guard TVELiveProtocol.validateLiveURL(url) != nil else {
            throw SourceError.invalidURL
        }
        _ = try TVERequestHeaders(headers)
    }

    /// Process-wide. Enable before opening a new session. Disabling preserves the cache file.
    public static func setPlaybackTuningCacheEnabled(_ enabled: Bool) {
        TVEPlaybackHistory.setEnabled(enabled)
    }

    public static func clearPlaybackHistory() {
        TVEPlaybackHistory.clear()
    }

    public func play(url: URL, headers: [String: String] = [:]) throws {
        let normalized = TVERequestHeaders.normalizeLiveURL(url)
        try Self.validateSource(url: normalized, headers: headers)
        let parsed = try TVERequestHeaders(headers, origin: normalized)
        surface.clearHeldFrame()
        controller.play(url: normalized, headers: parsed)
        elapsedBase = 0
        currentTime = 0
        surface.isHidden = false
    }

    public func stopForBackground() {
        surface.clearHeldFrame()
        surface.isHidden = true
        controller.stop(forBackground: true)
    }

    public func stop() {
        surface.clearHeldFrame()
        surface.isHidden = true
        controller.stop()
    }
}

@MainActor
final class TVEVideoSurface: UIView {
    private static let snapshotContext = CIContext(options: [.useSoftwareRenderer: false])
    private let heldFrameLayer: CALayer = {
        let layer = CALayer()
        layer.contentsGravity = .resizeAspect
        layer.backgroundColor = UIColor.black.cgColor
        return layer
    }()
    private var displayLayer: AVSampleBufferDisplayLayer?

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.addSublayer(heldFrameLayer)
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        layer.addSublayer(heldFrameLayer)
    }

    func holdCurrentFrame() {
        guard let buffer = displayLayer?.sampleBufferRenderer.displayedPixelBuffer() else { return }
        let ciImage = CIImage(cvPixelBuffer: buffer)
        guard let cgImage = Self.snapshotContext.createCGImage(ciImage, from: ciImage.extent) else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        heldFrameLayer.contents = cgImage
        CATransaction.commit()
    }

    func clearHeldFrame() {
        guard heldFrameLayer.contents != nil else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        heldFrameLayer.contents = nil
        CATransaction.commit()
    }

    func display(_ newLayer: AVSampleBufferDisplayLayer) {
        guard displayLayer !== newLayer else { return }
        displayLayer?.removeFromSuperlayer()
        displayLayer = newLayer
        layer.addSublayer(newLayer)
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        heldFrameLayer.frame = bounds
        displayLayer?.frame = bounds
        CATransaction.commit()
    }
}
