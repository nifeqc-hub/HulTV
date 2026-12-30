import Foundation

enum TranslationBackend: String, Sendable, CaseIterable, Identifiable {
    case free, offline, libre, deeplx, azure, google, aliyun, baidu, deepl
    case openai, gemini, claude, deepseek, grok, mistral, groq, openrouter, qwen, zhipu
    case hunyuan, chat, generic, lingdong
    case speechMirror = "speech_mirror"
    static var providers: [Self] { allCases.filter { $0 != .speechMirror } }
    var id: String { rawValue }
    var wire: String { self == .libre || self == .chat || usesProfileRequest ? "custom" : rawValue }
    var group: Int {
        switch self {
        case .free: 0
        case .offline, .libre, .deeplx: 1
        case .openai, .gemini, .claude, .deepseek, .grok, .mistral, .groq, .openrouter, .qwen, .zhipu, .hunyuan, .chat: 3
        case .speechMirror: -1
        default: 2
        }
    }
    var aiCloud: Bool {
        switch self {
        case .openai, .gemini, .claude, .deepseek, .grok, .mistral, .groq, .openrouter, .qwen, .zhipu: true
        default: false
        }
    }
    var usesProfileRequest: Bool { self == .generic || self == .lingdong }
    var meteredCloud: Bool { group == 0 || (group == 2 && !usesProfileRequest) }
    var cloud: Bool { meteredCloud || aiCloud }
    var needsModel: Bool { self == .hunyuan || self == .chat }
    var defaultModel: String {
        switch self {
        case .openai: "gpt-4o-mini"
        case .gemini: "gemini-2.5-flash-lite"
        case .claude: "claude-haiku-4-5"
        case .deepseek: "deepseek-chat"
        case .grok: "grok-3-mini"
        case .mistral: "mistral-small-latest"
        case .groq: "llama-3.3-70b-versatile"
        case .openrouter: "openai/gpt-4o-mini"
        case .qwen: "qwen-turbo"
        case .zhipu: "glm-4-flash"
        case .hunyuan: "hy-mt"
        case .speechMirror: "base"
        default: ""
        }
    }
    var name: String {
        switch self {
        case .azure: "Microsoft Azure"
        case .google: "Google Cloud"
        case .baidu: "Baidu"
        case .aliyun: "Alibaba Cloud"
        case .deepl: "DeepL API Free"
        case .openai: "OpenAI"
        case .gemini: "Google Gemini"
        case .claude: "Anthropic Claude"
        case .deepseek: "DeepSeek"
        case .grok: "xAI Grok"
        case .mistral: "Mistral AI"
        case .groq: "Groq"
        case .openrouter: "OpenRouter"
        case .qwen: "Alibaba Qwen"
        case .zhipu: "Zhipu GLM"
        case .libre: "LibreTranslate"
        case .deeplx: "Custom Translate API"
        case .hunyuan: "Tencent HY-MT"
        case .chat: "Chat Completions"
        case .offline: "HY-MT 1.8B"
        case .free: "Auto"
        case .lingdong: String(localized: "translation.lingdong", bundle: InterfaceLanguage.bundle)
        case .generic: String(localized: "translation.generic_api", bundle: InterfaceLanguage.bundle)
        case .speechMirror: String(localized: "translation.speech_mirror", bundle: InterfaceLanguage.bundle)
        }
    }
}

final class NoTranslationRedirect: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask,
                    willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest,
                    completionHandler: @escaping @Sendable (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

// Resolve exactly one authorized destination for each caption. Only the
// explicit free pool can change providers between captions.
actor TranslationService {
    enum ServiceError: Error { case authenticationRejected }
    nonisolated let backend: TranslationBackend
    private let vault: String
    nonisolated private let offline: OfflineTranslator?
    nonisolated var joinsSpeech: Bool {
        offline?.joinsSpeech == true || backend == .libre
    }
    private let requestBudget: Duration
    private let maxBodyBytes: Int
    private let correctiveMinMs: Int
    private let core: CoreBridge
    nonisolated private let model: String
    private let url: URL?
    nonisolated private let session: URLSession
    private var failures = 0
    private var resume: ContinuousClock.Instant?
    private var blocked = false

    init(core: CoreBridge, origin: String, model: String, backend choice: TranslationBackend? = nil,
         vault: String = "{}") throws {
        let backend = choice ?? (model.isEmpty ? .libre : .chat)
        self.backend = backend
        self.vault = backend.cloud || backend.usesProfileRequest ? vault : ""
        self.core = core
        self.model = model
        offline = backend == .offline ? try OfflineTranslator() : nil
        let budget: Int
        if backend.cloud || backend == .offline || backend.usesProfileRequest {
            if backend != .offline { _ = try TranslationVault.call(core,"activate",backend.id,["vault":vault]) }
            url = nil
            budget = backend.aiCloud ? 6000 : 3500
            maxBodyBytes = 16384
            correctiveMinMs = 0
        } else {
            let input = ["action":"service","operation":"connect","origin":origin,"model":model,"backend":backend.wire]
            let policy = try core.call(["kind":"translation","input":input])
            guard backend.needsModel == !model.isEmpty, let address = policy.service_url, let destination = URL(string:address),
                  let ms = policy.service_budget_ms, let maxBytes = policy.service_max_body_bytes,
                  let corrective = policy.service_corrective_min_ms else { throw URLError(.badURL) }
            url = destination
            budget = ms
            maxBodyBytes = maxBytes
            correctiveMinMs = corrective
        }
        requestBudget = .milliseconds(budget)
        let config = URLSessionConfiguration.ephemeral
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.urlCache = nil
        config.httpMaximumConnectionsPerHost = 1
        config.timeoutIntervalForResource = Double(budget) / 1000
        self.session = URLSession(configuration: config, delegate: NoTranslationRedirect(), delegateQueue: nil)
    }

    deinit { session.invalidateAndCancel() }

    nonisolated func prepareOffline() { offline?.prepare() }

    nonisolated func retire() {
        session.invalidateAndCancel()
        offline?.retire()
    }

    func translate(_ text: String, _ source: String, _ target: String, context: [String] = []) async throws -> String {
        try Task.checkCancellation()
        guard !blocked, resume.map({ $0 <= .now }) ?? true else { throw URLError(.resourceUnavailable) }
        if let offline { return try await offline.translate(core,text,source,target,context:context) }
        let deadline = ContinuousClock.now + requestBudget
        if backend.cloud {
            do {
                return try await request(text,source,target,context:context,deadline:deadline)
            } catch {
                guard !Task.isCancelled, !(error is ServiceError),
                      !blocked, resume.map({ $0 <= .now }) ?? true,
                      ContinuousClock.now.duration(to: deadline) >= .milliseconds(1500) else { throw error }
                try await Task.sleep(for: .milliseconds(300))
                return try await request(text,source,target,context:context,deadline:deadline)
            }
        }
        do {
            let result: String
            do {
                result = try await request(text, source, target, context: context, deadline: deadline)
            } catch IPTVError.core("translationWrongScript") where
                correctiveMinMs > 0 && ContinuousClock.now.duration(to: deadline) >= .milliseconds(correctiveMinMs) {
                result = try await request(text, source, target, context: context, deadline: deadline, corrective: true)
            } catch IPTVError.core(let code) where code == "translationWrongScript" || code == "invalidTranslation" {
                throw IPTVError.core(code)
            } catch {
                guard !Task.isCancelled, !(error is ServiceError),
                      !blocked, resume.map({ $0 <= .now }) ?? true,
                      ContinuousClock.now.duration(to: deadline) >= .milliseconds(1500) else { throw error }
                try await Task.sleep(for: .milliseconds(300))
                result = try await request(text, source, target, context: context, deadline: deadline)
            }
            failures = 0
            return result
        } catch {
            let isContentError: Bool
            if case IPTVError.core(let code) = error,
               code == "translationWrongScript" || code == "invalidTranslation" {
                isContentError = true
            } else {
                isContentError = false
            }
            if !Task.isCancelled && !isContentError {
                failures += 1
                if failures >= 3 && (resume ?? .now) <= .now { resume = .now + .seconds(20) }
            }
            throw error
        }
    }

    private func request(_ text: String, _ source: String, _ target: String, context: [String] = [],
                         deadline: ContinuousClock.Instant, corrective: Bool = false) async throws -> String {
        try Task.checkCancellation()
        let remaining = ContinuousClock.now.duration(to: deadline)
        guard remaining > .zero else { throw URLError(.timedOut) }
        var input: [String: Any] = ["action":"service","operation":"encode","model":model,"backend":backend.wire,
                                   "text":text,"source":source,"target":target,"corrective":corrective]
        if !context.isEmpty { input["context"] = context }
        let encoded: CoreReply
        if backend.cloud {
            encoded = try TranslationVault.reserve(core, vault, backend.id, text, source, target, context: context)
        } else if backend.usesProfileRequest {
            encoded = try TranslationVault.call(core,"genericRequest",backend.id,
                                               ["vault":vault,"text":text,"source":source,"target":target])
        } else {
            encoded = try core.call(["kind":"translation","input":input])
        }
        let managed = backend.cloud || backend.usesProfileRequest
        guard let body = encoded.service_body, let destination = managed ? encoded.service_url.flatMap({ URL(string:$0) }) : url
        else { throw URLError(.badURL) }
        var request = URLRequest(url:destination)
        let provider = encoded.service_provider
        if managed {
            guard destination.scheme == "https", (!backend.cloud || provider != nil), let headers = encoded.service_headers
            else { throw URLError(.badURL) }
            for (key,value) in headers { request.setValue(value,forHTTPHeaderField:key) }
        } else { request.setValue("application/json",forHTTPHeaderField:"Content-Type") }
        var reported = false
        defer {
            if let provider, !reported, !Task.isCancelled {
                _ = try? TranslationVault.call(core,"result",provider,["status":0])
            }
        }
        let time = remaining.components
        request.timeoutInterval = Double(time.seconds) + Double(time.attoseconds) / 1e18
        request.httpMethod = "POST"
        request.httpBody = Data(body.utf8)
        request.setValue("no-store", forHTTPHeaderField: "Cache-Control")
        try Task.checkCancellation()
        let (bytes, response) = try await session.bytes(for: request)
        defer { bytes.task.cancel() }
        try Task.checkCancellation()
        guard let http = response as? HTTPURLResponse else { throw URLError(.badServerResponse) }
        if http.statusCode != 200 {
            if let provider {
                reported = true
                do {
                    _ = try TranslationVault.call(core, "result", provider, ["status": http.statusCode, "target": target,
                        "retry": http.value(forHTTPHeaderField: "Retry-After") ?? ""])
                } catch where http.statusCode == 401 || http.statusCode == 403 {
                    throw ServiceError.authenticationRejected
                }
                if http.statusCode == 401 || http.statusCode == 403 { throw ServiceError.authenticationRejected }
                throw URLError(.badServerResponse)
            }
            var input: [String: Any] = ["action":"service", "operation":"responsePolicy",
                                        "backend":backend.wire, "status":http.statusCode]
            if let retry = http.value(forHTTPHeaderField: "Retry-After") { input["retry_after"] = retry }
            let policy = try core.call(["kind":"translation","input":input])
            if policy.service_blocked == true { blocked = true }
            if let wait = policy.service_retry_ms, wait > 0 { resume = .now + .milliseconds(wait) }
            if http.statusCode == 401 || http.statusCode == 403 { throw ServiceError.authenticationRejected }
            throw URLError(.badServerResponse)
        }
        guard response.expectedContentLength <= Int64(maxBodyBytes)
        else { throw URLError(.badServerResponse) }
        var data = Data()
        for try await byte in bytes {
            guard data.count < maxBodyBytes else { throw URLError(.dataLengthExceedsMaximum) }
            data.append(byte)
        }
        try Task.checkCancellation()
        guard ContinuousClock.now < deadline else { throw URLError(.timedOut) }
        guard let payload = String(data: data, encoding: .utf8) else { throw URLError(.cannotDecodeContentData) }
        if let provider {
            reported = true
            guard let result = try TranslationVault.call(core,"result",provider,["status":200,"target":target,
                "body":payload]).service_text else { throw URLError(.cannotParseResponse) }
            return result
        }
        if backend.usesProfileRequest {
            let reply = try TranslationVault.call(core,"genericResponse",backend.id,
                ["vault":vault,"target":target,"body":payload,"retry":http.value(forHTTPHeaderField: "Retry-After") ?? ""])
            if reply.service_blocked == true { blocked = true }
            if let wait = reply.service_retry_ms, wait > 0 { resume = .now + .milliseconds(wait) }
            if reply.service_status == 401 || reply.service_status == 403 {
                throw ServiceError.authenticationRejected
            }
            guard let result = reply.service_text else { throw URLError(.cannotParseResponse) }
            return result
        }
        let decode = ["action":"service","operation":"decode","model":model,"backend":backend.wire,
                      "target":target,"body":payload]
        guard let result = try core.call(["kind":"translation","input":decode]).service_text
        else { throw URLError(.cannotParseResponse) }
        return result
    }
}
