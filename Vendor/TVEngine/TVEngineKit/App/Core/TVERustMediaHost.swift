import AVFoundation
import CoreMedia
import Foundation
import TVERustBuffer

func tveRustCMTime(_ value: RationalTime) throws -> CMTime {
    guard value.epoch == 0, value.scale > 0, let scale = Int32(exactly: value.scale) else {
        throw CoreError.InvalidTime
    }
    let time = CMTime(value: value.ticks, timescale: scale)
    guard time.isNumeric, !time.flags.contains(.hasBeenRounded) else { throw CoreError.InvalidTime }
    return time
}

func tveRustRational(_ value: CMTime) throws -> RationalTime {
    guard value.isNumeric, value.epoch == 0, value.timescale > 0,
          !value.flags.contains(.hasBeenRounded) else { throw CoreError.InvalidTime }
    return try normalizeTime(value: RationalTime(ticks: value.value, scale: UInt32(value.timescale), epoch: value.epoch))
}

// A delayed VideoToolbox frame can arrive without a duration. Only the
// matching input packet supplies that metadata. Never substitute a missing
// PTS or change an actual timestamp to make it pass the core's checks.
func tveDecodedTime(_ value: CMTime, expected: RationalTime, duration: Bool) throws -> CMTime {
    if duration && (!value.isNumeric || (value.epoch == 0 && value.value == 0)) {
        return try tveRustCMTime(expected)
    }
    if value.isNumeric && value.epoch == 0 && value.flags.contains(.hasBeenRounded) {
        let exact = try tveRustCMTime(expected)
        if CMTimeCompare(value, exact) == 0 { return exact }
    }
    return value
}

final class TVERustMediaSampleContext: @unchecked Sendable {
    let packet: MediaPacket
    let timing: MediaRenderTiming
    let kind: MediaKind
    init(packet: MediaPacket, timing: MediaRenderTiming, kind: MediaKind) {
        self.packet = packet
        self.timing = timing
        self.kind = kind
    }
}

/// One playback operation. Native queues execute IO/codec work; Rust owns policy & budget.
final class TVERustMediaHost: @unchecked Sendable {
    private static let traceCaptionMedia = ProcessInfo.processInfo.environment["TVE_CAPTION_TIMING"] == "1"
#if DEBUG && targetEnvironment(simulator)
    private static let observationFaultInjection = ProcessInfo.processInfo.environment["HULTV_VERIFY_OBSERVATION_FAULT"]
#endif

    struct Result: Sendable {
        let error: String?
        let scope: ScopeSnapshot?
        let media: MediaSnapshot?
        let startup: MediaStartupReceipt?
        let retirement: TVERendererBackendCloseResult
        var retryRate: UInt64? = nil
        var observationInvalidState = false
        var retryable: Bool {
            guard error != nil, retirement == .succeeded, scope?.physicalReturned == true,
                  media?.physicalReturned == true, let cause = scope?.firstError else { return false }
            switch cause {
            case .Expired, .HostFailure, .InvalidTime: return true
            case .InvalidState: return observationInvalidState
            default: return false
            }
        }
    }

    private let control = DispatchQueue(label: "TVEngine.rust.media.control")
    private let io = DispatchQueue(label: "TVEngine.rust.media.io", qos: .userInitiated)
    private let lifeLock = NSLock()
    private var scope: ContractScope?
    let key: ScopeKey
    let authorization: MediaAuthorization
    let scopeHandle: UInt64
    let tuningTicket = TVEPlaybackHistory.session()
    let renderer: TVEPlaybackRenderer
    private let transport: TVERustMediaTransport
    func playlistHint(forReconnect: Bool = false) -> TVERustMediaTransport.PlaylistHint? {
        transport.playlistHint(forReconnect: forReconnect)
    }
    private let returned = DispatchGroup()

    private var cancelled = false
    private var contexts = 0
    private var ioJoined = true
    private var activeFetch: FetchRequest?
    private var lastFetch: (id: UInt64, kind: FetchKind, deadline: UInt64)?
    private var lastVideoRecoveryRate: UInt64 = 0
    private var lastLoggedPhase: MediaRecoveryPhase?
    private var lastLoggedRejection: MediaRecoveryReject?
    private let openedAtNs = clockNowNs()
    private var unresolvedFetchBody: TVERustMediaTransport.FetchFailure.BodyReturn?
    private var pendingRefresh: FetchRequest?
    private var retirement: TVERendererBackendCloseResult?
    private var failure: Error?
    private var retryRate: UInt64?
    private var observationInvalidState = false
    private var completion: (@Sendable (Result) -> Void)?
    private var started = false
    private var pumpPending = false
    private var pumpRequested = false
    private var configurationPending = false
    private var observationPending = false
    private var effectPending: UInt64?
    private var scheduledWake: DispatchWorkItem?
    private var scheduledWakeNs: UInt64?
    private var loaded = false
    private var completed = false
    private var startup: MediaStartupReceipt?
    private var translationTailReported = false
    private let liveAudioDelay: TVELiveAudioDelay
    private let captionStartupLock = NSLock()
    private var waitingForCaptionStartup: Bool

    var canStartPlayback: Bool { captionStartupLock.withLock { !waitingForCaptionStartup } }

    func captionStartupReady() {
        control.async { [weak self] in
            guard let self, !self.isCancelled, !self.canStartPlayback else { return }
            if case .translation = self.liveAudioDelay {
                guard tve_rust_translation_preroll(1, self.scopeHandle, 0) == 0 else {
                    self.beginStop(CoreError.InvalidState)
                    return
                }
            }
            self.captionStartupLock.withLock { self.waitingForCaptionStartup = false }
            self.observe()
            self.pump()
        }
    }
    private let inPlaceLock = NSLock()
    private var _inPlacePrerollActive = false
    private var inPlaceHoldDeadlineNs: UInt64?
    private var inPlaceHoldMinUntilNs: UInt64?
    private var inPlaceHoldTargetLeadSeconds: Double = 0
    private var inPlaceReleaseRequested = false
    var liveCaptionPreroll: Bool { liveAudioDelay != .off || inPlaceLock.withLock { _inPlacePrerollActive } }
    private var lastPlaylistIdentity: Int?

    static let nativeProfile = Id128(hi: 0x5456455255535456, lo: 1)
    let axis = TVERustMediaHost.identity()

    private(set) var reachedEnd = false
    var isCancelled: Bool { lifeLock.withLock { cancelled } }
    func currentScope() -> ContractScope? { lifeLock.withLock { scope } }

    static func identity() -> Id128 {
        let bytes = UUID().uuid
        return withUnsafeBytes(of: bytes) { raw in
            Id128(hi: raw.loadUnaligned(as: UInt64.self), lo: raw.loadUnaligned(fromByteOffset: 8, as: UInt64.self))
        }
    }

    init(renderer: TVEPlaybackRenderer, headers: TVERequestHeaders = .init(), requiresVideo: Bool = true, requiresAudio: Bool = true, generation: UInt64 = 1,
         hint: TVERustMediaTransport.PlaylistHint? = nil, liveCaptionPreroll: Bool = false,
         liveAudioDelay: TVELiveAudioDelay? = nil, recoveringPlayback: Bool = false,
         translationCacheBytes: UInt64 = 500 * 1024 * 1024, requiresCaptionStartup: Bool = false) throws {
        try Self.verifyABI()
        self.renderer = renderer
        self.waitingForCaptionStartup = requiresCaptionStartup
        self.liveAudioDelay = liveAudioDelay ?? (liveCaptionPreroll ? .fixed(milliseconds: 4_000) : .off)
        self.transport = TVERustMediaTransport(headers: headers, hint: hint, recoveringPlayback: recoveringPlayback)
        let key = ScopeKey(
            source: Self.identity(),
            sourceGeneration: 1,
            request: Self.identity(),
            hostGeneration: generation,
            clockDomain: clockInfo().domain
        )
        self.key = key
        let authorization = MediaAuthorization(
            key: key,
            reader: Self.identity(),
            readerGeneration: 1,
            profile: Self.nativeProfile,
            requiresVideo: requiresVideo,
            requiresAudio: requiresAudio,
            pcmAnalysis: false,
            translation: false,
            historyStore: false
        )
        self.authorization = authorization
        let storageBytes: UInt64
        let resourceBytes: UInt64
        if case .translation = self.liveAudioDelay {
            storageBytes = min(translationCacheBytes, 2 * 1024 * 1024 * 1024)
            resourceBytes = min(storageBytes, 128 * 1024 * 1024)
        } else {
            storageBytes = 128 * 1024 * 1024
            resourceBytes = 64 * 1024 * 1024
        }
        let scope = try ContractScope.newMediaSession(
            authorization: authorization,
            nowNs: clockNowNs(),
            limits: ContractLimits(
                storageBytes: storageBytes,
                resourceBytes: resourceBytes,
                metadataBytes: 4 * 1024 * 1024,
                maxCommands: 64
            ),
            controlMajor: 1,
            resourceMajor: 1,
            requiredCaps: 0x3ff
        )
        self.scope = scope
        self.scopeHandle = scope.resourceScopeHandle()
        returned.enter()
    }

    deinit {
        if !started, let scope {
            try? scope.stopMedia(error: nil)
            try? scope.mediaNativeTerminal(terminal: NativeMediaTerminal(
                key: key, ioTasks: 0, consumers: 0, configureTasks: 0,
                decodeInFlight: 0, outputLeases: 0, ingressSlots: 0,
                workJoined: true, hostDetached: true, retirementSucceeded: true
            ))
            returned.leave()
        }
    }

    static func verifyABI() throws {
        let abi = abiInfo()
        guard abi.controlMajor == 1, abi.resourceMajor == 1, abi.capabilities & 0x3ff == 0x3ff else {
            throw CoreError.MissingCapability
        }
    }

    func start(
        url: URL, retryStartRate: UInt64? = nil,
        completion: @escaping @Sendable (Result) -> Void
    ) {
        control.async { [self] in
            guard !self.started, !self.isCancelled else {
                completion(Result(error: "start-refused", scope: nil, media: nil, startup: nil, retirement: .cancelled))
                return
            }
            self.started = true
            self.completion = completion
            self.renderer.prepareForNewSession(host: self)
            do {
                guard let scope = self.currentScope() else { throw CoreError.Revoked }
                switch liveAudioDelay {
                case .off: break
                case .fixed(let milliseconds):
                    try scope.requestMediaAudioDelay(delayMs: min(10_000, milliseconds), nowNs: clockNowNs())
                case .calibration:
                    try scope.requestMediaAudioDelay(delayMs: nil, nowNs: clockNowNs())
                case .translation(let deadline):
                    guard tve_rust_translation_preroll(1, self.scopeHandle, deadline) == 0 else {
                        throw CoreError.InvalidState
                    }
                }
                let normalized = TVERequestHeaders.normalizeLiveURL(url)
                let coreURL = TVERequestHeaders.canonicalCoreURL(normalized)
                if coreURL != normalized.absoluteString {
                    self.transport.registerSourceAlias(coreURL: coreURL, actualURL: normalized)
                }
                let advance = try scope.beginMediaSource(masterUrl: coreURL, nowNs: clockNowNs())
                if let retryStartRate {
                    let status = tve_rust_set_retry_start_rate(1, self.scopeHandle, retryStartRate)
                    guard status == 0 else { throw TVERustMediaFailure.status(status) }
                }
                TVEPlaybackHistory.update(ticket: self.tuningTicket, scope: self.scopeHandle, stableSeconds: 0)
                self.perform(advance)
            } catch {
                self.beginStop(error)
            }
        }
    }

    func beginInPlaceTranslationHold(deadlineNs: UInt64, minHoldNs: UInt64 = 0) -> Bool {
        guard !isCancelled else { return false }
        guard renderer.beginInPlaceTranslationHold() != nil else { return false }
        inPlaceLock.withLock { _inPlacePrerollActive = true }
        control.async { [weak self] in
            guard let self, !self.isCancelled else { return }
            let now = clockNowNs()
            self.inPlaceHoldDeadlineNs = deadlineNs
            self.inPlaceHoldMinUntilNs = minHoldNs > 0 ? min(deadlineNs, now + minHoldNs) : nil
            self.inPlaceHoldTargetLeadSeconds = minHoldNs > 0 ? 8.0 : 0
            self.inPlaceReleaseRequested = false
            self.observe()
            self.pump()
            self.armWake(at: min(deadlineNs, now + 100_000_000))
        }
        return true
    }

    func endInPlaceTranslationPreroll() {
        inPlaceLock.withLock { _inPlacePrerollActive = false }
        control.async { [weak self] in
            guard let self else { return }
            if self.inPlaceHoldDeadlineNs != nil {
                self.inPlaceHoldDeadlineNs = nil
                self.inPlaceHoldMinUntilNs = nil
                self.inPlaceHoldTargetLeadSeconds = 0
                self.inPlaceReleaseRequested = false
                self.renderer.releaseInPlaceTranslationHold()
            }
        }
    }

    func releaseTranslationPreroll(stabilizing: Bool) {
        control.async { [weak self] in
            guard let self, !self.isCancelled else { return }
            if let holdDeadline = self.inPlaceHoldDeadlineNs {
                let now = clockNowNs()
                let minReady = self.inPlaceHoldMinUntilNs.map { now >= $0 } ?? true
                let leadReady = self.inPlaceHoldTargetLeadSeconds <= 0
                    || self.renderer.previewLeadSeconds() >= self.inPlaceHoldTargetLeadSeconds
                if !minReady || !leadReady {
                    self.inPlaceReleaseRequested = true
                    self.armWake(at: min(holdDeadline, now + 100_000_000))
                    return
                }
                self.inPlaceHoldDeadlineNs = nil
                self.inPlaceHoldMinUntilNs = nil
                self.inPlaceHoldTargetLeadSeconds = 0
                self.inPlaceReleaseRequested = false
                self.renderer.releaseInPlaceTranslationHold()
                return
            }
            // Keep consuming media and speech during this short reserve. The
            // original Rust deadline still wins when it is sooner.
            let delay: DispatchTimeInterval = stabilizing ? .seconds(2) : .nanoseconds(0)
            self.control.asyncAfter(deadline: .now() + delay) { [weak self] in
                guard let self, !self.isCancelled, self.startup == nil,
                      case .translation = self.liveAudioDelay,
                      tve_rust_translation_preroll(1, self.scopeHandle, 0) == 0 else { return }
                self.observe()
                self.pump()
            }
        }
    }

    private func perform(_ advance: MediaAdvance) {
        dispatchPrecondition(condition: .onQueue(control))
        guard !isCancelled else { finishIfReturned(); return }
        if lastLoggedPhase != advance.phase {
            lastLoggedPhase = advance.phase
            TVEFlightRecorder.shared.record("PHASE", "gen=\(key.hostGeneration) phase=\(advance.phase)")
        }
        if let rejected = advance.rejected, rejected != lastLoggedRejection {
            lastLoggedRejection = rejected
            TVEFlightRecorder.shared.record("PHASE", "gen=\(key.hostGeneration) phase=\(advance.phase) rejected=\(rejected)")
        }
        if advance.cancelNative {
            reachedEnd = !isCancelled && (advance.phase == .running || advance.phase == .resumed)
            beginStop(currentScope()?.snapshot().firstError)
            return
        }
        if let request = advance.fetch {
            do {
                try dispatchOrKeepRefresh(request, phase: advance.phase)
            } catch {
                beginStop(error)
                return
            }
        }
        if !advance.initializations.isEmpty {
            guard !configurationPending else { beginStop(CoreError.InvalidState); return }
            configurationPending = true
            renderer.configureRust(host: self, initializations: advance.initializations) { [self] result in
                self.control.async { [self] in
                    self.configurationPending = false
                    guard !self.isCancelled else { self.finishIfReturned(); return }
                    var stage = "configureRust"
                    do {
                        try result.get()
                        guard let scope = self.currentScope() else { throw CoreError.Revoked }
                        stage = "advanceMedia.configurationReturned"
                        let next = try scope.advanceMedia(event: .configurationReturned(succeeded: true), nowNs: clockNowNs())
                        self.loaded = true
                        stage = "perform"
                        self.perform(next)
                        self.pump()
                        self.observe()
                    } catch {
                        if stage != "configureRust" {
                            TVEFlightRecorder.shared.record(
                                "FORMAT",
                                "post-configure-failed stage=\(stage) err=\(error) gen=\(self.key.hostGeneration)"
                            )
                        }
                        self.beginStop(error)
                    }
                }
            }
        }
        if let command = advance.effect, effectPending == nil {
            effectPending = command.commandId
            renderer.executeRustMediaEffect(command, host: self) { [self] result in
                self.control.async { [self] in
                    self.effectPending = nil
                    do {
                        if let receipt = try result.get() {
                            guard let scope = self.currentScope() else { throw CoreError.Revoked }
                            _ = try scope.ackMediaEffect(receipt: receipt)
                        }
                        if self.isCancelled {
                            self.finishIfReturned()
                        } else {
                            guard let scope = self.currentScope() else { throw CoreError.Revoked }
                            self.perform(try scope.advanceMedia(event: .wake, nowNs: clockNowNs()))
                            self.pump()
                            self.observe()
                        }
                    } catch {
                        if self.isCancelled { self.finishIfReturned() }
                        else { self.beginStop(error) }
                    }
                }
            }
        }
        if let deadline = advance.observeAtNs { armWake(at: deadline) }
        // Keep the caption reader live even when video produces no slot wakes.
        if loaded, renderer.hasPreviewSubscriber, advance.phase == .running {
            armWake(at: clockNowNs() + 60_000_000)
        }
        if case .translation(let deadline) = liveAudioDelay, startup == nil {
            let now = clockNowNs()
            if now < deadline {
                // Reuse only the completed tail of the current transfer.
                // Rust still owns admission and publication on this timeline.
                let checkTail = loaded && ioJoined && !translationTailReported && transport.hasStreamingTail
                armWake(at: checkTail ? min(deadline, now + 250_000_000) : deadline)
            }
        }
    }

    private func dispatchOrKeepRefresh(_ request: FetchRequest, phase: MediaRecoveryPhase) throws {
        dispatchPrecondition(condition: .onQueue(control))
        guard request.key == key else { throw CoreError.ForeignScope }
        if ioJoined {
            guard pendingRefresh == nil else { throw CoreError.InvalidState }
            dispatchFetch(request)
            return
        }
        guard let owner = activeFetch, owner.key == request.key, owner.id != request.id,
              phase == .running || (phase == .preparing && request.kind == .videoPlaylist && owner.kind == .media) else {
            throw CoreError.InvalidState
        }
        if let pendingRefresh {
            guard pendingRefresh == request else { throw CoreError.InvalidState }
            return
        }
        pendingRefresh = request
    }

    private func dispatchFetch(_ request: FetchRequest) {
        dispatchPrecondition(condition: .onQueue(control))
        precondition(ioJoined && activeFetch == nil)
        if request.kind == .videoPlaylist {
            // A process-local comparison only. Do not persist the identifier.
            let identity = request.url.hashValue
            if let previous = lastPlaylistIdentity, previous != identity {
                TVEFlightRecorder.shared.triggerIncident("PLAYLIST_CHANGE", detail: "request=\(request.id)")
            }
            lastPlaylistIdentity = identity
        }
        activeFetch = request
        lastFetch = (request.id, request.kind, request.deadlineNs)
        lastVideoRecoveryRate = 0
        if request.kind == .media, let scope = currentScope() {
            _ = tve_rust_slow_video_recovery_rate(1, scope.resourceScopeHandle(), request.id, &lastVideoRecoveryRate)
        }
        ioJoined = false
        io.async { [self] in
            let (result, bodyReturn, drained): (
                Swift.Result<MediaAdvance, Error>?,
                TVERustMediaTransport.FetchFailure.BodyReturn?,
                ContinuousHeaderDrain?
            ) = autoreleasepool {
                do {
                    guard let scope = currentScope() else { return (.failure(CoreError.Revoked), .notAcquired, nil) }
                    let returned = try transport.fetch(request, scope: scope)
                    let buffer: UInt64
                    let terminal: HttpCompletion
                    switch returned {
                    case let .body(handle, completion): (buffer, terminal) = (handle, completion)
                    case .drained(let receipt): return (nil, .notAcquired, receipt)
                    }
                    let demuxStart = request.kind == .media && Self.traceCaptionMedia
                        ? DispatchTime.now().uptimeNanoseconds : nil
                    let result = Swift.Result {
                        try scope.completeMediaFetch(buffer: buffer, completion: terminal, nowNs: clockNowNs())
                    }
                    if let demuxStart {
                        let demuxEnd = DispatchTime.now().uptimeNanoseconds
                        TVEFlightRecorder.shared.record("CAPTION_DEMUX", "gen=\(key.hostGeneration) req=\(request.id) begin_ns=\(demuxStart) end_ns=\(demuxEnd)")
                    }
                    let status = tve_rust_buffer_release(1, buffer)
                    switch result {
                    case .failure:
                        return (result, status == 0 ? .returned : .failed(handle: buffer, status: status), nil)
                    case .success:
                        if status != 0 {
                            return (.failure(TVERustMediaFailure.status(status)), .failed(handle: buffer, status: status), nil)
                        }
                        if request.kind == .key { transport.acceptedKey(request, terminal) }
                        if request.kind == .media { transport.acceptedMedia(request, terminal) }
                        return (result, .returned, nil)
                    }
                } catch let failure as TVERustMediaTransport.FetchFailure {
                    return (.failure(failure.cause), failure.body, nil)
                } catch {
                    return (.failure(error), nil, nil)
                }
            }

            control.async { [self] in
                guard activeFetch == request else {
                    beginStop(CoreError.InvalidState)
                    return
                }
                guard bodyReturn?.discharged == true, transport.fetchIdle else {
                    if let bodyReturn, !bodyReturn.discharged { unresolvedFetchBody = bodyReturn }
                    if case .some(.failure(let error)) = result { beginStop(error) }
                    else { beginStop(CoreError.InvalidState) }
                    return
                }
                activeFetch = nil
                ioJoined = true
                guard !isCancelled else { finishIfReturned(); return }
                if let drained {
                    lastVideoRecoveryRate = 0
                    do {
                        guard case .some(.notAcquired) = bodyReturn, pendingRefresh == nil,
                              drained.key == request.key, drained.requestId == request.id,
                              let scope = currentScope() else { throw CoreError.InvalidState }
                        try scope.finishContinuousHeaderDrain(returned: drained, nowNs: clockNowNs())
                        perform(try scope.advanceMedia(event: .wake, nowNs: clockNowNs()))
                    } catch {
                        beginStop(error)
                    }
                    return
                }
                guard let result else { beginStop(CoreError.InvalidState); return }
                switch result {
                case .success(let next):
                    lastVideoRecoveryRate = 0
                    if let pending = pendingRefresh, let nextFetch = next.fetch {
                        if pending == nextFetch {
                            pendingRefresh = nil
                        } else {
                            beginStop(CoreError.InvalidState)
                            return
                        }
                    }
                    perform(next)
                    if !isCancelled, ioJoined, let pending = pendingRefresh {
                        guard let scope = currentScope() else { beginStop(CoreError.Revoked); return }
                        let snapshot = scope.snapshot()
                        guard snapshot.key == pending.key, !snapshot.revoked else {
                            beginStop(snapshot.firstError)
                            return
                        }
                        guard clockNowNs() < pending.deadlineNs else {
                            beginStop(CoreError.Expired)
                            return
                        }
                        pendingRefresh = nil
                        dispatchFetch(pending)
                    }
                    if !isCancelled {
                        pump()
                        observe()
                    }
                case .failure(let error):
                    guard let scope = currentScope(), pendingRefresh == nil else { beginStop(error); return }
                    if let slow = error as? TVERustMediaTransport.SlowRendition {
                        retryRate = slow.recoveryRate
                        TVEFlightRecorder.shared.record("ABR", "reopen req=\(request.id) capBps=\(slow.recoveryRate)")
                        beginStop(CoreError.Expired, stage: "slow rendition")
                        return
                    } else if error is TVERustMediaTransport.SlowSegment {
                        var ignored: UInt64 = 0
                        guard tve_rust_ts_retry(1, scope.resourceScopeHandle(), request.id, 2, &ignored) == 0 else {
                            beginStop(CoreError.Expired)
                            return
                        }
                        TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) skip=slow-segment")
                    } else {
                        guard let probe = error as? TVERustMediaTransport.ProbeFailure,
                              tve_rust_abr_probe(1, scope.resourceScopeHandle(), request.id, probe.action) == 0 else {
                            beginStop(error)
                            return
                        }
                    }
                    do {
                        perform(try scope.advanceMedia(event: .wake, nowNs: clockNowNs()))
                    } catch { beginStop(error) }
                }
            }
        }
    }

    private func armWake(at deadline: UInt64) {
        guard !isCancelled else { return }
        if let existing = scheduledWakeNs, existing <= deadline { return }
        scheduledWake?.cancel()
        let anchor = DispatchTime.now()
        let now = clockNowNs()
        let remaining = deadline > now ? deadline - now : 0
        let sum = anchor.uptimeNanoseconds.addingReportingOverflow(remaining)
        guard !sum.overflow else { beginStop(CoreError.Overflow); return }
        let item = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.scheduledWake = nil
            self.scheduledWakeNs = nil
            guard !self.isCancelled else { self.finishIfReturned(); return }
            do {
                guard let scope = self.currentScope() else { throw CoreError.Revoked }
                if self.ioJoined, self.startup == nil, case .translation = self.liveAudioDelay,
                   !self.translationTailReported, let total = self.transport.completedStreamingTailLength {
                    self.translationTailReported = tve_rust_note_cached_ts_tail(1, self.scopeHandle, total) == 0
                }
                if self.ioJoined, case let .fixed(milliseconds) = self.liveAudioDelay, milliseconds > 0,
                   let total = self.transport.completedStreamingTailLength {
                    _ = tve_rust_note_cached_ts_tail(1, self.scopeHandle, total)
                }
                self.perform(try scope.advanceMedia(event: .wake, nowNs: clockNowNs()))
                if self.loaded { self.renderer.requestAudioPreview(host: self) }
                self.observe()
                self.pump()
                if let holdDeadline = self.inPlaceHoldDeadlineNs {
                    let nowNs = clockNowNs()
                    let minReady = self.inPlaceHoldMinUntilNs.map { nowNs >= $0 } ?? true
                    let leadReady = self.inPlaceHoldTargetLeadSeconds <= 0
                        || self.renderer.previewLeadSeconds() >= self.inPlaceHoldTargetLeadSeconds
                    let readyToRelease = self.inPlaceReleaseRequested && minReady && leadReady
                    if nowNs >= holdDeadline || readyToRelease {
                        self.inPlaceHoldDeadlineNs = nil
                        self.inPlaceHoldMinUntilNs = nil
                        self.inPlaceHoldTargetLeadSeconds = 0
                        self.inPlaceReleaseRequested = false
                        self.renderer.releaseInPlaceTranslationHold()
                    } else {
                        self.armWake(at: min(holdDeadline, nowNs + 100_000_000))
                    }
                }
            } catch {
                self.beginStop(error)
            }
        }
        scheduledWake = item
        scheduledWakeNs = deadline
        control.asyncAfter(deadline: DispatchTime(uptimeNanoseconds: sum.partialValue), execute: item)
    }

    private func observe() {
        guard loaded, !isCancelled, !observationPending else { return }
        observationPending = true
        renderer.observeRustMedia(expectedRustKey: key) { [self] result in
            self.control.async { [self] in
                self.observationPending = false
                guard !self.isCancelled else { self.finishIfReturned(); return }
                switch result {
                case .failure(let error):
                    self.observationInvalidState = self.startup != nil && (error as? CoreError) == .InvalidState
                    self.beginStop(error, stage: "renderer observation")
                case .success(let observation):
                    guard let fact = observation else { return }
                    do {
                        guard let scope = self.currentScope() else { throw CoreError.Revoked }
#if DEBUG && targetEnvironment(simulator)
                        let injection = Self.observationFaultInjection
                        let elapsed = clockNowNs() - self.openedAtNs
                        let firstFault = self.key.hostGeneration == 1 && elapsed >= 6_000_000_000
                        let repeatedFault = injection == "repeat" && self.key.hostGeneration == 2
                            && elapsed >= 14_000_000_000
                        if (injection == "1" || injection == "repeat"), (firstFault || repeatedFault),
                           self.startup != nil, fact.rateIsOne {
                            TVEFlightRecorder.shared.record("VERIFY", "inject platform observation InvalidState")
                            throw CoreError.InvalidState
                        }
#endif
                        self.perform(try scope.advanceMedia(event: .platform(fact: fact), nowNs: clockNowNs()))
                    } catch {
                        self.observationInvalidState = self.startup != nil && (error as? CoreError) == .InvalidState
                        let stage = "Rust platform advance seq=\(fact.sequence) rateOne=\(fact.rateIsOne) decodeInFlight=\(fact.decodeInFlight)"
                        self.beginStop(error, stage: stage)
                    }
                }
            }
        }
    }

    func wake() {
        control.async { [self] in
            if isCancelled { finishIfReturned() }
            else { pump(); observe() }
        }
    }

    private func pump() {
        pumpRequested = true
        guard loaded, !isCancelled, !pumpPending, let scope = currentScope() else { return }
        pumpRequested = false
        pumpPending = true
        renderer.withRustCapacity { [self] kinds in
            defer {
                control.async { [self] in
                    pumpPending = false
                    if isCancelled { finishIfReturned() }
                    else if pumpRequested { pump() }
                }
            }
            guard !isCancelled else { return }
            do {
                for kind in kinds {
                    let rustKind: TveRustMediaKind = kind == .video ? .video : .audio
                    let burst = kind == .video ? 4 : 1
                    for _ in 0..<burst {
                        guard let packet = try scope.reserveMediaPacket(kind: rustKind, nowNs: clockNowNs()) else {
                            break
                        }
                        do {
                            let timing = try scope.mediaRenderTiming(key: key, token: packet.token, nowNs: clockNowNs())
                            renderer.enqueueRust(packet: packet, timing: timing, kind: kind, host: self)
                        } catch {
                            reject(packet: packet)
                            throw error
                        }
                    }
                }
            } catch {
                fail(error)
            }
        }
    }

    func fail(_ error: Error, stage: String = #function, line: Int = #line) {
        control.async { [self] in beginStop(error, stage: stage, line: line) }
    }

    private func beginStop(_ error: Error?, stage: String = #function, line: Int = #line) {
        if let error, failure == nil, !isCancelled { failure = error }
        let first = lifeLock.withLock { () -> Bool in
            if cancelled { return false }
            cancelled = true
            return true
        }
        if first {
            if let scope = currentScope() {
                let sSnap = scope.snapshot()
                let rSnap = try? scope.mediaRecoverySnapshot()
                let mSnap = try? scope.mediaSnapshot()
                let now = clockNowNs()
                if retryRate == nil, lastVideoRecoveryRate > 0, let lastFetch,
                   now >= lastFetch.deadline, error.map(tveRustMediaCause) == .Expired || sSnap.firstError == .Expired {
                    retryRate = lastVideoRecoveryRate
                    TVEFlightRecorder.shared.record("ABR", "reopen after media deadline req=\(lastFetch.id) capBps=\(lastVideoRecoveryRate)")
                }
                let elapsedMS = (now - min(now, openedAtNs)) / 1_000_000
                let lastRequest = lastFetch.map {
                    " lastReq=\($0.id) kind=\($0.kind) reqExpired=\(now >= $0.deadline)"
                } ?? ""
                let detail = "gen=\(key.hostGeneration) elapsedMS=\(elapsedMS) clockStarted=\(startup != nil)\(lastRequest) err=\(error.map(tveDiagnosticError) ?? "nil") phase=\(rSnap.map { String(describing: $0.phase) } ?? "nil") rev=\(rSnap?.sourceRevision ?? 0) reject=\(rSnap?.firstReject.map { String(describing: $0) } ?? "nil") firstErr=\(sSnap.firstError.map { String(describing: $0) } ?? "nil") srcErr=\(rSnap?.lastSourceError.map { String(describing: $0) } ?? "nil") queuedB=\(mSnap?.queuedBytes ?? 0) stage=\(stage) line=\(line)"
                if error != nil || sSnap.firstError != nil {
                    TVEFlightRecorder.shared.triggerIncident("HOST_STOP", detail: detail)
                } else {
                    TVEFlightRecorder.shared.record("HOST", "stop \(detail)")
                }
            }
            scheduledWake?.cancel()
            scheduledWake = nil
            scheduledWakeNs = nil
            transport.markStopping()
            let cause: CoreError? = error.map(tveRustMediaCause)
            try? currentScope()?.stopMedia(error: cause)
            transport.cancel()
            renderer.stop { [self] result in
                control.async { [self] in
                    retirement = result
                    finishIfReturned()
                }
            }
        }
        finishIfReturned()
    }

    func requestStop() {
        control.async { [self] in beginStop(nil) }
    }

    func close() {
        requestStop()
        returned.wait()
    }

    func recordStartup(_ receipt: MediaStartupReceipt) {
        control.async { [self] in
            if startup == nil {
                let now = clockNowNs()
                TVEFlightRecorder.shared.record("PHASE", "gen=\(key.hostGeneration) clockAppliedMS=\((now - min(now, openedAtNs)) / 1_000_000)")
            }
            startup = receipt
        }
    }

    private func finishIfReturned() {
        guard isCancelled, ioJoined, unresolvedFetchBody == nil, transport.isJoined, let retirement,
              !configurationPending, !observationPending, effectPending == nil,
              lifeLock.withLock({ contexts == 0 }), !completed else { return }
        let physical = renderer.rustPhysicalFacts()
        guard physical.slots == 0, physical.codecIdle else { return }
        renderer.detachRustHost()
        do {
            let terminal = NativeMediaTerminal(
                key: key, ioTasks: 0, consumers: 0, configureTasks: 0,
                decodeInFlight: 0, outputLeases: 0, ingressSlots: 0,
                workJoined: true, hostDetached: true, retirementSucceeded: retirement == .succeeded
            )
            let result: Result
            if let scope = currentScope() {
                try scope.mediaNativeTerminal(terminal: terminal)
                let snapshot = scope.snapshot()
                let media = try? scope.mediaSnapshot()
                let translationBudgetFailed: Bool
                if case .translation = liveAudioDelay { translationBudgetFailed = snapshot.firstError == .Budget }
                else { translationBudgetFailed = false }
                let error = failure.map(tveDiagnosticError)
                    ?? (translationBudgetFailed ? "Budget" : nil)
                    ?? (snapshot.physicalReturned && media?.physicalReturned == true ? nil : "physical-return-incomplete")
                result = Result(error: error, scope: snapshot, media: media, startup: startup, retirement: retirement,
                                retryRate: retryRate, observationInvalidState: observationInvalidState)
            } else {
                try mediaOrphanTerminal(scopeHandle: scopeHandle, terminal: terminal)
                result = Result(error: failure.map(tveDiagnosticError), scope: nil, media: nil, startup: startup, retirement: retirement)
            }
            pendingRefresh = nil
            completed = true
            let completion = self.completion
            self.completion = nil
            lifeLock.withLock { self.scope = nil }
            control.async { [self] in
                completion?(result)
                returned.leave()
            }
        } catch {
            failure = failure ?? error
        }
    }

    func reject(packet: MediaPacket) {
        let returned = tve_rust_host_lease_return(1, packet.lease, 2)
        if returned != 0 { fail(TVERustMediaFailure.status(returned)); return }
        do { try currentScope()?.mediaPacketReturned(key: key, token: packet.token) }
        catch { fail(error) }
    }

    func makeSample(
        packet: MediaPacket,
        timing: MediaRenderTiming,
        kind: MediaKind,
        format: CMFormatDescription
    ) throws -> CMSampleBuffer {
        var key = TVERustScopeKey(
            source_hi: self.key.source.hi, source_lo: self.key.source.lo,
            source_generation: self.key.sourceGeneration,
            request_hi: self.key.request.hi, request_lo: self.key.request.lo,
            host_generation: self.key.hostGeneration,
            clock_domain_hi: self.key.clockDomain.hi, clock_domain_lo: self.key.clockDomain.lo
        )
        lifeLock.withLock { contexts += 1 }
        let retained = Unmanaged.passRetained(self).toOpaque()
        var rawBlock: Unmanaged<CMBlockBuffer>?
        var ownership: UInt32 = 0
        let status = TVERustMediaCreateBlock(
            1, scopeHandle, &key, 64, packet.token, packet.lease, clockNowNs(), nil,
            { raw, status in
                guard let raw else { return }
                let host = Unmanaged<TVERustMediaHost>.fromOpaque(raw).takeRetainedValue()
                host.lifeLock.withLock { host.contexts -= 1 }
                if status != 0 { host.fail(TVERustMediaFailure.status(status)) }
                else { host.wake() }
            },
            retained, &rawBlock, &ownership
        )
        let block = rawBlock?.takeRetainedValue()
        if ownership == 0 {
            Unmanaged<TVERustMediaHost>.fromOpaque(retained).release()
            lifeLock.withLock { contexts -= 1 }
            _ = tve_rust_host_lease_return(1, packet.lease, 2)
            try currentScope()?.mediaPacketReturned(key: self.key, token: packet.token)
        }
        guard status == 0, let block else { throw TVERustMediaFailure.status(status) }
        var sampleTiming = CMSampleTimingInfo(
            duration: try tveRustCMTime(timing.duration),
            presentationTimeStamp: try tveRustCMTime(timing.pts),
            decodeTimeStamp: try tveRustCMTime(timing.dts)
        )
        var size = CMBlockBufferGetDataLength(block)
        var sample: CMSampleBuffer?
        let created = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: block,
            formatDescription: format,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &sampleTiming,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &size,
            sampleBufferOut: &sample
        )
        guard created == 0, let sample else { throw TVERustMediaFailure.status(created) }
        return sample
    }
}

// The queue owns only an opaque scope handle and one bounded page per transaction.
enum TVEPlaybackHistory {
    // Synchronize policy only. Disk work stays on the serial history queue.
    private final class Policy: @unchecked Sendable {
        let lock = NSLock()
        var generation: UInt64 = 0
        var enabled = true
    }
    private static let policy = Policy()

    static func session() -> UInt64? {
        policy.lock.withLock { policy.enabled ? policy.generation : nil }
    }

    static func setEnabled(_ value: Bool) {
        policy.lock.withLock {
            guard policy.enabled != value else { return }
            policy.enabled = value
            policy.generation &+= 1
        }
    }

    private static let worker = DispatchQueue(label: "TVEngine.history", qos: .utility)
    private static let size = 4096
    private static var file: URL? {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first?
            .appendingPathComponent("tve-adaptation-v1.bin")
    }

    static func update(ticket: UInt64?, scope: UInt64, stableSeconds: UInt64) {
        guard let ticket, session() == ticket else { return }
        worker.async {
            guard session() == ticket, let url = file else { return }
            var page = Data(count: size)
            do {
                if FileManager.default.fileExists(atPath: url.path) {
                    let input = try FileHandle(forReadingFrom: url)
                    defer { try? input.close() }
                    if let data = try input.read(upToCount: size + 1), data.count == size {
                        page = data
                    }
                } else if stableSeconds == 0 { return }
                guard session() == ticket else { return }
                let original = stableSeconds == 0 ? page : nil
                let status = page.withUnsafeMutableBytes { bytes in
                    tve_rust_playback_history(1, scope, stableSeconds,
                        bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(bytes.count))
                }
                guard status == 0, session() == ticket, original != page else { return }
                try page.write(to: url, options: .atomic)
            } catch {
                // Cache availability never determines playback success.
            }
        }
    }

    static func clear() {
        policy.lock.withLock {
            policy.generation &+= 1
            worker.async {
                if let url = file { try? FileManager.default.removeItem(at: url) }
            }
        }
    }
}
