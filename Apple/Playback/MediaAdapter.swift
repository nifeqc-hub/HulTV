import AVFoundation
import Combine
import CoreImage
import Foundation
import TVEngineKit

@MainActor
final class MediaAdapter {
    enum Event: String { case preview, output, recovering, preparingSpeechModel, delayedStartup, captionStartup, sourceStarted, captionCacheLimit, failure, released, tick }
    var onPresentation: ((UInt64, PlaybackSession.Activity) -> Void)?
    var onSpeechModelNotice: ((String) -> Void)?

    let player = AVPlayer()
    let captions = SourceCaptions()
    private var sceneActive = false
    private var systemPresentedOutput = false
    private var pendingFailure: (id: UInt64, event: Event, code: String?)?

    private var interruptionObserver: Any?

    init() {
        player.appliesMediaSelectionCriteriaAutomatically = false
        TVEFlightRecorder.shared.record("APP", "launch pid=\(ProcessInfo.processInfo.processIdentifier)")
        captions.onRuntimeNotice = { [weak self] key in
            self?.onSpeechModelNotice?(key)
        }
        interruptionObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            guard let raw = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
                  let type = AVAudioSession.InterruptionType(rawValue: raw) else { return }
            let optionsRaw = notification.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
            let shouldResume = AVAudioSession.InterruptionOptions(rawValue: optionsRaw).contains(.shouldResume)
            Task { @MainActor [weak self] in
                guard let self, self.sceneActive, !self.engineActive, self.activeID != nil else { return }
                if type == .ended && (shouldResume || self.player.timeControlStatus == .paused) {
                    TVEFlightRecorder.shared.record("SYSTEM", "audio interruption ended; resuming AVPlayer")
                    self.player.play()
                }
            }
        }
    }

    func setSceneActive(_ active: Bool) {
        if sceneActive != active {
            TVEFlightRecorder.shared.record("APP", "sceneActive=\(active)")
        }
        sceneActive = active
        if !active { captions.suspend() }
        else if captions.enabled && (engineActive ? enginePlayer.state == .playing : player.currentItem?.status == .readyToPlay) {
            captions.restoreSelection()
        }
        if active, let pending = pendingFailure, pending.id == activeID {
            pendingFailure = nil
            onEvent?(pending.id, pending.event, pending.code)
        }
        player.isMuted = !active
    }

    private func report(_ id: UInt64, _ event: Event, code: String? = nil) {
        guard id == activeID else { return }
        if event == .failure || event == .captionCacheLimit {
            if code == "stream-complete" {
                TVEFlightRecorder.shared.record("SYSTEM", "id=\(id) completed")
            } else {
                TVEFlightRecorder.shared.triggerIncident("ENGINE_FAILURE", detail: "id=\(id) kind=\(event.rawValue) code=\(code ?? "unknown") engine=\(engineActive ? "tvEngine" : "system") sceneActive=\(sceneActive)")
            }
            if !sceneActive {
                pendingFailure = (id, event, code)
                return
            }
        }
        if event == .output && (!sceneActive || (!engineActive && player.timeControlStatus != .playing)) {
            onEvent?(id, .preview, nil)
        } else {
            onEvent?(id, event, code)
        }
    }

    var onEvent: ((UInt64, Event, String?) -> Void)?
    func programmeReference(playing: Bool) -> Date {
        guard playing else { return .now }
        if !engineActive, let date = player.currentItem?.currentDate() { return date }
        if engineActive, case .fixed(let milliseconds) = enginePlayer.liveAudioDelay {
            return .now.addingTimeInterval(-Double(milliseconds) / 1_000)
        }
        return .now
    }
    private var task: Task<Void, Never>?
    private var endTask: Task<Void, Never>?
    private var errorTask: Task<Void, Never>?
    private var activeID: UInt64?
    private(set) var picture: CIImage?
    var needsPicture = false
    private var videoOutput: AVPlayerItemVideoOutput?

    // Read the presented video only, without controls, subtitles or a second decoder.
    func programmeFrame(for attempt: UInt64) -> CIImage? {
        guard sceneActive, activeID == attempt else { return nil }
        guard engineActive else { return picture }
        guard enginePlayer.state == .playing, enginePlayer.displayedVideoFrames > 0,
              let layer = enginePlayer.renderingView.layer.sublayers?.first(where: {
                  $0 is AVSampleBufferDisplayLayer
              }) as? AVSampleBufferDisplayLayer,
              let buffer = layer.sampleBufferRenderer.displayedPixelBuffer() else { return nil }
        return CIImage(cvPixelBuffer: buffer)
    }

    // Keep the controller across attempts so the SDK's retirement protections survive.
    lazy var enginePlayer = TVEnginePlayer()
    /// UI mode: 0 = auto, 1 = stereo, 2 = left channel, 3 = right channel.
    @Published private(set) var audioChannelMode: Int = 0

    func setAudioChannelMode(_ mode: Int) {
        let clamped = max(0, min(3, mode))
        audioChannelMode = clamped
        enginePlayer.audioChannelMode = clamped
    }

    func resetAudioChannelMode() {
        guard audioChannelMode != 0 else { return }
        audioChannelMode = 0
        enginePlayer.audioChannelMode = 0
    }
    private static let speechModelGateTimeoutSeconds: UInt64 = 120
    private var engineActive = false
    private var lastStartedEngine: PlaybackEngine?
    private var engineCancellables = Set<AnyCancellable>()
    private var modelGateTask: Task<Void, Never>?
    private var modelGateTimeoutTask: Task<Void, Never>?
    private var pendingGateStart: (id: UInt64, address: URL, agent: String)?

    private func startEngine(id: UInt64, address: URL, agent: String) {
        engineActive = true
        resetAudioChannelMode()
        engineCancellables.removeAll()
        modelGateTask?.cancel()
        modelGateTask = nil
        modelGateTimeoutTask?.cancel()
        modelGateTimeoutTask = nil
        pendingGateStart = nil
        captions.measuredRecognition = nil
        captions.translation.measuredSpeech = nil
        captions.translation.prerollReady = nil
        captions.translation.prerollFailed = nil
        captions.prepareStandaloneStartup()
        let autoTranslating = captions.wantsAutoTranslationStartup
        let autoSubtitles = captions.wantsAutoSubtitlesStartup
        if autoTranslating || autoSubtitles {
            let readiness = captions.evaluateReadiness(translating: autoTranslating)
            if readiness.state == .notReady {
                TVEFlightRecorder.shared.record("CAPTION", "readiness_not_ready id=\(id) key=\(readiness.labelKey)")
                captions.turnOff(restoreLive: false)
                onSpeechModelNotice?(readiness.labelKey)
                launchEngineNow(id: id, address: address, agent: agent)
                return
            }
            if readiness.state == .checking,
               readiness.lanAsrEndpoint != nil || readiness.lanTranslationEndpoint != nil {
                pendingGateStart = (id, address, agent)
                report(id, .preparingSpeechModel)
                TVEFlightRecorder.shared.record("CAPTION", "readiness_lan_probe id=\(id)")
                let asrUrl = readiness.lanAsrEndpoint
                let trUrl = readiness.lanTranslationEndpoint
                modelGateTask = Task { @MainActor [weak self] in
                    var failedKey: String? = nil
                    if let asrUrl {
                        failedKey = await SourceCaptions.probeLanAsr(asrUrl)
                    }
                    if failedKey == nil, let trUrl, !(await SourceCaptions.probeLanTranslation(trUrl)) {
                        failedKey = "caption.readiness.translation_unreachable"
                    }
                    guard !Task.isCancelled, let self,
                          self.activeID == id, self.pendingGateStart?.id == id else { return }
                    self.pendingGateStart = nil
                    self.modelGateTask = nil
                    if let failedKey {
                        TVEFlightRecorder.shared.record("CAPTION", "readiness_lan_failed id=\(id) key=\(failedKey)")
                        self.captions.turnOff(restoreLive: false)
                        self.onSpeechModelNotice?(failedKey)
                        self.launchEngineNow(id: id, address: address, agent: agent)
                        return
                    }
                    self.continueAfterReadinessGate(id: id, address: address, agent: agent)
                }
                return
            }
        }
        continueAfterReadinessGate(id: id, address: address, agent: agent)
    }

    private func continueAfterReadinessGate(id: UInt64, address: URL, agent: String) {
        if captions.wantsSpeechPreroll && captions.translation.active { report(id, .captionStartup) }
        if let pack = captions.activeCoreMlPackForGate,
           !SpeechModelWarmupState.shared.isWarm(pack.rawValue) {
            pendingGateStart = (id, address, agent)
            report(id, .preparingSpeechModel)
            TVEFlightRecorder.shared.record("SPEECH", "model_gate_wait id=\(id) pack=\(pack.rawValue)")
            modelGateTimeoutTask = Task { @MainActor [weak self] in
                do {
                    try await Task.sleep(for: .seconds(Self.speechModelGateTimeoutSeconds))
                } catch {
                    return
                }
                guard !Task.isCancelled, let self,
                      self.activeID == id, self.pendingGateStart?.id == id else { return }
                self.modelGateTask?.cancel()
                self.modelGateTask = nil
                self.modelGateTimeoutTask = nil
                self.pendingGateStart = nil
                SpeechModelWarmupState.shared.markFailed(packId: pack.rawValue)
                self.captions.turnOff(restoreLive: false)
                self.captions.speechFailed = true
                TVEFlightRecorder.shared.record("SPEECH", "model_gate_timeout id=\(id) pack=\(pack.rawValue)")
                self.onSpeechModelNotice?("playback.speech_model_timeout")
                self.launchEngineNow(id: id, address: address, agent: agent)
            }
            modelGateTask = Task { @MainActor [weak self] in
                // A shared load can finish before its owner publishes the UI state.
                let ok = await CoreMlAsrSessionCache.shared.warmup(pack)
                guard !Task.isCancelled, let self,
                      self.activeID == id, self.pendingGateStart?.id == id else { return }
                self.modelGateTimeoutTask?.cancel()
                self.modelGateTimeoutTask = nil
                self.pendingGateStart = nil
                self.modelGateTask = nil
                TVEFlightRecorder.shared.record("SPEECH", "model_gate_done id=\(id) pack=\(pack.rawValue) ok=\(ok)")
                if ok {
                    self.captions.refreshTranslationStartupDeadline()
                } else {
                    self.captions.turnOff(restoreLive: false)
                    self.captions.speechFailed = true
                    self.onSpeechModelNotice?("playback.speech_model_failed")
                }
                self.launchEngineNow(id: id, address: address, agent: agent)
            }
            return
        }
        launchEngineNow(id: id, address: address, agent: agent)
    }

    func skipSpeechModelWait() -> Bool {
        guard let pending = pendingGateStart, activeID == pending.id else { return false }
        modelGateTask?.cancel()
        modelGateTask = nil
        modelGateTimeoutTask?.cancel()
        modelGateTimeoutTask = nil
        pendingGateStart = nil
        captions.turnOff(restoreLive: false)
        TVEFlightRecorder.shared.record("SPEECH", "model_gate_skipped id=\(pending.id)")
        launchEngineNow(id: pending.id, address: pending.address, agent: pending.agent)
        return true
    }

    private func launchEngineNow(id: UInt64, address: URL, agent: String) {
        let headers = agent.isEmpty ? [:] : ["User-Agent": agent]
        if captions.wantsSpeechPreroll { captions.captureDelayStartupIfRequested() }
        enginePlayer.requiresCaptionStartup = captions.wantsSpeechPreroll && captions.translation.active
        if enginePlayer.requiresCaptionStartup {
            captions.translation.prerollReady = { [weak self] in
                guard let self, self.activeID == id, self.enginePlayer.state == .preparing else { return }
                TVEFlightRecorder.shared.record("TRANSLATION", "startup_gate_ready")
                self.enginePlayer.captionStartupReady()
            }
            captions.translation.prerollFailed = { [weak self] phase in
                guard let self, self.activeID == id else { return }
                let session = self.enginePlayer.sessionGeneration
                Task { @MainActor [weak self] in
                    guard let self, self.activeID == id, self.enginePlayer.sessionGeneration == session,
                          self.enginePlayer.state == .preparing else { return }
                    // Release the same host so already buffered media and captions can play.
                    TVEFlightRecorder.shared.record("TRANSLATION", "startup_gate_released stage=\(phase)")
                    self.enginePlayer.captionStartupReady()
                }
            }
        }
        if captions.wantsSpeechPreroll {
            enginePlayer.translationCacheBytes = captions.translationCacheBytes
            enginePlayer.liveAudioDelay = .translation(deadlineNs: captions.takeTranslationStartupDeadline())
            report(id, .delayedStartup)
        } else {
            enginePlayer.liveAudioDelay = .off
        }
        report(id, .sourceStarted)
        do {
            try enginePlayer.play(url: address, headers: headers)
        } catch {
            let code: String
            switch error as? TVEnginePlayer.SourceError {
            case .invalidURL: code = "INVALID_URL"
            case .unsupportedRequestHeaders: code = "UNSUPPORTED_REQUEST_HEADERS"
            case nil: code = "unknown"
            }
            report(id, .failure, code: code)
            return
        }
        captions.attach(enginePlayer, attempt: id, agent: agent)
        if enginePlayer.liveCaptionPreroll { captions.resumeSpeech() }
        var lastTime: TimeInterval?
        let handleState: (TVEnginePlayer.State) -> Void = { [weak self] state in
            guard let self, self.activeID == id else { return }
            switch state {
            case .failed, .idle:
                self.engineCancellables.removeAll()
                self.task?.cancel()
                self.task = nil
                if lastTime == nil && self.enginePlayer.requiresCaptionStartup {
                    let phase = self.captions.speechFailed
                        ? "caption-start-recognition" : self.captions.translation.startupFailureCode
                    let cause = self.enginePlayer.lastError ?? "unknown"
                    TVEFlightRecorder.shared.record("TRANSLATION", "startup_failed stage=\(phase) cause=\(cause)")
                    self.report(id, .failure, code: cause)
                } else if self.enginePlayer.translationCacheLimitReached {
                    self.report(id, .captionCacheLimit, code: "caption-cache-limit")
                } else {
                    let code = state == .failed ? self.enginePlayer.lastError : (self.enginePlayer.completedNormally ? "stream-complete" : "stream-ended")
                    self.report(id, .failure, code: code ?? "unknown")
                }
            case .preparing:
                if lastTime != nil {
                    lastTime = nil
                    self.report(id, .recovering)
                    if self.enginePlayer.liveCaptionPreroll {
                        self.report(id, .delayedStartup)
                    }
                }
            case .playing:
                if lastTime == nil {
                    lastTime = self.enginePlayer.currentTime
                    self.report(id, .output)
                }
            default:
                break
            }
        }
        enginePlayer.$state
            .dropFirst()
            .sink { state in
                handleState(state)
            }
            .store(in: &engineCancellables)
        var lastOutputReport: ContinuousClock.Instant?
        enginePlayer.$currentTime
            .dropFirst()
            .sink { [weak self] time in
                guard let self, self.activeID == id, self.enginePlayer.state == .playing else { return }
                if lastTime == nil || time > (lastTime ?? 0) {
                    lastTime = time
                    let now = ContinuousClock.now
                    if self.needsPicture || lastOutputReport == nil || lastOutputReport!.duration(to: now) >= .seconds(1) {
                        lastOutputReport = now
                        self.report(id, .output)
                    }
                }
            }
            .store(in: &engineCancellables)
        enginePlayer.$presentation.sink { [weak self] phase in
            guard let self, self.activeID == id else { return }
            switch phase {
            case .decoding: self.onPresentation?(id, .decoding)
            case .buffering: self.onPresentation?(id, .buffering)
            default: break
            }
        }.store(in: &engineCancellables)
        handleState(enginePlayer.state)
        guard activeID == id, engineActive else { return }
        task = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(500))
                guard let self, !Task.isCancelled, self.activeID == id else { return }
                self.report(id, .tick)
            }
        }
    }

    private func retireEngine(id: UInt64) {
        engineCancellables.removeAll()
        let finishIfRetired: (TVEnginePlayer.State) -> Bool = { [weak self] state in
            guard let self, self.activeID == id else { return true }
            switch state {
            case .idle, .failed:
                self.engineCancellables.removeAll()
                self.task?.cancel()
                self.task = nil
                self.engineActive = false
                self.activeID = nil
                // Published state is delivered before the setter commits it.
                // A synchronous start here can be overwritten by the old stop.
                Task { @MainActor [weak self] in self?.onEvent?(id, .released, nil) }
                return true
            default:
                return false
            }
        }
        enginePlayer.$state
            .dropFirst()
            .sink { state in
                _ = finishIfRetired(state)
            }
            .store(in: &engineCancellables)
        if sceneActive { enginePlayer.stop() }
        else { enginePlayer.stopForBackground() }
        if finishIfRetired(enginePlayer.state) { return }
        task = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(100))
                guard let self, !Task.isCancelled, self.activeID == id else { return }
                self.onEvent?(id, .tick, nil)
            }
        }
    }

    func start(id: UInt64, address: URL, engine: PlaybackEngine, sourceAgent: String? = nil) {
        if let stale = activeID {
            TVEFlightRecorder.shared.record("ADAPTER", "start_overlap stale=\(stale) next=\(id)")
            release(id: stale)
        }
        activeID = id
        if let prev = lastStartedEngine, prev != engine {
            TVEFlightRecorder.shared.triggerIncident("ENGINE_SWITCH", detail: "\(prev) -> \(engine) id=\(id)")
        } else {
            TVEFlightRecorder.shared.record("ADAPTER", "start id=\(id) engine=\(engine)")
        }
        lastStartedEngine = engine
        let agent = SourceCredential.resolvedUserAgent(sourceAgent)
        if engine == .tvEngine {
            startEngine(id: id, address: address, agent: agent)
            return
        }
        systemPresentedOutput = false
        let asset = AVURLAsset(url: address, options: [AVURLAssetHTTPUserAgentKey: agent])
        let item = AVPlayerItem(asset: asset)
        let output = AVPlayerItemVideoOutput(pixelBufferAttributes: nil)
        item.add(output)
        videoOutput = output
        endTask = Task { @MainActor [weak self] in
            for await _ in NotificationCenter.default.notifications(
                named: AVPlayerItem.didPlayToEndTimeNotification, object: item
            ) {
                guard let self, self.activeID == id else { return }
                let duration = item.duration.seconds
                let position = item.currentTime().seconds
                let completed = self.systemPresentedOutput && item.status == .readyToPlay && item.error == nil
                    && duration.isFinite && duration > 0 && abs(position - duration) <= min(1, duration * 0.05)
                self.report(id, .failure, code: completed ? "stream-complete" : "stream-ended")
                return
            }
        }
        errorTask = Task { @MainActor [weak self] in
            for await cause in NotificationCenter.default.notifications(
                named: AVPlayerItem.failedToPlayToEndTimeNotification, object: item
            ).map({ $0.userInfo?[AVPlayerItemFailedToPlayToEndTimeErrorKey] as? NSError }) {
                guard let self, self.activeID == id else { return }
                self.report(id, .failure, code: Self.systemFailureCode(cause ?? item.error, item: item))
                return
            }
        }
        player.isMuted = !sceneActive
        captions.attach(item, attempt: id)
        player.replaceCurrentItem(with: item)
        player.play()
        task = Task { [weak self] in
            var previousStatus: AVPlayer.TimeControlStatus?
            var lastOutputReport: ContinuousClock.Instant?
            while !Task.isCancelled {
                guard let self, activeID == id else { return }
                let event = observe()
                let status = player.timeControlStatus
                if status != previousStatus {
                    // Record transitions only. Do not log URLs, headers or AV error text.
                    let empty = player.currentItem?.isPlaybackBufferEmpty ?? false
                    let keepUp = player.currentItem?.isPlaybackLikelyToKeepUp ?? false
                    TVEFlightRecorder.shared.record("SYSTEM", "id=\(id) control=\(status.rawValue) empty=\(empty) keepUp=\(keepUp)")
                    previousStatus = status
                    if status == .waitingToPlayAtSpecifiedRate, player.currentItem?.status == .readyToPlay {
                        self.onPresentation?(id, .buffering)
                    }
                }
                if event == .output, status == .playing, sceneActive, !systemPresentedOutput {
                    TVEFlightRecorder.shared.record("SYSTEM", "id=\(id) firstOutput")
                    systemPresentedOutput = true
                }
                let now = ContinuousClock.now
                let shouldReport: Bool = switch event {
                case .output:
                    needsPicture || lastOutputReport == nil || lastOutputReport!.duration(to: now) >= .seconds(1)
                case .tick:
                    lastOutputReport == nil || lastOutputReport!.duration(to: now) >= .milliseconds(500)
                default:
                    true
                }
                if shouldReport {
                    if event == .output { lastOutputReport = now }
                    let code = event == .failure ? Self.systemFailureCode(item.error ?? player.error, item: item) : nil
                    report(id, event, code: code)
                }
                picture = nil
                if event == .failure { return }
                try? await Task.sleep(for: .milliseconds(150))
            }
        }
    }

    func rejectStart(id: UInt64, code: String) {
        if let stale = activeID {
            TVEFlightRecorder.shared.record("ADAPTER", "reject_overlap stale=\(stale) next=\(id)")
            release(id: stale)
        }
        activeID = id
        report(id, .failure, code: code)
    }

    func release(id: UInt64) {
        guard activeID == id else { return }
        TVEFlightRecorder.shared.record("ADAPTER", "release id=\(id) engine=\(engineActive ? "tvEngine" : "system")")
        captions.translation.prerollReady = nil
        captions.translation.prerollFailed = nil
        captions.measuredRecognition = nil
        captions.detach(recovering: sceneActive)
        pendingFailure = nil
        modelGateTask?.cancel()
        modelGateTask = nil
        modelGateTimeoutTask?.cancel()
        modelGateTimeoutTask = nil
        pendingGateStart = nil
        engineCancellables.removeAll()
        task?.cancel()
        task = nil
        if engineActive {
            retireEngine(id: id)
            return
        }
        endTask?.cancel()
        endTask = nil
        errorTask?.cancel()
        errorTask = nil
        player.pause()
        if let videoOutput {
            player.currentItem?.remove(videoOutput)
        }
        player.replaceCurrentItem(with: nil)
        videoOutput = nil
        activeID = nil
        onEvent?(id, .released, nil)
    }

    #if DEBUG && targetEnvironment(simulator)
    var cleared: Bool {
        activeID == nil && videoOutput == nil && task == nil && endTask == nil && errorTask == nil && player.currentItem == nil
    }
    #endif

    private static func systemFailureCode(_ error: Error?, item: AVPlayerItem) -> String {
        // An item may retain old segment errors. Only a fresh failure on the
        // exact requested resource can be evidence for a source HTTP status.
        if let entry = item.errorLog()?.events.last,
           let url = (item.asset as? AVURLAsset)?.url, url.scheme == "https" || url.scheme == "http",
           entry.uri == url.absoluteString, let date = entry.date,
           abs(date.timeIntervalSinceNow) <= 2,
           entry.errorDomain == "CoreMediaErrorDomain" || entry.errorDomain == "HTTP",
           (400...599).contains(entry.errorStatusCode) {
            return "http-\(entry.errorStatusCode)"
        }
        var next = error as NSError?
        var fallback = "unknown"
        for _ in 0..<5 {
            guard let current = next else { break }
            next = current.userInfo[NSUnderlyingErrorKey] as? NSError
            if current.domain == NSURLErrorDomain,
               let code = TVELiveProtocol.urlFailureCode(current.code) {
                return code
            }
            guard current.domain == AVFoundationErrorDomain else { continue }
            switch current.code {
            case AVError.contentIsNotAuthorized.rawValue, AVError.contentIsProtected.rawValue:
                return "access-denied"
            case AVError.decoderNotFound.rawValue: fallback = "unsupported"
            case AVError.decodeFailed.rawValue: fallback = "decode-failed"
            case AVError.decoderTemporarilyUnavailable.rawValue: fallback = "player-error"
            case AVError.fileFormatNotRecognized.rawValue, AVError.fileFailedToParse.rawValue:
                fallback = "malformed"
            case AVError.mediaServicesWereReset.rawValue: return "server-died"
            default: break
            }
        }
        return fallback
    }

    private func observe() -> Event {
        if player.currentItem?.status == .failed || player.status == .failed { return .failure }
        guard let videoOutput else { return .tick }
        let itemTime = videoOutput.itemTime(forHostTime: CACurrentMediaTime())
        if itemTime.isNumeric, videoOutput.hasNewPixelBuffer(forItemTime: itemTime) {
            if needsPicture {
                if let buffer = videoOutput.copyPixelBuffer(forItemTime: itemTime, itemTimeForDisplay: nil) {
                    picture = CIImage(cvPixelBuffer: buffer)
                }
            }
            return .output
        }
        return .tick
    }
}
