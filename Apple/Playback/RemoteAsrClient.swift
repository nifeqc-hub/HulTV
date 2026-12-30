import Foundation
import NaturalLanguage
import SwiftUI
import TVEngineKit

enum RemoteAsrProvider: String, CaseIterable, Identifiable, Sendable {
    case llamaLan = "llama_lan"
    case openaiWhisper = "openai_whisper"
    case dashscopeQwen = "dashscope_qwen"

    var id: String { rawValue }

    var defaultEndpoint: String {
        switch self {
        case .llamaLan: return ""
        case .openaiWhisper: return "https://api.openai.com/v1/audio/transcriptions"
        case .dashscopeQwen: return "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions"
        }
    }

    var defaultModel: String {
        switch self {
        case .llamaLan: return "default"
        case .openaiWhisper: return "whisper-1"
        case .dashscopeQwen: return "qwen3-asr-flash"
        }
    }

    var localizationKey: String.LocalizationValue {
        switch self {
        case .llamaLan: return "speech.remote_provider_llama"
        case .openaiWhisper: return "speech.remote_provider_openai"
        case .dashscopeQwen: return "speech.remote_provider_dashscope"
        }
    }

    var displayName: String {
        String(localized: localizationKey, bundle: InterfaceLanguage.bundle)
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

    var isReady: Bool {
        guard enabled else { return false }
        let trimmed = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed), let scheme = url.scheme?.lowercased(),
              (scheme == "https" || (provider == .llamaLan && scheme == "http" && apiKey.isEmpty)),
              url.user == nil, url.password == nil, url.host?.isEmpty == false else { return false }
        if provider != .llamaLan && apiKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return false
        }
        return true
    }

    private var credentialSlot: String {
        "speech.remote.credential." + provider.rawValue + "." + endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private static let storageLock = NSLock()

    static func load() -> RemoteAsrConfig {
        storageLock.lock()
        defer { storageLock.unlock() }
        let d = UserDefaults.standard
        let provider = RemoteAsrProvider(rawValue: d.string(forKey: "speech.remote.provider") ?? "") ?? .llamaLan
        var config = RemoteAsrConfig(
            enabled: d.bool(forKey: "speech.remote.enabled"),
            provider: provider,
            endpoint: d.string(forKey: "speech.remote.endpoint") ?? "",
            apiKey: d.string(forKey: "speech.remote.api_key") ?? "",
            model: d.string(forKey: "speech.remote.model") ?? ""
        )
        if let ref = d.string(forKey: config.credentialSlot) {
            guard let credential = try? SourceKeychain.read(ref),
                  credential.address == config.endpoint, credential.username == provider.rawValue else {
                config.enabled = false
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
                config.enabled = false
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
        if secret.isEmpty {
            d.removeObject(forKey: credentialSlot)
        } else {
            guard let ref = try? SourceKeychain.insert(SourceCredential(
                address: endpoint.trimmingCharacters(in: .whitespacesAndNewlines),
                username: provider.rawValue, password: secret)) else { return false }
            d.set(ref, forKey: credentialSlot)
        }
        if let old { SourceKeychain.delete(old) }
        d.removeObject(forKey: "speech.remote.api_key")
        d.set(enabled, forKey: "speech.remote.enabled")
        d.set(provider.rawValue, forKey: "speech.remote.provider")
        d.set(endpoint.trimmingCharacters(in: .whitespacesAndNewlines), forKey: "speech.remote.endpoint")
        d.set(model.trimmingCharacters(in: .whitespacesAndNewlines), forKey: "speech.remote.model")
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

    init(onSaved: @escaping () -> Void, onCancel: @escaping () -> Void) {
        self.onSaved = onSaved
        self.onCancel = onCancel
        let cfg = RemoteAsrConfig.load()
        _enabled = State(initialValue: cfg.enabled)
        _provider = State(initialValue: cfg.provider)
        _endpoint = State(initialValue: cfg.endpoint.isEmpty ? cfg.provider.defaultEndpoint : cfg.endpoint)
        _apiKey = State(initialValue: cfg.apiKey)
        _model = State(initialValue: cfg.model.isEmpty ? cfg.provider.defaultModel : cfg.model)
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
                let next = prev.next()
                apiKey = ""
                provider = next
                if endpoint.isEmpty || endpoint == prev.defaultEndpoint {
                    endpoint = next.defaultEndpoint
                }
                if model.isEmpty || model == prev.defaultModel {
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

final class RemoteAsrClient: @unchecked Sendable {
    private let config: RemoteAsrConfig
    private let session: URLSession
    private let taskLock = NSLock()
    private var activeTask: URLSessionDataTask?
    private var cancelled = false

    init(config: RemoteAsrConfig) {
        self.config = config
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 5.0
        cfg.timeoutIntervalForResource = 5.0
        self.session = URLSession(configuration: cfg, delegate: AsrRedirectPolicy(), delegateQueue: nil)
    }

    deinit {
        session.invalidateAndCancel()
    }

    func cancel() {
        taskLock.withLock {
            activeTask?.cancel()
            activeTask = nil

            cancelled = true
        }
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
        if comps.path.isEmpty || comps.path == "/" {
            comps.path = config.provider == .openaiWhisper
                ? "/v1/audio/transcriptions"
                : "/v1/chat/completions"
        }
        return comps.url
    }

    func transcribeSync(samples: [Float], sampleRate: Int, languageHint: String) -> RemoteAsrResult? {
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
        let completed = sem.wait(timeout: .now() + .seconds(5)) == .success
        taskLock.withLock {
            if activeTask === task {
                activeTask = nil
            }
        }
        guard completed else { task.cancel(); return nil }
        let elapsedUs = Int64((DispatchTime.now().uptimeNanoseconds - startNs) / 1_000)
        guard (200..<300).contains(box.statusCode), let data = box.data, data.count <= 1_048_576,
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            return nil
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
    private let languageHint: String
    private var consecutiveFailures = 0
    private var cooldownUntilNs: UInt64 = 0

    init(config: RemoteAsrConfig, language: String) {
        self.client = RemoteAsrClient(config: config)
        self.languageHint = language
    }

    func cancel() {
        client.cancel()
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
        return result
    }
}

private extension Data {
    mutating func append<T: FixedWidthInteger>(littleEndian value: T) {
        var v = value.littleEndian
        Swift.withUnsafeBytes(of: &v) { append(contentsOf: $0) }
    }
}
