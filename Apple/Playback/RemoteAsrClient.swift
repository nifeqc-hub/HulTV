import Foundation
import NaturalLanguage
import SwiftUI
import TVEngineKit

enum RemoteAsrProvider: String, CaseIterable, Identifiable, Sendable {
    case llamaLan = "llama_lan"
    case openaiWhisper = "openai_whisper"
    case dashscopeQwen = "dashscope_qwen"
    case realtimeWebSocket = "realtime_ws"

    var id: String { rawValue }

    var defaultEndpoint: String {
        switch self {
        case .llamaLan: return "http://192.168.1.2:18946"
        case .openaiWhisper: return "https://api.openai.com/v1/audio/transcriptions"
        case .dashscopeQwen: return "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions"
        case .realtimeWebSocket: return "wss://dashscope.aliyuncs.com/api-ws/v1/realtime?model=qwen-audio-4-asr-realtime"
        }
    }

    var defaultModel: String {
        switch self {
        case .llamaLan: return "default"
        case .openaiWhisper: return "whisper-1"
        case .dashscopeQwen: return "qwen3-asr-flash"
        case .realtimeWebSocket: return "qwen-audio-4-asr-realtime"
        }
    }

    var localizationKey: String.LocalizationValue {
        switch self {
        case .llamaLan: return "speech.remote_provider_llama"
        case .openaiWhisper: return "speech.remote_provider_openai"
        case .dashscopeQwen: return "speech.remote_provider_dashscope"
        case .realtimeWebSocket: return "speech.remote_provider_realtime_ws"
        }
    }

    var displayName: String {
        if self == .realtimeWebSocket {
            return "Realtime WebSocket (Qwen4 / OpenAI / Deepgram / LAN)"
        }
        return String(localized: localizationKey, bundle: InterfaceLanguage.bundle)
    }

    func next() -> RemoteAsrProvider {
        let all = Self.allCases
        let idx = all.firstIndex(of: self) ?? 0
        return all[(idx + 1) % all.count]
    }
}

struct RemoteAsrConfig: Equatable, Sendable {
    var enabled: Bool
    var provider: RemoteAsrProvider
    var endpoint: String
    var apiKey: String
    var model: String

    static func isLanHost(_ host: String?) -> Bool {
        guard let raw = host, !raw.isEmpty else { return false }
        let h = raw.trimmingCharacters(in: CharacterSet(charactersIn: "[]")).lowercased()
        if h == "localhost" || h == "::1" || (h.hasSuffix(".local") && h.count > 6 && !h.contains("..")) {
            return true
        }
        let parts = h.split(separator: ".", omittingEmptySubsequences: false)
        if parts.count == 4, let a = Int(parts[0]), let b = Int(parts[1]),
           let c = Int(parts[2]), let d = Int(parts[3]),
           (0...255).contains(a), (0...255).contains(b),
           (0...255).contains(c), (0...255).contains(d) {
            if a == 127 || a == 10 { return true }
            if a == 192 && b == 168 { return true }
            if a == 172 && (16...31).contains(b) { return true }
            if a == 169 && b == 254 { return true }
            if a == 100 && (64...127).contains(b) { return true }
        }
        if h.hasPrefix("fc") || h.hasPrefix("fd") || h.hasPrefix("fe80:") {
            return h.contains(":")
        }
        return false
    }

    var isReady: Bool {
        guard enabled else { return false }
        let trimmed = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed), let scheme = url.scheme?.lowercased(),
              let host = url.host, !host.isEmpty,
              url.user == nil, url.password == nil else { return false }
        let lan = Self.isLanHost(host)
        if provider == .realtimeWebSocket {
            guard scheme == "wss" || (scheme == "ws" && lan) else { return false }
        } else {
            guard scheme == "https" || (scheme == "http" && lan) else { return false }
        }
        if !lan && provider != .llamaLan && apiKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return false
        }
        return true
    }

    private var credentialSlot: String {
        "speech.remote.credential." + provider.rawValue + "." + endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private static let storageLock = NSLock()

    private static func endpointKey(for provider: RemoteAsrProvider) -> String {
        "speech.remote.endpoint." + provider.rawValue
    }

    private static func modelKey(for provider: RemoteAsrProvider) -> String {
        "speech.remote.model." + provider.rawValue
    }

    static func savedEndpoint(for provider: RemoteAsrProvider) -> String {
        let d = UserDefaults.standard
        if let perProvider = d.string(forKey: endpointKey(for: provider)), !perProvider.isEmpty {
            return perProvider
        }
        let active = RemoteAsrProvider(rawValue: d.string(forKey: "speech.remote.provider") ?? "") ?? .llamaLan
        return active == provider ? (d.string(forKey: "speech.remote.endpoint") ?? "") : ""
    }

    static func savedModel(for provider: RemoteAsrProvider) -> String {
        let d = UserDefaults.standard
        if let perProvider = d.string(forKey: modelKey(for: provider)), !perProvider.isEmpty {
            return perProvider
        }
        let active = RemoteAsrProvider(rawValue: d.string(forKey: "speech.remote.provider") ?? "") ?? .llamaLan
        return active == provider ? (d.string(forKey: "speech.remote.model") ?? "") : ""
    }

    static func load() -> RemoteAsrConfig {
        storageLock.lock()
        defer { storageLock.unlock() }
        let d = UserDefaults.standard
        let provider = RemoteAsrProvider(rawValue: d.string(forKey: "speech.remote.provider") ?? "") ?? .llamaLan
        let perProviderEndpoint = d.string(forKey: endpointKey(for: provider)) ?? ""
        let endpoint = perProviderEndpoint.isEmpty ? (d.string(forKey: "speech.remote.endpoint") ?? "") : perProviderEndpoint
        let perProviderModel = d.string(forKey: modelKey(for: provider)) ?? ""
        let model = perProviderModel.isEmpty ? (d.string(forKey: "speech.remote.model") ?? "") : perProviderModel
        var config = RemoteAsrConfig(
            enabled: d.bool(forKey: "speech.remote.enabled"),
            provider: provider,
            endpoint: endpoint,
            apiKey: d.string(forKey: "speech.remote.api_key") ?? "",
            model: model
        )
        if let ref = d.string(forKey: config.credentialSlot) {
            guard let credential = try? SourceKeychain.read(ref),
                  credential.address == config.endpoint, credential.username == provider.rawValue else {
                if provider != .llamaLan { config.enabled = false }
                config.apiKey = ""
                return config
            }
            config.apiKey = credential.password
        } else if !config.apiKey.isEmpty {
            if let ref = try? SourceKeychain.insert(SourceCredential(
                address: config.endpoint, username: provider.rawValue, password: config.apiKey)) {
                d.set(ref, forKey: config.credentialSlot)
                d.removeObject(forKey: "speech.remote.api_key")
            } else {
                if provider != .llamaLan { config.enabled = false }
                config.apiKey = ""
            }
        }
        return config
    }

    func save() -> Bool {
        Self.storageLock.lock()
        defer { Self.storageLock.unlock() }
        let d = UserDefaults.standard
        let old = d.string(forKey: credentialSlot)
        let secret = apiKey.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedEndpoint = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedModel = model.trimmingCharacters(in: .whitespacesAndNewlines)
        if secret.isEmpty {
            d.removeObject(forKey: credentialSlot)
        } else {
            guard let ref = try? SourceKeychain.insert(SourceCredential(
                address: trimmedEndpoint,
                username: provider.rawValue, password: secret)) else { return false }
            d.set(ref, forKey: credentialSlot)
        }
        if let old { SourceKeychain.delete(old) }
        d.removeObject(forKey: "speech.remote.api_key")
        d.set(enabled, forKey: "speech.remote.enabled")
        d.set(provider.rawValue, forKey: "speech.remote.provider")
        d.set(trimmedEndpoint, forKey: "speech.remote.endpoint")
        d.set(trimmedModel, forKey: "speech.remote.model")
        if !trimmedEndpoint.isEmpty { d.set(trimmedEndpoint, forKey: Self.endpointKey(for: provider)) }
        if !trimmedModel.isEmpty { d.set(trimmedModel, forKey: Self.modelKey(for: provider)) }
        return true
    }

    static func statusSummary(_ config: RemoteAsrConfig = .load()) -> String {
        guard config.enabled else {
            return String(localized: "speech.remote_off", bundle: InterfaceLanguage.bundle)
        }
        return config.isReady
            ? config.provider.displayName
            : String(localized: "speech.remote_incomplete", bundle: InterfaceLanguage.bundle)
    }
}

struct RemoteAsrEditor: View {
    let onSaved: () -> Void
    let onCancel: () -> Void
    @State private var saveFailed = false
    @State private var enabled: Bool
    @State private var provider: RemoteAsrProvider
    @State private var endpoint: String
    @State private var apiKey: String
    @State private var model: String
    @State private var draftEndpoints: [RemoteAsrProvider: String]
    @State private var draftModels: [RemoteAsrProvider: String]

    init(onSaved: @escaping () -> Void, onCancel: @escaping () -> Void) {
        self.onSaved = onSaved
        self.onCancel = onCancel
        let cfg = RemoteAsrConfig.load()
        var savedEndpoints: [RemoteAsrProvider: String] = [:]
        var savedModels: [RemoteAsrProvider: String] = [:]
        for p in RemoteAsrProvider.allCases {
            let ep = RemoteAsrConfig.savedEndpoint(for: p)
            if !ep.isEmpty { savedEndpoints[p] = ep }
            let md = RemoteAsrConfig.savedModel(for: p)
            if !md.isEmpty { savedModels[p] = md }
        }
        _enabled = State(initialValue: cfg.enabled)
        _provider = State(initialValue: cfg.provider)
        let initialEndpoint = cfg.endpoint.isEmpty
            ? (cfg.provider == .llamaLan ? "" : cfg.provider.defaultEndpoint)
            : cfg.endpoint
        _endpoint = State(initialValue: initialEndpoint)
        _apiKey = State(initialValue: cfg.apiKey)
        _model = State(initialValue: cfg.model.isEmpty ? cfg.provider.defaultModel : cfg.model)
        _draftEndpoints = State(initialValue: savedEndpoints)
        _draftModels = State(initialValue: savedModels)
    }

    var body: some View {
        Group {
            Button { enabled.toggle() } label: {
                TVMenuRowLabel(
                    title: "speech.remote_enabled",
                    value: String(localized: enabled ? "speech.remote_on" : "speech.remote_off", bundle: InterfaceLanguage.bundle),
                    selected: enabled)
            }
            .buttonStyle(TVMenuRowButtonStyle(isSelected: enabled))

            Button {
                let prev = provider
                let trimmedEp = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
                let trimmedMd = model.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmedEp.isEmpty { draftEndpoints[prev] = trimmedEp }
                if !trimmedMd.isEmpty { draftModels[prev] = trimmedMd }
                let next = prev.next()
                apiKey = ""
                provider = next
                if let saved = draftEndpoints[next], !saved.isEmpty {
                    endpoint = saved
                } else {
                    endpoint = next == .llamaLan ? "" : next.defaultEndpoint
                }
                if let savedMd = draftModels[next], !savedMd.isEmpty {
                    model = savedMd
                } else {
                    model = next.defaultModel
                }
            } label: {
                TVMenuRowLabel(title: "speech.remote_provider", value: provider.displayName)
            }
            .buttonStyle(TVMenuRowButtonStyle())

            VStack(alignment: .leading, spacing: 6) {
                Text("speech.remote_endpoint")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                    .padding(.horizontal, 12)
                TextField(provider.defaultEndpoint, text: $endpoint)
                    .onChange(of: endpoint) { _, _ in apiKey = "" }
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("speech.remote_api_key")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                    .padding(.horizontal, 12)
                SecureField(String(localized: "speech.remote_api_key", bundle: InterfaceLanguage.bundle),
                          text: $apiKey)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("speech.remote_model")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                    .padding(.horizontal, 12)
                TextField(provider.defaultModel, text: $model)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
            }

            if saveFailed {
                Text("speech.remote_save_failed").foregroundStyle(.red)
            }
            Button {
                let config = RemoteAsrConfig(enabled: enabled, provider: provider,
                                             endpoint: endpoint, apiKey: apiKey, model: model)
                guard (!enabled || config.isReady) && config.save() else {
                    saveFailed = true
                    return
                }
                onSaved()
            } label: {
                TVMenuRowLabel(title: "speech.remote_save", selected: true)
            }
            .buttonStyle(TVMenuRowButtonStyle(isSelected: true))

            Button(action: onCancel) {
                TVMenuRowLabel(title: "speech.remote_cancel")
            }
            .buttonStyle(TVMenuRowButtonStyle())

            Text("speech.remote_api_note")
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(AppTheme.secondaryText)
                .padding(.horizontal, 14)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

struct RemoteAsrResult: Sendable {
    let text: String
    let detectedLanguage: String
    let elapsedUs: Int64
    var onsetUs: Int64 = 0
    var endUs: Int64? = nil
    var capped: Bool = false
    var rawLength: Int = -1
}

private final class AsrRedirectPolicy: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

enum RemoteAsrErrorKind: Sendable { case none, auth, quota, endpoint, disconnected }

final class RemoteAsrClient: @unchecked Sendable {
    private static let lanColdIdleNs: UInt64 = 120_000_000_000
    private static let lanColdTimeoutSeconds: TimeInterval = 8.0
    private static let warmTimeoutSeconds: TimeInterval = 5.0
    private static let warmupLock = NSLock()
    private nonisolated(unsafe) static var lastLanSuccessNs: UInt64 = 0
    private nonisolated(unsafe) static var warmingLan = false

    private let config: RemoteAsrConfig
    private let session: URLSession
    private let taskLock = NSLock()
    private var activeTask: URLSessionDataTask?
    private var wsTask: URLSessionWebSocketTask?
    private var wsConfigured = false
    private var cancelled = false
    private(set) var lastError: RemoteAsrErrorKind = .none

    private static func isColdLan(_ cfg: RemoteAsrConfig) -> Bool {
        guard cfg.enabled, cfg.isReady, cfg.provider == .llamaLan,
              let host = URL(string: cfg.endpoint)?.host, RemoteAsrConfig.isLanHost(host) else { return false }
        let last = warmupLock.withLock { lastLanSuccessNs }
        let now = DispatchTime.now().uptimeNanoseconds
        return last == 0 || now &- last >= lanColdIdleNs
    }

    static func warmupIfColdLan() {
        let cfg = RemoteAsrConfig.load()
        guard isColdLan(cfg) else { return }
        let shouldStart = warmupLock.withLock { () -> Bool in
            guard !warmingLan else { return false }
            warmingLan = true
            return true
        }
        guard shouldStart else { return }
        DispatchQueue.global(qos: .utility).async {
            defer { warmupLock.withLock { warmingLan = false } }
            let silence = [Float](repeating: 0, count: 3200)
            let client = RemoteAsrClient(config: cfg)
            _ = client.transcribeSync(samples: silence, sampleRate: 16_000, languageHint: "auto")
        }
    }

    init(config: RemoteAsrConfig) {
        self.config = config
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = Self.lanColdTimeoutSeconds
        cfg.timeoutIntervalForResource = Self.lanColdTimeoutSeconds
        self.session = URLSession(configuration: cfg, delegate: AsrRedirectPolicy(), delegateQueue: nil)
    }

    deinit {
        session.invalidateAndCancel()
    }

    func cancel() {
        taskLock.withLock {
            activeTask?.cancel()
            activeTask = nil
            wsTask?.cancel(with: .normalClosure, reason: nil)
            wsTask = nil
            wsConfigured = false
            cancelled = true
        }
    }

    static func encodePcm16(_ samples: [Float], sourceRate: Int) -> Data {
        let pcm16: [Int16]
        if sourceRate == 16_000 {
            pcm16 = samples.map { Int16(max(-1.0, min(1.0, $0)) * 32767.0) }
        } else {
            let ratio = Double(sourceRate) / 16_000.0
            let outCount = max(1, Int(Double(samples.count) / ratio))
            var out = [Int16](repeating: 0, count: outCount)
            for i in 0..<outCount {
                let src = Double(i) * ratio
                let idx = min(samples.count - 1, Int(src))
                let next = min(samples.count - 1, idx + 1)
                let frac = Float(src - Double(idx))
                let val = samples[idx] * (1 - frac) + samples[next] * frac
                out[i] = Int16(max(-1.0, min(1.0, val)) * 32767.0)
            }
            pcm16 = out
        }
        var data = Data(capacity: pcm16.count * 2)
        pcm16.withUnsafeBufferPointer { ptr in
            if let base = ptr.baseAddress {
                data.append(UnsafeBufferPointer(start: UnsafeRawPointer(base).assumingMemoryBound(to: UInt8.self),
                                                count: pcm16.count * 2))
            }
        }
        return data
    }

    static func encodeWav16k(_ samples: [Float], sourceRate: Int) -> Data {
        let pcm16: [Int16]
        if sourceRate == 16_000 {
            pcm16 = samples.map { Int16(max(-1.0, min(1.0, $0)) * 32767.0) }
        } else {
            let ratio = Double(sourceRate) / 16_000.0
            let outCount = max(1, Int(Double(samples.count) / ratio))
            var out = [Int16](repeating: 0, count: outCount)
            for i in 0..<outCount {
                let src = Double(i) * ratio
                let idx = min(samples.count - 1, Int(src))
                let next = min(samples.count - 1, idx + 1)
                let frac = Float(src - Double(idx))
                let val = samples[idx] * (1 - frac) + samples[next] * frac
                out[i] = Int16(max(-1.0, min(1.0, val)) * 32767.0)
            }
            pcm16 = out
        }
        let dataBytes = UInt32(pcm16.count * 2)
        var wav = Data(capacity: 44 + Int(dataBytes))
        wav.append(contentsOf: [0x52, 0x49, 0x46, 0x46]) // RIFF
        wav.append(littleEndian: 36 + dataBytes)
        wav.append(contentsOf: [0x57, 0x41, 0x56, 0x45]) // WAVE
        wav.append(contentsOf: [0x66, 0x6D, 0x74, 0x20]) // fmt
        wav.append(littleEndian: UInt32(16))
        wav.append(littleEndian: UInt16(1)) // PCM
        wav.append(littleEndian: UInt16(1)) // mono
        wav.append(littleEndian: UInt32(16_000))
        wav.append(littleEndian: UInt32(32_000))
        wav.append(littleEndian: UInt16(2))
        wav.append(littleEndian: UInt16(16))
        wav.append(contentsOf: [0x64, 0x61, 0x74, 0x61]) // data
        wav.append(littleEndian: dataBytes)
        pcm16.withUnsafeBufferPointer { ptr in
            if let base = ptr.baseAddress {
                wav.append(UnsafeBufferPointer(start: UnsafeRawPointer(base).assumingMemoryBound(to: UInt8.self),
                                               count: Int(dataBytes)))
            }
        }
        return wav
    }

    static func cleanTranscript(_ raw: String) -> String {
        let stripped = raw.replacingOccurrences(of: "<\\|[^|>]*\\|>", with: "", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !stripped.isEmpty else { return "" }
        if (stripped.hasPrefix("[") && stripped.hasSuffix("]"))
            || (stripped.hasPrefix("(") && stripped.hasSuffix(")"))
            || (stripped.hasPrefix("\u{266A}") && stripped.hasSuffix("\u{266A}")) {
            return ""
        }
        let hasWord = stripped.unicodeScalars.contains {
            CharacterSet.letters.contains($0) || CharacterSet.decimalDigits.contains($0)
        }
        return hasWord ? stripped : ""
    }

    static func detectedLanguage(_ text: String, hint: String) -> String {
        if text.count >= 12 {
            let recognizer = NLLanguageRecognizer()
            recognizer.processString(text)
            if let (top, confidence) = recognizer.languageHypotheses(withMaximum: 1).first,
               confidence >= 0.75, mapAsrLanguage(top.rawValue) == nil {
                return "auto"
            }
        }
        if !hint.isEmpty && hint != "auto" { return hint }
        guard let tag = NLLanguageRecognizer.dominantLanguage(for: text) else { return "auto" }
        return mapAsrLanguage(tag.rawValue) ?? "auto"
    }

    static func mapAsrLanguage(_ name: String) -> String? {
        switch name.lowercased() {
        case "chinese", "mandarin", "zh", "zh-hans", "zh-hant": return "zh"
        case "english", "en": return "en"
        case "japanese", "ja": return "ja"
        case "spanish", "es": return "es"
        case "korean", "ko": return "ko"
        case "french", "fr": return "fr"
        case "german", "de": return "de"
        case "italian", "it": return "it"
        default: return nil
        }
    }

    static func parseAsrTag(_ raw: String, fallbackLang: String) -> (text: String, language: String) {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if let range = trimmed.range(of: "<asr_text>") {
            let prefix = String(trimmed[..<range.lowerBound])
                .replacingOccurrences(of: "language", with: "", options: .caseInsensitive)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            let text = cleanTranscript(String(trimmed[range.upperBound...]))
            return (text, mapAsrLanguage(prefix) ?? fallbackLang)
        }
        if trimmed.lowercased().hasPrefix("language ") {
            let rest = trimmed.dropFirst(9).trimmingCharacters(in: .whitespaces)
            let seps = CharacterSet(charactersIn: " .\t\n,:\u{3002}\u{FF1A}")
            let wordEnd = rest.rangeOfCharacter(from: seps)?.lowerBound ?? rest.endIndex
            let langToken = String(rest[..<wordEnd])
            let isAsciiWord = !langToken.isEmpty && langToken.allSatisfy { $0.isASCII && ($0.isLetter || $0 == "-") }
            if let mapped = mapAsrLanguage(langToken) {
                let body = String(rest[wordEnd...]).trimmingCharacters(in: seps)
                return (cleanTranscript(body), mapped)
            }
            let afterWord = rest[wordEnd...]
            let hasTagBoundary = afterWord.isEmpty
                || afterWord.first.map { ".:\u{3002}\u{FF1A}".contains($0) } == true
            if isAsciiWord && hasTagBoundary {
                let body = String(afterWord).trimmingCharacters(in: seps)
                return (cleanTranscript(body), fallbackLang)
            }
        }
        return (cleanTranscript(trimmed), fallbackLang)
    }

    private func resolvedURL() -> URL? {
        let raw = config.endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard var comps = URLComponents(string: raw) else { return nil }
        if config.provider == .realtimeWebSocket {
            return comps.url
        }
        if comps.path.isEmpty || comps.path == "/" {
            comps.path = config.provider == .openaiWhisper
                ? "/v1/audio/transcriptions"
                : "/v1/chat/completions"
        }
        return comps.url
    }

    private enum WsDialect {
        case realtimeJson
        case deepgramBinary
        case genericBinary
    }

    private func wsDialect(for url: URL) -> WsDialect {
        let host = (url.host ?? "").lowercased()
        let path = url.path.lowercased()
        if host.contains("deepgram.com") || path.contains("/listen") {
            return .deepgramBinary
        }
        if host.contains("dashscope") || host.contains("openai.com") || path.contains("realtime") {
            return .realtimeJson
        }
        return .genericBinary
    }

    private func ensureWebSocket(url: URL, dialect: WsDialect, effectiveModel: String,
                                 languageHint: String) -> URLSessionWebSocketTask? {
        let existing: URLSessionWebSocketTask? = taskLock.withLock {
            guard !cancelled else { return nil }
            if let ws = wsTask, ws.state == .running { return ws }
            wsTask?.cancel(with: .goingAway, reason: nil)
            wsTask = nil
            wsConfigured = false
            return nil
        }
        if let existing { return existing }

        var req = URLRequest(url: url)
        let key = config.apiKey.trimmingCharacters(in: .whitespacesAndNewlines)
        if !key.isEmpty {
            let prefix = dialect == .deepgramBinary ? "Token" : "Bearer"
            req.setValue("\(prefix) \(key)", forHTTPHeaderField: "Authorization")
        }
        if (url.host ?? "").lowercased().contains("openai.com") {
            req.setValue("realtime=v1", forHTTPHeaderField: "OpenAI-Beta")
        }
        let ws = session.webSocketTask(with: req)
        let attached: Bool = taskLock.withLock {
            guard !cancelled else { return false }
            wsTask = ws
            wsConfigured = false
            return true
        }
        guard attached else { ws.cancel(with: .goingAway, reason: nil); return nil }
        ws.resume()

        if dialect == .realtimeJson {
            var transcription: [String: Any] = ["model": effectiveModel]
            if languageHint != "auto" && !languageHint.isEmpty {
                transcription["language"] = languageHint.hasPrefix("zh") ? "zh" : languageHint
            }
            let sessionUpdate: [String: Any] = [
                "type": "session.update",
                "session": [
                    "input_audio_format": "pcm16",
                    "input_audio_transcription": transcription,
                    "turn_detection": NSNull()
                ]
            ]
            if let data = try? JSONSerialization.data(withJSONObject: sessionUpdate),
               let text = String(data: data, encoding: .utf8) {
                final class SendBox: @unchecked Sendable { var ok = false }
                let box = SendBox()
                let sem = DispatchSemaphore(value: 0)
                ws.send(.string(text)) { err in
                    box.ok = (err == nil)
                    sem.signal()
                }
                guard sem.wait(timeout: .now() + .seconds(2)) == .success, box.ok else {
                    taskLock.withLock { wsTask?.cancel(with: .goingAway, reason: nil); wsTask = nil; wsConfigured = false }
                    return nil
                }
            }
        }
        taskLock.withLock { wsConfigured = true }
        return ws
    }

    private func transcribeWebSocketSync(samples: [Float], sampleRate: Int, languageHint: String) -> RemoteAsrResult? {
        guard let url = resolvedURL() else { return nil }
        let dialect = wsDialect(for: url)
        let modelName = config.model.trimmingCharacters(in: .whitespacesAndNewlines)
        let effectiveModel = modelName.isEmpty ? config.provider.defaultModel : modelName
        guard let ws = ensureWebSocket(url: url, dialect: dialect, effectiveModel: effectiveModel,
                                       languageHint: languageHint) else { return nil }

        let pcm = Self.encodePcm16(samples, sourceRate: sampleRate)
        let startNs = DispatchTime.now().uptimeNanoseconds

        func sendMsg(_ msg: URLSessionWebSocketTask.Message) -> Bool {
            final class Box: @unchecked Sendable { var ok = false }
            let box = Box()
            let sem = DispatchSemaphore(value: 0)
            ws.send(msg) { err in
                box.ok = (err == nil)
                sem.signal()
            }
            return sem.wait(timeout: .now() + .seconds(3)) == .success && box.ok
        }

        if dialect == .realtimeJson {
            let appendObj: [String: Any] = [
                "type": "input_audio_buffer.append",
                "audio": pcm.base64EncodedString()
            ]
            let commitObj: [String: Any] = ["type": "input_audio_buffer.commit"]
            guard let appendData = try? JSONSerialization.data(withJSONObject: appendObj),
                  let appendStr = String(data: appendData, encoding: .utf8),
                  let commitData = try? JSONSerialization.data(withJSONObject: commitObj),
                  let commitStr = String(data: commitData, encoding: .utf8),
                  sendMsg(.string(appendStr)),
                  sendMsg(.string(commitStr)) else {
                taskLock.withLock { wsTask?.cancel(with: .goingAway, reason: nil); wsTask = nil; wsConfigured = false }
                return nil
            }
        } else {
            guard sendMsg(.data(pcm)) else {
                taskLock.withLock { wsTask?.cancel(with: .goingAway, reason: nil); wsTask = nil; wsConfigured = false }
                return nil
            }
        }

        let deadline = DispatchTime.now() + .milliseconds(4500)
        let fallbackLang = languageHint == "auto" ? "" : languageHint
        var bestText = ""
        var bestLang = fallbackLang

        while DispatchTime.now() < deadline {
            final class RecvBox: @unchecked Sendable {
                var text: String?
                var failed = false
            }
            let box = RecvBox()
            let sem = DispatchSemaphore(value: 0)
            ws.receive { result in
                switch result {
                case .success(let msg):
                    switch msg {
                    case .string(let s): box.text = s
                    case .data(let d): box.text = String(data: d, encoding: .utf8)
                    @unknown default: break
                    }
                case .failure:
                    box.failed = true
                }
                sem.signal()
            }
            if sem.wait(timeout: deadline) != .success {
                taskLock.withLock { wsTask?.cancel(with: .goingAway, reason: nil); wsTask = nil; wsConfigured = false }
                break
            }
            if box.failed {
                taskLock.withLock { wsTask?.cancel(with: .goingAway, reason: nil); wsTask = nil; wsConfigured = false }
                break
            }
            guard let raw = box.text, !raw.isEmpty else { continue }
            guard let data = raw.data(using: .utf8),
                  let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                let cleaned = Self.cleanTranscript(raw)
                if !cleaned.isEmpty {
                    let elapsedUs = Int64((DispatchTime.now().uptimeNanoseconds - startNs) / 1_000)
                    return RemoteAsrResult(text: cleaned, detectedLanguage: fallbackLang, elapsedUs: elapsedUs)
                }
                continue
            }

            if dialect == .deepgramBinary {
                if let channel = json["channel"] as? [String: Any],
                   let alts = channel["alternatives"] as? [[String: Any]],
                   let transcript = alts.first?["transcript"] as? String {
                    let cleaned = Self.cleanTranscript(transcript)
                    if !cleaned.isEmpty { bestText = cleaned }
                    if (json["is_final"] as? Bool) == true && !bestText.isEmpty { break }
                }
                continue
            }

            if dialect == .realtimeJson {
                let type = (json["type"] as? String ?? "").lowercased()
                if type == "error" {
                    taskLock.withLock { wsTask?.cancel(with: .goingAway, reason: nil); wsTask = nil; wsConfigured = false }
                    return nil
                }
                if let transcript = json["transcript"] as? String {
                    let parsed = Self.parseAsrTag(transcript, fallbackLang: fallbackLang)
                    if !parsed.text.isEmpty {
                        bestText = parsed.text
                        bestLang = parsed.language
                    }
                    if type.contains("completed") || type.contains("done") { break }
                } else if let text = json["text"] as? String {
                    let parsed = Self.parseAsrTag(text, fallbackLang: fallbackLang)
                    if !parsed.text.isEmpty {
                        bestText = parsed.text
                        bestLang = parsed.language
                        if type.contains("completed") || type.contains("done") || type.isEmpty { break }
                    }
                }
                continue
            }

            // Generic binary WS JSON response
            if let text = (json["text"] as? String) ?? (json["transcript"] as? String) {
                let parsed = Self.parseAsrTag(text, fallbackLang: fallbackLang)
                if !parsed.text.isEmpty {
                    bestText = parsed.text
                    bestLang = parsed.language
                    break
                }
            }
        }

        guard !bestText.isEmpty else { return nil }
        let elapsedUs = Int64((DispatchTime.now().uptimeNanoseconds - startNs) / 1_000)
        return RemoteAsrResult(text: bestText, detectedLanguage: bestLang, elapsedUs: elapsedUs)
    }

    func transcribeSync(samples: [Float], sampleRate: Int, languageHint: String) -> RemoteAsrResult? {
        if config.provider == .realtimeWebSocket {
            return transcribeWebSocketSync(samples: samples, sampleRate: sampleRate, languageHint: languageHint)
        }
        guard let url = resolvedURL() else { return nil }
        let wav = Self.encodeWav16k(samples, sourceRate: sampleRate)
        let startNs = DispatchTime.now().uptimeNanoseconds
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        let key = config.apiKey.trimmingCharacters(in: .whitespacesAndNewlines)
        if !key.isEmpty {
            request.setValue("Bearer \(key)", forHTTPHeaderField: "Authorization")
        }
        let modelName = config.model.trimmingCharacters(in: .whitespacesAndNewlines)
        let effectiveModel = modelName.isEmpty ? config.provider.defaultModel : modelName

        if config.provider == .openaiWhisper {
            let boundary = "IPTVAsrBoundary\(UUID().uuidString.replacingOccurrences(of: "-", with: ""))"
            request.setValue("multipart/form-data; boundary=\(boundary)", forHTTPHeaderField: "Content-Type")
            var body = Data()
            func addField(_ name: String, _ value: String) {
                body.append("--\(boundary)\r\nContent-Disposition: form-data; name=\"\(name)\"\r\n\r\n\(value)\r\n".data(using: .utf8)!)
            }
            addField("model", effectiveModel)
            addField("response_format", "verbose_json")
            if languageHint != "auto" && !languageHint.isEmpty {
                let code = languageHint.hasPrefix("zh") ? "zh" : languageHint
                addField("language", code)
            }
            body.append("--\(boundary)\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n".data(using: .utf8)!)
            body.append(wav)
            body.append("\r\n--\(boundary)--\r\n".data(using: .utf8)!)
            request.httpBody = body
        } else {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            var payload: [String: Any] = [
                "model": effectiveModel,
                "messages": [[
                    "role": "user",
                    "content": [[
                        "type": "input_audio",
                        "input_audio": [
                            "data": wav.base64EncodedString(),
                            "format": "wav"
                        ]
                    ]]
                ]],
                "temperature": 0,
                "max_tokens": 128
            ]
            if config.provider == .llamaLan && languageHint != "auto" {
                payload["language"] = languageHint
            }
            guard let body = try? JSONSerialization.data(withJSONObject: payload) else { return nil }
            request.httpBody = body
        }

        final class ResponseBox: @unchecked Sendable {
            var data: Data?
            var statusCode = 0
        }
        let coldLan = Self.isColdLan(config)
        let timeoutSeconds = coldLan ? Self.lanColdTimeoutSeconds : Self.warmTimeoutSeconds
        request.timeoutInterval = timeoutSeconds
        let box = ResponseBox()
        let sem = DispatchSemaphore(value: 0)
        let task = session.dataTask(with: request) { data, response, _ in
            box.data = data
            box.statusCode = (response as? HTTPURLResponse)?.statusCode ?? 0

            sem.signal()
        }
        taskLock.withLock {
            activeTask = task
            if cancelled { task.cancel() }
        }
        task.resume()
        let completed = sem.wait(timeout: .now() + timeoutSeconds) == .success
        taskLock.withLock {
            if activeTask === task {
                activeTask = nil
            }
        }
        guard completed else {
            task.cancel()
            taskLock.withLock { if !cancelled { lastError = .disconnected } }
            return nil
        }
        let elapsedUs = Int64((DispatchTime.now().uptimeNanoseconds - startNs) / 1_000)
        if box.statusCode == 401 || box.statusCode == 403 {
            taskLock.withLock { lastError = .auth }
            return nil
        }
        if box.statusCode == 429 {
            taskLock.withLock { lastError = .quota }
            return nil
        }
        if [400, 404, 405, 415, 422].contains(box.statusCode) {
            taskLock.withLock { lastError = .endpoint }
            return nil
        }
        guard (200..<300).contains(box.statusCode), let data = box.data, data.count <= 1_048_576,
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            taskLock.withLock { if !cancelled { lastError = .disconnected } }
            return nil
        }
        taskLock.withLock { lastError = .none }
        if config.provider == .llamaLan {
            Self.warmupLock.withLock { Self.lastLanSuccessNs = DispatchTime.now().uptimeNanoseconds }
        }

        let fallbackLang = languageHint == "auto" ? "" : languageHint
        if config.provider == .openaiWhisper {
            let text = Self.cleanTranscript(json["text"] as? String ?? "")
            let lang = (json["language"] as? String ?? fallbackLang).lowercased()
            return RemoteAsrResult(text: text, detectedLanguage: Self.mapAsrLanguage(lang) ?? fallbackLang, elapsedUs: elapsedUs)
        }
        if let choices = json["choices"] as? [[String: Any]],
           let msg = choices.first?["message"] as? [String: Any],
           let content = msg["content"] as? String {
            let parsed = Self.parseAsrTag(content, fallbackLang: fallbackLang)
            return RemoteAsrResult(text: parsed.text, detectedLanguage: parsed.language, elapsedUs: elapsedUs)
        }
        return nil
    }
}

final class RemoteAsrDecoder: @unchecked Sendable {
    private let client: RemoteAsrClient
    private var languageHint: String
    private var kanaMismatchStreak = 0
    private var hangulMismatchStreak = 0
    private var consecutiveFailures = 0
    private var cooldownUntilNs: UInt64 = 0

    init(config: RemoteAsrConfig, language: String) {
        self.client = RemoteAsrClient(config: config)
        self.languageHint = language
    }

    private func maybeCorrectLanguageHint(_ text: String) {
        guard !text.isEmpty else { return }
        var kana = 0
        var hangul = 0
        for scalar in text.unicodeScalars {
            if scalar.value >= 0x3040 && scalar.value <= 0x30FF { kana += 1 }
            else if scalar.value >= 0xAC00 && scalar.value <= 0xD7AF { hangul += 1 }
        }
        if languageHint != "ja" && kana >= 3 {
            kanaMismatchStreak += 1
            if kanaMismatchStreak >= 2 {
                let prev = languageHint
                languageHint = "ja"
                kanaMismatchStreak = 0
                TVEFlightRecorder.shared.record("SPEECH", "remote_asr_lang_autocorrect from=\(prev) to=ja")
            }
        } else {
            kanaMismatchStreak = 0
        }
        if languageHint != "ko" && hangul >= 3 {
            hangulMismatchStreak += 1
            if hangulMismatchStreak >= 2 {
                let prev = languageHint
                languageHint = "ko"
                hangulMismatchStreak = 0
                TVEFlightRecorder.shared.record("SPEECH", "remote_asr_lang_autocorrect from=\(prev) to=ko")
            }
        } else {
            hangulMismatchStreak = 0
        }
    }

    func cancel() {
        client.cancel()
    }

    var lastError: RemoteAsrErrorKind { client.lastError }

    var shouldFailSession: Bool {
        let kind = client.lastError
        return kind == .auth || kind == .endpoint || consecutiveFailures >= 5
    }

    func transcribe(_ audio: [Float]) -> RemoteAsrResult? {
        if DispatchTime.now().uptimeNanoseconds < cooldownUntilNs { return nil }
        guard let result = client.transcribeSync(samples: audio, sampleRate: 16_000, languageHint: languageHint) else {
            consecutiveFailures += 1
            if consecutiveFailures >= 5 {
                cooldownUntilNs = DispatchTime.now().uptimeNanoseconds + 10_000_000_000
            }
            return nil
        }
        consecutiveFailures = 0
        maybeCorrectLanguageHint(result.text)
        return result
    }
}

private extension Data {
    mutating func append<T: FixedWidthInteger>(littleEndian value: T) {
        var v = value.littleEndian
        Swift.withUnsafeBytes(of: &v) { append(contentsOf: $0) }
    }
}
