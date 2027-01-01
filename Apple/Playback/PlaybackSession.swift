import AVFoundation
import CoreImage
import Foundation
import Observation
import TVEngineKit

@MainActor protocol PlaybackDelegate: AnyObject {
    func request(_ fields: [String: Any]) throws -> CoreReply
    func didPlay(_ channel: Channel) -> Bool
    func didCaptureShelfFrame(_ picture: CIImage, for channel: Channel) async -> Bool
    func recoverSources(_ slots: [Int]) async
    func playbackBusy(_ busy: Bool)
    func flushRecentRoutes()
    func showError(_ error: Error)
}

// The main actor owns the native adapter. Only Rust advances attempt IDs and picks lines.
@MainActor @Observable
final class PlaybackSession {
    enum Status: Equatable {
        case idle, preparing, playing, switching, completed, failed(Failure)
    }

    struct Failure: Equatable {
        let reason: String
        var lineCount = 0
        var engineCount = 0

        var message: String {
            NSLocalizedString(reason, bundle: InterfaceLanguage.bundle, comment: "")
        }

        var attempts: String? {
            guard lineCount > 1 || engineCount > 1 else { return nil }
            let format = NSLocalizedString("playback_attempt_counts %1$d %2$d", bundle: InterfaceLanguage.bundle, comment: "")
            return String(format: format, locale: InterfaceLanguage.presentationLocale, lineCount, engineCount)
        }
    }

    enum Activity: String {
        case opening = "Connecting to the live source"
        case decoding = "Preparing audio and video"
        case buffering = "Waiting for live data"
        case retrying = "playback_action_retry"
        case reconnecting = "playback_action_reconnect"
        case refreshing = "Checking the subscription for available streams"
        case preparingSpeechModel = "playback.preparing_speech_model"
        case captionDelay = "Preparing delayed translation"
        case switchingSource = "Switching streams…"
        case switchingEngine = "Switching players"
    }

    @ObservationIgnored weak var delegate: (any PlaybackDelegate)?
    let media = MediaAdapter()
    private(set) var selection: Channel?
    private(set) var posterRevision = 0
    @ObservationIgnored private var capture: ProgrammeCapture? {
        didSet { updatePictureDemand() }
    }
    private struct ShelfCapture {
        let attempt: UInt64
        let id = UUID()
        var remaining = 5
        var next = ContinuousClock.now
        var writing = false
    }

    @ObservationIgnored private var shelfCapture: ShelfCapture? {
        didSet { updatePictureDemand() }
    }
    @ObservationIgnored private var artworkPlaybackStarted: ContinuousClock.Instant?
    @ObservationIgnored private var artworkReady = false

    private func updatePictureDemand() {
        media.needsPicture = artworkReady && (capture != nil || shelfCapture != nil)
    }

    private func resetArtworkPlayback() {
        artworkPlaybackStarted = nil
        artworkReady = false
        updatePictureDemand()
    }

    func setSceneActive(_ active: Bool) {
        if !active { resetArtworkPlayback() }
        media.setSceneActive(active)
    }

    @ObservationIgnored private var liveSelection = false
    var resumableLiveID: String? {
        liveSelection && selection?.adult != true ? selection?.id : nil
    }
    private(set) var activeSource: String?
    private(set) var activeProgrammeSource: Int?
    private(set) var activeEngine: PlaybackEngine = .tvEngine
    private var requestedEngine: PlaybackEngine?
    private var engineSwitchFrom: PlaybackEngine?
    var engineDescription: String? {
        let description = [engineSwitchFrom, requestedEngine].compactMap { $0 }
            .map { $0 == .tvEngine ? "TVEngine" : "AVPlayer" }
            .joined(separator: " → ")
        return description.isEmpty ? nil : description
    }
    private(set) var activity: Activity?
    private(set) var speechModelNoticeKey: String?
    @ObservationIgnored private var speechModelNoticeTask: Task<Void, Never>?
    private(set) var captionDelayFollowsChannelLoad = false
    private var presentationAttempt: UInt64?
    private(set) var status: Status = .idle {
        didSet { updateRefreshPriority() }
    }
    #if DEBUG
    private(set) var playbackTrace: [String] = []
    #endif

    @ObservationIgnored private var lastOutput: ContinuousClock.Instant?

    init() {
        media.onEvent = { [weak self] attempt, event, code in
            guard let self, attempt == presentationAttempt || event == .released || event == .tick else { return }
            let previousOutput = lastOutput
            let now = ContinuousClock.now
            if event == .released && presentationAttempt == nil { lastOutput = nil }
            if event == .output { lastOutput = now }
            if event == .preparingSpeechModel {
                if presentationAttempt == attempt {
                    resetArtworkPlayback()
                    present(.preparingSpeechModel)
                }
                updateRefreshPriority()
                return
            }
            if presentationAttempt == attempt {
                if event == .recovering && status == .playing {
                    resetArtworkPlayback()
                    present(.reconnecting)
                } else if event == .delayedStartup {
                    resetArtworkPlayback()
                    present(.captionDelay)
                }
            }
            if (event == .failure || event == .captionCacheLimit),
               code != "stream-complete", code?.hasPrefix("caption-start-") != true,
               !TVELiveProtocol.isDefinitiveSourceError(code),
               liveSelection, activeEngine == .tvEngine, presentationAttempt == attempt,
               media.enginePlayer.liveAudioDelay != .off {
                media.captions.turnOff(restoreLive: false)
                if restartCaptionPlayback(attempt, removeDelay: true) {
                    updateRefreshPriority()
                    return
                }
            }
            var fields: [String: Any] = ["kind": "media", "attempt": attempt,
                                         "event": event == .captionCacheLimit ? "failure" : event.rawValue]
            if let code { fields["failure_code"] = code }
            dispatch(fields)
            if status == .playing, presentationAttempt == attempt, event == .output {
                clearPresentation()
                if previousOutput.map({ $0.duration(to: now) > .seconds(2) }) ?? true {
                    resetArtworkPlayback()
                }
                let started = artworkPlaybackStarted ?? now
                artworkPlaybackStarted = started
                if artworkReady {
                    if shelfCapture != nil { captureShelfFrame(attempt) }
                    if capture != nil { capturePoster(attempt) }
                } else if started.duration(to: now) >= .seconds(5) {
                    artworkReady = true
                    updatePictureDemand()
                }
            }
            updateRefreshPriority()
        }
        media.onPresentation = { [weak self] attempt, activity in
            guard let self, presentationAttempt == attempt else { return }
            if self.activity == .captionDelay && status != .playing { return }
            if activity == .buffering, status == .playing { resetArtworkPlayback() }
            present(activity)
        }
        media.onSpeechModelNotice = { [weak self] key in
            self?.showSpeechModelNotice(key)
        }
        media.captions.isLivePlayback = { [weak self] in self?.liveSelection == true }
        media.captions.restartForCaptionDelay = { [weak self] attempt in
            self?.restartCaptionPlayback(attempt, removeDelay: false) ?? false
        }
        media.captions.restartWithoutCaptionDelay = { [weak self] attempt in
            self?.restartCaptionPlayback(attempt, removeDelay: true) ?? false
        }
    }

    private func restartCaptionPlayback(_ attempt: UInt64, removeDelay: Bool) -> Bool {
        guard liveSelection, activeEngine == .tvEngine, presentationAttempt == attempt else { return false }
        var fields: [String: Any] = ["kind": "media", "attempt": attempt, "event": "restartForCaptionDelay"]
        if removeDelay { fields["removeCaptionDelay"] = true }
        guard let command = try? send(fields).command, command.kind == .release else { return false }
        if !removeDelay {
            media.enginePlayer.holdCurrentFrame()
        }
        status = .switching
        present(removeDelay ? .opening : .captionDelay)
        execute(command)
        return true
    }

    private func present(_ next: Activity) {
        activity = next
    }

    private func clearPresentation() {
        if activity != nil { activity = nil }
        if engineSwitchFrom != nil { engineSwitchFrom = nil }
    }

    private static func isSevereNoticeKey(_ key: String) -> Bool {
        key.contains("missing") || key.contains("unconfigured") || key.contains("unreachable")
            || key.contains("auth") || key.contains("quota") || key.contains("disconnected")
            || key.contains("endpoint") || key.contains("failed") || key.contains("timeout")
    }

    private func showSpeechModelNotice(_ key: String) {
        speechModelNoticeTask?.cancel()
        speechModelNoticeKey = key
        let durationSeconds = Self.isSevereNoticeKey(key) ? 10 : 3
        speechModelNoticeTask = Task { @MainActor [weak self] in
            do { try await Task.sleep(for: .seconds(durationSeconds)) } catch { return }
            guard !Task.isCancelled, let self, self.speechModelNoticeKey == key else { return }
            self.speechModelNoticeKey = nil
            self.speechModelNoticeTask = nil
        }
    }

    func refreshShelfCapture() {
        guard status == .playing, let attempt = presentationAttempt else { return }
        shelfCapture = ShelfCapture(attempt: attempt)
    }

    func refreshProgrammeCapture(_ request: ProgrammeCapture) {
        guard status == .playing, presentationAttempt != nil else { return }
        capture = request
    }

    private func captureShelfFrame(_ attempt: UInt64) {
        guard var pending = shelfCapture, pending.attempt == attempt, !pending.writing,
              pending.next <= .now, let selection else { return }
        guard pending.remaining > 0 else {
            shelfCapture = nil
            return
        }
        pending.remaining -= 1
        pending.next = .now + .milliseconds(500)
        guard let frame = media.programmeFrame(for: attempt) else {
            shelfCapture = pending
            return
        }
        pending.writing = true
        shelfCapture = pending
        Task(priority: .utility) { [weak self] in
            let saved = await self?.delegate?.didCaptureShelfFrame(frame, for: selection) == true
            guard let self, shelfCapture?.id == pending.id else { return }
            if saved || pending.remaining == 0 {
                shelfCapture = nil
            } else {
                shelfCapture?.writing = false
            }
        }
    }

    private func capturePoster(_ attempt: UInt64) {
        guard var request = capture, !request.writing, request.next <= .now else { return }
        guard request.remaining > 0, (request.stop ?? .max) > Int64(Date.now.timeIntervalSince1970) else {
            capture = nil
            return
        }
        request.remaining -= 1
        request.next = .now + .milliseconds(750)
        capture = request
        guard let frame = media.programmeFrame(for: attempt) else { return }
        capture?.writing = true
        Task(priority: .utility) { [weak self] in
            let saved = await ProgrammePosters.shared.save(frame, for: request.target)
            guard let self else { return }
            if saved { posterRevision &+= 1 }
            // A late write cannot clear or re-arm the next selection.
            guard capture?.next == request.next else { return }
            if saved { capture = nil } else { capture?.writing = false }
        }
    }

    private func updateRefreshPriority() {
        let stalled = activeEngine == .tvEngine && (lastOutput.map { $0.duration(to: .now) > .seconds(1) } ?? true)
        delegate?.playbackBusy((status == .playing && stalled) || status == .preparing || status == .switching ||
            (status == .playing && activeEngine == .system &&
             media.player.timeControlStatus == .waitingToPlayAtSpecifiedRate))
    }

    func refreshSelection(_ channel: Channel) {
        if selection != nil { selection = channel }
    }

    func select(_ channel: Channel) {
        do { try begin(channel, fields: ["kind": "select", "id": channel.id]) }
        catch { delegate?.showError(error) }
    }

    func programme(_ channel: Channel, token: UInt64, programme: String, source: Int, poster: ProgrammeCapture?) throws {
        var fields: [String: Any] = ["kind": "selectProgramme", "token": token, "programme": programme,
            "channel": channel.id, "wall": Int64(Date.now.timeIntervalSince1970)]
        fields["source"] = source
        try begin(channel, fields: fields, poster: poster)
    }

    private func begin(_ channel: Channel, fields: [String: Any], poster: ProgrammeCapture? = nil) throws {
        // A rejected intent must not replace the channel still producing output.
        let live = fields["kind"] as? String == "select"
        TVEFlightRecorder.shared.record("APP", "select live=\(live)")
        let reply = try send(fields)
        clearPresentation()
        captionDelayFollowsChannelLoad = false
        resetArtworkPlayback()
        capture = poster
        shelfCapture = nil
        liveSelection = live
        pendingEngine = nil
        cancelRecovery()
        selection = channel
        media.captions.setChannel(channel.id)
        status = .preparing
        present(.opening)
        if let command = reply.command { execute(command) }
    }

    func switchSource(channel: Channel, slot: Int?) throws {
        guard selection?.id == channel.id else { throw IPTVError.core("channelUnavailable") }
        guard let slot else {
            _ = try send(["kind": "clearPlaybackPreference", "id": channel.id, "player": false])
            return
        }
        let reply = try send(["kind": "selectSource", "id": channel.id, "source": slot])
        guard let command = reply.command else { return }
        pendingEngine = nil
        cancelRecovery()
        status = .switching
        clearPresentation()
        present(.switchingSource)
        execute(command)
    }

    func switchEngine() {
        guard status == .playing else { return }
        switchEngine(to: activeEngine == .system ? .tvEngine : .system)
    }

    func skipSpeechModelWait() {
        guard media.skipSpeechModelWait() else { return }
        present(.opening)
    }

    func switchEngine(to engine: PlaybackEngine) {
        switch status {
        case .playing:
            pendingEngine = nil
            dispatch(["kind": "switchEngine", "engine": engine.rawValue])
        case .failed, .completed, .idle:
            pendingEngine = nil
            guard let id = selection?.id else { return }
            cancelRecovery()
            status = .preparing
            clearPresentation()
            present(engine == requestedEngine ? .reconnecting : .switchingEngine)
            dispatch(["kind": "retryEngine", "id": id, "engine": engine.rawValue])
        case .preparing, .switching:
            pendingEngine = engine
        }
    }

    func useAutomaticEngine() throws {
        guard let id = selection?.id else { return }
        _ = try send(["kind": "clearPlaybackPreference", "id": id, "player": true])
        pendingEngine = nil
    }

    func stop() {
        resetArtworkPlayback()
        capture = nil
        shelfCapture = nil
        pendingEngine = nil
        cancelRecovery()
        selection = nil
        activeSource = nil
        activeProgrammeSource = nil
        presentationAttempt = nil
        requestedEngine = nil
        clearPresentation()
        status = .idle
        dispatch(["kind": "stop"])
    }

    private func send(_ fields: [String: Any]) throws -> CoreReply {
        guard let delegate else { throw IPTVError.core("catalogUnavailable") }
        var request = fields
        request["now"] = DispatchTime.now().uptimeNanoseconds / 1_000_000
        return try delegate.request(request)
    }

    private func dispatch(_ fields: [String: Any]) {
        do {
            let reply = try send(fields)
            if reply.recent_route_pending == true { delegate?.flushRecentRoutes() }
            if let command = reply.command {
                if command.kind == .release, let attempt = command.attempt {
                    let reason = command.reason
                    TVEFlightRecorder.shared.record("APP", "release id=\(attempt) reason=\(reason ?? "unknown")")
                    switch reason {
                    case "manualEngine": present(.switchingEngine)
                    case "mediaFailure", "noOutput", "sourceRevoked":
                        // No new route exists until Rust receives the release acknowledgement.
                        present(.retrying)
                    default: break
                    }
                }
                execute(command)
            }
        } catch {
            if selection != nil {
                clearPresentation()
                status = .failed(Failure(reason: (error as? IPTVError)?.message ?? "playback_fail_unknown"))
            }
        }
    }

    @ObservationIgnored private var pendingStart: Task<Void, Never>?
    @ObservationIgnored private var pendingEngine: PlaybackEngine?

    private func start(_ attempt: UInt64, _ address: URL?, _ engine: PlaybackEngine, _ sourceAgent: String?,
                       rejectedCode: String = "INVALID_URL") {
        guard let url = address else { media.rejectStart(id: attempt, code: rejectedCode); return }
        media.start(id: attempt, address: url, engine: engine, sourceAgent: sourceAgent)
    }

    @ObservationIgnored private var recovery: Task<Void, Never>?
    @ObservationIgnored private var deadline: Task<Void, Never>?

    private func cancelRecovery() {
        recovery?.cancel()
        recovery = nil
        deadline?.cancel()
        deadline = nil
    }

    private func finishRecovery(_ attempt: UInt64) {
        guard !Task.isCancelled else { return }
        cancelRecovery()
        dispatch(["kind": "media", "attempt": attempt, "event": "refreshed"])
    }

    private func execute(_ command: PlaybackCommand) {
        #if DEBUG
        playbackTrace.append("\(DispatchTime.now().uptimeNanoseconds / 1_000_000) \(command.kind.rawValue) \(command.attempt ?? 0) \(command.source ?? "")")
        if playbackTrace.count > 128 { playbackTrace.removeFirst() }
        #endif
        switch command.kind {
        case .start:
            guard let attempt = command.attempt, let address = command.address else { return }
            activeSource = command.source
            activeProgrammeSource = command.source_slot
            if status != .switching { status = .preparing }
            let engine = command.engine ?? .tvEngine
            let previousEngine = requestedEngine
            requestedEngine = engine
            activeEngine = engine
            presentationAttempt = attempt
            let action: Activity
            switch command.recovery {
            case "switch_source": action = .switchingSource
            case "switch_engine": action = .switchingEngine
            case "reconnect": action = .reconnecting
            default:
                switch activity {
                case .switchingEngine: action = .switchingEngine
                case .switchingSource: action = .switchingSource
                case .reconnecting: action = .reconnecting
                case .captionDelay where engine == .tvEngine: action = .captionDelay
                default: action = .opening
                }
            }
            engineSwitchFrom = action == .switchingEngine && previousEngine != engine ? previousEngine : nil
            present(action)
            let speechPreroll = liveSelection && engine == .tvEngine && media.captions.wantsSpeechPreroll
            if command.continuing != true && !speechPreroll { media.captions.cancelRecovery() }
            if let ref = command.credential_ref ?? command.agent_ref {
                let required = command.credential_ref != nil
                TVEFlightRecorder.shared.record("APP", "credential lookup id=\(attempt)")
                pendingStart = Task { [weak self] in
                    let credential = await Task.detached(priority: .userInitiated) {
                        try? SourceKeychain.read(ref)
                    }.value
                    guard !Task.isCancelled else { return }
                    TVEFlightRecorder.shared.record("APP", "credential ready id=\(attempt) found=\(credential != nil)")
                    let url: URL?
                    if let credential, credential.liveInput == .tvheadend {
                        url = try? await Tvheadend.playableURL(address, credential: credential)
                    } else if let credential, credential.liveInput == .jellyfin || credential.liveInput == .emby {
                        url = try? await MediaServerLive.playableURL(address, credential: credential)
                    } else if let credential, credential.liveInput == .plex {
                        url = try? await PlexLive.playableURL(address, credential: credential)
                    } else if let credential, credential.liveInput == .boxCast {
                        do {
                            url = try await BoxCastLive.playableURL(address, credential: credential)
                        } catch {
                            url = nil
                            if !Task.isCancelled { self?.delegate?.showError(error) }
                        }
                    } else {
                        url = required ? try? credential?.streamURL(id: address) : URL(string: address)
                    }
                    guard let self, !Task.isCancelled else { return }
                    pendingStart = nil
                    start(attempt, url, engine, credential?.playbackUserAgent,
                          rejectedCode: required && credential == nil ? "authorization-required" : "unknown")
                }
            } else {
                start(attempt, URL(string: address), engine, nil)
            }
        case .release:
            guard let attempt = command.attempt else { return }
            resetArtworkPlayback()
            shelfCapture = nil
            engineSwitchFrom = nil
            presentationAttempt = nil
            if status == .playing || status == .preparing { status = .switching }
            if let pendingStart {
                pendingStart.cancel()
                self.pendingStart = nil
                // No native item exists until the credential lookup finishes.
                media.onEvent?(attempt, .released, nil)
            } else {
                media.release(id: attempt)
            }
        case .refresh:
            guard let attempt = command.attempt, let slots = command.slots, let timeout = command.timeout_ms else { return }
            cancelRecovery()
            status = .switching
            present(.refreshing)
            recovery = Task { [weak self] in
                await self?.delegate?.recoverSources(slots)
                self?.finishRecovery(attempt)
            }
            deadline = Task { [weak self] in
                do { try await Task.sleep(for: .milliseconds(timeout)) } catch { return }
                self?.finishRecovery(attempt)
            }
        case .playing:
            captionDelayFollowsChannelLoad = false
            status = .playing
            clearPresentation()
            let attempt = presentationAttempt
            if let selection, delegate?.didPlay(selection) == true, let attempt {
                shelfCapture = ShelfCapture(attempt: attempt)
            }
            // Caption restoration can release the just-started engine. Let
            // its synchronous state notification return before doing so.
            Task { @MainActor [weak self] in
                guard let self, status == .playing, presentationAttempt == attempt else { return }
                if let desired = pendingEngine {
                    pendingEngine = nil
                    if desired != activeEngine {
                        dispatch(["kind": "switchEngine", "engine": desired.rawValue])
                        return
                    }
                    dispatch(["kind": "switchEngine", "engine": desired.rawValue])
                }
                media.captions.restoreSelection()
                if status == .playing { media.captions.activateDiagnosticTranslationIfRequested() }
            }
        case .end:
            resetArtworkPlayback()
            capture = nil
            shelfCapture = nil
            media.captions.cancelRecovery()
            activeSource = nil
            activeProgrammeSource = nil
            presentationAttempt = nil
            if command.reason == "revoked" || command.reason == "stopped" {
                pendingEngine = nil
                if command.reason == "revoked" { selection = nil }
                clearPresentation()
                activeEngine = .system
                requestedEngine = nil
                status = .idle
            }
            else if command.reason == "completed" {
                pendingEngine = nil
                clearPresentation()
                status = .completed
            }
            else if command.reason != "releaseFailed", let desired = pendingEngine, let id = selection?.id {
                pendingEngine = nil
                cancelRecovery()
                status = .preparing
                present(desired == requestedEngine ? .reconnecting : .switchingEngine)
                dispatch(["kind": "retryEngine", "id": id, "engine": desired.rawValue])
            } else if selection != nil {
                pendingEngine = nil
                clearPresentation()
                if let engine = command.last_engine {
                    activeEngine = engine
                    requestedEngine = engine
                }
                let key: String
                if command.reason == "releaseFailed" {
                    key = "playback_fail_release"
                } else if command.failure == "translation_failed" {
                    key = "Translation unavailable"
                } else if command.failure == "speech_failed" {
                    key = "Speech recognition unavailable"
                } else {
                    key = command.failure ?? "playback_fail_unknown"
                }
                let failure = Failure(reason: key, lineCount: command.line_count ?? 0, engineCount: command.engine_count ?? 0)
                status = .failed(failure)
                TVEFlightRecorder.shared.record("APP", "end reason=\(key) routes=\(failure.lineCount) engines=\(failure.engineCount)")
            }
        }
    }
}
