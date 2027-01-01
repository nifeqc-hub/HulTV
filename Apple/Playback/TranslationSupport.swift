import Foundation
import CryptoKit
import Security
#if SPEECH_PAUSE_QA
import TVEngineKit
#endif

enum TranslationVault {
    private static let lock = NSLock()

    private static var query: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: (Bundle.main.bundleIdentifier ?? "IPTV") + ".translation",
            kSecAttrAccount as String: "providers-v1"
        ]
    }

    static func read() throws -> String {
        var fields = query
        fields[kSecReturnData as String] = true
        var item: CFTypeRef?
        let status = SecItemCopyMatching(fields as CFDictionary, &item)
        if status == errSecItemNotFound { return "{}" }
        guard status == errSecSuccess,
              let data = item as? Data,
              let text = String(data: data, encoding: .utf8)
        else {
            throw URLError(.cannotOpenFile)
        }
        return text
    }

    static func write(_ value: String) throws {
        let fields: [String: Any] = [
            kSecValueData as String: Data(value.utf8),
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        ]
        var status = SecItemUpdate(query as CFDictionary, fields as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(query.merging(fields) { _, new in new } as CFDictionary, nil)
        }
        if status != errSecSuccess {
            throw URLError(.cannotWriteToFile)
        }
    }

    static var meter: String {
        UserDefaults.standard.string(forKey: "translation.meter") ?? ""
    }

    static func call(
        _ core: CoreBridge,
        _ op: String,
        _ choice: String,
        _ args: [String: Any] = [:]
    ) throws -> CoreReply {
        let input = args.merging(["action": "cloud", "op": op, "choice": choice]) { _, new in new }
        return try core.call(["kind": "translation", "input": input])
    }

    static func reserve(
        _ core: CoreBridge,
        _ vault: String,
        _ choice: String,
        _ text: String,
        _ source: String,
        _ target: String,
        context: [String] = []
    ) throws -> CoreReply {
        try lock.withLock {
            var args: [String: Any] = [
                "vault": vault,
                "meter": meter,
                "source": source,
                "target": target,
                "text": text
            ]
            if !context.isEmpty { args["context"] = context }
            let encoded = try call(core, "prepare", choice, args)
            guard let state = encoded.service_meter else {
                throw URLError(.cannotWriteToFile)
            }
            UserDefaults.standard.set(state, forKey: "translation.meter")
            return encoded
        }
    }
}

// Lightweight INT8 NMT translator (CTranslate2 + SentencePiece) for tvOS.
// Install the Japanese-to-Chinese path up front. Other pairs use the on-demand cache.
final class NmtTranslator: @unchecked Sendable {
    private struct Pack {
        let pair: String
        let url: String
        let size: Int
    }
    private static let catalog: [String: Pack] = {
        let all: [Pack] = [
            Pack(pair: "en_zh", url: "https://argos-net.com/v1/translate-en_zh-1_9.argosmodel", size: 70743021),
            Pack(pair: "zh_en", url: "https://argos-net.com/v1/translate-zh_en-1_9.argosmodel", size: 74481402),
            Pack(pair: "ja_en", url: "https://argos-net.com/v1/translate-ja_en-1_1.argosmodel", size: 117155716),
            Pack(pair: "en_ja", url: "https://argos-net.com/v1/translate-en_ja-1_1.argosmodel", size: 120470284),
            Pack(pair: "es_en", url: "https://argos-net.com/v1/translate-es_en-1_9.argosmodel", size: 285208831),
            Pack(pair: "en_es", url: "https://argos-net.com/v1/translate-en_es-1_0.argosmodel", size: 87503191),
            Pack(pair: "ko_en", url: "https://argos-net.com/v1/translate-ko_en-1_1.argosmodel", size: 118852077),
            Pack(pair: "en_ko", url: "https://argos-net.com/v1/translate-en_ko-1_1.argosmodel", size: 120789009),
            Pack(pair: "fr_en", url: "https://argos-net.com/v1/translate-fr_en-1_9.argosmodel", size: 66585033),
            Pack(pair: "en_fr", url: "https://argos-net.com/v1/translate-en_fr-1_9.argosmodel", size: 65472327),
            Pack(pair: "de_en", url: "https://argos-net.com/v1/translate-de_en-1_3.argosmodel", size: 150512831),
            Pack(pair: "en_de", url: "https://argos-net.com/v1/translate-en_de-1_3.argosmodel", size: 150508297),
            Pack(pair: "it_en", url: "https://argos-net.com/v1/translate-it_en-1_0.argosmodel", size: 87190224),
            Pack(pair: "en_it", url: "https://argos-net.com/v1/translate-en_it-1_0.argosmodel", size: 87660780),
        ]
        return Dictionary(uniqueKeysWithValues: all.map { ($0.pair, $0) })
    }()

    private static let maxCachedPairs = 4
    private static let starterPairs = ["en_zh", "ja_en"]
    private static let queue = DispatchQueue(label: "iptv.nmt-translation", qos: .utility)
    private final class InFlightPairs: @unchecked Sendable {
        private let lock = NSLock()
        private var pairs = Set<String>()
        func begin(_ pair: String) -> Bool { lock.withLock { pairs.insert(pair).inserted } }
        func end(_ pair: String) { lock.withLock { _ = pairs.remove(pair) } }
    }
    private static let inFlight = InFlightPairs()

    static var root: URL { URL.cachesDirectory.appendingPathComponent("nmt", isDirectory: true) }
    private static func pairDir(_ pair: String) -> URL { root.appendingPathComponent(pair, isDirectory: true) }

    static func pairReady(_ pair: String) -> Bool {
        let dir = pairDir(pair)
        let fm = FileManager.default
        return fm.fileExists(atPath: dir.appendingPathComponent("model/model.bin").path)
            && fm.fileExists(atPath: dir.appendingPathComponent("sentencepiece.model").path)
    }

    static var ready: Bool {
        guard let items = try? FileManager.default.contentsOfDirectory(atPath: root.path) else { return false }
        return items.contains { pairReady($0) }
    }

    static var starterReady: Bool { starterPairs.allSatisfy(pairReady) }

    static func removeAll() throws {
        if FileManager.default.fileExists(atPath: root.path) {
            try FileManager.default.removeItem(at: root)
        }
    }

    static func install(progress: @escaping @Sendable (Int) -> Void = { _ in }) async throws {
        let missing = starterPairs.filter { !pairReady($0) }.compactMap { catalog[$0] }
        let total = missing.reduce(0) { $0 + $1.size }
        var completed = 0
        for pack in missing {
            while !inFlight.begin(pack.pair) {
                try await Task.sleep(for: .milliseconds(100))
            }
            defer { inFlight.end(pack.pair) }
            try Task.checkCancellation()
            let prior = completed
            try await installPair(pack.pair) { percent in
                progress(min(99, (prior * 100 + pack.size * percent) / total))
            }
            completed += pack.size
        }
        progress(100)
    }

    private static func installPair(_ pair: String, progress: (@Sendable (Int) -> Void)? = nil) async throws {
        guard let pack = catalog[pair] else { throw URLError(.badURL) }
        if pairReady(pair) { progress?(100); return }
        let fm = FileManager.default
        try fm.createDirectory(at: root, withIntermediateDirectories: true)
        guard let packURL = URL(string: pack.url) else { throw URLError(.badURL) }
        let (temp, response) = try await OfflineTranslator.downloadFile(
            from: packURL,
            expectedSize: pack.size + 1_048_576
        ) { pct in
            progress?(pct)
        }
        defer { try? fm.removeItem(at: temp) }
        guard (response as? HTTPURLResponse)?.statusCode == 200 else { throw URLError(.badServerResponse) }
        try Task.checkCancellation()
        let staging = root.appendingPathComponent(pair + ".staging", isDirectory: true)
        try? fm.removeItem(at: staging)
        defer { try? fm.removeItem(at: staging) }
        let ok = tv_nmt_extract_argos(temp.path, staging.path) == 1
        guard ok else { throw URLError(.cannotDecodeContentData) }
        try Task.checkCancellation()
        progress?(100)
        let dest = pairDir(pair)
        try? fm.removeItem(at: dest)
        try fm.moveItem(at: staging, to: dest)
        try? fm.setAttributes([.modificationDate: Date()], ofItemAtPath: dest.path)
        evictLru(keep: pair)
    }

    private static func evictLru(keep: String) {
        let fm = FileManager.default
        guard let items = try? fm.contentsOfDirectory(at: root, includingPropertiesForKeys: [.contentModificationDateKey]) else { return }
        let installed = items.filter { catalog[$0.lastPathComponent] != nil }
        guard installed.count > maxCachedPairs else { return }
        let sorted = installed.sorted {
            let a = (try? $0.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
            let b = (try? $1.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate) ?? .distantPast
            return a < b
        }
        var toRemove = sorted.count - maxCachedPairs
        for dir in sorted where toRemove > 0 {
            if dir.lastPathComponent == keep || starterPairs.contains(dir.lastPathComponent) { continue }
            try? fm.removeItem(at: dir)
            toRemove -= 1
        }
    }

    private func ensurePairAsync(_ pair: String) {
        guard Self.catalog[pair] != nil, !Self.pairReady(pair) else { return }
        downloads.start(pair) {
            guard Self.inFlight.begin(pair) else { return }
            defer { Self.inFlight.end(pair) }
            try? await Self.installPair(pair)
        }
    }

    enum Family: Int32 { case argos, opus, m2m }
    private let family: Family
    private var sessions: [String: OpaquePointer] = [:]
    private let downloads = TranslationModelPacks.DownloadOwner()

    init(family: Family) { self.family = family }

    deinit {
        downloads.retire()
        let addresses = sessions.values.map { UInt(bitPattern: $0) }
        guard !addresses.isEmpty else { return }
        Self.queue.async {
            for address in addresses { tv_nmt_destroy(OpaquePointer(bitPattern: address)) }
        }
    }

    func retire() {
        downloads.retire()
        Self.queue.async { [self] in
            sessions.values.forEach { tv_nmt_destroy($0) }
            sessions.removeAll()
        }
    }

    private static func normalizeLang(_ tag: String) -> String {
        let base = tag.lowercased().split(separator: "-").first.map(String.init) ?? ""
        switch base {
        case "chi", "zho": return "zh"
        case "eng": return "en"
        case "jpn": return "ja"
        case "kor": return "ko"
        case "spa": return "es"
        case "fra", "fre": return "fr"
        case "deu", "ger": return "de"
        case "ita": return "it"
        default: return base
        }
    }

    func prepare() {
        guard family == .m2m else { return }
        Self.queue.async { [weak self] in
            guard let self, !downloads.isRetired, TranslationModelPacks.ready(TranslationModelPacks.m2m) else { return }
            _ = try? self.session(for: TranslationModelPacks.m2m)
        }
    }

    private func session(for key: String) throws -> OpaquePointer {
        let dir = family == .argos ? Self.pairDir(key) : TranslationModelPacks.directory(key)
        try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: dir.path)
        if let handle = sessions[key] { return handle }
        if family != .opus {
            sessions.values.forEach { tv_nmt_destroy($0) }
            sessions.removeAll()
        }
        let model = family == .argos ? dir.appending(path: "model") : dir
        let sourceTokenizer = switch family {
        case .argos: "sentencepiece.model"
        case .opus: "source.spm"
        case .m2m: "sentencepiece.bpe.model"
        }
        let targetTokenizer = family == .opus ? dir.appending(path: "target.spm").path : ""
        guard let handle = tv_nmt_create(model.path, dir.appending(path: sourceTokenizer).path,
                                         targetTokenizer, family.rawValue) else { throw URLError(.cannotOpenFile) }
        sessions[key] = handle
        return handle
    }

    private func translateHop(_ key: String, _ text: String, _ source: String, _ target: String) throws -> String {
        guard !downloads.isRetired else { throw CancellationError() }
        let handle = try session(for: key)
        guard let raw = tv_nmt_translate(handle, text, source, target) else { throw URLError(.cannotDecodeContentData) }
        defer { tv_nmt_free(raw) }
        guard let value = String(validatingCString: raw)?.trimmingCharacters(in: .whitespacesAndNewlines),
              !value.isEmpty else { throw URLError(.cannotDecodeContentData) }
        return value
    }

    func translate(_ text: String, _ source: String, _ target: String) async throws -> String {
        try Task.checkCancellation()
        guard !downloads.isRetired else { throw CancellationError() }
        let src = Self.normalizeLang(source), dst = Self.normalizeLang(target)
        guard !src.isEmpty, !dst.isEmpty, src != dst else { throw URLError(.badURL) }
        let direct = "\(src)_\(dst)"
        let pivot = ["\(src)_en", "en_\(dst)"]
        let keys: [String]
        switch family {
        case .argos:
            keys = Self.catalog[direct] != nil ? [direct] : pivot
            guard keys.allSatisfy({ Self.catalog[$0] != nil }) else { throw URLError(.unsupportedURL) }
            let missing = keys.filter { !Self.pairReady($0) }
            missing.forEach(ensurePairAsync)
            guard missing.isEmpty else { throw URLError(.resourceUnavailable) }
        case .opus:
            keys = TranslationModelPacks.contains(direct) ? [direct] : pivot
            guard keys.allSatisfy(TranslationModelPacks.contains) else { throw URLError(.unsupportedURL) }
            guard TranslationModelPacks.prepare(keys, owner: downloads) else { throw URLError(.resourceUnavailable) }
        case .m2m:
            keys = [TranslationModelPacks.m2m]
            guard TranslationModelPacks.ready(keys[0]) else { throw URLError(.fileDoesNotExist) }
        }
        let outputTag = family == .opus && dst == "zh"
            ? (target == "zh-Hant" ? "zh-hant" : "zh-hans") : dst
        return try await withCheckedThrowingContinuation { continuation in
            Self.queue.async { [self] in
                continuation.resume(with: Result {
                    guard !downloads.isRetired else { throw CancellationError() }
                    if family == .opus {
                        for key in sessions.keys.filter({ !keys.contains($0) }) {
                            tv_nmt_destroy(sessions.removeValue(forKey: key))
                        }
                    }
                    if keys.count == 1 {
                        let translated = try translateHop(keys[0], text, src, outputTag)
                        guard family == .m2m, dst == "zh", target != "zh" else { return translated }
                        let script = target == "zh-Hant" ? "Simplified-Traditional" : "Traditional-Simplified"
                        return translated.applyingTransform(StringTransform(script), reverse: false) ?? translated
                    }
                    let english = try translateHop(keys[0], text, src, "en")
                    return try translateHop(keys[1], english, "en", outputTag)
                })
            }
        }
    }

}

enum OfflineModelTier: String, CaseIterable, Identifiable, Sendable {
    case opus, m2m, qwen, nmt, gemma1b, hymtQ4, gemma4b, hymt7bQ4
    var id: String { rawValue }
    var source: String {
        switch self {
        case .qwen: "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/9217f5db79a29953eb74d5343926648285ec7e67/qwen2.5-0.5b-instruct-q4_k_m.gguf"
        case .nmt, .opus, .m2m: ""
        case .gemma1b: "https://huggingface.co/ggml-org/gemma-3-1b-it-GGUF/resolve/f9c28bcd85737ffc5aef028638d3341d49869c27/gemma-3-1b-it-Q4_K_M.gguf"
        case .hymtQ4: "https://huggingface.co/tencent/HY-MT1.5-1.8B-GGUF/resolve/265b2e615a7dc9b06c435dc878829ad99a512ba2/HY-MT1.5-1.8B-Q4_K_M.gguf"
        case .gemma4b: "https://huggingface.co/ggml-org/gemma-3-4b-it-GGUF/resolve/d0976223747697cb51e056d85c532013931fe52e/gemma-3-4b-it-Q4_K_M.gguf"
        case .hymt7bQ4: "https://huggingface.co/tencent/HY-MT1.5-7B-GGUF/resolve/main/HY-MT1.5-7B-Q4_K_M.gguf"
        }
    }
    var hash: String {
        switch self {
        case .qwen: "74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db"
        case .nmt, .opus, .m2m: ""
        case .gemma1b: "8ccc5cd1f1b3602548715ae25a66ed73fd5dc68a210412eea643eb20eb75a135"
        case .hymtQ4: "4383ac0c3c8e476de98ff979c2a3f069f8c4fb385e7860cf2d28da896cc477c7"
        case .gemma4b: "882e8d2db44dc554fb0ea5077cb7e4bc49e7342a1f0da57901c0802ea21a0863"
        case .hymt7bQ4: "fc87637e4dd29547811a28170770c2ac17725fb7690b7c4aafa4f463c3e77568"
        }
    }
    var size: Int {
        switch self {
        case .opus, .m2m: 0
        case .qwen: 491400032
        case .nmt: 0
        case .gemma1b: 806058240
        case .hymtQ4: 1133080512
        case .gemma4b: 2489757856
        case .hymt7bQ4: 4624649312
        }
    }
    var minRamGB: Int {
        switch self {
        case .opus: 1
        case .m2m, .qwen: 2
        case .nmt: 1
        case .gemma1b: 3
        case .hymtQ4: 4
        case .gemma4b: 6
        case .hymt7bQ4: 8
        }
    }
    var file: URL {
        switch self {
        case .opus: TranslationModelPacks.root
        case .m2m: TranslationModelPacks.directory(TranslationModelPacks.m2m)
        case .qwen: URL.cachesDirectory.appendingPathComponent("qwen-" + hash + ".gguf")
        case .nmt: NmtTranslator.root
        case .gemma1b: URL.cachesDirectory.appendingPathComponent("gemma3-1b-" + hash + ".gguf")
        case .hymtQ4: URL.cachesDirectory.appendingPathComponent("hymt15-1.8b-" + hash + ".gguf")
        case .gemma4b: URL.cachesDirectory.appendingPathComponent("gemma3-4b-" + hash + ".gguf")
        case .hymt7bQ4: URL.cachesDirectory.appendingPathComponent("hymt15-7b-" + hash + ".gguf")
        }
    }
    var title: String {
        switch self {
        case .opus: "OPUS-MT · 73–82 MB / " + String(localized: "per language pair", bundle: InterfaceLanguage.bundle)
        case .m2m: "M2M100 418M · 496 MB"
        case .qwen: "Qwen2.5 0.5B · 491 MB"
        case .nmt: "Argos NMT · JA→EN→ZH · 188 MB"
        case .gemma1b: "Gemma 3 1B · 806 MB"
        case .hymtQ4: "HY-MT 1.8B · 1.1 GB"
        case .gemma4b: "Gemma 3 4B · 2.5 GB"
        case .hymt7bQ4: "HY-MT 1.5 7B - 4.3 GB"
        }
    }
    var installed: Bool {
        switch self {
        case .nmt: NmtTranslator.ready
        case .opus: TranslationModelPacks.opusStarter.allSatisfy(TranslationModelPacks.ready)
        case .m2m: TranslationModelPacks.ready(TranslationModelPacks.m2m)
        default: (try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize) == size
        }
    }
    var family: NmtTranslator.Family? {
        switch self {
        case .nmt: .argos
        case .opus: .opus
        case .m2m: .m2m
        default: nil
        }
    }
    var supportedOnDevice: Bool { OfflineTranslator.deviceRamGB >= minRamGB }
}

/// Serializes heavy Metal GPU compute (Whisper ASR and local HY-MT/LLM translation)
/// so concurrent command buffers cannot trigger tvOS GPU watchdog `progress timeout`.
enum AIMetalGate {
    static let lock = NSLock()

    static func run<T>(_ stage: String, model: String, _ work: () -> T) -> T {
        #if SPEECH_PAUSE_QA
        if SemanticPlaybackQA.active {
            let requested = DispatchTime.now().uptimeNanoseconds
            var entered = requested
            let result = lock.withLock {
                entered = DispatchTime.now().uptimeNanoseconds
                return work()
            }
            let finished = DispatchTime.now().uptimeNanoseconds
            TVEFlightRecorder.shared.record("AI_TIMING", "stage=\(stage) model=\(model) requested_ns=\(requested) entered_ns=\(entered) finished_ns=\(finished)")
            return result
        }
        #endif
        return lock.withLock { work() }
    }
}

final class OfflineTranslator: @unchecked Sendable {
    static var deviceRamGB: Int {
        max(1, Int((Double(ProcessInfo.processInfo.physicalMemory) / 1_073_741_824.0).rounded()))
    }
    static var recommendedTier: OfflineModelTier {
        if deviceRamGB >= 8 { return .hymt7bQ4 }
        if deviceRamGB >= 6 { return .gemma4b }
        if deviceRamGB >= 4 { return .hymtQ4 }
        return .opus
    }
    private static let preferredModelKey = "translation.offlineModel"
    private static let customPrefix = "custom:"
    private static let legacyFiles = [
        URL.cachesDirectory.appendingPathComponent("hymt15-1.8b-q8-6789b06d0902f2f5312c0e1703d56ccbddfcfb6c653d22519b7c720f7db9a98e.gguf")
    ]
    static var activeCustomModel: CustomTranslationModel? {
        guard let raw = UserDefaults.standard.string(forKey: preferredModelKey),
              raw.hasPrefix(customPrefix) else { return nil }
        let id = String(raw.dropFirst(customPrefix.count))
        guard let model = CustomTranslationModelStore.model(id: id), model.installed else { return nil }
        return model
    }
    static var activeTier: OfflineModelTier? {
        if activeCustomModel != nil { return nil }
        if let name = UserDefaults.standard.string(forKey: preferredModelKey),
           let tier = OfflineModelTier(rawValue: name), tier.installed { return tier }
        return [OfflineModelTier.hymt7bQ4, .gemma4b, .hymtQ4, .gemma1b, .qwen, .m2m, .opus, .nmt].first(where: \.installed)
    }
    static var file: URL { activeCustomModel?.file ?? (activeTier ?? recommendedTier).file }
    static var ready: Bool { activeCustomModel != nil || activeTier != nil }
    static func selectCustom(_ model: CustomTranslationModel) {
        guard model.installed else { return }
        UserDefaults.standard.set(customPrefix + model.id, forKey: preferredModelKey)
    }
    static func installCustom(_ model: CustomTranslationModel, progress: @escaping @Sendable (Int) -> Void = { _ in }) async throws {
        if !model.installed {
            guard let url = model.url else { throw URLError(.badURL) }
            try await CustomTranslationModelStore.download(model, from: url, progress: progress)
        }
        try Task.checkCancellation()
        guard model.installed else { throw URLError(.cannotOpenFile) }
        UserDefaults.standard.set(customPrefix + model.id, forKey: preferredModelKey)
        progress(100)
    }
    static func removeAll(except keep: OfflineModelTier? = nil) throws {
        for tier in OfflineModelTier.allCases where tier != keep {
            switch tier {
            case .nmt: try NmtTranslator.removeAll()
            case .opus: try TranslationModelPacks.remove(TranslationModelPacks.opusKeys)
            case .m2m: try TranslationModelPacks.remove([TranslationModelPacks.m2m])
            default:
                if FileManager.default.fileExists(atPath: tier.file.path) {
                    try FileManager.default.removeItem(at: tier.file)
                }
            }
        }
        if keep == nil {
            CustomTranslationModelStore.removeAllDownloadedFiles()
            UserDefaults.standard.removeObject(forKey: preferredModelKey)
        }
        for legacy in legacyFiles where FileManager.default.fileExists(atPath: legacy.path) {
            try? FileManager.default.removeItem(at: legacy)
        }
    }
    static func downloadFile(from url: URL, expectedSize: Int, progress: @escaping @Sendable (Int) -> Void) async throws -> (URL, URLResponse?) {
        let downloader = ModelDownloadSession(expectedSize: expectedSize, progress: progress)
        return try await withTaskCancellationHandler {
            try await downloader.download(from: url)
        } onCancel: {
            downloader.cancel()
        }
    }

    static func install(_ tier: OfflineModelTier, progress: @escaping @Sendable (Int) -> Void = { _ in }) async throws {
        switch tier {
        case .nmt:
            try await NmtTranslator.install(progress: progress)
        case .opus:
            try await TranslationModelPacks.install(TranslationModelPacks.opusStarter, progress: progress)
        case .m2m:
            try await TranslationModelPacks.install([TranslationModelPacks.m2m], progress: progress)
        default:
            if !tier.installed, let url = URL(string: tier.source) {
                let temp = try await downloadVerifiedFile(from: url, size: tier.size, sha256: tier.hash, progress: progress)
                defer { try? FileManager.default.removeItem(at: temp) }
                try Task.checkCancellation()
                if !tier.installed {
                    if FileManager.default.fileExists(atPath: tier.file.path) { try FileManager.default.removeItem(at: tier.file) }
                    try FileManager.default.moveItem(at: temp, to: tier.file)
                }
            }
        }
        try Task.checkCancellation()
        guard tier.installed else { throw URLError(.cannotOpenFile) }
        try? removeAll(except: tier)
        UserDefaults.standard.set(tier.rawValue, forKey: preferredModelKey)
        progress(100)
    }

    static func downloadVerifiedFile(from url: URL, size: Int, sha256: String,
                                     verifying: (@Sendable () -> Void)? = nil,
                                     progress: @escaping @Sendable (Int) -> Void) async throws -> URL {
        let (temp, response) = try await downloadFile(from: url, expectedSize: size, progress: progress)
        do {
            guard (response as? HTTPURLResponse)?.statusCode == 200,
                  try temp.resourceValues(forKeys: [.fileSizeKey]).fileSize == size else {
                throw URLError(.badServerResponse)
            }
            verifying?()
            let handle = try FileHandle(forReadingFrom: temp)
            defer { try? handle.close() }
            var sha = SHA256()
            while let data = try handle.read(upToCount: 1024 * 1024), !data.isEmpty {
                try Task.checkCancellation()
                sha.update(data: data)
            }
            guard sha.finalize().map({ String(format: "%02x", $0) }).joined() == sha256 else {
                throw URLError(.cannotDecodeContentData)
            }
            try Task.checkCancellation()
            return temp
        } catch {
            try? FileManager.default.removeItem(at: temp)
            throw error
        }
    }

    private final class ModelDownloadSession: NSObject, URLSessionDownloadDelegate, @unchecked Sendable {
        private let expectedSize: Int
        private let progress: @Sendable (Int) -> Void
        private let lock = NSLock()
        private var session: URLSession?
        private var task: URLSessionDownloadTask?
        private var continuation: CheckedContinuation<(URL, URLResponse?), Error>?
        private var stagedFile: URL?
        private var moveError: Error?
        private var lastPercent = 0
        private var cancelled = false

        init(expectedSize: Int, progress: @escaping @Sendable (Int) -> Void) {
            self.expectedSize = expectedSize
            self.progress = progress
        }

        func download(from url: URL) async throws -> (URL, URLResponse?) {
            try await withCheckedThrowingContinuation { continuation in
                lock.lock()
                if cancelled {
                    lock.unlock()
                    continuation.resume(throwing: CancellationError())
                    return
                }
                self.continuation = continuation
                let config = URLSessionConfiguration.ephemeral
                config.urlCache = nil
                config.httpCookieStorage = nil
                config.urlCredentialStorage = nil
                config.timeoutIntervalForRequest = 30
                config.timeoutIntervalForResource = 3600
                let client = URLSession(configuration: config, delegate: self, delegateQueue: nil)
                let downloadTask = client.downloadTask(with: url)
                self.session = client
                self.task = downloadTask
                lock.unlock()
                downloadTask.resume()
            }
        }

        func cancel() {
            lock.lock()
            cancelled = true
            let currentTask = task
            lock.unlock()
            currentTask?.cancel()
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
            let allowed = request.url?.scheme == "https"
                || (request.url?.scheme == "http" && RemoteAsrConfig.isLanHost(request.url?.host))
            completionHandler(allowed ? request : nil)
        }

        func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didWriteData bytesWritten: Int64,
                        totalBytesWritten: Int64, totalBytesExpectedToWrite: Int64) {
            if expectedSize > 0 {
                guard totalBytesWritten <= Int64(expectedSize) else {
                    downloadTask.cancel()
                    return
                }
            }
            let denom = expectedSize > 0 ? Int64(expectedSize) : max(1, totalBytesExpectedToWrite)
            let percent = totalBytesExpectedToWrite > 0 || expectedSize > 0
                ? min(99, Int(totalBytesWritten * 100 / denom))
                : 0
            lock.lock()
            let shouldReport = percent > lastPercent
            if shouldReport { lastPercent = percent }
            lock.unlock()
            if shouldReport { progress(percent) }
        }

        func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask,
                        didFinishDownloadingTo location: URL) {
            let destination = URL.temporaryDirectory.appendingPathComponent("model-\(UUID().uuidString).tmp")
            do {
                try FileManager.default.moveItem(at: location, to: destination)
                lock.lock()
                stagedFile = destination
                lock.unlock()
            } catch {
                lock.lock()
                moveError = error
                lock.unlock()
            }
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            lock.lock()
            let cont = continuation
            continuation = nil
            let file = stagedFile
            stagedFile = nil
            let fsError = moveError
            moveError = nil
            let client = self.session
            self.session = nil
            self.task = nil
            let wasCancelled = cancelled
            lock.unlock()
            client?.finishTasksAndInvalidate()
            guard let cont else {
                if let file { try? FileManager.default.removeItem(at: file) }
                return
            }
            if let error {
                if let file { try? FileManager.default.removeItem(at: file) }
                cont.resume(throwing: wasCancelled ? CancellationError() : error)
            } else if let fsError {
                if let file { try? FileManager.default.removeItem(at: file) }
                cont.resume(throwing: fsError)
            } else if let file {
                cont.resume(returning: (file, task.response))
            } else {
                cont.resume(throwing: URLError(.badServerResponse))
            }
        }
    }

    // The serial queue retains the owner until native work returns. Cancellation
    // only toggles an atomic flag, never frees a context from the UI thread.
    private static let queue = DispatchQueue(label:"iptv.offline-translation",qos:.utility)
    private let ptr: OpaquePointer?
    private let nmt: NmtTranslator?
    private let modelPath: String
    private let includeContext: Bool
    private let instructionProfile: String
    var joinsSpeech: Bool { instructionProfile == "offline-hymt" || nmt != nil }
    init() throws {
        if let custom = Self.activeCustomModel {
            guard let handle = tv_offline_new() else { throw URLError(.fileDoesNotExist) }
            let lower = (custom.displayName + " " + custom.fileName).lowercased()
            let isHymt = lower.contains("hymt") || lower.contains("hy-mt")
            includeContext = !isHymt
            instructionProfile = isHymt ? "offline-hymt" : "offline"
            nmt = nil
            ptr = handle
            modelPath = custom.file.path
            return
        }
        guard let tier = Self.activeTier else { throw URLError(.fileDoesNotExist) }
        let isHymt = tier == .hymtQ4 || tier == .hymt7bQ4
        includeContext = tier != .qwen && !isHymt
        instructionProfile = isHymt ? "offline-hymt" : "offline"
        if let family = tier.family {
            nmt = NmtTranslator(family: family)
            ptr = nil
            modelPath = ""
        } else {
            guard let handle = tv_offline_new() else { throw URLError(.fileDoesNotExist) }
            nmt = nil
            ptr = handle
            modelPath = tier.file.path
        }
    }
    func prepare() {
        if let nmt {
            nmt.prepare()
            return
        }
        Self.queue.async { [weak self] in
            if let self, let ptr {
                AIMetalGate.run("mt_prepare", model: instructionProfile) { tv_offline_prepare(ptr, modelPath) }
            }
        }
    }
    func retire() {
        nmt?.retire()
        tv_offline_retire(ptr)
    }
    deinit {
        if let ptr {
            let address = UInt(bitPattern:ptr)
            Self.queue.async { tv_offline_close(OpaquePointer(bitPattern:address)) }
        }
    }
    func translate(_ core: CoreBridge, _ text: String, _ source: String, _ target: String, context: [String] = []) async throws -> String {
        if let nmt {
            let value = try await nmt.translate(text, source, target)
            guard let output = try TranslationVault.call(core,"offlineResult","offline",
                ["text":value,"target":target]).service_text else { throw URLError(.cannotDecodeContentData) }
            return output
        }
        guard self.ptr != nil else { throw URLError(.fileDoesNotExist) }
        var args: [String:Any] = ["text":text,"source":source,"target":target]
        if includeContext && !context.isEmpty { args["context"] = context }
        if joinsSpeech, let previous = context.last { args["previous_caption"] = previous }
        let instruction = try TranslationVault.call(core,"instruction",instructionProfile,args)
        guard let prompt = instruction.service_text else { throw URLError(.badURL) }
        let line = instruction.service_body ?? text
        let work = OfflineWork()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                Self.queue.async { [self] in
                    continuation.resume(with: Result {
                        guard work.start() else { throw CancellationError() }
                        defer { work.finish() }
                        let bytes = AIMetalGate.run("mt_infer", model: instructionProfile) {
                            tv_offline_run(self.ptr, modelPath, prompt, line)
                        }
                        guard let bytes,
                              let value = String(validatingCString:bytes),
                              let output = try TranslationVault.call(core,"offlineResult","offline",
                                ["text":value,"target":target]).service_text else { throw URLError(.cannotDecodeContentData) }
                        return output
                    })
                }
            }
        } onCancel: { [self] in work.cancel { tv_offline_cancel(self.ptr) } }
    }
    private final class OfflineWork: @unchecked Sendable {
        private let lock = NSLock()
        private var running = false, cancelled = false
        func start() -> Bool { lock.withLock { running = !cancelled; return running } }
        func finish() { lock.withLock { running = false } }
        func cancel(_ stop: () -> Void) { lock.withLock { cancelled = true; if running { stop() } } }
    }
}

struct CustomTranslationModel: Identifiable, Hashable, Codable, Sendable {
    let id: String
    let displayName: String
    let fileName: String
    let urlString: String

    var url: URL? { URL(string: urlString) }

    var directory: URL {
        URL.cachesDirectory.appendingPathComponent("translation-custom-gguf", isDirectory: true)
            .appendingPathComponent(id, isDirectory: true)
    }

    var file: URL { directory.appendingPathComponent(fileName) }

    var installed: Bool {
        let size = (try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0
        return size > 1_000_000
    }
}

enum CustomTranslationModelStore {
    private static let catalogKey = "translation.custom_gguf_models"

    static var catalog: [CustomTranslationModel] {
        get {
            guard let data = UserDefaults.standard.data(forKey: catalogKey),
                  let list = try? JSONDecoder().decode([CustomTranslationModel].self, from: data) else {
                return []
            }
            return list
        }
        set {
            if let data = try? JSONEncoder().encode(newValue) {
                UserDefaults.standard.set(data, forKey: catalogKey)
            }
        }
    }

    static func model(id: String) -> CustomTranslationModel? {
        catalog.first { $0.id == id }
    }

    @discardableResult
    static func add(name: String, urlString: String) -> CustomTranslationModel? {
        let trimmedName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedUrl = urlString.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedName.isEmpty,
              let parsed = URL(string: trimmedUrl),
              let scheme = parsed.scheme?.lowercased(),
              let host = parsed.host, !host.isEmpty,
              parsed.user == nil, parsed.password == nil,
              scheme == "https" || (scheme == "http" && RemoteAsrConfig.isLanHost(host)) else {
            return nil
        }
        let slug = "gguf_" + UUID().uuidString.prefix(8).lowercased()
        let last = parsed.lastPathComponent
        let fileName = last.lowercased().hasSuffix(".gguf") ? last : "model.gguf"
        let item = CustomTranslationModel(id: slug, displayName: trimmedName, fileName: fileName, urlString: trimmedUrl)
        var list = catalog
        list.append(item)
        catalog = list
        return item
    }

    static func remove(_ model: CustomTranslationModel) {
        let fm = FileManager.default
        if fm.fileExists(atPath: model.directory.path) {
            try? fm.removeItem(at: model.directory)
        }
        catalog = catalog.filter { $0.id != model.id }
    }

    static func removeAllDownloadedFiles() {
        let root = URL.cachesDirectory.appendingPathComponent("translation-custom-gguf", isDirectory: true)
        if FileManager.default.fileExists(atPath: root.path) {
            try? FileManager.default.removeItem(at: root)
        }
    }

    static func download(_ model: CustomTranslationModel, from url: URL,
                         progress: @escaping @Sendable (Int) -> Void) async throws {
        let (temp, response) = try await OfflineTranslator.downloadFile(from: url, expectedSize: 0, progress: progress)
        defer { try? FileManager.default.removeItem(at: temp) }
        guard (response as? HTTPURLResponse)?.statusCode == 200 else {
            throw URLError(.badServerResponse)
        }
        let size = (try? temp.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0
        guard size > 1_000_000 else { throw URLError(.cannotDecodeContentData) }
        // Verify GGUF 4-byte magic header ("GGUF") so HTML error pages are rejected.
        let handle = try FileHandle(forReadingFrom: temp)
        let magic = try handle.read(upToCount: 4)
        try? handle.close()
        guard magic == Data([0x47, 0x47, 0x55, 0x46]) else {
            throw URLError(.cannotDecodeContentData)
        }
        try Task.checkCancellation()
        let fm = FileManager.default
        try fm.createDirectory(at: model.directory, withIntermediateDirectories: true)
        if fm.fileExists(atPath: model.file.path) { try fm.removeItem(at: model.file) }
        try fm.moveItem(at: temp, to: model.file)
    }
}
