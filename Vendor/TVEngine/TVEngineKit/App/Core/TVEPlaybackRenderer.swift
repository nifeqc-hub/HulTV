import AVFoundation
import CoreMedia
import Foundation
import TVERustBuffer

/// Minimal, self-contained tvOS A/V renderer backed by AVSampleBufferDisplayLayer,
/// AVSampleBufferAudioRenderer, and AVSampleBufferRenderSynchronizer.
final class TVEPlaybackRenderer: @unchecked Sendable {
    static let videoQueueCapacity = 64
    static let audioQueueCapacity = 64

    let displayLayer = AVSampleBufferDisplayLayer()
    private let audioRenderer = AVSampleBufferAudioRenderer()
    private let synchronizer = AVSampleBufferRenderSynchronizer()
    private let queue = DispatchQueue(label: "TVEngine.playback.renderer", qos: .userInitiated)
    private let slots = TVEIngressSlotPool(videoCapacity: videoQueueCapacity, audioCapacity: audioQueueCapacity)

    private weak var activeHost: TVERustMediaHost?
    private var executor: TVERustRendererExecutor?
    private var audioChannelMode: Int = 0
    private var generation = 0
    private var factSequence: UInt64 = 0
    private var actuationSequence: UInt64 = 0
    private var installedSourceRevision: UInt64 = 0
    private var startupReceipt: MediaStartupReceipt?
    private var retirementStarted = false
    private var audioOnly = false
    private var videoFrames: UInt64 = 0
    private var displayedFrames: UInt64 = 0
    private var droppedFrames: UInt64 = 0
    private var minimumLeadMS: Int?
    private var lateEnqueues = 0
    private var lastVideoEndTime: CMTime = .invalid
    private var lastAudioEndTime: CMTime = .invalid
    private var pendingPtsGaps: [(from: CMTime, to: CMTime)] = []
    private var ptsGapObserver: Any?
    private var bufferedVideoEnd: CMTime?
    private var startupExpectsVideo: Bool?
    private var underrunStalled = false
    private var underrunStalledVideoFrames: UInt64 = 0
    private var underrunFirstVideoPTS: CMTime = .invalid
    private var translationHeld = false
    private var translationHoldTime: CMTime = .invalid
    private var previousMetrics: (total: Int, dropped: Int)?
    private var lastImage: CVPixelBuffer?
    private var sampling = false
    private var monitor: DispatchSourceTimer?
    private var audioSamples: UInt64 = 0
    private var lastStatsLogNs: UInt64 = 0
    private let clockMetaLock = NSLock()
    private var clockSessionID: UInt64 = 0
    private var clockSourceRevision: UInt64 = 0
    private var previewAudioHandler: (@Sendable (TVEAudioTapPacket) -> Void)?
    private var previewOrigin: CMTime?
    private var latestPreviewEndSeconds: Double = .nan
    private var previewCursor: UInt64 = 0
    private let previewQueue = DispatchQueue(label: "TVEngine.caption.audio", qos: .userInitiated)
    private var previewPending = false
    private var previewEpoch: UInt64 = 0
    private var previewBinding: MediaRendererBinding?
    private var previewFormats: [Data: CMFormatDescription] = [:]
    private var audioTapHandler: (@Sendable (TVEAudioTapPacket) -> Void)?
    private var captionTimingHandler: (@Sendable (TVECaptionTimingSample) -> Void)?
    private var lastVideoTimingNs: UInt64 = 0
    private var lastAudioTimingNs: UInt64 = 0

    func setCaptionTimingTap(_ handler: (@Sendable (TVECaptionTimingSample) -> Void)?) {
        clockMetaLock.withLock { captionTimingHandler = handler }
    }

    private func emitCaptionTiming(video: Bool, info: TVERustMediaSampleContext, pts: CMTime) {
        let (handler, session, revision) = clockMetaLock.withLock {
            (captionTimingHandler, clockSessionID, clockSourceRevision)
        }
        guard let handler else { return }
        let now = DispatchTime.now().uptimeNanoseconds
        if video {
            guard now - lastVideoTimingNs >= 500_000_000 else { return }
            lastVideoTimingNs = now
        } else {
            guard now - lastAudioTimingNs >= 500_000_000 else { return }
            lastAudioTimingNs = now
        }
        let raw = info.packet.binding.pts
        handler(TVECaptionTimingSample(video: video, sessionID: session, sourceRevision: revision,
                                      sourcePTS: raw.ticks, sourceScale: raw.scale, renderPTS: pts,
                                      clock: synchronizer.currentTime(), uptimeNs: now))
    }


    var onStatsUpdate: (@Sendable (ScopeKey, TVEPlaybackStats) -> Void)?

    func setAudioChannelMode(_ mode: Int) {
        let clamped = max(0, min(3, mode))
        queue.async { [weak self] in
            guard let self else { return }
            self.audioChannelMode = clamped
            self.executor?.audioChannelMode = clamped
        }
    }

    func setAudioTap(_ handler: (@Sendable (TVEAudioTapPacket) -> Void)?) {
        clockMetaLock.withLock { audioTapHandler = handler }
    }

    func setPreviewAudioTap(_ handler: (@Sendable (TVEAudioTapPacket) -> Void)?) {
        clockMetaLock.withLock {
            previewAudioHandler = handler
            resetPreviewLocked()
        }
        if handler != nil {
            queue.async { [weak self] in
                guard let self, let host = self.activeHost, !self.retirementStarted else { return }
                self.requestAudioPreview(host: host)
                host.wake()
            }
        }
    }

    private func resetPreviewLocked() {
        previewEpoch &+= 1
        previewCursor = 0
        previewOrigin = nil
        latestPreviewEndSeconds = .nan
    }

    var hasPreviewSubscriber: Bool {
        clockMetaLock.withLock { previewAudioHandler != nil }
    }

    /// Best-effort snapshot of the currently presented video frame for on-screen OCR.
    func copyDisplayedPixelBuffer() -> CVPixelBuffer? {
        guard synchronizer.rate > 0, displayLayer.isReadyForDisplay else { return nil }
        return displayLayer.sampleBufferRenderer.displayedPixelBuffer()
    }

    /// Synchronous, non-blocking render clock read safe for 60Hz subtitle synchronization.
    func currentRenderClock() -> TVERenderClockSnapshot {
        let time = synchronizer.currentTime()
        let rate = synchronizer.rate
        let secs = time.isNumeric ? CMTimeGetSeconds(time) : 0
        let (sid, rev, previewOrigin, videoEnd, expectsVideo) = clockMetaLock.withLock {
            (clockSessionID, clockSourceRevision, self.previewOrigin, bufferedVideoEnd, startupExpectsVideo)
        }
        return TVERenderClockSnapshot(
            sessionID: sid,
            sourceRevision: rev,
            renderTime: time,
            seconds: secs.isFinite ? secs : 0,
            rate: rate,
            isPlaying: rate > 0,
            hostUptimeNs: DispatchTime.now().uptimeNanoseconds,
            previewOrigin: previewOrigin,
            bufferedVideoEnd: videoEnd,
            expectsVideo: expectsVideo
        )
    }

    init(previousGeneration: Int = 0) {
        generation = previousGeneration
        displayLayer.videoGravity = .resizeAspect
        synchronizer.addRenderer(displayLayer.sampleBufferRenderer)
        synchronizer.addRenderer(audioRenderer)
        synchronizer.setRate(0.0, time: .zero)
    }

    deinit {
        if let observer = ptsGapObserver {
            synchronizer.removeTimeObserver(observer)
        }
    }

    func muteOutput() {
        queue.sync { audioRenderer.isMuted = true }
    }

    func prepareForNewSession(host: TVERustMediaHost) {
        queue.sync {
            activeHost = host
            executor = nil
            generation += 1
            factSequence = 0
            installedSourceRevision = 0
            clockMetaLock.withLock {
                clockSessionID = UInt64(generation)
                clockSourceRevision = 0
                bufferedVideoEnd = nil
                startupExpectsVideo = nil
                resetPreviewLocked()
                previewBinding = nil
                previewFormats = [:]
            }
            startupReceipt = nil
            retirementStarted = false
            stopMonitoring()
            minimumLeadMS = nil
            lateEnqueues = 0
            lastVideoEndTime = .invalid
            lastAudioEndTime = .invalid
            clearPendingPtsGaps()
            underrunStalled = false
            underrunStalledVideoFrames = 0
            underrunFirstVideoPTS = .invalid
            translationHeld = false
            translationHoldTime = .invalid
            displayedFrames = 0
            droppedFrames = 0
            audioOnly = false
            videoFrames = 0
            audioSamples = 0
            displayLayer.sampleBufferRenderer.flush(removingDisplayedImage: true)
            audioRenderer.flush()
            audioRenderer.isMuted = false
            synchronizer.setRate(0.0, time: .zero)
            emitStats(status: "loading", error: nil)
        }
    }

    func configureRust(
        host: TVERustMediaHost,
        initializations: [MediaInitialization],
        completion: @escaping @Sendable (Result<Void, Error>) -> Void
    ) {
        queue.async { [self] in
            do {
                guard activeHost === host, !retirementStarted, let scope = host.currentScope() else {
                    throw CoreError.Revoked
                }
                audioOnly = !initializations.contains { $0.kind == .video }
                clockMetaLock.withLock { startupExpectsVideo = !audioOnly }
                let formatDesc = initializations.map { initItem in
                    initItem.kind == .video
                        ? "V:\(initItem.codec) \(initItem.width)x\(initItem.height)"
                        : "A:\(initItem.codec) \(initItem.sampleRate)Hz \(initItem.channels)ch"
                }.joined(separator: " ")
                if let existing = executor {
                    if underrunStalled {
                        let nowTime = synchronizer.currentTime()
                        underrunStalled = false
                        underrunFirstVideoPTS = .invalid
                        synchronizer.setRate(1.0, time: nowTime)
                        TVEFlightRecorder.shared.record("STALL", "underrun-resume reason=format-switch clock=\(String(format: "%.2f", CMTimeGetSeconds(nowTime)))s")
                    }
                    TVEFlightRecorder.shared.triggerIncident("FORMAT_SWITCH", detail: formatDesc)
                    existing.transition(to: initializations, completion: completion)
                    clockMetaLock.withLock { previewFormats = existing.previewAudioFormats }
                    return
                }
                TVEFlightRecorder.shared.record("FORMAT", "initial \(formatDesc)")
                var step = "mediaRecoverySnapshot"
                var sourceRev: UInt64 = 0
                do {
                    let source = try scope.mediaRecoverySnapshot()
                    sourceRev = source.sourceRevision
                    guard source.key == host.key, source.sourceRevision > 0 else {
                        throw CoreError.InvalidIdentity
                    }
                    let binding = MediaRendererBinding(
                        key: host.key,
                        rendererGeneration: UInt64(generation),
                        programmeAxis: host.axis,
                        scheduleRevision: 1
                    )
                    step = "bindMediaRenderer"
                    _ = try scope.bindMediaRenderer(binding: binding, nowNs: clockNowNs())
                    step = "mediaIngressSupply"
                    try scope.mediaIngressSupply(
                        key: host.key,
                        revision: 1,
                        videoSlots: UInt32(Self.videoQueueCapacity),
                        audioSlots: UInt32(Self.audioQueueCapacity),
                        nowNs: clockNowNs()
                    )
                    step = "executor"
                    executor = try TVERustRendererExecutor(
                        binding: binding,
                        host: host,
                        queue: queue,
                        videoLayer: displayLayer,
                        audioRenderer: audioRenderer,
                        initializations: initializations
                    ) { [weak self] kind, info, sample in
                        self?.recordOutputOnQueue(kind: kind, info: info, sample: sample) ?? false
                    }
                    executor?.audioChannelMode = audioChannelMode
                    installedSourceRevision = source.sourceRevision
                    clockMetaLock.withLock {
                        clockSourceRevision = source.sourceRevision
                        previewBinding = binding
                        previewFormats = executor?.previewAudioFormats ?? [:]
                    }
                    slots.setAvailabilityCallback { [weak host] in host?.wake() }
                    startMediaDataRequestsOnQueue()
                    emitStats(status: "formats-ready", error: nil)
                    completion(.success(()))
                } catch {
                    TVEFlightRecorder.shared.record(
                        "FORMAT",
                        "configure-failed step=\(step) err=\(error) gen=\(generation) srcRev=\(sourceRev) initCount=\(initializations.count)"
                    )
                    throw error
                }
            } catch {
                completion(.failure(error))
            }
        }
    }

    func beginInPlaceTranslationHold() -> CMTime? {
        queue.sync {
            guard !retirementStarted, startupReceipt != nil, synchronizer.rate == 1 else { return nil }
            if translationHeld { return translationHoldTime }
            let nowTime = synchronizer.currentTime()
            guard nowTime.isNumeric else { return nil }
            underrunStalled = false
            underrunFirstVideoPTS = .invalid
            clearPendingPtsGaps()
            translationHeld = true
            translationHoldTime = nowTime
            synchronizer.setRate(0.0, time: nowTime)
            clockMetaLock.withLock {
                resetPreviewLocked()
                previewOrigin = nowTime
                latestPreviewEndSeconds = .nan
            }
            TVEFlightRecorder.shared.record("TRANSLATION", "in-place-hold clock=\(String(format: "%.2f", CMTimeGetSeconds(nowTime)))s")
            emitStats(status: "held", error: nil)
            return nowTime
        }
    }

    func previewLeadSeconds() -> Double {
        let end = clockMetaLock.withLock { latestPreviewEndSeconds }
        let now = CMTimeGetSeconds(synchronizer.currentTime())
        guard end.isFinite, now.isFinite else { return 0 }
        return max(0, end - now)
    }

    func releaseInPlaceTranslationHold() {
        queue.async { [self] in
            guard translationHeld, !retirementStarted else { return }
            let resumeTime = translationHoldTime.isValid ? translationHoldTime : synchronizer.currentTime()
            let lead = previewLeadSeconds()
            translationHeld = false
            translationHoldTime = .invalid
            synchronizer.setRate(1.0, time: resumeTime)
            TVEFlightRecorder.shared.record("TRANSLATION", "in-place-resume clock=\(String(format: "%.2f", CMTimeGetSeconds(resumeTime)))s lead=\(String(format: "%.1f", lead))s")
            emitStats(status: "playing", error: nil)
            activeHost?.wake()
        }
    }

    func withRustCapacity(_ completion: @escaping @Sendable ([MediaKind]) -> Void) {
        queue.async { [self] in
            completion(retirementStarted ? [] : (executor?.available ?? []))
        }
    }

    func enqueueRust(packet: MediaPacket, timing: MediaRenderTiming, kind: MediaKind, host: TVERustMediaHost) {
        queue.async { [self] in
            guard activeHost === host, !retirementStarted,
                  generation == Int(timing.binding.rendererGeneration),
                  packet.binding.unit.playlistRevision <= installedSourceRevision,
                  let executor,
                  let slot = slots.reserve(for: kind) else {
                host.reject(packet: packet)
                return
            }
            executor.enqueue(packet: packet, timing: timing, kind: kind, slot: slot)
        }
    }

    func observeRustMedia(
        expectedRustKey: ScopeKey,
        _ completion: @escaping @Sendable (Result<MediaPlatformFact?, Error>) -> Void
    ) {
        queue.async { [self] in
            do {
                guard activeHost?.key == expectedRustKey else {
                    completion(.success(nil))
                    return
                }
                try executor?.flushFinalVideoIfNeeded()
                if let host = activeHost, let executor, let scope = host.currentScope(), !retirementStarted {
                    requestAudioPreview(host: host)
                    if startupReceipt == nil {
                        try startIfReady(scope, binding: executor.binding, host: host)
                    }
                }
                let fact = try platformFactOnQueue()
                if fact != nil {
                    emitStats(status: synchronizer.rate > 0 ? "playing" : (underrunStalled ? "buffering" : "held"), error: nil)
                }
                completion(.success(fact))
            } catch {
                completion(.failure(error))
            }
        }
    }

    func executeRustMediaEffect(
        _ command: MediaEffectCommand,
        host: TVERustMediaHost,
        completion: @escaping @Sendable (Result<MediaEffectReceipt?, Error>) -> Void
    ) {
        queue.async { [self] in
            do {
                guard activeHost === host, !retirementStarted,
                      let scope = host.currentScope(),
                      let fact = try platformFactOnQueue() else {
                    throw CoreError.Revoked
                }
                let before = synchronizer.currentTime()
                let beforeValue = try tveRustRational(before)
                let target = try command.renderTarget.map(tveRustCMTime) ?? before
                let targetValue = try tveRustRational(target)

                let claimed = try scope.claimMediaEffect(command: command, fact: fact, nowNs: clockNowNs())
                guard claimed.effect != nil else {
                    completion(.success(nil))
                    return
                }

                let sequence: UInt64
                switch command.kind {
                case .hold:
                    underrunStalled = false
                    underrunFirstVideoPTS = .invalid
                    translationHeld = false
                    translationHoldTime = .invalid
                    clearPendingPtsGaps()
                    actuationSequence += 1
                    synchronizer.setRate(0.0, time: before)
                    sequence = actuationSequence
                    TVEFlightRecorder.shared.triggerIncident("TVE_HOLD", detail: "rev=\(command.sourceRevision) clock=\(String(format: "%.2f", CMTimeGetSeconds(before)))s")
                    emitStats(status: "buffering", error: nil)
                case .installContinuation:
                    underrunStalled = false
                    underrunFirstVideoPTS = .invalid
                    translationHeld = false
                    translationHoldTime = .invalid
                    lastVideoEndTime = .invalid
                    lastAudioEndTime = .invalid
                    clearPendingPtsGaps()
                    installedSourceRevision = command.sourceRevision
                    clockMetaLock.withLock {
                        clockSourceRevision = command.sourceRevision
                        bufferedVideoEnd = nil
                        resetPreviewLocked()
                    }
                    sequence = 0
                    // Flush stale pre-hold queues while preserving the frozen frame so
                    // isReadyForMoreMediaData unblocks immediately for continuation frames.
                    displayLayer.sampleBufferRenderer.flush(removingDisplayedImage: false)
                    audioRenderer.flush()
                    executor?.drainVideo()
                    executor?.drainAudio()
                    TVEFlightRecorder.shared.record("EFFECT", "installContinuation rev=\(command.sourceRevision)")
                case .resume:
                    underrunStalled = false
                    underrunFirstVideoPTS = .invalid
                    clearPendingPtsGaps()
                    actuationSequence += 1
                    synchronizer.setRate(1.0, time: target)
                    sequence = actuationSequence
                    TVEFlightRecorder.shared.record("EFFECT", "resume rev=\(command.sourceRevision) target=\(String(format: "%.2f", CMTimeGetSeconds(target)))s")
                    emitStats(status: "playing", error: nil)
                }

                let after = synchronizer.currentTime()
                let afterValue = RationalTime(
                    ticks: after.value,
                    scale: UInt32(max(1, after.timescale)),
                    epoch: after.epoch
                )
                let validReturn = after.isNumeric && !after.flags.contains(.hasBeenRounded) && after.epoch == 0
                    && (command.kind == .installContinuation || sequence > 0)
                let actualTarget = command.kind == .hold ? beforeValue : targetValue
                let receipt = MediaEffectReceipt(
                    command: command,
                    succeeded: validReturn,
                    actuationSequence: sequence,
                    actualClock: afterValue,
                    actualTarget: actualTarget,
                    rateIsZero: synchronizer.rate == 0,
                    rateIsOne: synchronizer.rate == 1,
                    nativeMonotonicNs: DispatchTime.now().uptimeNanoseconds
                )
                completion(.success(receipt))
            } catch {
                completion(.failure(error))
            }
        }
    }

    func stop(_ completion: @escaping @Sendable (TVERendererBackendCloseResult) -> Void) {
        queue.async { [self] in
            retirementStarted = true
            clockMetaLock.withLock {
                resetPreviewLocked()
                previewBinding = nil
                previewFormats = [:]
            }
            underrunStalled = false
            underrunFirstVideoPTS = .invalid
            lastVideoEndTime = .invalid
            lastAudioEndTime = .invalid
            clearPendingPtsGaps()
            stopMonitoring()
            slots.setAvailabilityCallback(nil)
            displayLayer.sampleBufferRenderer.stopRequestingMediaData()
            audioRenderer.stopRequestingMediaData()
            synchronizer.setRate(0.0, time: synchronizer.currentTime())
            displayLayer.sampleBufferRenderer.flush(removingDisplayedImage: true)
            audioRenderer.flush()
            emitStats(status: "stopped", error: nil)

            guard let executor else {
                completion(.succeeded)
                return
            }
            executor.close { [weak self] receipt in
                self?.executor = nil
                completion(receipt.result)
            }
        }
    }

    func rustPhysicalFacts() -> (slots: Int, codecIdle: Bool) {
        queue.sync {
            (slots.counts.total, executor?.physicallyIdle ?? true)
        }
    }

    func detachRustHost() {
        queue.sync {
            activeHost = nil
        }
    }

    // MARK: - Private

    private func startMediaDataRequestsOnQueue() {
        displayLayer.sampleBufferRenderer.requestMediaDataWhenReady(on: queue) { [weak self] in
            guard let self, !self.retirementStarted else { return }
            self.executor?.drainVideo()
            self.activeHost?.wake()
        }
        audioRenderer.requestMediaDataWhenReady(on: queue) { [weak self] in
            guard let self, !self.retirementStarted else { return }
            self.executor?.drainAudio()
            self.activeHost?.wake()
        }
    }

    // A finite tail must advance past both output ends, even without another video frame.
    private func finalInputDrained() -> Bool {
        guard let host = activeHost, !host.isCancelled else { return false }
        var mask: UInt64 = 0
        return tve_rust_final_drain(1, host.scopeHandle, &mask) == 0 && (mask & 3) == 3
    }

    private func platformFactOnQueue() throws -> MediaPlatformFact? {
        dispatchPrecondition(condition: .onQueue(queue))
        guard !retirementStarted, startupReceipt != nil, let executor else { return nil }
        guard factSequence < UInt64.max else { throw CoreError.Overflow }
        factSequence += 1
        let (videoPending, audioPending, decodeInFlight) = try executor.pendingMediaFacts()
        let counts = slots.counts
        let videoFree = UInt32(max(0, Self.videoQueueCapacity - counts.video))
        let audioFree = UInt32(max(0, Self.audioQueueCapacity - counts.audio))
        let videoRenderer = displayLayer.sampleBufferRenderer
        if translationHeld {
            // Keep Rust core feeding and demuxing ahead while render clock is held for translation.
        } else if underrunStalled {
            resumeFromUnderrunIfReady(
                videoReady: videoRenderer.isReadyForMoreMediaData,
                hasPendingVideo: videoPending != nil
            )
        } else if synchronizer.rate == 1, lastVideoEndTime.isValid,
           videoPending == nil, decodeInFlight == 0, videoRenderer.isReadyForMoreMediaData {
            let nowTime = synchronizer.currentTime()
            let lead = CMTimeGetSeconds(lastVideoEndTime) - CMTimeGetSeconds(nowTime)
            if lead.isFinite, lead <= 0.02, lead > -30, !finalInputDrained() {
                clearPendingPtsGaps()
                synchronizer.setRate(0.0, time: nowTime)
                underrunStalled = true
                underrunStalledVideoFrames = videoFrames
                underrunFirstVideoPTS = .invalid
                TVEFlightRecorder.shared.record("STALL", "underrun-pause clock=\(String(format: "%.2f", CMTimeGetSeconds(nowTime)))s lastEnd=\(String(format: "%.2f", CMTimeGetSeconds(lastVideoEndTime)))s")
            }
        }
        return MediaPlatformFact(
            binding: executor.binding,
            sequence: factSequence,
            clock: try tveRustRational(synchronizer.currentTime()),
            rateIsZero: synchronizer.rate == 0 && !underrunStalled && !translationHeld,
            rateIsOne: synchronizer.rate == 1 || underrunStalled || translationHeld,
            videoPending: videoPending,
            audioPending: audioPending,
            decodeInFlight: decodeInFlight,
            videoReady: videoRenderer.isReadyForMoreMediaData,
            audioReady: audioRenderer.isReadyForMoreMediaData,
            videoFailed: videoRenderer.status == .failed,
            audioFailed: audioRenderer.status == .failed,
            configuring: false,
            freeVideoSlots: videoFree,
            freeAudioSlots: audioFree,
            nativeMonotonicNs: DispatchTime.now().uptimeNanoseconds
        )
    }

    private func recordOutputOnQueue(kind: MediaOutputFactKind, info: TVERustMediaSampleContext, sample: CMSampleBuffer) -> Bool {
        guard !retirementStarted, let host = activeHost, !host.isCancelled, let scope = host.currentScope() else {
            return false
        }
        do {
            guard factSequence < UInt64.max else { throw CoreError.Overflow }
            factSequence += 1
            let outputPTS = kind == .audioBackendAccepted
                ? CMSampleBufferGetOutputPresentationTimeStamp(sample)
                : sample.presentationTimeStamp
            let outputDuration = kind == .audioBackendAccepted
                ? CMSampleBufferGetOutputDuration(sample)
                : sample.duration
            try scope.recordMediaOutput(
                fact: MediaOutputFact(
                    binding: info.timing.binding,
                    sequence: factSequence,
                    token: info.packet.token,
                    kind: kind,
                    actualPts: try tveRustRational(outputPTS),
                    actualDuration: try tveRustRational(outputDuration)
                ),
                nowNs: clockNowNs()
            )
            if kind == .videoBackendAccepted {
                emitCaptionTiming(video: true, info: info, pts: outputPTS)
                videoFrames += 1
                let frameDur = (outputDuration.isValid && CMTimeGetSeconds(outputDuration) > 0)
                    ? outputDuration : CMTime(value: 1, timescale: 30)
                if !audioOnly, lastVideoEndTime.isValid, outputPTS.isValid {
                    schedulePtsGapIfNeeded(from: lastVideoEndTime, to: outputPTS)
                }
                let frameEnd = CMTimeAdd(outputPTS, frameDur)
                if !lastVideoEndTime.isValid || CMTimeCompare(frameEnd, lastVideoEndTime) > 0 {
                    lastVideoEndTime = frameEnd
                    if synchronizer.rate == 0 {
                        clockMetaLock.withLock { bufferedVideoEnd = frameEnd }
                    }
                }
                if underrunStalled {
                    if !underrunFirstVideoPTS.isValid, outputPTS.isValid {
                        underrunFirstVideoPTS = outputPTS
                    }
                    resumeFromUnderrunIfReady(
                        videoReady: displayLayer.sampleBufferRenderer.isReadyForMoreMediaData,
                        hasPendingVideo: false
                    )
                }
                if synchronizer.rate == 1 {
                    let lead = CMTimeGetSeconds(outputPTS) - CMTimeGetSeconds(synchronizer.currentTime())
                    if lead.isFinite, abs(lead) < 3600 {
                        let ms = Int((lead * 1000).rounded())
                        minimumLeadMS = min(minimumLeadMS ?? ms, ms)
                        if lead < 0 { lateEnqueues += 1 }
                    }
                }
            }
            if kind == .audioBackendAccepted {
                emitCaptionTiming(video: false, info: info, pts: outputPTS)
                audioSamples += 1
                if audioOnly, lastAudioEndTime.isValid, outputPTS.isValid {
                    schedulePtsGapIfNeeded(from: lastAudioEndTime, to: outputPTS)
                }
                if outputPTS.isValid {
                    let dur = (outputDuration.isValid && CMTimeGetSeconds(outputDuration) > 0)
                        ? outputDuration : CMTime(value: 1024, timescale: 48_000)
                    let audioEnd = CMTimeAdd(outputPTS, dur)
                    if !lastAudioEndTime.isValid || CMTimeCompare(audioEnd, lastAudioEndTime) > 0 {
                        lastAudioEndTime = audioEnd
                    }
                }
                emitAudioTapIfNeeded(sample: sample, pts: outputPTS, duration: outputDuration)
            }

            try startIfReady(scope, binding: info.timing.binding, host: host)
            return true
        } catch {
            if case CoreError.StaleAck = error {
                TVEFlightRecorder.shared.record("OUTPUT", "stale-ack ignored kind=\(kind) token=\(info.packet.token)")
                return false
            }
            if case CoreError.InvalidTime = error {
                let pts = sample.presentationTimeStamp
                let duration = sample.duration
                let unit = info.packet.binding.unit
                TVEFlightRecorder.shared.record("TIMING", "kind=\(kind) rev=\(unit.playlistRevision) msn=\(unit.msn) dsn=\(unit.dsn) pts=\(pts.value)x\(pts.timescale) dur=\(duration.value)x\(duration.timescale) expectedPts=\(info.timing.pts.ticks)x\(info.timing.pts.scale) expectedDur=\(info.timing.duration.ticks)x\(info.timing.duration.scale)")
            }
            host.fail(error)
            return false
        }
    }

    private func startIfReady(_ scope: ContractScope, binding: MediaRendererBinding,
                              host: TVERustMediaHost) throws {
        if let command = try scope.prepareMediaStartup(binding: binding, nowNs: clockNowNs()),
           host.canStartPlayback {
            let target = try tveRustCMTime(command.renderTarget)
            let targetValue = try tveRustRational(target)
            guard generation == Int(command.binding.rendererGeneration), !retirementStarted else {
                throw CoreError.StaleAck
            }
            _ = try scope.claimMediaStartup(command: command, nowNs: clockNowNs())
            actuationSequence += 1
            synchronizer.setRate(1.0, time: target)
            let nowUs = DispatchTime.now().uptimeNanoseconds / 1_000
            let receipt = MediaStartupReceipt(
                binding: command.binding,
                commandId: command.commandId,
                actuationSequence: actuationSequence,
                requestedRateIsOne: true,
                returnedRateIsOne: synchronizer.rate == 1.0,
                actualTarget: targetValue,
                nativeMonotonicMicroseconds: nowUs
            )
            startupReceipt = receipt
            host.recordStartup(receipt)
            let disposition = try scope.ackMediaStartup(receipt: receipt)
            if disposition == .applied {
                TVEFlightRecorder.shared.record("STARTUP", "applied target=\(String(format: "%.2f", CMTimeGetSeconds(target)))s v=\(videoFrames) a=\(audioSamples)")
                startMonitoring()
            }
        }
    }

    // Triggered from the control timer even when a video observation is
    // outstanding. The snapshot never touches mutable decoder state.
    func requestAudioPreview(host: TVERustMediaHost) {
        let accepted = clockMetaLock.withLock { () -> UInt64? in
            guard !previewPending, previewAudioHandler != nil,
                  previewBinding?.key == host.key else { return nil }
            previewPending = true
            return previewEpoch
        }
        guard let accepted else { return }
        previewQueue.async { [weak self, weak host] in
            guard let self else { return }
            defer { self.clockMetaLock.withLock { self.previewPending = false } }
            // Drain available batches on the tap queue, then yield to the
            // normal host wake. Never spin on an empty read or a stale epoch.
            guard let host else { return }
            for _ in 0..<12 {
                guard !host.isCancelled, let scope = host.currentScope(),
                      self.offerPreviewAudio(scope, host: host, expectedEpoch: accepted) else { return }
            }
        }
    }

    private func offerPreviewAudio(_ scope: ContractScope, host: TVERustMediaHost, expectedEpoch: UInt64) -> Bool {
        let (binding, formats, handler, sid, revision, epoch, cursor) = clockMetaLock.withLock {
            (previewBinding, previewFormats, previewAudioHandler, clockSessionID,
             clockSourceRevision, previewEpoch, previewCursor)
        }
        guard epoch == expectedEpoch, let handler, let binding, binding.key == host.key, revision != 0,
              let clock = try? tveRustRational(synchronizer.currentTime()),
              let packets = try? scope.previewMediaAudio(binding: binding, revision: revision,
                                                         after: cursor, clock: clock, nowNs: clockNowNs()),
              !packets.isEmpty else { return false }
        for packet in packets {
            guard !host.isCancelled, let format = formats[packet.configurationDigest],
                  let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee,
                  (8000...192000).contains(asbd.mSampleRate),
                  let pts = try? tveRustCMTime(packet.pts), let duration = try? tveRustCMTime(packet.duration)
            else { return false }
            let end = pts.seconds + duration.seconds
            guard clockMetaLock.withLock({
                guard epoch == previewEpoch, sid == clockSessionID, revision == clockSourceRevision,
                      packet.token > previewCursor else { return false }
                if previewCursor == 0 { previewOrigin = pts }
                if end.isFinite && (!latestPreviewEndSeconds.isFinite || end > latestPreviewEndSeconds) {
                    latestPreviewEndSeconds = end
                }
                previewCursor = packet.token
                return true
            }) else { return false }
            handler(TVEAudioTapPacket(
                sessionID: sid, sourceRevision: revision, renderPTS: pts, duration: duration,
                ptsSeconds: pts.seconds, durationSeconds: duration.seconds,
                sampleRate: UInt32(asbd.mSampleRate), channels: asbd.mChannelsPerFrame,
                codecFourCC: asbd.mFormatID, formatDescription: format, data: packet.payload
            ))
        }
        return true
    }

    // Enqueue receipts feed Rust startup. Playback liveness needs a separate
    // presentation signal: the synchronizer can advance over a frozen image.
    private func startMonitoring() {
        guard monitor == nil else { return }
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now(), repeating: .milliseconds(200), leeway: .milliseconds(20))
        timer.setEventHandler { [weak self] in self?.samplePresentation() }
        monitor = timer
        timer.resume()
    }

    private func stopMonitoring() {
        monitor?.cancel()
        monitor = nil
        sampling = false
        previousMetrics = nil
        lastImage = nil
    }

    private func recordPresentedSample() {
        guard let executor, executor.observedRevision != installedSourceRevision,
              let host = activeHost, !host.isCancelled,
              let image = displayLayer.sampleBufferRenderer.displayedPixelBuffer(),
              let marker = CVBufferCopyAttachment(image, TVERustRendererExecutor.presentationTag, nil) as? [NSNumber],
              marker.count == 5, marker[0].uint64Value == UInt64(generation),
              marker[1].uint64Value == installedSourceRevision else { return }
        executor.observedRevision = installedSourceRevision
        var source = [Int64](repeating: 0, count: 9)
        let status = source.withUnsafeMutableBufferPointer {
            tve_rust_optional_frame_source(1, host.scopeHandle, marker[2].uint64Value, $0.baseAddress, 9)
        }
        let details = status == 0 ? source.map { String($0) }.joined(separator: ",") : "unavailable"
        TVEFlightRecorder.shared.record("PRESENT", "session=\(generation) revision=\(installedSourceRevision) token=\(marker[2]) pts=\(marker[3])/\(marker[4]) observedUptimeNs=\(DispatchTime.now().uptimeNanoseconds) source=\(details)")
    }

    private func clearPendingPtsGaps() {
        pendingPtsGaps.removeAll()
        if let observer = ptsGapObserver {
            synchronizer.removeTimeObserver(observer)
            ptsGapObserver = nil
        }
    }

    private func schedulePtsGapIfNeeded(from: CMTime, to: CMTime) {
        guard startupReceipt != nil, !retirementStarted, !underrunStalled, !translationHeld else { return }
        let gap = CMTimeGetSeconds(to) - CMTimeGetSeconds(from)
        guard gap.isFinite, gap > 0.35, gap < 30.0 else { return }
        if pendingPtsGaps.count >= 16 { pendingPtsGaps.removeFirst() }
        pendingPtsGaps.append((from: from, to: to))
        applyOrArmNextPtsGap()
    }

    private func applyOrArmNextPtsGap() {
        guard !retirementStarted, !underrunStalled, !translationHeld, synchronizer.rate == 1 else { return }
        while let next = pendingPtsGaps.first {
            let now = synchronizer.currentTime()
            guard now.isNumeric else { return }
            if CMTimeCompare(now, next.from) >= 0 {
                pendingPtsGaps.removeFirst()
                if let observer = ptsGapObserver {
                    synchronizer.removeTimeObserver(observer)
                    ptsGapObserver = nil
                }
                if CMTimeCompare(now, next.to) < 0 {
                    let gapMS = Int(((CMTimeGetSeconds(next.to) - CMTimeGetSeconds(now)) * 1000).rounded())
                    synchronizer.setRate(1.0, time: next.to)
                    TVEFlightRecorder.shared.record(
                        "SYNC",
                        "pts-gap-skip from=\(String(format: "%.2f", CMTimeGetSeconds(next.from)))s to=\(String(format: "%.2f", CMTimeGetSeconds(next.to)))s gapMS=\(gapMS)"
                    )
                }
            } else {
                if ptsGapObserver == nil {
                    let target = NSValue(time: next.from)
                    ptsGapObserver = synchronizer.addBoundaryTimeObserver(forTimes: [target], queue: queue) { [weak self] in
                        self?.applyOrArmNextPtsGap()
                    }
                }
                return
            }
        }
    }

    private func samplePresentation() {
        applyOrArmNextPtsGap()
        guard !sampling, !retirementStarted, monitor != nil, synchronizer.rate == 1 else { return }
        let session = generation
        sampling = true
        displayLayer.sampleBufferRenderer.loadVideoPerformanceMetrics { [weak self] metrics in
            let snapshot = metrics.map { (total: $0.totalNumberOfFrames, dropped: $0.numberOfDroppedFrames) }
            self?.queue.async { [weak self] in
                guard let self, self.generation == session, !self.retirementStarted else { return }
                self.sampling = false
                guard self.synchronizer.rate == 1, self.displayLayer.isReadyForDisplay else { return }
                var presented = 0
                if let snapshot, let prior = self.previousMetrics, snapshot.total >= prior.total,
                   snapshot.dropped >= prior.dropped {
                    let drops = snapshot.dropped - prior.dropped
                    self.droppedFrames += UInt64(drops)
                    presented = max(0, snapshot.total - prior.total - drops)
                    self.lastImage = nil
                } else if let image = self.displayLayer.sampleBufferRenderer.displayedPixelBuffer() {
                    // Some systems return no metrics. Count only changes of displayed buffer.
                    if self.lastImage !== image { presented = 1 }
                    self.lastImage = image
                }
                self.previousMetrics = snapshot
                self.recordPresentedSample()
                guard presented > 0 else { return }
                self.displayedFrames += UInt64(presented)
                self.emitStats(status: "playing", error: nil)
            }
        }
    }

    private func emitAudioTapIfNeeded(sample: CMSampleBuffer, pts: CMTime, duration: CMTime) {
        let (handler, sid, rev) = clockMetaLock.withLock { (audioTapHandler, clockSessionID, clockSourceRevision) }
        guard let handler, pts.isNumeric, duration.isNumeric, duration.seconds > 0,
              CMSampleBufferGetNumSamples(sample) == 1,
              let format = CMSampleBufferGetFormatDescription(sample),
              let block = CMSampleBufferGetDataBuffer(sample) else { return }
        // Keep the normal tap alive even during preroll. SpeechPipe merges
        // both taps by PTS, including when no preview packet is available.
        let length = CMBlockBufferGetDataLength(block)
        guard length > 0, length <= 256 * 1024 else { return }
        var payload = Data(count: length)
        let copied = payload.withUnsafeMutableBytes { dst -> OSStatus in
            guard let base = dst.baseAddress else { return -1 }
            return CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: base)
        }
        guard copied == kCMBlockBufferNoErr else { return }
        let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee
        guard let hz = asbd?.mSampleRate, (8000...192000).contains(hz) else { return }
        let sampleRate = UInt32(hz)
        let channels = UInt32(asbd?.mChannelsPerFrame ?? 0)
        let codecFourCC = asbd?.mFormatID ?? CMFormatDescriptionGetMediaSubType(format)
        let ptsSec = pts.isNumeric ? CMTimeGetSeconds(pts) : 0
        let durSec = duration.isNumeric ? CMTimeGetSeconds(duration) : 0
        handler(TVEAudioTapPacket(
            sessionID: sid,
            sourceRevision: rev,
            renderPTS: pts,
            duration: duration,
            ptsSeconds: ptsSec.isFinite ? ptsSec : 0,
            durationSeconds: durSec.isFinite ? durSec : 0,
            sampleRate: sampleRate,
            channels: channels,
            codecFourCC: codecFourCC,
            formatDescription: format,
            data: payload
        ))
    }

    private func resumeFromUnderrunIfReady(videoReady: Bool, hasPendingVideo: Bool) {
        guard underrunStalled else { return }
        let clockNow = synchronizer.currentTime()
        let lead = lastVideoEndTime.isValid
            ? CMTimeGetSeconds(lastVideoEndTime) - CMTimeGetSeconds(clockNow)
            : .nan
        let reason: String?
        if finalInputDrained() {
            reason = "final-drain"
        } else if lead.isFinite, lead >= 0.60 {
            reason = "lead"
        } else if !videoReady {
            // Display layer queue is full while rate == 0; resume immediately to break deadlock.
            reason = "renderer-full"
        } else {
            reason = nil
        }
        guard let reason else { return }
        var resumeTime = clockNow
        if underrunFirstVideoPTS.isValid {
            let gap = CMTimeGetSeconds(underrunFirstVideoPTS) - CMTimeGetSeconds(clockNow)
            if gap.isFinite, gap > 0.35, gap < 30 {
                resumeTime = underrunFirstVideoPTS
            }
        }
        underrunStalled = false
        underrunFirstVideoPTS = .invalid
        synchronizer.setRate(1.0, time: resumeTime)
        let leadMS = lead.isFinite ? Int((lead * 1000).rounded()) : -1
        TVEFlightRecorder.shared.record("STALL", "underrun-resume reason=\(reason) clock=\(String(format: "%.2f", CMTimeGetSeconds(resumeTime)))s leadMS=\(leadMS) vReady=\(videoReady)")
        executor?.drainVideo()
        executor?.drainAudio()
        activeHost?.wake()
    }

    private func emitStats(status: String, error: String?) {
        guard let onStatsUpdate, let key = activeHost?.key else { return }
        let time = synchronizer.currentTime()
        let seconds = time.isNumeric ? CMTimeGetSeconds(time) : 0
        let nowNs = DispatchTime.now().uptimeNanoseconds
        if nowNs &- lastStatsLogNs >= 2_000_000_000 {
            lastStatsLogNs = nowNs
            let memMB = TVEFlightRecorder.currentMemoryMB()
            let lead = minimumLeadMS.map(String.init) ?? "na"
            let extra = (status == "held" || status == "buffering")
                ? " vReady=\(displayLayer.sampleBufferRenderer.isReadyForMoreMediaData) aReady=\(audioRenderer.isReadyForMoreMediaData) lastEnd=\(lastVideoEndTime.isValid ? String(format: "%.2f", CMTimeGetSeconds(lastVideoEndTime)) : "na")s"
                : ""
            TVEFlightRecorder.shared.record("STATS", "status=\(status) t=\(String(format: "%.2f", seconds.isFinite ? seconds : 0))s rate=\(synchronizer.rate) displayed=\(displayedFrames) submitted=\(videoFrames) dropped=\(droppedFrames) a=\(audioSamples) mem=\(memMB)MB\(extra) minLeadMS=\(lead) late=\(lateEnqueues)")
            minimumLeadMS = nil
            lateEnqueues = 0
        }
        let stats = TVEPlaybackStats(
            status: status,
            currentTimeSeconds: seconds.isFinite ? seconds : 0,
            rate: synchronizer.rate,
            videoFrames: displayedFrames,
            submittedVideoFrames: videoFrames,
            droppedVideoFrames: droppedFrames,
            audioSamples: audioSamples,
            audioOnly: audioOnly,
            isReadyForDisplay: displayLayer.isReadyForDisplay,
            errorMessage: error
        )
        onStatsUpdate(key, stats)
    }
}
