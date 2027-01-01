import Foundation
import TVEngineKit

enum SpeechModelVisibility {
    private static let hiddenKey = "speech.hidden_models"
    private static let shownKey = "speech.shown_models"
    private static let defaultHidden: Set<String> = [
        "cohere_2b_coreml",
        "nemotron_35_coreml",
        "qwen3_asr_17b_q8_gguf",
    ]

    static func isHidden(_ id: String) -> Bool {
        let d = UserDefaults.standard
        let hidden = Set(d.stringArray(forKey: hiddenKey) ?? [])
        let shown = Set(d.stringArray(forKey: shownKey) ?? [])
        if hidden.contains(id) { return true }
        if shown.contains(id) { return false }
        return defaultHidden.contains(id)
    }

    static func setHidden(_ id: String, hidden shouldHide: Bool) {
        let d = UserDefaults.standard
        var hidden = Set(d.stringArray(forKey: hiddenKey) ?? [])
        var shown = Set(d.stringArray(forKey: shownKey) ?? [])
        if shouldHide {
            hidden.insert(id)
            shown.remove(id)
        } else {
            hidden.remove(id)
            shown.insert(id)
        }
        d.set(Array(hidden).sorted(), forKey: hiddenKey)
        d.set(Array(shown).sorted(), forKey: shownKey)
    }
}

struct GgufAsrPack: Identifiable, Hashable, Codable, Sendable {
    let id: String
    let displayName: String
    let minRamGB: Int
    let minRamWithLocalNmtGB: Int
    let modelFileName: String
    let mmprojFileName: String
    let modelSize: Int
    let mmprojSize: Int
    let modelUrlString: String
    let mmprojUrlString: String
    let isCustom: Bool

    var rawValue: String { id }
    var modelUrl: URL? { URL(string: modelUrlString) }
    var mmprojUrl: URL? { URL(string: mmprojUrlString) }

    var directory: URL {
        URL.cachesDirectory.appendingPathComponent("asr-gguf", isDirectory: true)
            .appendingPathComponent(id, isDirectory: true)
    }

    var modelFile: URL { directory.appendingPathComponent(modelFileName) }
    var mmprojFile: URL { directory.appendingPathComponent(mmprojFileName) }

    var installed: Bool {
        let fm = FileManager.default
        let mSize = (try? modelFile.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0
        let pSize = (try? mmprojFile.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0
        guard fm.fileExists(atPath: modelFile.path), fm.fileExists(atPath: mmprojFile.path) else { return false }
        if modelSize > 0 && mmprojSize > 0 {
            return mSize == modelSize && pSize == mmprojSize
        }
        return mSize > 1_000_000 && pSize > 1_000_000
    }

    func supportedOnDevice(withLocalNmt: Bool = false) -> Bool {
        let required = withLocalNmt ? minRamWithLocalNmtGB : minRamGB
        return OfflineTranslator.deviceRamGB >= required
    }

    static let fallbackBuiltins: [GgufAsrPack] = [
        GgufAsrPack(
            id: "rumble_2_flash_gguf",
            displayName: "Rumble 2 Flash Q5 - 475 MB",
            minRamGB: 4, minRamWithLocalNmtGB: 4,
            modelFileName: "Rumble-2-Flash-AD-Q5_K_M.gguf",
            mmprojFileName: "mmproj-Rumble-2-Flash-Q8_0.gguf",
            modelSize: 283_424_640, mmprojSize: 214_393_024,
            modelUrlString: "https://huggingface.co/AtomicChat/Rumble-2-Flash-GGUF/resolve/main/Rumble-2-Flash-AD-Q5_K_M.gguf",
            mmprojUrlString: "https://huggingface.co/AtomicChat/Rumble-2-Flash-GGUF/resolve/main/mmproj-Rumble-2-Flash-Q8_0.gguf",
            isCustom: false),
        GgufAsrPack(
            id: "qwen3_asr_06b_q8_gguf",
            displayName: "Qwen3-ASR 0.6B Q8 - 972 MB",
            minRamGB: 4, minRamWithLocalNmtGB: 4,
            modelFileName: "Qwen3-ASR-0.6B-Q8_0.gguf",
            mmprojFileName: "mmproj-Qwen3-ASR-0.6B-Q8_0.gguf",
            modelSize: 804_749_536, mmprojSize: 214_392_544,
            modelUrlString: "https://huggingface.co/ggml-org/Qwen3-ASR-0.6B-GGUF/resolve/main/Qwen3-ASR-0.6B-Q8_0.gguf",
            mmprojUrlString: "https://huggingface.co/ggml-org/Qwen3-ASR-0.6B-GGUF/resolve/main/mmproj-Qwen3-ASR-0.6B-Q8_0.gguf",
            isCustom: false),
        GgufAsrPack(
            id: "qwen3_asr_17b_q8_gguf",
            displayName: "Qwen3-ASR 1.7B Q8 - 2.4 GB",
            minRamGB: 6, minRamWithLocalNmtGB: 8,
            modelFileName: "Qwen3-ASR-1.7B-Q8_0.gguf",
            mmprojFileName: "mmproj-Qwen3-ASR-1.7B-Q8_0.gguf",
            modelSize: 2_165_035_232, mmprojSize: 355_709_376,
            modelUrlString: "https://huggingface.co/ggml-org/Qwen3-ASR-1.7B-GGUF/resolve/main/Qwen3-ASR-1.7B-Q8_0.gguf",
            mmprojUrlString: "https://huggingface.co/ggml-org/Qwen3-ASR-1.7B-GGUF/resolve/main/mmproj-Qwen3-ASR-1.7B-Q8_0.gguf",
            isCustom: false),
    ]

    static var allCases: [GgufAsrPack] { GgufAsrModelStore.catalog }
}

private final class GgufDownloadDelegate: NSObject, URLSessionDownloadDelegate, @unchecked Sendable {
    private let onProgress: @Sendable (Int64, Int64) -> Void
    private let lock = NSLock()
    private var continuation: CheckedContinuation<URL, Error>?
    private var pendingResult: Result<URL, Error>?

    init(onProgress: @escaping @Sendable (Int64, Int64) -> Void) {
        self.onProgress = onProgress
    }

    func attach(_ continuation: CheckedContinuation<URL, Error>) {
        let early: Result<URL, Error>? = lock.withLock {
            if let result = pendingResult {
                pendingResult = nil
                return result
            }
            self.continuation = continuation
            return nil
        }
        if let early { continuation.resume(with: early) }
    }

    private func finish(_ result: Result<URL, Error>) {
        let cont = lock.withLock { () -> CheckedContinuation<URL, Error>? in
            if let current = continuation {
                continuation = nil
                return current
            }
            if pendingResult == nil { pendingResult = result }
            return nil
        }
        cont?.resume(with: result)
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask,
                    didWriteData bytesWritten: Int64, totalBytesWritten: Int64,
                    totalBytesExpectedToWrite: Int64) {
        onProgress(totalBytesWritten, totalBytesExpectedToWrite)
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask,
                    didFinishDownloadingTo location: URL) {
        guard let http = downloadTask.response as? HTTPURLResponse,
              (200..<300).contains(http.statusCode) else {
            finish(.failure(URLError(.badServerResponse)))
            return
        }
        let staging = URL.temporaryDirectory.appendingPathComponent("gguf-\(UUID().uuidString).part")
        do {
            try FileManager.default.moveItem(at: location, to: staging)
            finish(.success(staging))
        } catch {
            finish(.failure(error))
        }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if let error {
            finish(.failure(error))
        }
    }
}

enum GgufAsrModelStore {
    private static let selectedKey = "speech.gguf.pack"
    private static let customKey = "speech.gguf.custom_packs"

    static var runtimeAvailable: Bool { tv_gguf_asr_available() != 0 }

    static let builtinCatalog: [GgufAsrPack] = {
        guard let url = Bundle.main.url(forResource: "SpeechModels", withExtension: "json"),
              let data = try? Data(contentsOf: url),
              let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let list = root["models"] as? [[String: Any]] else {
            return GgufAsrPack.fallbackBuiltins
        }
        let parsed: [GgufAsrPack] = list.compactMap { item in
            guard (item["backend"] as? String) == "gguf_audio",
                  let id = item["id"] as? String,
                  let name = item["name"] as? String,
                  let modelUrl = item["model_url"] as? String, !modelUrl.isEmpty,
                  let mmprojUrl = item["mmproj_url"] as? String, !mmprojUrl.isEmpty,
                  let modelFile = item["model_file"] as? String, !modelFile.isEmpty,
                  let mmprojFile = item["mmproj_file"] as? String, !mmprojFile.isEmpty else {
                return nil
            }
            return GgufAsrPack(
                id: id,
                displayName: name,
                minRamGB: item["min_ram_gb"] as? Int ?? 4,
                minRamWithLocalNmtGB: item["min_ram_with_local_nmt_gb"] as? Int ?? 4,
                modelFileName: modelFile,
                mmprojFileName: mmprojFile,
                modelSize: item["model_size"] as? Int ?? 0,
                mmprojSize: item["mmproj_size"] as? Int ?? 0,
                modelUrlString: modelUrl,
                mmprojUrlString: mmprojUrl,
                isCustom: false
            )
        }
        return parsed.isEmpty ? GgufAsrPack.fallbackBuiltins : parsed
    }()

    static var customCatalog: [GgufAsrPack] {
        get {
            guard let data = UserDefaults.standard.data(forKey: customKey),
                  let decoded = try? JSONDecoder().decode([GgufAsrPack].self, from: data) else {
                return []
            }
            return decoded
        }
        set {
            if let data = try? JSONEncoder().encode(newValue) {
                UserDefaults.standard.set(data, forKey: customKey)
            }
        }
    }

    static var catalog: [GgufAsrPack] {
        builtinCatalog + customCatalog
    }

    static func pack(id: String) -> GgufAsrPack? {
        catalog.first { $0.id == id }
    }

    @discardableResult
    static func addCustom(name: String, modelUrl: String, mmprojUrl: String, minRamGB: Int = 4) -> GgufAsrPack? {
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedModel = modelUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedMmproj = mmprojUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedName.isEmpty,
              let mUrl = URL(string: trimmedModel), let mScheme = mUrl.scheme?.lowercased(), (mScheme == "http" || mScheme == "https"),
              let pUrl = URL(string: trimmedMmproj), let pScheme = pUrl.scheme?.lowercased(), (pScheme == "http" || pScheme == "https") else {
            return nil
        }
        let slug = "custom_" + UUID().uuidString.prefix(8).lowercased()
        let mFile = mUrl.lastPathComponent.hasSuffix(".gguf") ? mUrl.lastPathComponent : "model.gguf"
        let pFile = pUrl.lastPathComponent.hasSuffix(".gguf") ? pUrl.lastPathComponent : "mmproj.gguf"
        let pack = GgufAsrPack(
            id: slug, displayName: trimmedName,
            minRamGB: max(2, minRamGB), minRamWithLocalNmtGB: max(4, minRamGB),
            modelFileName: mFile, mmprojFileName: pFile,
            modelSize: 0, mmprojSize: 0,
            modelUrlString: trimmedModel, mmprojUrlString: trimmedMmproj,
            isCustom: true
        )
        var list = customCatalog
        list.append(pack)
        customCatalog = list
        SpeechModelVisibility.setHidden(pack.id, hidden: false)
        return pack
    }

    static func removeCustom(_ pack: GgufAsrPack) {
        remove(pack)
        customCatalog = customCatalog.filter { $0.id != pack.id }
    }

    static var selected: GgufAsrPack? {
        get {
            guard let raw = UserDefaults.standard.string(forKey: selectedKey),
                  let pack = pack(id: raw),
                  pack.installed else { return nil }
            return pack
        }
        set {
            UserDefaults.standard.set(newValue?.id ?? "", forKey: selectedKey)
        }
    }

    static var active: GgufAsrPack? {
        guard runtimeAvailable, let pack = selected else { return nil }
        return pack
    }

    static func remove(_ pack: GgufAsrPack) {
        if selected == pack { selected = nil }
        try? FileManager.default.removeItem(at: pack.directory)
    }

    static func install(_ pack: GgufAsrPack, progress: @escaping @Sendable (Int) -> Void = { _ in }) async throws {
        guard let mUrl = pack.modelUrl, let pUrl = pack.mmprojUrl else { throw URLError(.badURL) }
        let fm = FileManager.default
        try fm.createDirectory(at: pack.directory, withIntermediateDirectories: true)
        if pack.installed {
            selected = pack
            progress(100)
            return
        }
        let hasExactSizes = pack.modelSize > 0 && pack.mmprojSize > 0
        let totalExpected = Int64(max(1, pack.modelSize + pack.mmprojSize))
        let modelExpected = Int64(pack.modelSize)
        try await downloadFile(from: mUrl, to: pack.modelFile, expectedSize: pack.modelSize) { written, total in
            let pct = hasExactSizes
                ? Int(min(99, (written * 100) / totalExpected))
                : Int(min(49, total > 0 ? (written * 50) / total : 25))
            progress(pct)
        }
        try await downloadFile(from: pUrl, to: pack.mmprojFile, expectedSize: pack.mmprojSize) { written, total in
            let pct = hasExactSizes
                ? Int(min(99, ((modelExpected + written) * 100) / totalExpected))
                : Int(min(99, 50 + (total > 0 ? (written * 50) / total : 25)))
            progress(pct)
        }
        selected = pack
        progress(100)
    }

    private static func downloadFile(from url: URL, to dest: URL, expectedSize: Int,
                                     onBytes: @escaping @Sendable (Int64, Int64) -> Void) async throws {
        let fm = FileManager.default
        if fm.fileExists(atPath: dest.path) {
            let existing = (try? dest.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0
            if (expectedSize > 0 && existing == expectedSize) || (expectedSize == 0 && existing > 1_000_000) {
                onBytes(Int64(existing), Int64(existing))
                return
            }
        }
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 30
        config.timeoutIntervalForResource = 1800
        let delegate = GgufDownloadDelegate { written, total in onBytes(written, total) }
        let session = URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        let task = session.downloadTask(with: url)
        let temp: URL = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                delegate.attach(continuation)
                task.resume()
            }
        } onCancel: {
            task.cancel()
        }
        defer { try? fm.removeItem(at: temp) }
        try Task.checkCancellation()
        let actualSize = (try? temp.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0
        if expectedSize > 0 {
            guard actualSize == expectedSize else { throw URLError(.cannotDecodeContentData) }
        } else {
            guard actualSize > 1_000_000 else { throw URLError(.cannotDecodeContentData) }
        }
        if fm.fileExists(atPath: dest.path) {
            _ = try fm.replaceItemAt(dest, withItemAt: temp)
        } else {
            try fm.moveItem(at: temp, to: dest)
        }
        onBytes(Int64(actualSize), Int64(actualSize))
    }
}

final class GgufAsrDecoder: @unchecked Sendable {
    private let pack: GgufAsrPack
    private let languageHint: String
    private var handle: OpaquePointer?
    private let handleLock = NSLock()

    init(pack: GgufAsrPack, language: String) {
        self.pack = pack
        self.languageHint = language
    }

    deinit { close() }

    func cancel() {
        handleLock.withLock { if let handle { tv_gguf_asr_cancel(handle) } }
    }

    func close() {
        cancel()
        let modelName = pack.rawValue
        let previous = handleLock.withLock {
            defer { handle = nil }
            return handle
        }
        if let previous {
            AIMetalGate.run("asr_close", model: modelName) {
                tv_gguf_asr_close(previous)
            }
        }
    }

    func prepare() -> Bool {
        let opened = AIMetalGate.run("asr_prepare", model: pack.rawValue) {
            tv_gguf_asr_open(pack.modelFile.path, pack.mmprojFile.path, 4)
        }
        handleLock.withLock { handle = opened }
        return opened != nil
    }

    func transcribe(_ pcm16k: [Float]) -> RemoteAsrResult? {
        let t0 = DispatchTime.now().uptimeNanoseconds
        let rawText: String? = AIMetalGate.run("asr_infer", model: pack.rawValue) {
            guard let h = handleLock.withLock({ handle }) else { return nil }
            let hint = languageHint.hasPrefix("zh-") ? "zh" : languageHint
            return pcm16k.withUnsafeBufferPointer { ptr -> String? in
                guard let base = ptr.baseAddress,
                      let cstr = tv_gguf_asr_transcribe(h, base, Int32(ptr.count), hint, 4_500) else {
                    return nil
                }
                return String(cString: cstr)
            }
        }
        let elapsedUs = Int64((DispatchTime.now().uptimeNanoseconds - t0) / 1_000)
        guard let rawText else { return nil }
        let parsed = RemoteAsrClient.parseAsrTag(rawText, fallbackLang: languageHint)
        return RemoteAsrResult(text: parsed.text, detectedLanguage: parsed.language, elapsedUs: elapsedUs)
    }
}
