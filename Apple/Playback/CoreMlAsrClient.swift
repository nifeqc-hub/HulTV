import CoreML
import FluidAudio
import Foundation
import TVEngineKit

enum CoreMlAsrPack: String, CaseIterable, Identifiable, Sendable {
    case cohereNano = "cohere_nano_coreml"
    case cohere2B = "cohere_2b_coreml"
    case parakeetTdtV3 = "parakeet_tdt_v3_coreml"
    case nemotron35 = "nemotron_35_coreml"

    var id: String { rawValue }

    var displayName: String {
        switch self {
        case .cohereNano: return "Cohere Transcribe 2 Nano (ANE) - 602 MB"
        case .cohere2B: return "Cohere Transcribe 2 (2B ANE) - 3.9 GB"
        case .parakeetTdtV3: return "Parakeet TDT v3 (ANE) - 640 MB"
        case .nemotron35: return "Nemotron 3.5 Lite (ANE) - 664 MB"
        }
    }

    var minRamGB: Int {
        switch self {
        case .cohere2B: return 8
        case .cohereNano, .parakeetTdtV3, .nemotron35: return 4
        }
    }

    var supportedOnDevice: Bool { OfflineTranslator.deviceRamGB >= minRamGB }

    var directory: URL {
        URL.cachesDirectory
            .appendingPathComponent("asr-coreml", isDirectory: true)
            .appendingPathComponent(rawValue, isDirectory: true)
    }

    var modelDirectory: URL {
        switch self {
        case .cohereNano:
            return directory.appendingPathComponent(Repo.cohereTranscribe2NanoCoreml.folderName, isDirectory: true)
        case .cohere2B:
            return directory.appendingPathComponent(Repo.cohereTranscribe2Coreml.folderName, isDirectory: true)
        case .parakeetTdtV3:
            return directory.appendingPathComponent(Repo.parakeetV3.folderName, isDirectory: true)
        case .nemotron35:
            return directory
        }
    }

    private var readyMarker: URL { directory.appendingPathComponent(".ready") }

    var installed: Bool {
        FileManager.default.fileExists(atPath: readyMarker.path)
    }

    func supportsLanguage(_ language: String) -> Bool {
        if language.isEmpty || language == "auto" {
            return self == .cohereNano || self == .cohere2B || self == .nemotron35
        }
        switch self {
        case .cohereNano, .cohere2B, .nemotron35:
            return true
        case .parakeetTdtV3:
            return ["en", "es", "fr", "de", "it"].contains(language)
        }
    }

    func markReady() throws {
        try Data("ok\n".utf8).write(to: readyMarker, options: .atomic)
    }
}

enum CoreMlAsrModelStore {
    private static let selectedKey = "speech.coreml.pack"

    static var selected: CoreMlAsrPack? {
        get {
            guard let raw = UserDefaults.standard.string(forKey: selectedKey),
                  let pack = CoreMlAsrPack(rawValue: raw),
                  pack.installed else { return nil }
            return pack
        }
        set {
            UserDefaults.standard.set(newValue?.rawValue ?? "", forKey: selectedKey)
        }
    }

    static func activeForLanguage(_ language: String) -> CoreMlAsrPack? {
        guard let pack = selected, pack.supportsLanguage(language) else { return nil }
        return pack
    }

    static func warmupSelectedIfInstalled() {
        guard let pack = selected, pack.installed else { return }
        Task.detached(priority: .utility) {
            await CoreMlAsrSessionCache.shared.warmup(pack)
        }
    }

    static func remove(_ pack: CoreMlAsrPack) {
        if selected == pack { selected = nil }
        Task { await CoreMlAsrSessionCache.shared.evict(pack) }
        try? FileManager.default.removeItem(at: pack.directory)
        if pack == .parakeetTdtV3 {
            let legacy = pack.directory.deletingLastPathComponent()
                .appendingPathComponent(Repo.parakeetV3.folderName, isDirectory: true)
            try? FileManager.default.removeItem(at: legacy)
        } else if pack == .nemotron35 {
            try? FileManager.default.removeItem(at: pack.modelDirectory)
        }
    }

    static func install(_ pack: CoreMlAsrPack, progress: @escaping @Sendable (Int) -> Void = { _ in }) async throws {
        let fm = FileManager.default
        try fm.createDirectory(at: pack.directory, withIntermediateDirectories: true)
        if pack.installed {
            selected = pack
            progress(100)
            Task.detached(priority: .utility) {
                await CoreMlAsrSessionCache.shared.warmup(pack)
            }
            return
        }
        switch pack {
        case .cohereNano:
            try await ModelHub.download(.cohereTranscribe2NanoCoreml, to: pack.directory) { p in
                let pct = Int(max(0, min(99, (p.fractionCompleted * 100).rounded())))
                progress(pct)
            }
        case .cohere2B:
            try await ModelHub.download(.cohereTranscribe2Coreml, to: pack.directory) { p in
                let pct = Int(max(0, min(99, (p.fractionCompleted * 100).rounded())))
                progress(pct)
            }
        case .parakeetTdtV3:
            _ = try await AsrModels.download(to: pack.modelDirectory, version: .v3) { p in
                let pct = Int(max(0, min(99, (p.fractionCompleted * 100).rounded())))
                progress(pct)
            }
        case .nemotron35:
            _ = try await NemotronTranscribeLiteModels.downloadAndLoad(computeUnits: .cpuAndNeuralEngine) { p in
                let pct = Int(max(0, min(99, (p.fractionCompleted * 100).rounded())))
                progress(pct)
            }
        }
        try Task.checkCancellation()
        try pack.markReady()
        selected = pack
        progress(100)
        // Warm Core ML / ANE plan cache in the background right after download
        // so the first live playback session does not hit the cold-compile timeout.
        Task.detached(priority: .utility) {
            await CoreMlAsrSessionCache.shared.warmup(pack)
        }
    }
}

private actor CoreMlAsrSessionCache {
    static let shared = CoreMlAsrSessionCache()

    private var cohereModels: CoherePipeline.LoadedModels?
    private var coherePack: CoreMlAsrPack?
    private var parakeetManager: AsrManager?
    private var nemotronManager: NemotronTranscribeLiteManager?

    func warmup(_ pack: CoreMlAsrPack) async {
        guard pack.installed else { return }
        switch pack {
        case .cohereNano, .cohere2B:
            _ = try? await loadCohere(pack: pack, from: pack.modelDirectory)
        case .parakeetTdtV3:
            _ = try? await loadParakeet(from: pack.modelDirectory)
        case .nemotron35:
            _ = try? await loadNemotron()
        }
    }

    func evict(_ pack: CoreMlAsrPack) {
        switch pack {
        case .cohereNano, .cohere2B:
            if coherePack == pack {
                cohereModels = nil
                coherePack = nil
            }
        case .parakeetTdtV3: parakeetManager = nil
        case .nemotron35: nemotronManager = nil
        }
    }

    func loadCohere(pack: CoreMlAsrPack, from dir: URL) async throws -> CoherePipeline.LoadedModels {
        parakeetManager = nil
        nemotronManager = nil
        if let cohereModels, coherePack == pack { return cohereModels }
        cohereModels = nil
        coherePack = nil
        let start = DispatchTime.now().uptimeNanoseconds
        let model: CohereAsrConfig.Model = pack == .cohere2B ? .transcribe2 : .transcribe2Nano
        let loaded = try await CoherePipeline.loadModels(
            encoderDir: dir, decoderDir: dir, vocabDir: dir,
            model: model, computeUnits: .cpuAndNeuralEngine,
            alignmentComputeUnits: .cpuAndNeuralEngine
        )
        TVEFlightRecorder.shared.record(
            "SPEECH", "cohere_ane_ready pack=\(pack.rawValue) load_ms=\((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)")
        cohereModels = loaded
        coherePack = pack
        return loaded
    }

    func loadParakeet(from dir: URL) async throws -> AsrManager {
        cohereModels = nil
        nemotronManager = nil
        if let parakeetManager { return parakeetManager }
        let start = DispatchTime.now().uptimeNanoseconds
        let models = try await AsrModels.load(from: dir, version: .v3)
        let manager = AsrManager(config: .default)
        try await manager.loadModels(models)
        TVEFlightRecorder.shared.record(
            "SPEECH", "parakeet_ane_ready load_ms=\((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)")
        parakeetManager = manager
        return manager
    }

    func loadNemotron() async throws -> NemotronTranscribeLiteManager {
        cohereModels = nil
        parakeetManager = nil
        if let nemotronManager { return nemotronManager }
        let start = DispatchTime.now().uptimeNanoseconds
        let models = try await NemotronTranscribeLiteModels.downloadAndLoad(computeUnits: .cpuAndNeuralEngine)
        let manager = NemotronTranscribeLiteManager(models: models)
        TVEFlightRecorder.shared.record(
            "SPEECH", "nemotron_ane_ready load_ms=\((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)")
        nemotronManager = manager
        return manager
    }
}

final class CoreMlAsrDecoder: @unchecked Sendable {
    private final class WindowResult: @unchecked Sendable {
        let done = DispatchSemaphore(value: 0)
        let started = DispatchTime.now().uptimeNanoseconds
        var text = ""
        var rawLength = 0
        var capped = false
        var onsetOffsetUs: Int64 = 0
        var spokenEndOffsetUs: Int64?
        var ok = false
        var elapsedUs: Int64 = 0
    }

    private let pack: CoreMlAsrPack
    private let languageHint: String
    private let cache = CoreMlAsrSessionCache.shared
    private let langLock = NSLock()
    private var activeLanguage: String
    private var mismatchCandidate = ""
    private var mismatchStreak = 0

    init(pack: CoreMlAsrPack, language: String) {
        self.pack = pack
        self.languageHint = language
        self.activeLanguage = language
    }

    func prepare() -> Bool {
        let result = runInference(audio: nil)
        return result.done.wait(timeout: .now() + .seconds(28)) == .success && result.ok
    }

    private static func inferNonLatinScript(_ text: String) -> String? {
        var kana = 0
        var hangul = 0
        var han = 0
        for scalar in text.unicodeScalars {
            let v = scalar.value
            if (0x3040...0x30FF).contains(v) || (0x31F0...0x31FF).contains(v) || (0xFF66...0xFF9F).contains(v) {
                kana += 1
            } else if (0xAC00...0xD7AF).contains(v) || (0x1100...0x11FF).contains(v) {
                hangul += 1
            } else if (0x4E00...0x9FFF).contains(v) || (0x3400...0x4DBF).contains(v) {
                han += 1
            }
        }
        if kana >= 2 { return "ja" }
        if hangul >= 2 { return "ko" }
        if han >= 3 { return "zh" }
        return nil
    }

    private func resolveDetectedLanguage(for text: String, usedHint: String) -> String {
        guard let scriptLang = Self.inferNonLatinScript(text) else {
            langLock.withLock {
                mismatchCandidate = ""
                mismatchStreak = 0
            }
            return usedHint
        }
        let normalizedUsed = usedHint.hasPrefix("zh-") ? "zh" : usedHint
        if normalizedUsed == scriptLang {
            langLock.withLock {
                mismatchCandidate = ""
                mismatchStreak = 0
            }
            return usedHint
        }
        // Only auto-correct away from auto or Latin hints (e.g. a bogus "eng" HLS audio track tag).
        let canAutoSwitch = normalizedUsed == "auto" || ["en", "es", "fr", "de", "it"].contains(normalizedUsed)
        if canAutoSwitch {
            let switched: String? = langLock.withLock {
                if mismatchCandidate == scriptLang {
                    mismatchStreak += 1
                } else {
                    mismatchCandidate = scriptLang
                    mismatchStreak = 1
                }
                if normalizedUsed == "auto" || mismatchStreak >= 2 {
                    let prev = activeLanguage
                    activeLanguage = scriptLang
                    mismatchCandidate = ""
                    mismatchStreak = 0
                    return prev != scriptLang ? prev : nil
                }
                return nil
            }
            if let prev = switched {
                TVEFlightRecorder.shared.record("SPEECH", "coreml_lang_self_correct from=\(prev) to=\(scriptLang)")
            }
            return scriptLang
        }
        return usedHint
    }

    private static func recoverCappedTranscript(_ cleaned: String) -> String {
        guard !cleaned.isEmpty else { return "" }
        let chars = Array(cleaned)
        // Strip trailing repeated unit loops (length 1..24 chars repeated >= 3 times).
        var end = chars.count
        var trimmed = true
        while trimmed && end >= 6 {
            trimmed = false
            let maxUnit = min(24, end / 3)
            for unit in 1...maxUnit {
                let tail = chars[(end - unit)..<end]
                var reps = 1
                var pos = end - unit * 2
                while pos >= 0 && Array(chars[pos..<(pos + unit)]) == Array(tail) {
                    reps += 1
                    pos -= unit
                }
                if reps >= 3 {
                    // Keep at most one occurrence if there is meaningful text before the loop.
                    let loopStart = end - reps * unit
                    end = loopStart > 0 ? loopStart : 0
                    trimmed = true
                    break
                }
            }
        }
        let recovered = String(chars[0..<end]).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !recovered.isEmpty else { return "" }
        // Reject pure low-entropy spam if a loop still dominates.
        let uniqueScalars = Set(recovered.unicodeScalars.filter { !CharacterSet.whitespacesAndNewlines.contains($0) })
        if recovered.count >= 10 && uniqueScalars.count <= 2 {
            return ""
        }
        return recovered
    }

    func transcribe(_ audio: [Float]) -> RemoteAsrResult? {
        let usedHint = langLock.withLock { activeLanguage }
        let result = runInference(audio: audio, hint: usedHint)
        guard result.done.wait(timeout: .now() + .seconds(5)) == .success, result.ok else { return nil }
        let baseCleaned = RemoteAsrClient.cleanTranscript(result.text)
        let cleaned = result.capped ? Self.recoverCappedTranscript(baseCleaned) : baseCleaned
        let resolvedLang = resolveDetectedLanguage(for: cleaned, usedHint: usedHint)
        return RemoteAsrResult(text: cleaned,
                               detectedLanguage: resolvedLang, elapsedUs: result.elapsedUs,
                               onsetUs: result.onsetOffsetUs, endUs: result.spokenEndOffsetUs,
                               capped: result.capped, rawLength: result.rawLength)
    }

    private func runInference(audio: [Float]?, hint: String? = nil) -> WindowResult {
        let res = WindowResult()
        let pack = self.pack
        let resolvedHint = hint ?? langLock.withLock { activeLanguage }
        let cache = self.cache
        Task.detached {
            defer {
                res.elapsedUs = Int64((DispatchTime.now().uptimeNanoseconds - res.started) / 1_000)
                res.done.signal()
            }
            do {
                switch pack {
                case .cohereNano, .cohere2B:
                    let models = try await cache.loadCohere(pack: pack, from: pack.modelDirectory)
                    guard let pcm16k = audio else { res.ok = true; return }
                    let lang = CohereAsrConfig.Language(rawValue: resolvedHint.hasPrefix("zh-") ? "zh" : resolvedHint)
                    let decoded = try await CoherePipeline().transcribeLong(
                        audio: pcm16k, models: models, language: lang)
                    res.capped = decoded.cappedWindows > 0
                    res.rawLength = decoded.text.count
                    res.text = decoded.text
                    if let first = decoded.wordTimings?.first {
                        res.onsetOffsetUs = Int64(max(0, first.startTime) * 1_000_000)
                    }
                    if let last = decoded.wordTimings?.last {
                        res.spokenEndOffsetUs = Int64(max(0, last.endTime) * 1_000_000)
                    }
                    res.ok = true
                case .parakeetTdtV3:
                    let manager = try await cache.loadParakeet(from: pack.modelDirectory)
                    guard let pcm16k = audio else { res.ok = true; return }
                    var state = TdtDecoderState.make()
                    let decoded = try await manager.transcribe(pcm16k, decoderState: &state)
                    res.rawLength = decoded.text.count
                    res.text = decoded.text
                    res.ok = true
                case .nemotron35:
                    // Apple TV invokes Nemotron Lite per externally cut window (not continuous streaming chunks);
                    // keep benchmarks separate from Mac streaming results.
                    let manager = try await cache.loadNemotron()
                    guard let pcm16k = audio else { res.ok = true; return }
                    let decoded = try await manager.transcribe(audio: pcm16k)
                    res.rawLength = decoded.text.count
                    res.text = decoded.text
                    if let first = decoded.words.first {
                        res.onsetOffsetUs = Int64(max(0, first.start) * 1_000_000)
                    }
                    res.ok = true
                }
            } catch {
                TVEFlightRecorder.shared.record("SPEECH", "coreml_asr_error \(String(describing: error))")
            }
        }
        return res
    }
}
