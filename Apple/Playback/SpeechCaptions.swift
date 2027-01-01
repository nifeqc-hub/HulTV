@preconcurrency import AVFoundation
import TVEngineKit
#if NANO_CAPTION_QA
import CoreML
import FluidAudio
#endif

enum SpeechModelTier: String, CaseIterable, Identifiable, Sendable {
    case base, small, turbo
    var id: String { rawValue }
    var preset: Int32 {
        switch self {
        case .base: 0
        case .small: 1
        case .turbo: 2
        }
    }
    var url: String? {
        switch self {
        case .base: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin"
        case .small: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin"
        case .turbo: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin"
        }
    }
    var hash: String {
        switch self {
        case .base: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898"
        case .small: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb"
        case .turbo: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2"
        }
    }
    var size: Int {
        switch self {
        case .base: 59_707_625
        case .small: 190085487
        case .turbo: 574041195
        }
    }
    var file: URL? {
        return URL.cachesDirectory.appendingPathComponent("whisper-\(rawValue)-\(hash).bin")
    }
    var minRamGB: Int {
        switch self {
        case .base: 1
        case .small: 3
        case .turbo: 4
        }
    }
    var supportedOnDevice: Bool { OfflineTranslator.deviceRamGB >= minRamGB }
    var installed: Bool {
        guard let file else { return false }
        return (try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize) == size
    }
}

private actor SpeechInstallGate {
    private var busy = false

    func run(_ install: @Sendable () async throws -> Void) async throws {
        while busy { try await Task.sleep(for: .milliseconds(200)) }
        try Task.checkCancellation()
        busy = true
        defer { busy = false }
        try await install()
    }
}

enum SpeechModelStore {
    private static let gate = SpeechInstallGate()
    static var mirror: (tier: SpeechModelTier, url: URL)? {
        guard let vault = try? TranslationVault.read(),
              let profiles = (try? JSONSerialization.jsonObject(with: Data(vault.utf8))) as? [String: [String: Any]],
              let value = profiles["speech_mirror"],
              let name = value["model"] as? String, let tier = SpeechModelTier(rawValue: name),
              let address = value["origin"] as? String, let url = URL(string: address),
              url.scheme == "https", url.host != nil, url.user == nil, url.password == nil else { return nil }
        return (tier, url)
    }
    static var active: SpeechModelTier {
        if SpeechModelTier.turbo.installed { return .turbo }
        if SpeechModelTier.small.installed { return .small }
        return .base
    }

    static func resolve() -> (path: String, preset: Int32)? {
        let tier = active
        if let file = tier.file, tier.installed {
            return (file.path, tier.preset)
        }
        if let bundled = Bundle.main.path(forResource: "base", ofType: "bin")
            ?? Bundle.main.path(forResource: "tiny", ofType: "bin") {
            return (bundled, 0)
        }
        return nil
    }

    static func removeDownloaded(except keep: SpeechModelTier? = nil) {
        for tier in SpeechModelTier.allCases where tier != keep {
            if let file = tier.file, FileManager.default.fileExists(atPath: file.path) {
                try? FileManager.default.removeItem(at: file)
            }
        }
    }

    static func install(_ tier: SpeechModelTier, progress: @escaping @Sendable (Int) -> Void = { _ in }) async throws {
        try await gate.run {
            try await Self.download(tier, selected: true, progress: progress)
        }
    }

    static func ensureBase() async throws {
        try await gate.run {
            guard Self.resolve() == nil else { return }
            try await Self.download(.base, selected: false, progress: { _ in })
        }
    }

    private static func download(_ tier: SpeechModelTier, selected: Bool,
                                 progress: @escaping @Sendable (Int) -> Void) async throws {
        let configured = mirror
        let url = configured?.tier == tier ? configured?.url : tier.url.flatMap(URL.init(string:))
        guard let url, let target = tier.file else { throw URLError(.badURL) }
        if tier.installed {
            if selected { removeDownloaded(except: tier) }
            progress(100)
            return
        }
        let temp = try await OfflineTranslator.downloadVerifiedFile(
            from: url, size: tier.size, sha256: tier.hash, verifying: { progress(100) }, progress: progress
        )
        defer { try? FileManager.default.removeItem(at: temp) }
        try Task.checkCancellation()
        if FileManager.default.fileExists(atPath: target.path) {
            _ = try FileManager.default.replaceItemAt(target, withItemAt: temp)
        } else {
            try FileManager.default.moveItem(at: temp, to: target)
        }
        if selected { removeDownloaded(except: tier) }
    }
}

// HLS preview arrives in bursts. Require two consecutive intervals of
// usable lead before growing the window. Reduce it after one weak interval.
private struct SpeechPreviewBudget {
    private var start: Double?
    private var peak = 0
    private var previous = 0
    private(set) var milliseconds = 0

    mutating func observe(position: Double, end: Double) {
        guard position.isFinite, end.isFinite else { return }
        let lead = end - position
        let available = Int((max(0, min(10, lead)) * 2).rounded(.down)) * 500
        if let start, position - start >= 4 {
            milliseconds = min(peak, previous)
            previous = peak
            peak = 0
            self.start = position
        } else if start == nil {
            start = position
        }
        peak = max(peak, available)
    }
}

private struct SpeechQueueCatchup {
    static func cutoff(backlog: Double, playingAt: Double?) -> Double? {
        guard backlog > 8, let playingAt, playingAt.isFinite else { return nil }
        // Preview can arrive much faster than it is consumed. Retain audio
        // ahead of playback and one second of context behind it.
        return playingAt - 1
    }
}

// Only the automatic startup gate uses this watchdog. Missing packets are not
// evidence of a pause and must never be synthesized into the recognizer.
private struct SpeechInputProgress {
    private var firstNs: UInt64?
    private var latestNs: UInt64 = 0
    var modelReady = false

    mutating func received(_ now: UInt64) {
        if firstNs == nil { firstNs = now }
        latestNs = now
    }

    func stalled(at now: UInt64, idle: Bool, producedCue: Bool) -> Bool {
        guard let firstNs, modelReady, idle, !producedCue, now >= latestNs else { return false }
        // Allow a full four-second speech window and a quiet interval since
        // the last real packet. Active inference and translation own their deadlines.
        return now - firstNs >= 4_000_000_000 && now - latestNs >= 600_000_000
    }
}

func attachSpeechClassifier(to handle: OpaquePointer) {
    if let path = Bundle.main.path(forResource: "gtcrn", ofType: "bin") {
        _ = tv_speech_load_gtcrn_file(handle, path)
    }
    _ = tv_speech_prepare_deep_filter(handle, 0)
    tv_speech_set_classifier(handle) { samples, count, timeout, scores in
        guard let samples, let scores else { return 0 }
        return AcousticEventMonitor.classify(samples, count: Int(count), timeoutMs: Int(timeout),
                                             scores: scores) ? 1 : 0
    }
}

// The speech queue owns PCM decoding and CPU frontend cuts. External model
// loading and inference run on independent serial queues so cutting never stalls.
private final class SpeechPipe: @unchecked Sendable {
    private static let queue = DispatchQueue(label: "iptv.speech", qos: .default)
    private static let modelLoader = DispatchQueue(label: "iptv.speech.load", qos: .userInitiated)
    private static let inferQueue = DispatchQueue(label: "iptv.speech.infer", qos: .default)
    private struct CutWindow {
        let audio: [Float]
        let result: [Int64]
        let triggerUs: Int64
        let start: Int64
        let first: Int64
        let pause: Int64
        let split: String
        let renderClock: Int64
        let backlog: Int64
        let epoch: UInt64
        let revision: UInt64
        let tracedArrival: UInt64?
        let decodeStarted: UInt64?
        let pushWallStart: UInt64
        let cutReady: UInt64
    }
    private var preparingDecoder = false
    private var pendingWindows: [CutWindow] = []
    private var inferringExternal = false
    private let lock = NSLock()
    private let timedPhrases: Bool
    private var arrivals: [(Int64, UInt64)?]
    private var arrivalIndex = 0
    private var bytes = 0, seconds = 0.0, count = 0
    private let queueSeconds: Double
    private struct QueuedAudio {
        let packet: TVEAudioTapPacket
        let tracedArrival: UInt64?
    }
    private var pending: [QueuedAudio?]
    private var head = 0, draining = false
    private var stopped = false
    private var totalPackets = 0, totalEvicted = 0, totalCues = 0
    private var inputProgress = SpeechInputProgress()
    private var vadSkips = 0, inferenceCalls = 0, emptyInferences = 0
    private var lastHeartbeatNs: UInt64 = 0, lastEvictLogNs: UInt64 = 0
    private var lastInputPTS: CMTime?
    private var firstInputPTS: CMTime?
    private var inputEnd: CMTime?
    private var contiguousStart: CMTime?
    private var subtitleClock: (pts: Int64, observed: UInt64, advancing: Bool)?
    private var playingAt: Double?
    private var previewBudget = SpeechPreviewBudget()
    private var measuredBudget: Int32?
    private var costs: [(UInt64, Int32)] = []
    func observePlayback(position: Double?) {
        lock.withLock { playingAt = position }
    }
    func observeSubtitleClock(_ pts: Int64?, advancing: Bool) {
        lock.withLock {
            subtitleClock = pts.map { ($0, DispatchTime.now().uptimeNanoseconds, advancing) }
        }
    }

    func recordCost(_ generation: UInt64, _ ms: Int32) {
        lock.withLock {
            if costs.count == 8 { costs.removeFirst() }
            costs.append((generation, ms))
        }
    }
    private var appliedBudget: Int32 = 0 // decoder queue only
    #if DEBUG && targetEnvironment(simulator)
    private var packets = 0, samplesOut = 0, results = 0
    var metrics: String {
        lock.withLock { "packets=\(packets) decoded=\(samplesOut) results=\(results)" }
    }
    #endif
    private var model: OpaquePointer?
    private let remoteAsr: RemoteAsrDecoder?
    private(set) var remoteErrorKind: RemoteAsrErrorKind = .none
    private var coreMlAsr: CoreMlAsrDecoder?
    private var usingExternal = false
    private let sourceLanguage: String
    private let ggufAsr: GgufAsrDecoder?
    #if NANO_CAPTION_QA
    private var qaNano = false
    #endif
    private var description: CMFormatDescription?
    private var converter: AVAudioConverter?
    private var expectedPTS: Int64?
    private var pendingPTS: Int64?
    private var pcmBuffer: AVAudioPCMBuffer?
    #if DEBUG
    private static let logAudioSignal = ProcessInfo.processInfo.arguments.contains("--capture-caption-audio-signal")
    private var signalFrames = 0
    private var signalChannelPower = 0.0
    private var signalMonoPower = 0.0
    private var signalReportAt: UInt64?
    #endif
    // Decoder queue only. A priming packet is not proof of recovery.
    private static let decodeFailureLimit = 3
    private var decodeFailures = 0
    private var lastDecodeErrorLogNs: UInt64?
    private let deliver: @Sendable (String, [Int64], UInt64, String, String) -> Void
    private let failure: @Sendable () -> Void

    init(language: String, route: String?, timedPhrases: Bool, lookahead: Double, prerollMs: Int32, measure: Bool, deliver: @escaping @Sendable (String, [Int64], UInt64, String, String) -> Void,
         failure: @escaping @Sendable () -> Void) {
        self.sourceLanguage = language
        self.timedPhrases = timedPhrases
        self.appliedBudget = prerollMs
        queueSeconds = max(2, min(16, lookahead + 1))
        pending = Array(repeating: nil, count: timedPhrases ? 1_536 : 256)
        arrivals = measure ? Array(repeating: nil, count: 1024) : []
        self.deliver = deliver
        self.failure = failure
        let remoteConfig = RemoteAsrConfig.load()
        let remote = route?.hasPrefix("remote_") == true && remoteConfig.isReady
        remoteAsr = remote ? RemoteAsrDecoder(config: remoteConfig, language: language) : nil
        if let pack = CoreMlAsrModelStore.selected, pack.rawValue == route {
            coreMlAsr = CoreMlAsrDecoder(pack: pack, language: language)
        }
        if let pack = GgufAsrModelStore.active, pack.rawValue == route {
            ggufAsr = GgufAsrDecoder(pack: pack, language: language)
        } else { ggufAsr = nil }
        #if NANO_CAPTION_QA
        qaNano = timedPhrases && SemanticPlaybackQA.useNano
        #endif
        // Model loading competes with player startup. Prioritize this one
        // operation without raising the priority of every inference.
        let requestedAt = DispatchTime.now().uptimeNanoseconds
        Self.queue.async(qos: .userInitiated) { [self] in
            guard !lock.withLock({ stopped }) else { return }
            let startedAt = DispatchTime.now().uptimeNanoseconds
            let code = language.hasPrefix("zh-") ? "zh" : language
            var external = remoteAsr != nil || coreMlAsr != nil || ggufAsr != nil
            #if NANO_CAPTION_QA
            external = external || qaNano
            #endif
            if coreMlAsr != nil || ggufAsr != nil {
                prepareDecoder(requestedAt: requestedAt)
            } else if !external {
                prepareWhisper(requestedAt: requestedAt)
            }
            guard !lock.withLock({ stopped }) else { return }
            let opened: OpaquePointer? = tv_speech_frontend(code, timedPhrases ? 1 : 0)
            if external { tv_speech_set_external(opened, 1) }
            usingExternal = external
            guard let handle = opened else { failure(); return }
            #if SPEECH_PAUSE_QA
            if SemanticPlaybackQA.active {
                tv_speech_set_forced_context(handle, SemanticPlaybackQA.baseline && !SemanticPlaybackQA.asrComparison ? 0 : 1)
            }
            #endif
            tv_speech_set_preroll(handle, prerollMs)
            guard lock.withLock({
                guard !stopped else { return false }
                model = handle
                return true
            }) else {
                tv_speech_close(handle)
                return
            }
            if let vadPath = Bundle.main.path(forResource: "silero-vad", ofType: "bin") {
                _ = tv_speech_load_vad_file(handle, vadPath)
            }
            attachSpeechClassifier(to: handle)
            if !preparingDecoder { lock.withLock { inputProgress.modelReady = true } }
            let loadedAt = DispatchTime.now().uptimeNanoseconds
            let stage = preparingDecoder ? "frontend_ready" : "model_ready"
            CaptionDiagnostics.shared.record(stage, [
                "requested_ns": String(requestedAt), "started_ns": String(startedAt),
                "finished_ns": String(loadedAt), "route": route ?? "automatic"
            ])
            TVEFlightRecorder.shared.record("SPEECH", "\(stage) wait_ms=\((startedAt - requestedAt) / 1_000_000) load_ms=\((loadedAt - startedAt) / 1_000_000)")
        }
    }

    private func prepareWhisper(requestedAt: UInt64) {
        lock.withLock { preparingDecoder = true }
        Self.modelLoader.async { [self] in
            guard !lock.withLock({ stopped }) else { return }
            let started = DispatchTime.now().uptimeNanoseconds
            let preloaded = openWhisper()
            let finished = DispatchTime.now().uptimeNanoseconds
            Self.queue.async { [self] in
                lock.withLock { preparingDecoder = false }
                guard !lock.withLock({ stopped }), let model = self.model else {
                    if let preloaded { tv_speech_close(preloaded) }
                    return
                }
                let attached = preloaded.map { tv_speech_attach_preloaded(model, $0) != 0 } ?? false
                let stage = attached ? "model_ready" : "model_failed"
                CaptionDiagnostics.shared.record(stage, [
                    "requested_ns": String(requestedAt), "started_ns": String(started),
                    "finished_ns": String(finished), "pending": "false"
                ])
                TVEFlightRecorder.shared.record("SPEECH", "\(stage) wait_ms=\((started - requestedAt) / 1_000_000) load_ms=\((finished - started) / 1_000_000) builtin=true")
                if attached {
                    lock.withLock { inputProgress.modelReady = true }
                } else {
                    failure()
                }
            }
        }
    }

    private func prepareDecoder(requestedAt: UInt64) {
        lock.withLock { preparingDecoder = true }
        Self.modelLoader.async { [self, coreMlAsr, ggufAsr] in
            guard !lock.withLock({ stopped }) else { return }
            let started = DispatchTime.now().uptimeNanoseconds
            let ready = coreMlAsr?.prepare() ?? ggufAsr?.prepare() ?? false
            let finished = DispatchTime.now().uptimeNanoseconds
            Self.queue.async { [self] in
                let hasPending = lock.withLock {
                    preparingDecoder = false
                    return !pendingWindows.isEmpty
                }
                guard !lock.withLock({ stopped }), model != nil else { return }
                let stage = ready ? "model_ready" : "model_failed"
                CaptionDiagnostics.shared.record(stage, [
                    "requested_ns": String(requestedAt), "started_ns": String(started),
                    "finished_ns": String(finished), "pending": String(hasPending)
                ])
                TVEFlightRecorder.shared.record("SPEECH", "\(stage) wait_ms=\((started - requestedAt) / 1_000_000) load_ms=\((finished - started) / 1_000_000) window_pending=\(hasPending)")
                if ready {
                    lock.withLock { inputProgress.modelReady = true }
                    if hasPending { scheduleExternalInference() }
                } else {
                    lock.withLock { pendingWindows.removeAll() }
                    if coreMlAsr != nil {
                        failure()
                    } else {
                        fallbackToWhisper()
                    }
                }
            }
        }
    }

    private func enqueueExternalWindow(_ window: CutWindow) {
        let shouldStart = lock.withLock { () -> Bool in
            guard !stopped else { return false }
            if pendingWindows.count >= 3 {
                pendingWindows.removeFirst()
            }
            pendingWindows.append(window)
            if preparingDecoder || inferringExternal { return false }
            inferringExternal = true
            return true
        }
        if shouldStart { drainExternalInference() }
    }

    private func scheduleExternalInference() {
        let shouldStart = lock.withLock { () -> Bool in
            guard !stopped, !preparingDecoder, !inferringExternal, !pendingWindows.isEmpty else { return false }
            inferringExternal = true
            return true
        }
        if shouldStart { drainExternalInference() }
    }

    private func drainExternalInference() {
        Self.inferQueue.async { [self] in
            while let cut = lock.withLock({ () -> CutWindow? in
                guard !stopped, !preparingDecoder, !pendingWindows.isEmpty else {
                    inferringExternal = false
                    return nil
                }
                return pendingWindows.removeFirst()
            }) {
                let inferenceStart = DispatchTime.now().uptimeNanoseconds
                let decoded = transcribeExternal(cut.audio)
                let inferenceEnd = DispatchTime.now().uptimeNanoseconds
                if let tracedArrival = cut.tracedArrival, let decodeStarted = cut.decodeStarted {
                    CaptionDiagnostics.shared.record("speech_window_timing", [
                        "epoch": String(cut.epoch), "revision": String(cut.revision),
                        "window_start_us": String(cut.result[0]), "trigger_us": String(cut.triggerUs),
                        "packet_us": String(cut.start), "first_voice_us": String(cut.first),
                        "pause_ms": String(cut.pause), "push_clock_us": String(cut.renderClock),
                        "trigger_arrival_ns": String(tracedArrival), "decode_started_ns": String(decodeStarted),
                        "push_started_ns": String(cut.pushWallStart), "cut_ready_ns": String(cut.cutReady),
                        "asr_started_ns": String(inferenceStart), "asr_done_ns": String(inferenceEnd)
                    ])
                }
                guard !lock.withLock({ stopped }) else {
                    lock.withLock { inferringExternal = false }
                    return
                }
                guard let decoded else {
                    let savedWindows: [CutWindow] = lock.withLock {
                        var list = [cut]
                        list.append(contentsOf: pendingWindows)
                        pendingWindows.removeAll()
                        inferringExternal = false
                        return list
                    }
                    Self.queue.async { [self] in fallbackToWhisper(savedWindows: savedWindows) }
                    return
                }
                Self.queue.async { [self] in
                    guard !lock.withLock({ stopped }), let model = self.model else { return }
                    tv_speech_external_cost(model, decoded.elapsedUs)
                }
                var result = cut.result
                let onset = decoded.onsetUs > 0 ? min(result[1] - 1, result[0] + decoded.onsetUs) : cut.first
                let end = decoded.endUs.map { result[0] + $0 } ?? result[1] - min(480, cut.pause) * 1000
                result[1] = max(onset + 1, min(result[1], end))
                // External engines do not supply Whisper token confidence.
                // Grade zero is unrated and preserves translation context.
                result += [onset, cut.pause, 0, 0]
                lock.withLock {
                    inferenceCalls += 1
                    if decoded.text.isEmpty { emptyInferences += 1 } else { totalCues += 1 }
                }
                CaptionDiagnostics.shared.record("speech_inference", [
                    "epoch": String(cut.epoch), "revision": String(cut.revision),
                    "window_start_us": String(result[0]), "trigger_us": String(cut.triggerUs),
                    "cue_id": decoded.text.isEmpty ? "" : String(result[0]),
                    "inference_us": String(decoded.elapsedUs), "backlog_us": String(cut.backlog),
                    "asr_reason": cut.split, "recognizer": remoteAsr != nil ? "remote" : ggufAsr != nil ? "gguf" : "coreml",
                    "capped": decoded.capped ? "1" : "0",
                    "raw_len": String(decoded.rawLength >= 0 ? decoded.rawLength : decoded.text.count)
                ])
                if !decoded.text.isEmpty {
                    let lang = RemoteAsrClient.detectedLanguage(decoded.text, hint: decoded.detectedLanguage)
                    let recognizer = remoteAsr != nil ? "remote" : (ggufAsr != nil ? "gguf" : "coreml")
                    let queueMs = inferenceStart >= cut.cutReady ? (inferenceStart - cut.cutReady) / 1_000_000 : 0
                    let audioToCutMs = cut.cutReady >= cut.pushWallStart ? (cut.cutReady - cut.pushWallStart) / 1_000_000 : 0
                    TVEFlightRecorder.shared.record(
                        "SPEECH",
                        "asr_cue stage=final recognizer=\(recognizer) cue_id=\(result[0]) audio_to_cut_ms=\(audioToCutMs) queue_ms=\(queueMs) cost_ms=\(decoded.elapsedUs / 1_000) backlog_ms=\(cut.backlog / 1_000) split=\(cut.split) lang=\(lang) len=\(decoded.text.count)")
                    deliver(decoded.text, result, DispatchTime.now().uptimeNanoseconds, lang, cut.split)
                }
            }
        }
    }

    private func openWhisper() -> OpaquePointer? {
        guard let resolved = SpeechModelStore.resolve() else { return nil }
        let code = sourceLanguage.hasPrefix("zh-") ? "zh" : sourceLanguage
        return AIMetalGate.lock.withLock {
            tv_speech_open_preset(resolved.path, code, timedPhrases ? 1 : 0, resolved.preset)
        }
    }

    private func fallbackToWhisper(savedWindows: [CutWindow] = []) {
        guard !lock.withLock({ stopped }) else { return }
        coreMlAsr?.evict()
        coreMlAsr = nil
        ggufAsr?.close()
        guard let model, let resolved = SpeechModelStore.resolve() else {
            if let remoteAsr, remoteAsr.shouldFailSession {
                remoteErrorKind = remoteAsr.lastError
                if !lock.withLock({ stopped }) { failure() }
            } else if remoteAsr == nil, !lock.withLock({ stopped }) {
                failure()
            }
            return
        }
        let loaded = AIMetalGate.lock.withLock {
            tv_speech_load_file(model, resolved.path, resolved.preset) != 0
        }
        guard !lock.withLock({ stopped }) else { return }
        guard loaded else {
            if let remoteAsr, remoteAsr.shouldFailSession {
                remoteErrorKind = remoteAsr.lastError
                failure()
            } else if remoteAsr == nil {
                failure()
            }
            return
        }
        tv_speech_set_external(model, 0)
        usingExternal = false
        lock.withLock { inputProgress.modelReady = true }
        TVEFlightRecorder.shared.record("SPEECH", "asr_fallback whisper saved=\(savedWindows.count)")
        if !savedWindows.isEmpty {
            let nowUs = savedWindows.last?.renderClock ?? 0
            for win in savedWindows {
                guard !lock.withLock({ stopped }) else { return }
                if nowUs > 0 && win.result[1] + 500_000 < nowUs {
                    TVEFlightRecorder.shared.record("SPEECH", "asr_fallback_drop_expired cue_id=\(win.result[0]) end_ms=\(win.result[1] / 1_000) now_ms=\(nowUs / 1_000)")
                    continue
                }
                var span = [Int64](repeating: 0, count: 4)
                let began = DispatchTime.now().uptimeNanoseconds
                let text = win.audio.withUnsafeBufferPointer { buf -> UnsafePointer<CChar>? in
                    guard let base = buf.baseAddress else { return nil }
                    return AIMetalGate.lock.withLock {
                        tv_speech_decode_external_window(
                            model, base, Int32(buf.count),
                            win.result[0], win.first, Int32(win.pause),
                            win.split == "window_limit" ? 1 : 0, &span)
                    }
                }
                if let text {
                    let costMs = (DispatchTime.now().uptimeNanoseconds - began) / 1_000_000
                    let backlog = lock.withLock { Int64(seconds * 1_000_000) }
                    deliverLocal(model, text, span, costMs: costMs, backlog: backlog)
                }
            }
            return
        }
        // A failed external request can be the last window in a stream.
        // Consume the preserved input before the next packet can reset it.
        var span = [Int64](repeating: 0, count: 4)
        let began = DispatchTime.now().uptimeNanoseconds
        let text = AIMetalGate.lock.withLock { tv_speech_retry_prepared(model, &span) }
        if let text {
            let costMs = (DispatchTime.now().uptimeNanoseconds - began) / 1_000_000
            let backlog = lock.withLock { Int64(seconds * 1_000_000) }
            deliverLocal(model, text, span, costMs: costMs, backlog: backlog)
        }
    }

    private func pop() -> QueuedAudio {
        let item = pending[head]!
        pending[head] = nil
        head = (head + 1) % pending.count
        count -= 1
        bytes -= item.packet.data.count
        seconds -= item.packet.durationSeconds
        return item
    }

    func submit(_ packet: TVEAudioTapPacket, preview: Bool) {
        let size = packet.data.count, duration = packet.durationSeconds
        guard lock.withLock({
            guard !stopped, packet.renderPTS.isNumeric, duration > 0, duration <= 0.25,
                  size <= 2_097_152 else { return false }
            if timedPhrases {
                guard lastInputPTS.map({ packet.renderPTS > $0 }) ?? true else { return false }
                lastInputPTS = packet.renderPTS
            }
            if inputEnd.map({ CMTimeGetSeconds(packet.renderPTS - $0) > 0.25 }) ?? true {
                firstInputPTS = packet.renderPTS
            }
            if contiguousStart == nil || (inputEnd.map {
                abs(CMTimeGetSeconds(packet.renderPTS - $0)) > 0.032
            } ?? true) {
                contiguousStart = packet.renderPTS
            }
            inputEnd = packet.renderPTS + CMTime(seconds: duration, preferredTimescale: 1_000_000)
            if !arrivals.isEmpty {
                let pts = CMTimeConvertScale(packet.renderPTS, timescale: 1_000_000, method: .default).value
                arrivals[arrivalIndex] = (pts, DispatchTime.now().uptimeNanoseconds)
                arrivalIndex = (arrivalIndex + 1) % arrivals.count
            }
            var evicted = 0
            while count > 0 && (count == pending.count || bytes + size > 2_097_152 || seconds + duration > queueSeconds) {
                _ = pop()
                evicted += 1
            }
            if evicted > 0 {
                let nowNs = DispatchTime.now().uptimeNanoseconds
                if nowNs >= lastEvictLogNs + 2_000_000_000 {
                    lastEvictLogNs = nowNs
                    let backlogMs = Int((seconds * 1_000).rounded())
                    TVEFlightRecorder.shared.record("SPEECH", "audio_evicted count=\(evicted) backlog_ms=\(backlogMs) epoch=\(packet.sessionID) rev=\(packet.sourceRevision)")
                }
                CaptionDiagnostics.shared.record("audio_queue_evicted", [
                    "epoch": String(packet.sessionID), "revision": String(packet.sourceRevision),
                    "packets": String(evicted)
                ])
            }
            let nowLogNs = DispatchTime.now().uptimeNanoseconds
            inputProgress.received(nowLogNs)
            totalPackets += 1
            totalEvicted += evicted
            if totalPackets == 1 {
                lastHeartbeatNs = nowLogNs
                let ptsMs = CMTimeConvertScale(packet.renderPTS, timescale: 1_000, method: .default).value
                TVEFlightRecorder.shared.record("SPEECH", "audio_first epoch=\(packet.sessionID) rev=\(packet.sourceRevision) rate=\(Int(packet.sampleRate)) pts_ms=\(ptsMs) preview=\(preview)")
            } else if nowLogNs >= lastHeartbeatNs + 5_000_000_000 {
                lastHeartbeatNs = nowLogNs
                let backlogMs = Int((seconds * 1_000).rounded())
                TVEFlightRecorder.shared.record("SPEECH", "audio_hb pkts=\(totalPackets) evicted=\(totalEvicted) backlog_ms=\(backlogMs) cues=\(totalCues) vad_skips=\(vadSkips) inferred=\(inferenceCalls) empty=\(emptyInferences)")
            }
            #if DEBUG && targetEnvironment(simulator)
            packets += 1
            #endif
            let tracedArrival = CaptionDiagnostics.shared.audio(packet, preview: preview)
            pending[(head + count) % pending.count] = QueuedAudio(packet: packet, tracedArrival: tracedArrival)
            bytes += size
            count += 1
            seconds += duration
            if draining { return false }
            draining = true
            return true
        }) else { return }
        scheduleDrain()
    }

    private func scheduleDrain() {
        Self.queue.async { [self] in
            var budget: Int32?
            while let next = lock.withLock({ () -> QueuedAudio? in
                guard !stopped, count > 0 else { draining = false; return nil }
                if let model, !costs.isEmpty {
                    for (generation, ms) in costs { tv_speech_translation_cost(model, generation, ms) }
                    costs.removeAll(keepingCapacity: true)
                }
                if let cutoff = SpeechQueueCatchup.cutoff(backlog: seconds, playingAt: playingAt) {
                    var skipped = 0
                    while count > 1 && seconds > 4,
                          let packet = pending[head]?.packet,
                          packet.renderPTS.seconds + packet.durationSeconds <= cutoff {
                        _ = pop()
                        skipped += 1
                    }
                    if skipped > 0 {
                        totalEvicted += skipped
                        let backlogMs = Int((seconds * 1_000).rounded())
                        TVEFlightRecorder.shared.record("SPEECH", "audio_fast_forward skipped=\(skipped) backlog_ms=\(backlogMs)")
                        if let packet = pending[head]?.packet {
                            CaptionDiagnostics.shared.record("audio_fast_forward", [
                                "epoch": String(packet.sessionID), "revision": String(packet.sourceRevision),
                                "packets": String(skipped), "backlog_ms": String(backlogMs)
                            ])
                        }
                    }
                }
                budget = measuredBudget
                return pop()
            }) {
                guard let model else {
                    lock.withLock {
                        draining = false
                        count = 0
                        head = 0
                        seconds = 0
                        pending = Array(repeating: nil, count: pending.count)
                    }
                    return
                }
                if let budget, budget != appliedBudget {
                    tv_speech_set_preroll(model, budget)
                    appliedBudget = budget
                    TVEFlightRecorder.shared.record("SPEECH", "measured_preview_ms=\(budget)")
                }
                autoreleasepool { decode(next.packet, model, tracedArrival: next.tracedArrival) }
            }
        }
    }

    func arrival(at onset: Int64) -> UInt64? {
        lock.withLock {
            arrivals.compactMap { $0 }
                .filter { $0.0 <= onset && onset - $0.0 <= 250_000 }
                .max { $0.0 < $1.0 }?.1
        }
    }

    func observePreview(position: Double) {
        lock.withLock {
            guard !stopped, let inputEnd, let firstInputPTS else { return }
            // Exclude missing audio before a discontinuity.
            previewBudget.observe(position: position, end: inputEnd.seconds - max(0, firstInputPTS.seconds - position))
            measuredBudget = Int32(previewBudget.milliseconds)
        }
    }

    func startupInputStalled() -> Bool {
        lock.withLock {
            !stopped && inputProgress.stalled(at: DispatchTime.now().uptimeNanoseconds,
                idle: !draining && count == 0, producedCue: totalCues != 0)
        }
    }

    func audioRange() -> (start: Double, end: Double)? {
        lock.withLock {
            guard let firstInputPTS, let inputEnd else { return nil }
            let start = firstInputPTS.seconds, end = inputEnd.seconds
            return start.isFinite && end.isFinite && end >= start ? (start, end) : nil
        }
    }

    func stop() {
        let shouldClose = lock.withLock {
            guard !stopped else { return false }
            stopped = true
            while count > 0 { _ = pop() }
            pendingWindows.removeAll()
            tv_speech_cancel(model)
            remoteAsr?.cancel()
            ggufAsr?.cancel()
            return true
        }
        guard shouldClose else { return }
        Self.queue.async { [self] in
            converter = nil
            if let ggufAsr {
                Self.modelLoader.async {
                    Self.inferQueue.async { ggufAsr.close() }
                }
            }
            tv_speech_close(model)
            model = nil
        }
    }

    private func dropPacket(_ packet: TVEAudioTapPacket, reason: String, code: Int = 0) {
        // Do not feed the next packet into a poisoned converter or timestamp
        // its output with a priming packet from before the gap.
        converter = nil
        pcmBuffer = nil
        description = nil
        expectedPTS = nil
        pendingPTS = nil
        decodeFailures += 1
        let terminal = decodeFailures >= Self.decodeFailureLimit
        let now = DispatchTime.now().uptimeNanoseconds
        if terminal || (lastDecodeErrorLogNs.map { now - $0 >= 2_000_000_000 } ?? true) {
            lastDecodeErrorLogNs = now
            TVEFlightRecorder.shared.record("SPEECH", "audio_decode_drop epoch=\(packet.sessionID) rev=\(packet.sourceRevision) reason=\(reason) code=\(code) consecutive=\(decodeFailures) terminal=\(terminal)")
        }
        CaptionDiagnostics.shared.record("audio_decode_drop", [
            "epoch": String(packet.sessionID), "revision": String(packet.sourceRevision),
            "pts_us": String(CMTimeConvertScale(packet.renderPTS, timescale: 1_000_000, method: .default).value),
            "reason": reason, "code": String(code), "consecutive": String(decodeFailures),
            "action": terminal ? "stop_speech" : "reset_converter"
        ])
        if terminal {
            // Stop draining before posting to the main actor. A backlog of
            // bad packets must not enqueue multiple failure callbacks.
            stop()
            failure()
        }
    }

    // The native downmix expects L R C LFE Ls Rs. AAC 5.1 can start
    // with C, so request a labeled output layout before assuming an index.
    static func audioConverter(from input: AVAudioFormat, rate: Double) -> AVAudioConverter? {
        if input.channelCount == 6, let tag = input.channelLayout?.layoutTag,
           [kAudioChannelLayoutTag_MPEG_5_1_A, kAudioChannelLayoutTag_MPEG_5_1_B,
            kAudioChannelLayoutTag_MPEG_5_1_C, kAudioChannelLayoutTag_MPEG_5_1_D].contains(tag),
           let layout = AVAudioChannelLayout(layoutTag: kAudioChannelLayoutTag_MPEG_5_1_A) {
            let output = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate,
                                       interleaved: true, channelLayout: layout)
            if let converter = AVAudioConverter(from: input, to: output) { return converter }
        }
        if input.channelCount == 2,
           let stereo = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate,
                                      channels: 2, interleaved: true),
           let converter = AVAudioConverter(from: input, to: stereo) {
            return converter
        }
        guard let mono = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate,
                                      channels: 1, interleaved: false),
              let converter = AVAudioConverter(from: input, to: mono) else { return nil }
        if input.channelCount > 1 { converter.downmix = true }
        return converter
    }

    private func transcribeExternal(_ audio: [Float]) -> RemoteAsrResult? {
        #if NANO_CAPTION_QA
        if qaNano { return NanoCaptionAssets.transcribe(audio, language: sourceLanguage) }
        #endif
        if let remoteAsr { return remoteAsr.transcribe(audio) }
        if let coreMlAsr { return coreMlAsr.transcribe(audio) }
        return ggufAsr?.transcribe(audio)
    }

    #if DEBUG
    private func measureAudioSignal(_ samples: UnsafePointer<Float>, frames: Int, channels: Int) {
        for frame in stride(from: 0, to: frames, by: 16) {
            var mono = 0.0
            var power = 0.0
            for channel in 0..<channels {
                let value = Double(samples[frame * channels + channel])
                guard value.isFinite else { continue }
                mono += value
                power += value * value
            }
            mono /= Double(channels)
            signalChannelPower += power / Double(channels)
            signalMonoPower += mono * mono
            signalFrames += 1
        }
        let now = DispatchTime.now().uptimeNanoseconds
        let reportAt = signalReportAt ?? (now + 5_000_000_000)
        signalReportAt = reportAt
        guard now >= reportAt, signalFrames > 0 else { return }
        let channelRMS = sqrt(signalChannelPower / Double(signalFrames))
        let monoRMS = sqrt(signalMonoPower / Double(signalFrames))
        TVEFlightRecorder.shared.record("SPEECH", "audio_signal channel_rms=\(channelRMS) mono_rms=\(monoRMS) channels=\(channels) samples=\(signalFrames)")
        signalReportAt = now + 5_000_000_000
        signalFrames = 0
        signalChannelPower = 0
        signalMonoPower = 0
    }
    #endif

    private func decode(_ packet: TVEAudioTapPacket, _ model: OpaquePointer?, tracedArrival: UInt64?) {
        let decodeStarted = tracedArrival.map { _ in DispatchTime.now().uptimeNanoseconds }
        let pts = CMTimeConvertScale(packet.renderPTS, timescale: 1_000_000, method: .default).value
        let rate = Double(packet.sampleRate)
        guard pts >= 0, pts < Int64.max / 2, (1...8).contains(packet.channels),
              (8_000...192_000).contains(packet.sampleRate), !packet.data.isEmpty else {
            dropPacket(packet, reason: "invalid_packet")
            return
        }
        // Match the recognizer's tolerance for AAC packet rounding at segment boundaries.
        let gap = expectedPTS.map { pts - $0 } ?? 0
        // Recover the legal frame count even on a rounded container timebase.
        let legalFrames: [UInt32]
        switch packet.codecFourCC {
        case kAudioFormatOpus: legalFrames = [120, 240, 480, 960, 1920, 2880]
        case kAudioFormatEnhancedAC3: legalFrames = [256, 512, 768, 1536]
        case kAudioFormatMPEGLayer3: legalFrames = [576, 1152]
        default: legalFrames = []
        }
        let observed = packet.durationSeconds * rate
        let frames = legalFrames.min { abs(Double($0) - observed) < abs(Double($1) - observed) }
        let packetSizeChanged = frames.map { converter?.inputFormat.streamDescription.pointee.mFramesPerPacket != $0 } ?? false
        let reanchor = description != packet.formatDescription || tv_speech_packet_requires_reanchor(gap) != 0
        if reanchor || packetSizeChanged {
            if reanchor && expectedPTS != nil {
                TVEFlightRecorder.shared.record("SPEECH", "audio_reanchor gap_us=\(gap) format_changed=\(description != packet.formatDescription)")
            }
            // AVAudioCompressedBuffer raises an exception for PCM and G.711.
            guard let stream = CMAudioFormatDescriptionGetStreamBasicDescription(packet.formatDescription),
                  stream.pointee.mFormatID == packet.codecFourCC,
                  packet.codecFourCC != kAudioFormatLinearPCM,
                  packet.codecFourCC != kAudioFormatALaw, packet.codecFourCC != kAudioFormatULaw else {
                dropPacket(packet, reason: "unsupported_format")
                return
            }
            if reanchor { tv_speech_reset(model) }
            var input = AVAudioFormat(cmAudioFormatDescription: packet.formatDescription)
            if let frames, stream.pointee.mFramesPerPacket != frames {
                var asbd = stream.pointee
                asbd.mFramesPerPacket = frames
                guard let adjusted = AVAudioFormat(streamDescription: &asbd) else {
                    dropPacket(packet, reason: "unsupported_format")
                    return
                }
                input = adjusted
            }
            converter = Self.audioConverter(from: input, rate: rate)
            guard let converter else {
                dropPacket(packet, reason: "output_format")
                return
            }
            converter.primeMethod = .none
            description = packet.formatDescription
            pendingPTS = nil
            pcmBuffer = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: UInt32(rate / 4))
        }
        guard let converter, let pcm = pcmBuffer else {
            dropPacket(packet, reason: "converter_setup")
            return
        }
        expectedPTS = pts + Int64((packet.durationSeconds * 1_000_000).rounded())
        pcm.frameLength = 0
        let size = packet.data.count
        let unit = AVAudioCompressedBuffer(format: converter.inputFormat, packetCapacity: 1,
                                           maximumPacketSize: size)
        packet.data.copyBytes(to: unit.data.assumingMemoryBound(to: UInt8.self), count: size)
        unit.packetCount = 1
        unit.byteLength = UInt32(size)
        unit.packetDescriptions?.pointee = AudioStreamPacketDescription(
            mStartOffset: 0, mVariableFramesInPacket: 0, mDataByteSize: UInt32(size))
        let input = SingleInput(unit)
        var error: NSError?
        let status = converter.convert(to: pcm, error: &error) { _, request in
            input.take(request)
        }
        guard status != .error else {
            dropPacket(packet, reason: "conversion", code: error?.code ?? 0)
            return
        }
        guard pcm.frameLength > 0, let samples = pcm.floatChannelData?[0] else {
            if pendingPTS == nil { pendingPTS = pts }
            return
        }
        #if DEBUG && targetEnvironment(simulator)
        lock.withLock { samplesOut += Int(pcm.frameLength) }
        #endif
        #if DEBUG
        if Self.logAudioSignal {
            measureAudioSignal(samples, frames: Int(pcm.frameLength), channels: Int(pcm.format.channelCount))
        }
        #endif
        let start = pendingPTS ?? pts
        pendingPTS = nil
        if decodeFailures > 0 {
            CaptionDiagnostics.shared.record("audio_decode_resumed", [
                "epoch": String(packet.sessionID), "revision": String(packet.sourceRevision),
                "pts_us": String(start), "dropped": String(decodeFailures)
            ])
            decodeFailures = 0
        }
        guard let model else { return }
        var result = [Int64](repeating: 0, count: 4)
        let (backlog, renderClock, rightAudio) = lock.withLock {
            let backlog = Int64(seconds * 1_000_000)
            guard timedPhrases, let clock = subtitleClock, let contiguousStart, let inputEnd,
                  packet.renderPTS >= contiguousStart else { return (backlog, Int64(-1), Int64(0)) }
            let elapsed = Int64((DispatchTime.now().uptimeNanoseconds - clock.observed) / 1_000)
            guard elapsed < 250_000 else { return (backlog, Int64(-1), Int64(0)) }
            let end = CMTimeConvertScale(inputEnd, timescale: 1_000_000, method: .default).value
            return (backlog, clock.pts + (clock.advancing ? elapsed : 0), max(0, end - (expectedPTS ?? pts)))
        }
        let text: UnsafePointer<CChar>?
        let pushWallStart = DispatchTime.now().uptimeNanoseconds
        // Keep aggregate decision counts even outside diagnostic captures.
        // The traced entry calls the same decoder and does not retain PCM.
        var timing = TVSpeechTiming()
        func push() -> UnsafePointer<CChar>? {
            tv_speech_set_caption_context(model, renderClock, rightAudio)
            return tv_speech_push_traced(model, samples, Int32(pcm.frameLength), Int32(packet.sampleRate),
                                  Int32(pcm.format.channelCount), 1, start, backlog, &result, &timing)
        }
        // External mode only cuts CPU audio here. The decoder and translation
        // service still serialize their actual Metal calls through AIMetalGate.
        text = usingExternal ? push() : AIMetalGate.lock.withLock { push() }
        if usingExternal {
            guard text != nil else { return }
            let cutReady = DispatchTime.now().uptimeNanoseconds
            var count: Int32 = 0
            guard let prepared = tv_speech_window(model, &count), count > 0 else { return }
            let audio = Array(UnsafeBufferPointer(start: prepared, count: Int(count)))
            let split = String(cString: tv_speech_last_split_reason(model))
            let pause = Int64(tv_speech_last_pause_ms(model))
            let first = tv_speech_phrase_onset(model)
            enqueueExternalWindow(CutWindow(
                audio: audio, result: result, triggerUs: timing.trigger_us,
                start: start, first: first, pause: pause, split: split,
                renderClock: renderClock, backlog: backlog,
                epoch: packet.sessionID, revision: packet.sourceRevision,
                tracedArrival: tracedArrival, decodeStarted: decodeStarted,
                pushWallStart: pushWallStart, cutReady: cutReady
            ))
            return
        }
        let pushEnded = DispatchTime.now().uptimeNanoseconds
        if timing.inference_us > 0 || timing.vad_us > 0 || timing.vad_skipped > 0 {
            lock.withLock {
                vadSkips += Int(timing.vad_skipped)
                if timing.inference_us > 0 {
                    inferenceCalls += 1
                    if text == nil { emptyInferences += 1 }
                }
            }
        }
        // A front-end rejection can have zero inference and VAD cost. Record
        // the decision on the same media axis without retaining any PCM.
        if let tracedArrival, let decodeStarted,
           timing.vad_reason != nil || timing.asr_reason != nil || timing.inference_us > 0 || timing.vad_skipped > 0 {
            var fields: CaptionDiagnostics.Fields = [
                "epoch": String(packet.sessionID), "revision": String(packet.sourceRevision),
                "window_start_us": String(timing.window_start_us), "trigger_us": String(timing.trigger_us),
                "trigger_arrival_ns": String(tracedArrival), "queue_us": String((decodeStarted - tracedArrival) / 1_000),
                "decode_us": String((pushWallStart - decodeStarted) / 1_000), "push_started_ns": String(pushWallStart),
                "push_ended_ns": String(pushEnded), "inference_us": String(timing.inference_us),
                "audio_context": String(timing.audio_context), "vad_us": String(timing.vad_us),
                "vad_skipped": String(timing.vad_skipped), "voiced_ms": String(timing.voiced_ms),
                "vad_run_frames": String(timing.vad_run_frames), "vad_frames": String(timing.vad_frames),
                "quiet_ms": String(timing.quiet_ms), "final_window": String(timing.final),
                "backlog_us": String(backlog), "cue_id": text == nil ? "" : String(result[0])
            ]
            fields["vad_reason"] = timing.vad_reason.map { String(cString: $0) }
            fields["gate_reason"] = tv_speech_gate_reason(model).map { String(cString: $0) }
            let score = tv_speech_score(model)
            if score.content_tokens > 0 {
                fields["content_tokens"] = String(score.content_tokens)
                fields["weak_tokens"] = String(score.weak_tokens)
                fields["content_mean_milli"] = String(score.mean_milli)
                fields["geometric_milli"] = String(score.geometric_milli)
            }
            if score.grade > 0 {
                fields["asr_grade"] = String(score.grade)
                fields["word_units"] = String(score.units)
                fields["word_geometric_milli"] = String(score.word_geometric_milli)
                fields["word_p20_milli"] = String(score.p20_milli)
                fields["aligned_units"] = String(score.aligned)
                fields["vad_hits"] = String(score.vad_hits)
                fields["max_stall"] = String(score.max_stall)
                fields["accepted_segments"] = String(score.accepted_segments)
                fields["rejected_segments"] = String(score.rejected_segments)
                fields["worst_segment_milli"] = String(score.worst_segment_milli)
                fields["rejection"] = score.rejection.map { String(cString: $0) }
            }
            fields["enhancement_model"] = tv_speech_enhancement_model(model).map { String(cString: $0) }
            fields["enhancement"] = tv_speech_enhancement(model).map { String(cString: $0) }
            fields["enhancement_us"] = String(tv_speech_enhancement_us(model))
            fields["review_us"] = String(tv_speech_review_us(model))
            fields["schedule"] = tv_speech_schedule(model).map { String(cString: $0) }
            fields["attempts"] = String(tv_speech_attempts(model))
            fields["asr_reason"] = timing.asr_reason.map { String(cString: $0) }
            if timing.vad_peak_milli >= 0 { fields["vad_peak_milli"] = String(timing.vad_peak_milli) }
            if timing.asr_confidence_milli >= 0 { fields["asr_confidence_milli"] = String(timing.asr_confidence_milli) }
            if timing.asr_no_speech_milli >= 0 { fields["asr_no_speech_milli"] = String(timing.asr_no_speech_milli) }
            CaptionDiagnostics.shared.record("speech_inference", fields)
        }
        let pushCostMs = (pushEnded - pushWallStart) / 1_000_000
        if let text {
            deliverLocal(model, text, result, costMs: pushCostMs, backlog: backlog)
        } else if pushCostMs >= 300 {
            TVEFlightRecorder.shared.record("SPEECH", "asr_empty cost_ms=\(pushCostMs) backlog_ms=\(backlog / 1_000)")
        }
    }

    private func deliverLocal(_ model: OpaquePointer, _ text: UnsafePointer<CChar>, _ span: [Int64],
                              costMs: UInt64, backlog: Int64) {
        // Read every completed cue before the next packet or a discontinuity.
        // Only the first cue owns the inference cost.
        var result = span
        var pushCostMs = costMs
        var pendingCue: UnsafePointer<CChar>? = text
        while let current = pendingCue {
            defer {
                pendingCue = tv_speech_pop_ready(model, &result)
                pushCostMs = 0
            }
            guard let value = String(validatingCString: current) else { continue }
            guard lock.withLock({
                guard !stopped else { return false }
                totalCues += 1
                return true
            }) else { return }
            #if DEBUG && targetEnvironment(simulator)
            lock.withLock { results += 1 }
            #endif
            var cue = result
            cue.append(tv_speech_phrase_onset(model))
            cue.append(Int64(tv_speech_last_pause_ms(model)))
            cue.append(Int64(bitPattern: tv_speech_last_speaker(model)))
            cue.append(Int64(tv_speech_cue_grade(model)))
            let splitReason = String(cString: tv_speech_last_split_reason(model))
            let detectedLang = String(cString: tv_speech_language(model))
            let stage = result[3] == 1 ? "final" : "partial"
            if result[3] == 1 || pushCostMs >= 300 {
                TVEFlightRecorder.shared.record("SPEECH", "asr_cue stage=\(stage) cue_id=\(result[0]) len=\(value.count) cost_ms=\(pushCostMs) backlog_ms=\(backlog / 1_000) split=\(splitReason) lang=\(detectedLang)")
            }
            deliver(value, cue, DispatchTime.now().uptimeNanoseconds, detectedLang, splitReason)
        }
    }
}

// AVAudioConverter consumes this input synchronously, possibly in multiple calls.
private final class SingleInput: @unchecked Sendable {
    var unit: AVAudioCompressedBuffer?
    init(_ unit: AVAudioCompressedBuffer) { self.unit = unit }
    func take(_ status: UnsafeMutablePointer<AVAudioConverterInputStatus>) -> AVAudioBuffer? {
        defer { unit = nil }
        status.pointee = unit == nil ? .noDataNow : .haveData
        return unit
    }
}

@MainActor
final class SpeechCaptions {
    static var options: [(language: String, title: String)] {
        ["zh-Hans", "zh-Hant", "en", "ja", "es", "ko", "de", "fr", "it"].map { tag in
            (tag, Locale(identifier: tag).localizedString(forIdentifier: tag) ?? tag)
        }
    }
    static let languages = options.map { $0.language } + ["auto"]
    var detected: ((String) -> Void)?
    private let engine: TVEnginePlayer
    private var pipe: SpeechPipe?
    var remoteErrorKind: RemoteAsrErrorKind { pipe?.remoteErrorKind ?? .none }
    private var semanticClassifier: SemanticBoundaryClassifier?
    #if DEBUG && targetEnvironment(simulator)
    private(set) var lag: Int64?
    var metrics: String { pipe?.metrics ?? "off" }
    #endif
    private var task: Task<Void, Never>?
    private var wake: Task<Void, Never>?
    private var dirty = false

    // Coalesce ASR and translation completions while a clock request is busy.
    func refresh() {
        dirty = true
        wake?.cancel()
    }

    private func wait(_ milliseconds: Int) async {
        guard !dirty, !Task.isCancelled else { return }
        let timer = Task<Void,Never> { try? await Task.sleep(for: .milliseconds(milliseconds)) }
        wake = timer
        await timer.value
        wake = nil
    }
    var update: ((CoreReply?) -> Void)?
    // Updated only after the renderer accepts a speech row on this binding.
    var displayedUntilUs: Int64?
    var invalidated: ((Bool) -> Void)?
    var recognitionReady: ((UInt32) -> Void)?
    var finalCue: ((CoreReply) -> Void)?
    private(set) var recognizedPTS: Int64?

    func audioRange() -> (start: Double, end: Double)? { pipe?.audioRange() }

    func recordCost(_ generation: UInt64, _ ms: Int32) { pipe?.recordCost(generation, ms) }
    func arrival(at onset: Int64) -> UInt64? { pipe?.arrival(at: onset) }

    // Remove 1-5 word (or 2-6 CJK char) overlap duplicated across forced-cut
    // window boundaries for both built-in Whisper and external ASR models.
    nonisolated private static func trimBoundaryOverlap(_ text: String, onsetUs: Int64,
                                                        previous: (text: String, endUs: Int64, forced: Bool)?) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let prev = previous, prev.forced, onsetUs <= prev.endUs + 600_000 else {
            return trimmed
        }
        let punct = CharacterSet.punctuationCharacters.union(.whitespacesAndNewlines)
        let prevTrimmed = prev.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let prevEndsSentence = prevTrimmed.last.map { ".!?\u{3002}\u{FF01}\u{FF1F}\u{2026}".contains($0) } ?? false
        let prevWords = prevTrimmed.split(whereSeparator: \.isWhitespace).map(String.init)
        let currWords = trimmed.split(whereSeparator: \.isWhitespace).map(String.init)
        if prevWords.count >= 2 && currWords.count >= 2 {
            let norm: (String) -> String = { $0.trimmingCharacters(in: punct).lowercased() }
            let pNorm = prevWords.map(norm)
            let cNorm = currWords.map(norm)
            let maxK = min(5, min(pNorm.count, cNorm.count - 1))
            if maxK >= 1 {
                for k in stride(from: maxK, through: 1, by: -1) {
                    if Array(pNorm.suffix(k)) == Array(cNorm.prefix(k)) {
                        if k == 1 {
                            let w = cNorm[0]
                            let startsUpper = currWords[0].first?.isUppercase == true
                            if prevEndsSentence || startsUpper || w.count < 4 || (cNorm.count > 1 && cNorm[1] == w) {
                                continue
                            }
                        }
                        var rest = currWords.dropFirst(k).joined(separator: " ")
                        rest = rest.trimmingCharacters(in: CharacterSet(charactersIn: ",;: ").union(.whitespaces))
                        if let firstOrig = trimmed.first, firstOrig.isUppercase,
                           let firstRest = rest.first, firstRest.isLowercase {
                            rest = firstRest.uppercased() + rest.dropFirst()
                        }
                        return rest
                    }
                }
            }
            return trimmed
        }
        // CJK / no-space scripts: trim 2..6 overlapping prefix characters.
        let pChars = Array(prevTrimmed.trimmingCharacters(in: punct))
        let cChars = Array(trimmed)
        let maxC = min(6, min(pChars.count, cChars.count - 2))
        if maxC >= 2 {
            for k in stride(from: maxC, through: 2, by: -1) {
                if pChars.suffix(k).elementsEqual(cChars.prefix(k)) {
                    return String(cChars.dropFirst(k)).trimmingCharacters(in: .whitespacesAndNewlines)
                }
            }
        }
        return trimmed
    }

    init(_ engine: TVEnginePlayer, core: CoreBridge, worker: DispatchQueue,
         key: [String:UInt64], language: String, route: String?, measure: Bool) {
        self.engine = engine
        // Preview is tied to the selected source, not to a startup delay.
        let buffered = engine.liveCaptionPreroll || (key["source_revision"] ?? 0) != 0
        let calibrating = engine.liveAudioDelay == .calibration
        let lookahead: Double
        switch engine.liveAudioDelay {
        case .off: lookahead = buffered ? 4 : 0
        case .fixed(let milliseconds): lookahead = Double(milliseconds) / 1_000
        case .calibration: lookahead = 10
        case .translation: lookahead = 15
        }
        let sid = key["epoch"]!
        let revision = key["source_revision"]!
        worker.async {
            _ = try? core.call(["kind":"subtitles","input":["action":"bind","binding":key]])
        }
        // The automatic startup budget is a deadline, not guaranteed preview audio.
        let prerollMs: Int32
        if case .fixed(let milliseconds) = engine.liveAudioDelay { prerollMs = Int32(clamping: milliseconds) }
        else { prerollMs = 0 }
        let measurePreview: Bool
        if case .translation = engine.liveAudioDelay {
            measurePreview = buffered
        } else { measurePreview = false }
        let classifier = SemanticBoundaryClassifier()
        self.semanticClassifier = classifier
        var lastFinalCue: (text: String, endUs: Int64, forced: Bool)?
        let audio = SpeechPipe(language: language, route: route, timedPhrases: buffered, lookahead: lookahead,
                               prerollMs: prerollMs, measure: measure) { [weak self] body, span, readyAt, detected, splitReason in
            worker.async { [weak self] in
                var text: String
                switch language {
                case "zh-Hans": text = body.applyingTransform(StringTransform("Traditional-Simplified"), reverse: false) ?? body
                case "zh-Hant": text = body.applyingTransform(StringTransform("Simplified-Traditional"), reverse: false) ?? body
                default: text = body
                }
                if buffered && span[3] != 1 { return }
                let onset = span[4] > 0 ? max(span[0], min(span[4], span[1] - 1)) : span[0]
                let forced = splitReason == "window_limit" || splitReason == "window_short_pause"
                var semanticHint: String?
                if span[3] == 1 {
                    let prevText = lastFinalCue?.text
                    let rawText = text
                    text = Self.trimBoundaryOverlap(rawText, onsetUs: onset, previous: lastFinalCue)
                    lastFinalCue = (rawText, span[1], forced)
                    if text.isEmpty { return }
                    if let classifier {
                        semanticHint = classifier.classify(previous: prevText, current: text)
                    }
                }
                let pauseMs = span.count > 5 ? max(0, span[5]) : 0
                let speaker = span.count > 6 ? UInt64(bitPattern: span[6]) : 0
                let grade = span.count > 7 ? span[7] : 0
                let rawCueLang = (!detected.isEmpty && detected != "auto") ? detected : language
                let cueLang = (rawCueLang == "auto" || SpeechCaptions.languages.contains(rawCueLang) || rawCueLang == "zh")
                    ? rawCueLang : "auto"
                CaptionDiagnostics.shared.record("recognition", [
                    "epoch": String(sid), "revision": String(revision), "cue_id": String(span[0]),
                    "segment_start_us": String(span[0]), "estimated_voice_onset_us": String(span[4]),
                    "speech_start_us": String(onset), "speech_end_us": String(span[1]),
                    "pause_ms": String(pauseMs), "split_reason": splitReason,
                    "speaker": speaker > 0 ? String(speaker) : "unknown",
                    "stage": span[3] == 1 ? "final" : "partial",
                    "ready_ns": String(readyAt), "language": cueLang, "text": text
                ])
                var input: [String:Any] = ["action":buffered ? "cue" : "speech","binding":key,"language":cueLang,
                    "id":span[0],"start_us":onset,"end_us":span[1],"revision":span[2],
                    "pause_ms":Int(pauseMs), "cue_grade":grade,"readable_preview":buffered,
                    "stage":span[3] == 1 ? "final" : "partial","text":text]
                if forced {
                    input["continues"] = true
                }
                if let semanticHint {
                    input["semantic_hint"] = semanticHint
                }
                if buffered && speaker > 0 {
                    input["speaker"] = speaker
                }
                let result = try? core.call(["kind":"subtitles","input":input])
                if let drops = result?.speech_drops {
                    CaptionDiagnostics.shared.speechDrops(drops, epoch: sid, revision: revision)
                }
                CaptionDiagnostics.shared.record("recognition_submission", [
                    "epoch": String(sid), "revision": String(revision), "cue_id": String(span[0]),
                    "cue_revision": String(span[2]), "status": result?.status ?? "no_reply"
                ])
                if let result {
                    Task { @MainActor [weak self] in
                        guard let self else { return }
                        // A provisional language is valid only for this cue.
                        if language == "auto" && grade <= 1 { self.detected?(detected) }
                        if span[3] == 1 && result.status == "ready" {
                            self.recognizedPTS = max(self.recognizedPTS ?? onset, onset)
                            self.finalCue?(result)
                        }
                        if buffered && span[3] == 1 && result.status == "ready",
                           let arrived = self.arrival(at: onset), arrived < readyAt {
                            self.recognitionReady?(UInt32(clamping: (readyAt - arrived) / 1_000_000))
                        }
                        self.refresh()
                    }
                }
            }
        } failure: { [weak self] in
            TVEFlightRecorder.shared.record("SPEECH", "failed epoch=\(sid) rev=\(revision)")
            CaptionDiagnostics.shared.record("recognition_failed", ["epoch": String(sid), "revision": String(revision)])
            Task { @MainActor in self?.invalidated?(true) }
        }
        pipe = audio
        let receive: @Sendable (TVEAudioTapPacket, Bool) -> Void = { packet, preview in
            if packet.sessionID == sid && packet.sourceRevision == revision {
                audio.submit(packet, preview: preview)
            }
        }
        engine.onAudioPacket = { receive($0, false) }
        if buffered { engine.onPreviewAudioPacket = { receive($0, true) } }
        task = Task { [weak self] in
            var sequence: UInt64 = 0
            var previous: Int64?
            var releasedForInputStall = false
            let startupObservationBegan = DispatchTime.now().uptimeNanoseconds
            #if SPEECH_PAUSE_QA
            var lastSample: (time: UInt64, playing: Bool)?
            #endif
            while !Task.isCancelled {
                self?.dirty = false
                var delay = 100
                let clock = engine.currentRenderClock()
                guard engine.sessionGeneration == key["session"], clock.sessionID == sid,
                      clock.sourceRevision == revision else { self?.invalidated?(false); return }
                let playing = engine.state == .playing && clock.isPlaying
                audio.observePlayback(position: playing ? clock.seconds : nil)
                let priming = buffered && (engine.state == .preparing || engine.state == .playing) && !clock.isPlaying && previous == nil
                let timestamp: CMTime? = priming ? clock.previewOrigin : clock.renderTime
                let subtitleClock: Int64? = timestamp.flatMap { time in
                    time.isNumeric && (playing || priming)
                        ? CMTimeConvertScale(time, timescale: 1_000_000, method: .default).value : nil
                }
                audio.observeSubtitleClock(subtitleClock, advancing: playing)
                #if SPEECH_PAUSE_QA
                if SemanticPlaybackQA.active, let subtitleClock {
                    let now = DispatchTime.now().uptimeNanoseconds
                    if lastSample?.playing != playing || now - (lastSample?.time ?? 0) >= 100_000_000 {
                        lastSample = (now, playing)
                        CaptionDiagnostics.shared.record("subtitle_clock", [
                            "sample_ns": String(now), "clock_us": String(subtitleClock), "playing": String(playing)
                        ])
                    }
                }
                #endif
                if (playing || priming) && clock.renderTime.isNumeric {
                    let timestamp = priming ? clock.previewOrigin ?? clock.renderTime : clock.renderTime
                    let pos = CMTimeConvertScale(timestamp, timescale: 1_000_000, method: .default).value
                    if let previous, pos < previous { self?.invalidated?(false); return }
                    if playing {
                        previous = pos
                        if measurePreview { audio.observePreview(position: timestamp.seconds) }
                    }
                    sequence += 1
                    let n = sequence
                    var startupProbe: (elapsed: Int64, audioEnd: Int64?, videoEnd: Int64?, expectsVideo: Bool?)?
                    if priming, engine.requiresCaptionStartup {
                        let elapsed = Int64((DispatchTime.now().uptimeNanoseconds - startupObservationBegan) / 1_000_000)
                        let audioEnd = audio.audioRange().flatMap {
                            Int64(exactly: ($0.end * 1_000_000).rounded())
                        }
                        let videoEnd: Int64? = clock.bufferedVideoEnd.flatMap {
                            $0.isNumeric ? CMTimeConvertScale($0, timescale: 1_000_000, method: .default).value : nil
                        }
                        startupProbe = (elapsed, audioEnd, videoEnd, clock.expectsVideo)
                    }
                    let probe = startupProbe
                    let reply: CoreReply? = await withCheckedContinuation { continuation in
                        worker.async {
                            var input: [String:Any] = ["action":"clock","binding":key,"sequence":n,
                                                       "running":playing,"preroll":priming,"calibrating":calibrating,"position_us":pos]
                            if let probe {
                                var sample: [String: Any] = ["elapsed_ms": probe.elapsed]
                                if let audioEnd = probe.audioEnd { sample["audio_end_us"] = audioEnd }
                                if let videoEnd = probe.videoEnd { sample["video_end_us"] = videoEnd }
                                if let expectsVideo = probe.expectsVideo { sample["expects_video"] = expectsVideo }
                                input["startup_probe"] = sample
                            }
                            let result = try? core.call(["kind":"subtitles","input":input])
                            if let drops = result?.speech_drops {
                                CaptionDiagnostics.shared.speechDrops(drops, epoch: sid, revision: revision)
                            }
                            continuation.resume(returning: result)
                        }
                    }
                    guard !Task.isCancelled else { return }
                    let latest = engine.currentRenderClock()
                    guard latest.sessionID == sid, latest.sourceRevision == revision,
                          engine.sessionGeneration == key["session"] else { self?.invalidated?(false); return }
                    guard reply?.rows != nil else { self?.invalidated?(true); return }
                    if priming {
                        if !engine.requiresCaptionStartup, measurePreview, !releasedForInputStall, !latest.isPlaying,
                           engine.state == .preparing, case .translation = engine.liveAudioDelay,
                           audio.startupInputStalled() {
                            releasedForInputStall = true
                            TVEFlightRecorder.shared.record("SPEECH", "preroll_release reason=input_stalled epoch=\(sid) rev=\(revision)")
                            engine.releaseTranslationPreroll(stabilizing: false)
                        }
                        self?.update?(!latest.isPlaying ? reply : nil)
                        await self?.wait(40)
                        continue
                    }
                    guard latest.isPlaying, engine.state == .playing, latest.renderTime.isNumeric,
                          latest.seconds.isFinite, latest.seconds >= Double(pos) / 1_000_000 - 0.000001 else {
                        self?.update?(nil)
                        await self?.wait(10)
                        continue
                    }
                    if let next = reply?.next_us, latest.seconds * 1_000_000 >= Double(next) {
                        // The polled successor may never reach the screen.
                        if let end = self?.displayedUntilUs, latest.seconds * 1_000_000 >= Double(end) {
                            self?.update?(nil)
                        }
                        await self?.wait(1)
                        continue
                    }
                    #if DEBUG && targetEnvironment(simulator)
                    self?.lag = reply?.speech_end_us.map { Int64(latest.seconds * 1_000_000) - $0 }
                    #endif
                    self?.update?(reply)
                    let displayedUntilUs = self?.displayedUntilUs
                    let nowUs = Int64(latest.seconds * 1_000_000)
                    let deadline = min(reply?.next_us ?? .max, displayedUntilUs ?? .max)
                    // Match Android's cadence. A cue can stay on screen while
                    // neither the timeline nor the visible caption needs work.
                    // ASR and translation completions wake the clock separately.
                    delay = 150
                    if deadline != .max {
                        let remaining = deadline - nowUs
                        let cap: Int64 = remaining <= 250_000 ? 33 : 150
                        delay = Int(max(1, min(cap, (remaining + 999) / 1_000)))
                    }
                } else { self?.update?(nil) }
                await self?.wait(delay)
            }
        }
    }

    func stop() {
        engine.onPreviewAudioPacket = nil
        engine.onAudioPacket = nil
        task?.cancel()
        wake?.cancel()
        pipe?.stop()
        pipe = nil
        semanticClassifier?.retire()
        semanticClassifier = nil
        invalidated = nil
        recognitionReady = nil
        update = nil
    }
}

#if NANO_CAPTION_QA
enum NanoCaptionAssets {
    static let cached = Task.detached(priority: .utility) {
        let folder = URL.cachesDirectory.appending(path: "IPTV/NanoQA")
        let start = DispatchTime.now().uptimeNanoseconds
        let models = try await CoherePipeline.loadModels(
            encoderDir: folder, decoderDir: folder, vocabDir: folder,
            model: .transcribe2Nano, computeUnits: .cpuAndNeuralEngine,
            alignmentComputeUnits: .cpuAndNeuralEngine)
        TVEFlightRecorder.shared.record("SPEECH", "nano_ready load_ms=\((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)")
        return models
    }

    static func prewarm() async { _ = try? await cached.value }

    private final class Response: @unchecked Sendable {
        let done = DispatchSemaphore(value: 0)
        var result: RemoteAsrResult?
    }

    static func transcribe(_ audio: [Float], language: String) -> RemoteAsrResult? {
        let response = Response()
        Task.detached {
            defer { response.done.signal() }
            let start = DispatchTime.now().uptimeNanoseconds
            let models = try await cached.value
            let hint = CohereAsrConfig.Language(rawValue: language.hasPrefix("zh-") ? "zh" : language)
            let output = try await CoherePipeline().transcribeLong(audio: audio, models: models, language: hint)
            response.result = RemoteAsrResult(text: output.cappedWindows == 0 ? output.text : "",
                detectedLanguage: language, elapsedUs: Int64((DispatchTime.now().uptimeNanoseconds - start) / 1000),
                onsetUs: Int64((output.wordTimings?.first?.startTime ?? 0) * 1_000_000),
                endUs: output.wordTimings?.last.map { Int64($0.endTime * 1_000_000) })
        }
        response.done.wait()
        return response.result
    }
}
#endif
