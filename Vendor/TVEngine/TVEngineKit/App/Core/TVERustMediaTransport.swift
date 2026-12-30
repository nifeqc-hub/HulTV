import Foundation
import CryptoKit
import TVERustBuffer

/// Native transport failures preserve the original OS/Rust code; policy stays in Rust.
enum TVERustMediaFailure: Error {
    case status(Int32)
    case protocolCode(String)
    case platform(String)
}

func tveRustMediaCause(_ error: Error) -> CoreError {
    if let error = error as? CoreError { return error }
    if let native = error as? TVERustMediaFailure {
        switch native {
        case .protocolCode(let code) where code.hasPrefix("http-"):
            return .Extent
        case .status(let code):
            switch code {
            case 1: return .WrongAbi
            case 2: return .MissingCapability
            case 3: return .InvalidIdentity
            case 4: return .InvalidTime
            case 5: return .Overflow
            case 6: return .Extent
            case 7: return .Budget
            case 8: return .Expired
            case 9: return .Revoked
            case 10: return .InvalidHandle
            case 11: return .ForeignScope
            case 12: return .StaleAck
            case 13: return .AckConflict
            case 14: return .LedgerFull
            case 15: return .NotSealed
            case 16: return .InvalidState
            case 18: return .Allocation
            case 19: return .Poisoned
            case 20: return .Panic
            case 21: return .Unsupported
            default: break
            }
        default: break
        }
    }
    return .HostFailure
}

struct TVERustHTTPTerminalObservation: Sendable {
    let requestID: UInt64
    let deadlineNs: UInt64
    let completedNs: UInt64
    let firstNativeErrorNs: UInt64?
    let nativeErrorDomain: String?
    let nativeErrorCode: Int?
    let firstCause: CoreError?
}

/// Actual task/session custody only. It neither retries nor authorizes a request.
struct TVERequestHeaders: Sendable, Equatable {
    var startAtMs: UInt64 = 0
    static let supportedSchemes: Set<String> = TVELiveProtocol.supportedSchemes

    static func normalizeLiveURL(_ url: URL) -> URL {
        TVELiveProtocol.normalizeLiveURL(url)
    }

    static func canonicalCoreURL(_ url: URL) -> String {
        TVELiveProtocol.canonicalCoreURL(url)
    }

    var userAgent: String?
    var referer: String?
    var origin: URL?

    init() {}

    init(_ fields: [String: String], origin: URL? = nil) throws {
        self.origin = origin
        for (field, value) in fields {
            guard !value.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains) else {
                throw TVEnginePlayer.SourceError.unsupportedRequestHeaders
            }
            switch field.lowercased() {
            case "user-agent" where userAgent == nil: userAgent = value
            case "referer" where referer == nil: referer = value
            default: throw TVEnginePlayer.SourceError.unsupportedRequestHeaders
            }
        }
    }
}

final class TVERustMediaTransport: @unchecked Sendable {
    private let headers: TVERequestHeaders
    private let pool = SessionPool.shared
    private var sourceAliases: [String: URL] = [:]
    private struct LocalFileStream {
        let url: String
        let handle: FileHandle
        var offset: UInt64
        let totalBytes: UInt64
    }
    private var localFile: LocalFileStream?
    private var liveProtocol: TVERustLiveProtocolStream?

    func registerSourceAlias(coreURL: String, actualURL: URL) {
        lock.withLock { sourceAliases[coreURL] = actualURL }
    }

    private func resolveActualURL(_ coreURL: String) -> URL? {
        if let mapped = lock.withLock({ sourceAliases[coreURL] }) { return mapped }
        return URL(string: coreURL)
    }

    // A one-use routing hint. No response body, key or live cursor survives stop.
    struct PlaylistHint: Sendable {
        let master: String
        let headers: TVERequestHeaders
        let child: URL
        let masterIdentity: Int?
        let skipPrefetch: Bool
        let requiresSameMaster: Bool
        let expires: ContinuousClock.Instant
    }

    // One short-lived routing hint per origin type. Never persist source URLs, request fields,
    // key paths, responses or credentials. No key GET until Rust selects it.
    struct OriginHint: Codable {
        let source: Data
        let root: URL
        let saved: Date
        static let keySlot = "TVE.recentKeyOrigin.v1"
        static let mediaSlot = "TVE.recentMediaOrigin.v1"
        static func fingerprint(_ master: String, _ headers: TVERequestHeaders) -> Data {
            let fields = [master, headers.origin?.absoluteString, headers.userAgent, headers.referer]
            var hash = SHA256()
            for field in fields {
                hash.update(data: Data([field == nil ? 0 : 1]))
                hash.update(data: Data((field ?? "").utf8))
                hash.update(data: Data([0]))
            }
            return Data(hash.finalize())
        }

        static func origin(_ url: URL) -> URL? {
            guard url.scheme?.lowercased() == "https", let host = url.host, !host.isEmpty,
                  url.user == nil, url.password == nil else { return nil }
            var c = URLComponents()
            c.scheme = "https"
            c.host = host
            c.port = url.port
            c.path = "/"
            return c.url
        }

        func matches(_ master: String, _ headers: TVERequestHeaders, now: Date) -> Bool {
            let age = now.timeIntervalSince(saved)
            return age >= 0 && age < 1800 && Self.origin(root) == root &&
                source == Self.fingerprint(master, headers)
        }
    }

    private var warmTask: URLSessionDataTask?
    private var mediaWarmTask: URLSessionDataTask?
    private var eligibleMediaID: UInt64?
    private var previousKeyOrigin: URL?
    private var keySamples = 0
    private var learnedAt: ContinuousClock.Instant?
    private var lastKeySample: ContinuousClock.Instant?
    private var checkedRoute = false
    private var eligibleKeyID: UInt64?

    private func beginOriginOverlap(_ request: FetchRequest) {
        guard !checkedRoute, !lock.withLock({ stopping }) else { return }
        checkedRoute = true
        let key = takeOrigin(OriginHint.keySlot, request)
        let media = takeOrigin(OriginHint.mediaSlot, request)
        if let key { warm(key, media: false) }
        if let media, key.map({ Receiver.sameOrigin($0, media) }) != true { warm(media, media: true) }
    }

    private func takeOrigin(_ slot: String, _ request: FetchRequest) -> URL? {
        let defaults = UserDefaults.standard
        guard let data = defaults.data(forKey: slot) else { return nil }
        defaults.removeObject(forKey: slot)
        guard let route = try? JSONDecoder().decode(OriginHint.self, from: data),
              route.matches(request.url, headers, now: Date()) else { return nil }
        return route.root
    }

    // Use the same pool as the actual GET. No delegate accepts redirects.
    private func warm(_ root: URL, media: Bool) {
        var head = URLRequest(url: root, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 2)
        head.httpMethod = "HEAD"
        head.httpShouldHandleCookies = false
        let (task, _) = pool.createTask(with: head, receiver: nil)
        task.taskDescription = media ? "early=mediaOrigin" : "early=keyOrigin"
        lock.withLock {
            guard !stopping else { task.cancel(); return }
            if media { mediaWarmTask = task } else { warmTask = task }
            task.resume()
        }
    }

    // Called on the host's serial IO queue after the core accepts the response.
    func acceptedKey(_ request: FetchRequest, _ completion: HttpCompletion) {
        guard eligibleKeyID == request.id, completion.status == 200, completion.actualBytes == 16, !completion.failed,
              request.url == completion.finalUrl, let url = URL(string: request.url),
              let root = OriginHint.origin(url), let master = directMaster,
              let base = URL(string: master), !Receiver.sameOrigin(base, root),
              !lock.withLock({ stopping }) else { return }
        previousKeyOrigin = root
        if let learnedAt, ContinuousClock.now - learnedAt < .seconds(600) { return }
        learnedAt = .now
        let hint = OriginHint(source: OriginHint.fingerprint(master, headers), root: root, saved: Date())
        if let data = try? JSONEncoder().encode(hint) {
            UserDefaults.standard.set(data, forKey: OriginHint.keySlot)
        }
    }

    // A prefix alone cannot teach a CDN route. Wait for the exact full
    // transfer or its final tail and for successful consumption by Rust.
    func acceptedMedia(_ request: FetchRequest, _ completion: HttpCompletion) {
        guard eligibleMediaID == request.id, !completion.failed, completion.finalUrl == request.url,
              let master = directMaster, let base = URL(string: master),
              let url = URL(string: request.url), let root = OriginHint.origin(url),
              !Receiver.sameOrigin(base, root), !lock.withLock({ stopping }) else { return }
        let hint = OriginHint(source: OriginHint.fingerprint(master, headers), root: root, saved: Date())
        if let data = try? JSONEncoder().encode(hint) {
            UserDefaults.standard.set(data, forKey: OriginHint.mediaSlot)
        }
    }

    private var hint: PlaylistHint?
    private var priorChild: PlaylistHint?
    private var masterIdentity: Int?
    private var skipChildPrefetch = false
    private var directMaster: String?
    private var selectedChild: URL?
    private var requestedSeparateAudio = false
    private var playlistPrefetch: SpeculativePrefetch?
    private var splitPrefetch: [String: SpeculativePrefetch] = [:]

    func playlistHint(forReconnect: Bool) -> PlaylistHint? {
        lock.withLock {
            guard let master = directMaster, let child = selectedChild else { return nil }
            // Video and audio manifests need a common live window. A reconnect
            // can overlap the child only when both tracks arrived together.
            if forReconnect && (requestedSeparateAudio || masterIdentity == nil) { return nil }
            return PlaylistHint(master: master, headers: headers, child: child, masterIdentity: masterIdentity,
                                skipPrefetch: skipChildPrefetch, requiresSameMaster: forReconnect,
                                expires: .now + .seconds(60))
        }
    }

    private let recoveringPlayback: Bool

    init(headers: TVERequestHeaders = .init(), hint: PlaylistHint? = nil, recoveringPlayback: Bool = false) {
        self.hint = hint
        self.headers = headers
        self.recoveringPlayback = recoveringPlayback
    }

    deinit {
        cancelSpeculativePrefetch()
    }

    private let lock = NSLock()
    private var stopping = false
    private var receivers: [Receiver] = []
    private var speculativePrefetch: SpeculativePrefetch?
    private var streamingTail: SpeculativePrefetch?
    var hasStreamingTail: Bool { lock.withLock { streamingTail != nil } }
    var completedStreamingTailLength: UInt64? {
        lock.withLock { streamingTail?.completedLength }
    }
    private var shortSegmentNext: [String: URL] = [:]
    private var firstMediaPending = true
    private var parked: Receiver?

    // A continuous reader can outlive its current body. Only the parked reader
    // is idle between windows. Session retirement still requires zero readers.
    var fetchIdle: Bool {
        lock.withLock {
            guard let parked else { return receivers.isEmpty }
            return receivers.count == 1 && receivers.first === parked
        }
    }

    var isJoined: Bool { lock.withLock { receivers.isEmpty && parked == nil } }

    // Conservative IO veto only. Actual native cancellation follows Rust revoke.
    func markStopping() {
        let (active, prefetch, tail) = lock.withLock { () -> ([Receiver], SpeculativePrefetch?, SpeculativePrefetch?) in
            stopping = true
            warmTask?.cancel()
            warmTask = nil
            mediaWarmTask?.cancel()
            mediaWarmTask = nil
            playlistPrefetch?.cancel()
            playlistPrefetch = nil
            splitPrefetch.values.forEach { $0.cancel() }
            splitPrefetch.removeAll()
            let p = speculativePrefetch
            let t = streamingTail
            speculativePrefetch = nil
            streamingTail = nil
            shortSegmentNext.removeAll()
            return (receivers, p, t)
        }
        prefetch?.cancel()
        tail?.cancel()
        active.forEach { $0.markStopping() }
    }
    func cancel() {
        markStopping()
        let active = lock.withLock { receivers }
        active.forEach { $0.cancel() }
        let idle = lock.withLock { let value = parked; parked = nil; return value }
        if let idle {
            idle.closeStream()
            lock.withLock { receivers.removeAll { $0 === idle } }
        }
        let file = lock.withLock { let f = localFile; localFile = nil; return f }
        try? file?.handle.close()
        let proto = lock.withLock { let p = liveProtocol; liveProtocol = nil; return p }
        proto?.cancel()
    }

    private func cancelSpeculativePrefetch() {
        let (prefetch, tail) = lock.withLock { () -> (SpeculativePrefetch?, SpeculativePrefetch?) in
            warmTask?.cancel()
            warmTask = nil
            mediaWarmTask?.cancel()
            mediaWarmTask = nil
            playlistPrefetch?.cancel()
            playlistPrefetch = nil
            splitPrefetch.values.forEach { $0.cancel() }
            splitPrefetch.removeAll()
            let p = speculativePrefetch
            let t = streamingTail
            speculativePrefetch = nil
            streamingTail = nil
            shortSegmentNext.removeAll()
            return (p, t)
        }
        prefetch?.cancel()
        tail?.cancel()
    }

    private protocol SessionTaskDelegate: AnyObject, Sendable {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void)
        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void)
        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data)
        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?)
    }

    private final class SessionPool: NSObject, URLSessionDataDelegate, @unchecked Sendable {
        static let shared = SessionPool()

        private let lock = NSLock()
        private var session: URLSession?
        private struct TaskKey: Hashable {
            let session: ObjectIdentifier
            let identifier: Int

            init(_ session: URLSession, _ task: URLSessionTask) {
                self.session = ObjectIdentifier(session)
                identifier = task.taskIdentifier
            }
        }

        private struct TaskContext {
            let receiver: SessionTaskDelegate?
            let generation: UInt64
        }

        private var delegates: [TaskKey: TaskContext] = [:]
        private var generation: UInt64 = 0
        private let callbacks: OperationQueue = {
            let q = OperationQueue()
            q.maxConcurrentOperationCount = 1
            q.qualityOfService = .userInitiated
            return q
        }()

        func createTask(with request: URLRequest, receiver: SessionTaskDelegate?) -> (URLSessionDataTask, UInt64) {
            lock.withLock {
                let s: URLSession
                if let existing = session {
                    s = existing
                } else {
                    let config = URLSessionConfiguration.ephemeral
                    config.urlCache = nil
                    config.httpCookieStorage = nil
                    config.urlCredentialStorage = nil
                    config.httpMaximumConnectionsPerHost = 6
                    config.timeoutIntervalForRequest = 15.0
                    config.timeoutIntervalForResource = 7 * 86400
                    s = URLSession(configuration: config, delegate: self, delegateQueue: callbacks)
                    session = s
                }
                let task = s.dataTask(with: request)
                delegates[TaskKey(s, task)] = TaskContext(receiver: receiver, generation: generation)
                return (task, generation)
            }
        }

        // Keep admitted requests on the old session until they return. New
        // requests, including a retry or a new playback host, use a fresh one.
        func retire(generation failedGeneration: UInt64) {
            let retired = lock.withLock { () -> URLSession? in
                guard generation == failedGeneration, let existing = session else { return nil }
                session = nil
                generation &+= 1
                return existing
            }
            retired?.finishTasksAndInvalidate()
        }

        private func receiver(for task: URLSessionTask, in session: URLSession) -> SessionTaskDelegate? {
            lock.withLock { delegates[TaskKey(session, task)]?.receiver }
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
            guard let target = receiver(for: task, in: session) else { completionHandler(nil); return }
            target.urlSession(session, task: task, willPerformHTTPRedirection: response, newRequest: request, completionHandler: completionHandler)
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
            if dataTask.originalRequest?.httpMethod == "HEAD" { completionHandler(.allow); return }
            guard let target = receiver(for: dataTask, in: session) else { completionHandler(.cancel); return }
            target.urlSession(session, dataTask: dataTask, didReceive: response, completionHandler: completionHandler)
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
            receiver(for: dataTask, in: session)?.urlSession(session, dataTask: dataTask, didReceive: data)
        }

        // Startup tasks and a few follow-up keys. Never log URLs, tokens or headers.
        func urlSession(_ session: URLSession, task: URLSessionTask, didFinishCollecting metrics: URLSessionTaskMetrics) {
            guard let label = task.taskDescription else { return }
            let generation = lock.withLock { delegates[TaskKey(session, task)]?.generation }
            guard let tx = metrics.transactionMetrics.last else {
                TVEFlightRecorder.shared.record("NET", "\(label) metrics=missing poolGen=\(generation.map(String.init) ?? "unknown")")
                return
            }
            func ms(_ start: Date?, _ end: Date?) -> Int {
                guard let start, let end else { return -1 }
                return max(0, Int(end.timeIntervalSince(start) * 1000))
            }
            if let r = receiver(for: task, in: session) as? Receiver, r.traceKey {
                r.recordKeyProtocol(tx.networkProtocolName, redirects: metrics.redirectCount)
            }
            if let early = receiver(for: task, in: session) as? SpeculativePrefetch {
                early.recordProtocol(tx.networkProtocolName, redirects: metrics.redirectCount)
            }
            let dns = ms(tx.domainLookupStartDate, tx.domainLookupEndDate)
            let connect = ms(tx.connectStartDate, tx.connectEndDate)
            let tls = ms(tx.secureConnectionStartDate, tx.secureConnectionEndDate)
            let wait = ms(tx.requestEndDate, tx.responseStartDate)
            let body = ms(tx.responseStartDate, tx.responseEndDate)
            let setup = ms(metrics.taskInterval.start, tx.requestStartDate)
            let beforeTLS = ms(tx.connectStartDate, tx.secureConnectionStartDate)
            let version = tx.negotiatedTLSProtocolVersion?.rawValue ?? 0
            let http = tx.response as? HTTPURLResponse
            let age = http?.value(forHTTPHeaderField: "Age").flatMap { Int($0) } ?? -1
            let protocolName: String
            switch tx.networkProtocolName {
            case "http/1.0": protocolName = "h10"
            case "http/1.1": protocolName = "h11"
            case "h2": protocolName = "h2"
            case "h3": protocolName = "h3"
            default: protocolName = "other"
            }
            TVEFlightRecorder.shared.record("NET", "\(label) reused=\(tx.isReusedConnection) proto=\(protocolName) redirects=\(metrics.redirectCount) setupMS=\(setup) dnsMS=\(dns) connectMS=\(connect) tlsMS=\(tls) waitMS=\(wait) bodyMS=\(body) beforeTLSMS=\(beforeTLS) tlsVersion=\(version) proxy=\(tx.isProxyConnection) attempts=\(metrics.transactionMetrics.count) status=\(http?.statusCode ?? 0) ageSec=\(age) poolGen=\(generation.map(String.init) ?? "unknown")")
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            let target = lock.withLock { delegates.removeValue(forKey: TaskKey(session, task))?.receiver }
            target?.urlSession(session, task: task, didCompleteWithError: error)
        }
    }

    struct ProbeFailure: Error {
        let action: UInt32
        init(_ action: UInt32 = 1) { self.action = action }
    }

    struct FetchFailure: Error {
        enum BodyReturn {
            case notAcquired
            case returned
            case failed(handle: UInt64, status: Int32)

            var discharged: Bool {
                switch self {
                case .notAcquired, .returned: return true
                case .failed: return false
                }
            }
        }

        let cause: Error
        let body: BodyReturn
    }

    private static func returnFailedFetchBody(_ buffer: UInt64?) -> FetchFailure.BodyReturn {
        guard let buffer else { return .notAcquired }
        let status = tve_rust_buffer_release(1, buffer)
        return status == 0 ? .returned : .failed(handle: buffer, status: status)
    }

    enum FetchReturn {
        case body(UInt64, HttpCompletion)
        case drained(ContinuousHeaderDrain)
    }

    struct SlowSegment: Error { let generation: UInt64 }
    struct SlowRendition: Error { let recoveryRate: UInt64 }
    private struct NoResponse: Error { let generation: UInt64 }
    private struct TransientHTTPStatus: Error { let statusCode: Int; let generation: UInt64 }
    private enum TransferCheck {
        case headers
        case progress(UInt64), finalAttempt(UInt64)
    }

    // Both responses still go through the ordinary Rust body and parse path.
    // The master must select exactly the hinted child again before it can be used.
    private func beginPlaylistOverlap(_ request: FetchRequest) {
        let candidate = lock.withLock { let value = hint; hint = nil; return value }
        guard let hint = candidate, ContinuousClock.now < hint.expires, hint.master == request.url,
              hint.headers == headers, let url = URL(string: request.url),
              Receiver.sameOrigin(url, hint.child) else { return }
        priorChild = hint
        guard !hint.skipPrefetch else { return }
        let pending = SpeculativePrefetch(targetURL: hint.child, headers: headers, pool: pool,
                                          startupLabel: "child", maxBytes: 256 * 1024)
        let start = lock.withLock {
            guard !stopping, playlistPrefetch == nil else { return false }
            playlistPrefetch = pending
            return true
        }
        if start { pending.start() }
    }

    private func beginEncryptedStartup(_ request: FetchRequest, scope: ContractScope) {
        var bytes = [UInt8](repeating: 0, count: 8193)
        let status = bytes.withUnsafeMutableBufferPointer {
            tve_rust_startup_ts_url(1, scope.resourceScopeHandle(), request.id, $0.baseAddress, UInt64($0.count))
        }
        guard status == 0, let end = bytes.firstIndex(of: 0),
              let address = String(bytes: bytes[..<end], encoding: .utf8),
              let url = URL(string: address), url.absoluteString == address,
              url.user == nil, url.password == nil else { return }
        let pending = SpeculativePrefetch(targetURL: url, headers: headers, pool: pool, startupLabel: "ciphertext")
        let start = lock.withLock {
            guard !stopping, firstMediaPending, speculativePrefetch == nil else { return false }
            speculativePrefetch = pending
            return true
        }
        if start { pending.start() }
    }

    static func childChanges(_ old: URL, _ new: URL) -> String {
        guard let a = URLComponents(url: old, resolvingAgainstBaseURL: false),
              let b = URLComponents(url: new, resolvingAgainstBaseURL: false) else { return "unknown" }
        let keysA = a.queryItems?.map(\.name).sorted()
        let keysB = b.queryItems?.map(\.name).sorted()
        let path = a.percentEncodedPath != b.percentEncodedPath
        let file = old.lastPathComponent != new.lastPathComponent
        let query = a.percentEncodedQuery != b.percentEncodedQuery
        return "pathChanged=\(path) fileChanged=\(file) queryChanged=\(query) queryNamesChanged=\(keysA != keysB)"
    }

    private func receivedPlaylist(_ request: FetchRequest, finalURL: String, data: Data?) {
        if request.kind == .master {
            lock.withLock {
                if request.url == finalURL {
                    directMaster = finalURL
                    masterIdentity = data?.hashValue // Process-local comparison only.
                }
                else { playlistPrefetch?.cancel(); playlistPrefetch = nil }
            }
        } else if request.kind == .videoPlaylist {
            lock.withLock {
                if firstMediaPending {
                    let same = directMaster.flatMap { URL(string: $0) }.flatMap { base in
                        URL(string: finalURL).map { Receiver.sameOrigin(base, $0) }
                    } ?? false
                    TVEFlightRecorder.shared.record("NET", "playlist directMaster=\(directMaster != nil) directChild=\(request.url == finalURL) sameOrigin=\(same)")
                }
                // A later refresh or an ABR probe must not overwrite the startup variant.
                guard firstMediaPending, selectedChild == nil else { return }
                guard let master = directMaster, let base = URL(string: master),
                      let child = URL(string: request.url), child.user == nil, child.password == nil,
                      finalURL == request.url, master != finalURL, Receiver.sameOrigin(base, child) else {
                    selectedChild = nil
                    return
                }
                if let prior = priorChild {
                    let changed = prior.child.absoluteString != request.url
                    skipChildPrefetch = changed
                    let sameMaster = masterIdentity != nil && prior.masterIdentity == masterIdentity
                    let diff = Self.childChanges(prior.child, child)
                    TVEFlightRecorder.shared.record("NET", "child changed=\(changed) sameMasterBody=\(sameMaster) skipped=\(prior.skipPrefetch) \(diff)")
                    priorChild = nil
                }
                selectedChild = child
            }
        }
        if let data, request.kind == .videoPlaylist ||
            (String(data: data, encoding: .utf8).map { $0.contains("#EXTINF:") && !$0.contains("#EXT-X-STREAM-INF:") } ?? false) {
            maybeStartSpeculativePrefetch(playlistData: data, finalURL: finalURL)
        }
    }

    private struct SplitStartupTransfer: Decodable {
        let kind: String
        let url: String
        let maximum: Int
    }

    private func beginSplitStartup(_ request: FetchRequest, scope: ContractScope) {
        guard request.kind == .videoPlaylist || request.kind == .initialization || request.kind == .media,
              !lock.withLock({ stopping }) else { return }
        var output = [UInt8](repeating: 0, count: 32 * 1024)
        let status = output.withUnsafeMutableBufferPointer {
            tve_rust_split_startup_plan(1, scope.resourceScopeHandle(), request.id, $0.baseAddress, UInt64($0.count))
        }
        guard status == 0, let end = output.firstIndex(of: 0),
              let plan = try? JSONDecoder().decode([SplitStartupTransfer].self, from: Data(output[..<end])) else { return }
        var admitted = 0
        for entry in plan {
            guard entry.kind == "audioPlaylist" || entry.kind == "initialization" || entry.kind == "media",
                  let url = URL(string: entry.url), url.absoluteString == entry.url else { continue }
            let key = entry.kind + ":" + entry.url
            let transfer = SpeculativePrefetch(targetURL: url, headers: headers, pool: pool,
                                               startupLabel: "split", maxBytes: entry.maximum)
            if lock.withLock({
                guard !stopping, splitPrefetch[key] == nil, splitPrefetch.count < 2 else { return false }
                splitPrefetch[key] = transfer
                return true
            }) {
                transfer.start()
                admitted += 1
            }
        }
        if admitted > 0 {
            TVEFlightRecorder.shared.record("NET", "startup overlap request=\(request.id) count=\(admitted)")
        }
    }

    private func fetchLiveProtocol(_ request: FetchRequest, scope: ContractScope) throws -> FetchReturn {
        let firstWindow = 96_256
        let stream: TVERustLiveProtocolStream
        let targetBytes: Int
        if request.kind == .media, let existing = lock.withLock({ liveProtocol }), existing.streamURL == request.url {
            stream = existing
            targetBytes = Int(min(request.maximumBytes, 1_048_576))
        } else {
            let opened = try TVERustLiveProtocolFactory.open(urlString: request.url, deadlineNs: request.deadlineNs)
            let prev = lock.withLock { () -> TVERustLiveProtocolStream? in
                let old = liveProtocol
                liveProtocol = opened
                return old
            }
            prev?.cancel()
            stream = opened
            targetBytes = firstWindow
        }
        let data = try stream.readWindow(targetBytes: targetBytes, deadlineNs: request.deadlineNs)
        let fields = MediaBodyResponse(
            requestId: request.id,
            key: request.key,
            finalUrl: request.url,
            status: 200,
            contentLength: nil,
            contentRange: nil
        )
        let decision = try scope.openMediaBodyWithContinuousDisposition(response: fields, nowNs: clockNowNs())
        guard case let .opened(handle) = decision else {
            throw FetchFailure(cause: CoreError.InvalidState, body: .notAcquired)
        }
        if !data.isEmpty {
            let appendStatus = data.withUnsafeBytes { bytes in
                tve_rust_buffer_append(1, handle, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(bytes.count), clockNowNs())
            }
            guard appendStatus == 0 else {
                throw FetchFailure(cause: TVERustMediaFailure.status(appendStatus), body: Self.returnFailedFetchBody(handle))
            }
        }
        let sealStatus = tve_rust_buffer_seal(1, handle, UInt64(data.count), clockNowNs())
        guard sealStatus == 0 else {
            throw FetchFailure(cause: TVERustMediaFailure.status(sealStatus), body: Self.returnFailedFetchBody(handle))
        }
        let completion = HttpCompletion(
            requestId: request.id,
            key: request.key,
            finalUrl: request.url,
            status: 200,
            contentLength: nil,
            contentRange: nil,
            actualBytes: UInt64(data.count),
            taskReturned: true,
            failed: false
        )
        return .body(handle, completion)
    }

    private func fetchLocalFile(_ request: FetchRequest, scope: ContractScope) throws -> FetchReturn {
        guard let actual = resolveActualURL(request.url), let url = TVELiveProtocol.validateLiveURL(actual), url.isFileURL else {
            throw FetchFailure(cause: CoreError.InvalidIdentity, body: .notAcquired)
        }
        let attrs = try FileManager.default.attributesOfItem(atPath: url.path)
        guard let totalSize = (attrs[.size] as? NSNumber)?.uint64Value, totalSize > 0 else {
            throw FetchFailure(cause: CoreError.Extent, body: .notAcquired)
        }
        let data: Data
        let status: UInt32
        let declaredLength: UInt64?
        let contentRange: String?

        if let start = request.rangeStart, let length = request.rangeLength {
            guard start < totalSize, length > 0, length <= request.maximumBytes else {
                throw FetchFailure(cause: CoreError.Extent, body: .notAcquired)
            }
            let readLen = min(length, totalSize - start)
            let fh = try FileHandle(forReadingFrom: url)
            defer { try? fh.close() }
            try fh.seek(toOffset: start)
            data = try fh.read(upToCount: Int(readLen)) ?? Data()
            status = 206
            declaredLength = UInt64(data.count)
            contentRange = "bytes \(start)-\(start + UInt64(max(0, data.count - 1)))/\(totalSize)"
        } else if request.kind == .media, let existing = lock.withLock({ localFile }), existing.url == request.url {
            let remaining = existing.totalBytes > existing.offset ? existing.totalBytes - existing.offset : 0
            let readLen = min(request.maximumBytes, remaining)
            try existing.handle.seek(toOffset: existing.offset)
            data = readLen > 0 ? (try existing.handle.read(upToCount: Int(readLen)) ?? Data()) : Data()
            let nextOffset = existing.offset + UInt64(data.count)
            if nextOffset >= existing.totalBytes {
                lock.withLock { localFile = nil }
                try? existing.handle.close()
            } else {
                lock.withLock { localFile?.offset = nextOffset }
            }
            status = 200
            guard data.count == Int(readLen) else { throw FetchFailure(cause: CoreError.Extent, body: .notAcquired) }
            declaredLength = nextOffset == existing.totalBytes ? UInt64(data.count) : nil
            contentRange = nil
        } else if request.kind == .master && (totalSize > request.maximumBytes ||
            ["mp4", "m4v", "mov", "m4a"].contains(url.pathExtension.lowercased())) {
            let fh = try FileHandle(forReadingFrom: url)
            var offset: UInt64 = 0
            let indexed = tve_rust_local_index(1, scope.resourceScopeHandle(), request.id,
                                              fh.fileDescriptor, headers.startAtMs, &offset) == 0
            if !indexed && headers.startAtMs != 0 { throw CoreError.Unsupported }
            if !indexed { offset = 0 }
            let window: UInt64 = !indexed && totalSize <= request.maximumBytes ? totalSize : 96_256
            let length = min(window, totalSize - offset)
            try fh.seek(toOffset: offset)
            data = try fh.read(upToCount: Int(length)) ?? Data()
            guard data.count == Int(length) else { throw CoreError.Extent }
            let end = offset + length
            let prev = lock.withLock { () -> LocalFileStream? in
                let old = localFile
                localFile = end == totalSize ? nil : LocalFileStream(url: request.url, handle: fh, offset: end, totalBytes: totalSize)
                return old
            }
            try? prev?.handle.close()
            if end == totalSize { try? fh.close() }
            status = 200
            declaredLength = end == totalSize ? length : nil
            contentRange = nil
        } else {
            guard totalSize <= request.maximumBytes else {
                throw FetchFailure(cause: CoreError.Budget, body: .notAcquired)
            }
            data = try Data(contentsOf: url, options: .mappedIfSafe)
            status = 200
            declaredLength = UInt64(data.count)
            contentRange = nil
        }

        let fields = MediaBodyResponse(
            requestId: request.id,
            key: request.key,
            finalUrl: request.url,
            status: status,
            contentLength: declaredLength,
            contentRange: contentRange
        )
        let decision = try scope.openMediaBodyWithContinuousDisposition(response: fields, nowNs: clockNowNs())
        guard case let .opened(handle) = decision else {
            throw FetchFailure(cause: CoreError.InvalidState, body: .notAcquired)
        }
        if !data.isEmpty {
            let appendStatus = data.withUnsafeBytes { bytes in
                tve_rust_buffer_append(1, handle, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(bytes.count), clockNowNs())
            }
            guard appendStatus == 0 else {
                throw FetchFailure(cause: TVERustMediaFailure.status(appendStatus), body: Self.returnFailedFetchBody(handle))
            }
        }
        let sealStatus = tve_rust_buffer_seal(1, handle, UInt64(data.count), clockNowNs())
        guard sealStatus == 0 else {
            throw FetchFailure(cause: TVERustMediaFailure.status(sealStatus), body: Self.returnFailedFetchBody(handle))
        }
        let completion = HttpCompletion(
            requestId: request.id,
            key: request.key,
            finalUrl: request.url,
            status: status,
            contentLength: declaredLength,
            contentRange: contentRange,
            actualBytes: UInt64(data.count),
            taskReturned: true,
            failed: false
        )
        return .body(handle, completion)
    }

    private func splitStartupFetch(_ request: FetchRequest, scope: ContractScope) throws -> FetchReturn? {
        let kind: String
        switch request.kind {
        case .audioPlaylist: kind = "audioPlaylist"
        case .initialization: kind = "initialization"
        case .media: kind = "media"
        default: return nil
        }
        guard request.rangeStart == nil,
              let candidate = lock.withLock({ splitPrefetch.removeValue(forKey: kind + ":" + request.url) })
        else { return nil }
        defer { candidate.cancel() }
        let now = clockNowNs()
        guard candidate.isFresh, now < request.deadlineNs else { return nil }
        let wait = min(500_000_000, (request.deadlineNs - now) / 4)
        guard let reply = try serveSpeculativePrefetch(candidate, allowStreamingPrefix: false,
            request: request, scope: scope, waitUntil: now + wait) else { return nil }
        lock.withLock {
            if request.kind == .audioPlaylist { requestedSeparateAudio = true }
        }
        return reply
    }

    func fetch(_ request: FetchRequest, scope: ContractScope) throws -> FetchReturn {
        if request.url.lowercased().hasPrefix("file://") {
            return try fetchLocalFile(request, scope: scope)
        }
        if TVERustLiveProtocolFactory.isSupported(request.url) {
            return try fetchLiveProtocol(request, scope: scope)
        }
        beginSplitStartup(request, scope: scope)
        if let early = try splitStartupFetch(request, scope: scope) { return early }
        if let live = lock.withLock({ let value = parked; parked = nil; return value }) {
            var success = false
            defer { release(live, keep: success) }
            do {
                let result = try live.nextWindow(request, owner: scope)
                success = true
                return result
            } catch let failure as FetchFailure { throw failure }
            catch { throw FetchFailure(cause: error, body: .notAcquired) }
        }
        if request.kind == .media, let start = request.rangeStart, let len = request.rangeLength {
            var cutoff: UInt64 = 0
            let cachedOnly = tve_rust_cached_ts_tail_deadline(1, scope.resourceScopeHandle(), request.id, &cutoff) == 0
            let tailCandidate = lock.withLock { () -> SpeculativePrefetch? in
                guard let candidate = streamingTail else { return nil }
                if cachedOnly && (candidate.completedLength == nil || clockNowNs() >= cutoff) { return nil }
                streamingTail = nil
                return candidate
            }
            if let candidate = tailCandidate {
                if candidate.targetURL == request.url {
                    if let served = try serveStreamingTail(candidate, start: start, length: len, request: request, scope: scope) {
                        // Rust may decline early publication when its budget is full.
                        // Retain the completed body for the normal tail path.
                        if cachedOnly {
                            lock.withLock { if !stopping && streamingTail == nil { streamingTail = candidate } }
                        }
                        return served
                    }
                } else {
                    candidate.cancel()
                }
            }
            if cachedOnly { throw FetchFailure(cause: ProbeFailure(), body: .notAcquired) }
        }

        if request.kind == .master {
            beginOriginOverlap(request)
            beginPlaylistOverlap(request)
        } else if request.kind == .videoPlaylist {
            let early = lock.withLock { let p = playlistPrefetch; playlistPrefetch = nil; return p }
            if let early {
                defer { early.cancel() }
                let sameMaster = lock.withLock {
                    guard let priorChild, priorChild.requiresSameMaster else { return true }
                    return masterIdentity == priorChild.masterIdentity
                }
                if sameMaster, early.targetURL == request.url, early.isFresh,
                   let result = try serveSpeculativePrefetch(early, allowStreamingPrefix: false,
                       request: request, scope: scope, waitUntil: min(request.deadlineNs, clockNowNs() + 1_500_000_000)) {
                    return result
                }
                TVEFlightRecorder.shared.record("NET", "child fallback match=\(early.targetURL == request.url)")
            }
        } else if request.kind == .key && lock.withLock({ firstMediaPending }) {
            beginEncryptedStartup(request, scope: scope)
        }

        var checkpoint: UInt64 = 0
        // Optional transfers have their own cutoff and never start a chained
        // speculative download. The receiver owns their body and cancellation.
        if request.kind == .media,
           tve_rust_abr_deadline(1, scope.resourceScopeHandle(), request.id, &checkpoint) == 0 {
            return try receive(request, scope: scope, check: nil)
        }
        let retryAt: UInt64? = request.kind == .media &&
            tve_rust_ts_retry(1, scope.resourceScopeHandle(), request.id, 0, &checkpoint) == 0 ? checkpoint : nil
        var lowerRate: UInt64 = 0
        if request.kind == .media {
            _ = tve_rust_slow_video_recovery_rate(1, scope.resourceScopeHandle(), request.id, &lowerRate)
        }
        if request.kind == .media && request.rangeStart == nil {
            // A second whole-body request before any tail range means the core
            // declined the prefix. Reuse the original transfer from byte zero.
            let previous = lock.withLock { () -> SpeculativePrefetch? in
                let candidate = streamingTail
                streamingTail = nil
                return candidate
            }
            if let retry = previous, retry.targetURL == request.url {
                defer { retry.cancel() }
                let waitUntil = request.deadlineNs > 250_000_000 ? request.deadlineNs - 250_000_000 : request.deadlineNs
                if let full = try serveSpeculativePrefetch(retry, allowStreamingPrefix: false,
                                                           request: request, scope: scope,
                                                           waitUntil: waitUntil, stallTimeoutNs: 1_800_000_000) {
                    return full
                }
                let afterNow = clockNowNs()
                let left = request.deadlineNs > afterNow ? request.deadlineNs - afterNow : 0
                if left < 600_000_000 {
                    throw FetchFailure(cause: CoreError.Expired, body: .notAcquired)
                }
                // No body was opened. The regular receiver gets the remaining
                // request time and fetches the same segment from byte zero.
            } else {
                previous?.cancel()
            }
            let (matched, allowStreaming) = lock.withLock { () -> (SpeculativePrefetch?, Bool) in
                let allow = firstMediaPending
                firstMediaPending = false
                let candidate = speculativePrefetch
                speculativePrefetch = nil
                return (candidate, allow)
            }
            if let candidate = matched {
                if candidate.targetURL == request.url && candidate.isFresh {
                    maybePrefetchNextShortSegment(after: request.url)
                    let waitUntil = lowerRate > 0
                        ? min(retryAt ?? request.deadlineNs, clockNowNs() + 350_000_000) : retryAt
                    if let served = try serveSpeculativePrefetch(candidate, allowStreamingPrefix: allowStreaming, request: request, scope: scope, waitUntil: waitUntil) {
                        return served
                    }
                } else {
                    candidate.cancel()
                }
            }
            maybePrefetchNextShortSegment(after: request.url)
        }

        var noResponseRetries = 0
        var transientStatusRetries = 0
        while true {
            do {
                let check: TransferCheck?
                if noResponseRetries > 0 || transientStatusRetries > 0 {
                    check = (noResponseRetries + transientStatusRetries) < 2 ? .headers : nil
                } else {
                    switch request.kind {
                    case .master, .videoPlaylist, .audioPlaylist, .key, .initialization: check = .headers
                    default: check = retryAt.flatMap { $0 > clockNowNs() ? .progress($0) : nil } ?? .headers
                    }
                }
                return try receive(request, scope: scope, check: check)
            } catch let failure as FetchFailure where failure.cause is TransientHTTPStatus {
                let transient = failure.cause as! TransientHTTPStatus
                pool.retire(generation: transient.generation)
                let now = clockNowNs()
                transientStatusRetries += 1
                let backoffNs: UInt64 = transientStatusRetries == 1 ? 350_000_000 : 700_000_000
                guard transientStatusRetries <= 2,
                      case .notAcquired = failure.body, !scope.snapshot().revoked,
                      now < request.deadlineNs,
                      request.deadlineNs - now >= backoffNs + 800_000_000,
                      !lock.withLock({ stopping }) else {
                    if !scope.snapshot().revoked { try? scope.stopMedia(error: .HostFailure) }
                    throw FetchFailure(cause: CoreError.HostFailure, body: failure.body)
                }
                TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) kind=\(request.kind) retry=http-\(transient.statusCode) attempt=\(transientStatusRetries) backoffMS=\(backoffNs / 1_000_000) pool=fresh gen=\(request.key.hostGeneration) remainingMS=\((request.deadlineNs - now) / 1_000_000)")
                Thread.sleep(forTimeInterval: Double(backoffNs) / 1_000_000_000.0)
                if scope.snapshot().revoked || lock.withLock({ stopping }) {
                    throw FetchFailure(cause: CoreError.Revoked, body: failure.body)
                }
            } catch let failure as FetchFailure where failure.cause is NoResponse {
                if let failure = failure.cause as? NoResponse {
                    pool.retire(generation: failure.generation)
                }
                // Neither a redirect nor a response reached Rust. Reuse the planned
                // request up to twice on fresh pools without moving its deadline.
                let now = clockNowNs()
                noResponseRetries += 1
                guard noResponseRetries <= 2,
                      case .notAcquired = failure.body, !scope.snapshot().revoked,
                      now < request.deadlineNs, request.deadlineNs - now >= 800_000_000,
                      !lock.withLock({ stopping }) else {
                    throw FetchFailure(cause: CoreError.Expired, body: failure.body)
                }
                TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) kind=\(request.kind) retry=no-headers attempt=\(noResponseRetries) pool=fresh oldPoolGen=\((failure.cause as? NoResponse)?.generation ?? 0) gen=\(request.key.hostGeneration) remainingMS=\((request.deadlineNs - now) / 1_000_000)")
            } catch let failure as FetchFailure where failure.cause is SlowSegment {
                if let slow = failure.cause as? SlowSegment {
                    pool.retire(generation: slow.generation)
                }
                // receive() joined the old task and returned its partial body.
                // Restart at byte zero on a fresh connection pool; never splice ciphertext from two responses.
                var lastCheck: UInt64 = 0
                let isStopping = lock.withLock({ stopping })
                let retryStatus: Int32 = (failure.body.discharged && !isStopping)
                    ? tve_rust_ts_retry(1, scope.resourceScopeHandle(), request.id, 1, &lastCheck)
                    : -1
                guard failure.body.discharged, !isStopping, retryStatus == 0 else {
                    TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) retry=slow-segment-rejected discharged=\(failure.body.discharged) stopping=\(isStopping) status=\(retryStatus)")
                    throw FetchFailure(cause: CoreError.Expired, body: failure.body)
                }
                TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) retry=slow-segment pool=fresh oldPoolGen=\((failure.cause as? SlowSegment)?.generation ?? 0)")
                return try receive(request, scope: scope, check: lastCheck > 0 ? .finalAttempt(lastCheck) : nil)
            }
        }
    }

    private func receive(_ request: FetchRequest, scope: ContractScope, check: TransferCheck?) throws -> FetchReturn {
        let actualURL = resolveActualURL(request.url)
        let receiver = Receiver(request: request, scope: scope, headers: headers, pool: pool, resolvedURL: actualURL)
        if request.kind == .key, keySamples < 4 || (lastKeySample.map { ContinuousClock.now - $0 >= .seconds(600) } ?? false),
           let url = URL(string: request.url) {
            keySamples += 1
            lastKeySample = .now
            receiver.traceKey = true
            let masterMatch = directMaster.flatMap { URL(string: $0) }.map { Receiver.sameOrigin($0, url) } ?? false
            let priorMatch = previousKeyOrigin.map { Receiver.sameOrigin($0, url) } ?? false
            let warmRoot = lock.withLock { warmTask?.originalRequest?.url }
            let match = warmRoot.map { Receiver.sameOrigin($0, url) } ?? false
            TVEFlightRecorder.shared.record("NET", "keySample=\(keySamples) sameMaster=\(masterMatch) samePrevious=\(priorMatch) warmed=\(warmRoot != nil) match=\(match)")
        }
#if DEBUG
        receiver.afterAppendForTesting = { [weak self] count in self?.afterAppendForTesting?(request, count) }
        receiver.didCompleteForTesting = { [weak self] status, error in self?.didCompleteForTesting?(request.id, status, error) }
        receiver.terminalForTesting = { [weak self] facts in self?.terminalForTesting?(facts) }
        receiver.beforeConsumptionForTesting = { [weak self] in self?.beforeConsumptionForTesting?() }
#endif
        try lock.withLock {
            guard !stopping, receivers.count < 8 else {
                throw FetchFailure(cause: TVERustMediaFailure.platform("transport-stopped-or-full"), body: .notAcquired)
            }
            receivers.append(receiver) // Registers creation before any native task exists.
        }
        var keep = false
        defer { release(receiver, keep: keep) }
        let returned = try receiver.run(check: check)
        guard case let .body(buffer, result) = returned else { return returned }
        let sealed = tve_rust_buffer_seal(1, buffer, result.actualBytes, clockNowNs())
        guard sealed == 0 else {
            throw FetchFailure(cause: TVERustMediaFailure.status(sealed), body: Self.returnFailedFetchBody(buffer))
        }
        if request.kind == .videoPlaylist || request.kind == .master {
            receivedPlaylist(request, finalURL: result.finalUrl, data: receiver.capturedPlaylistData)
        } else if request.kind == .audioPlaylist {
            lock.withLock { requestedSeparateAudio = true }
        }
        if request.kind == .key {
            eligibleKeyID = receiver.canWarmKey ? request.id : nil
            lock.withLock {
                warmTask?.cancel()
                warmTask = nil
            }
        }
        keep = receiver.hasStream
        return .body(buffer, result)
    }

    private func release(_ receiver: Receiver, keep: Bool) {
        let retained = lock.withLock {
            guard keep, !stopping, parked == nil else { return false }
            parked = receiver
            return true
        }
        if !retained {
            receiver.closeStream()
            lock.withLock { receivers.removeAll { $0 === receiver } }
        }
    }

    private func updateShortSegmentNextMap(playlistData: Data, finalURL: String) {
        guard let text = String(data: playlistData, encoding: .utf8),
              text.hasPrefix("#EXTM3U"),
              !text.contains("#EXT-X-MAP:"),
              !text.contains("#EXT-X-BYTERANGE:"),
              !text.contains("#EXT-X-KEY:"),
              let baseURL = URL(string: finalURL) else {
            lock.withLock { shortSegmentNext.removeAll() }
            return
        }
        var nextMap: [String: URL] = [:]
        var prevURL: URL?
        var prevShort = false
        var currentDuration: Double?
        for rawLine in text.split(whereSeparator: \.isNewline) {
            let line = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            if line.isEmpty { continue }
            if line.hasPrefix("#EXT-X-DISCONTINUITY") {
                prevURL = nil
                prevShort = false
                currentDuration = nil
            } else if line.hasPrefix("#EXTINF:") {
                let rest = line.dropFirst(8)
                let num = rest.split(separator: ",", maxSplits: 1).first ?? rest
                currentDuration = Double(num.trimmingCharacters(in: .whitespaces))
            } else if !line.hasPrefix("#") {
                let dur = currentDuration
                currentDuration = nil
                guard let url = URL(string: line, relativeTo: baseURL)?.absoluteURL,
                      url.user == nil, url.password == nil,
                      Receiver.sameOrigin(baseURL, url) else {
                    prevURL = nil
                    prevShort = false
                    continue
                }
                let isShort = dur.map { $0 > 0 && $0 <= 2.5 } ?? false
                if isShort, prevShort, let prev = prevURL, prev != url {
                    nextMap[prev.absoluteString] = url
                }
                prevURL = url
                prevShort = isShort
            }
        }
        lock.withLock {
            if !stopping {
                shortSegmentNext = nextMap
            }
        }
    }

    private func maybePrefetchNextShortSegment(after currentURL: String) {
        let prefetch: SpeculativePrefetch? = lock.withLock {
            guard !stopping, speculativePrefetch == nil, streamingTail == nil,
                  let nextURL = shortSegmentNext.removeValue(forKey: currentURL) else { return nil }
            let p = SpeculativePrefetch(targetURL: nextURL, headers: headers, pool: pool)
            speculativePrefetch = p
            return p
        }
        prefetch?.start()
    }

    private func maybeStartSpeculativePrefetch(playlistData: Data, finalURL: String) {
        updateShortSegmentNextMap(playlistData: playlistData, finalURL: finalURL)
        guard lock.withLock({ firstMediaPending && !stopping }), let text = String(data: playlistData, encoding: .utf8),
              // A server-specified delay can move the initial cursor. Let the core
              // request that segment directly instead of speculating on a different URL.
              !text.contains("#EXT-X-KEY:"), !text.contains("HOLD-BACK="), !text.contains("#EXT-X-SKIP:"),
              !text.contains("#EXT-X-MAP:"),
              text.hasPrefix("#EXTM3U"), !text.contains("#EXT-X-BYTERANGE:"),
              !text.contains("#EXT-X-DISCONTINUITY"),
              let baseURL = URL(string: finalURL) else {
            return
        }
        var segments: [String] = []
        var endList = false
        for rawLine in text.split(whereSeparator: \.isNewline) {
            let line = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            if line.isEmpty { continue }
            if line.hasPrefix("#EXT-X-ENDLIST") {
                endList = true
            } else if !line.hasPrefix("#") {
                segments.append(line)
            }
        }
        guard !segments.isEmpty, Set(segments).count == segments.count else { return }
        let chosen = (!endList && segments.count >= 3) ? segments[segments.count - 3] : segments[0]
        guard let targetURL = URL(string: chosen, relativeTo: baseURL)?.absoluteURL,
              targetURL.user == nil, targetURL.password == nil,
              Receiver.sameOrigin(baseURL, targetURL) else { return }
        let prefetch = SpeculativePrefetch(targetURL: targetURL, headers: headers, pool: pool, startupLabel: "first")
        let shouldStart = lock.withLock { () -> Bool in
            guard !stopping else { return false }
            speculativePrefetch?.cancel()
            speculativePrefetch = prefetch
            return true
        }
        if shouldStart {
            prefetch.start()
        }
    }

    private func serveSpeculativePrefetch(_ prefetch: SpeculativePrefetch, allowStreamingPrefix: Bool, request: FetchRequest, scope: ContractScope, waitUntil: UInt64? = nil, stallTimeoutNs: UInt64? = nil) throws -> FetchReturn? {
        let waitStartNs = clockNowNs()
        let prefixSize: (UInt64) -> Int = { total in
            var bytes: UInt64 = 0
            guard allowStreamingPrefix,
                  tve_rust_ts_prefix_bytes(1, scope.resourceScopeHandle(), request.id, total, &bytes) == 0,
                  bytes < total else { return 0 }
            return Int(exactly: bytes) ?? 0
        }
        guard let outcome = prefetch.waitForResult(prefixSize: allowStreamingPrefix ? prefixSize : nil, deadlineNs: waitUntil ?? request.deadlineNs, stallTimeoutNs: stallTimeoutNs, isStopping: { [weak self] in
            (self?.lock.withLock { self?.stopping ?? true } ?? true) || scope.snapshot().revoked
        }) else {
            return nil
        }
        let now = clockNowNs()
        guard !scope.snapshot().revoked, now < request.deadlineNs else {
            prefetch.cancel()
            return nil
        }
        guard outcome.status == 200, outcome.finalURL == request.url, outcome.contentRange == nil,
              outcome.isStreamingPrefix || outcome.contentLength == nil || outcome.contentLength == UInt64(outcome.data.count),
              !outcome.data.isEmpty, UInt64(outcome.data.count) <= request.maximumBytes else {
            prefetch.cancel()
            return nil
        }
        if outcome.isStreamingPrefix {
            let retained = lock.withLock {
                guard !stopping, streamingTail == nil else { return false }
                streamingTail = prefetch
                return true
            }
            if !retained { prefetch.cancel(); return nil }
        }
        let fields = MediaBodyResponse(
            requestId: request.id,
            key: request.key,
            finalUrl: outcome.finalURL,
            status: UInt32(outcome.status),
            contentLength: outcome.contentLength,
            contentRange: outcome.contentRange
        )
        let decision = try scope.openMediaBodyWithContinuousDisposition(response: fields, nowNs: clockNowNs())
        guard case let .opened(handle) = decision else {
            throw FetchFailure(cause: CoreError.InvalidState, body: .notAcquired)
        }
        if !outcome.data.isEmpty {
            let appendStatus = outcome.data.withUnsafeBytes { bytes in
                tve_rust_buffer_append(1, handle, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(bytes.count), clockNowNs())
            }
            guard appendStatus == 0 else {
                throw FetchFailure(cause: TVERustMediaFailure.status(appendStatus), body: Self.returnFailedFetchBody(handle))
            }
        }
        let sealStatus = tve_rust_buffer_seal(1, handle, UInt64(outcome.data.count), clockNowNs())
        guard sealStatus == 0 else {
            throw FetchFailure(cause: TVERustMediaFailure.status(sealStatus), body: Self.returnFailedFetchBody(handle))
        }
        if request.kind == .videoPlaylist {
            receivedPlaylist(request, finalURL: outcome.finalURL, data: outcome.data)
        }
        let doneNs = clockNowNs()
        let waitMs = max(1, (doneNs &- waitStartNs) / 1_000_000)
        let totalMs = max(1, (doneNs &- outcome.startedNs) / 1_000_000)
        let mbps = Double(outcome.data.count) * 8.0 / (Double(totalMs) * 1000.0)

        if request.kind == .media && allowStreamingPrefix {
            prefetch.reportDelivery(bytes: outcome.data.count, now: doneNs)
            if !outcome.isStreamingPrefix && prefetch.canWarmMedia { eligibleMediaID = request.id }
            let root = lock.withLock { () -> URL? in
                let root = mediaWarmTask?.originalRequest?.url
                mediaWarmTask?.cancel()
                mediaWarmTask = nil
                return root
            }
            let match = root.flatMap { root in URL(string: request.url).map { Receiver.sameOrigin(root, $0) } } ?? false
            TVEFlightRecorder.shared.record("NET", "mediaOrigin warmed=\(root != nil) match=\(match)")
        }
        let tag = outcome.isStreamingPrefix ? "stream_prefix=1" : "prefetched=1"
        TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) kind=\(request.kind) status=\(outcome.status) bytes=\(outcome.data.count) wait=\(waitMs)ms total=\(totalMs)ms \(String(format: "%.2f", mbps))Mbps \(tag)")
        let completion = HttpCompletion(
            requestId: request.id,
            key: request.key,
            finalUrl: outcome.finalURL,
            status: UInt32(outcome.status),
            contentLength: outcome.contentLength,
            contentRange: outcome.contentRange,
            actualBytes: UInt64(outcome.data.count),
            taskReturned: true,
            failed: false
        )
        return .body(handle, completion)
    }

    private func serveStreamingTail(_ prefetch: SpeculativePrefetch, start: UInt64, length: UInt64, request: FetchRequest, scope: ContractScope) throws -> FetchReturn? {
        let waitStartNs = clockNowNs()
        guard let endOffset = Int(exactly: start + length),
              let startOffset = Int(exactly: start),
              let outcome = prefetch.waitForRange(start: startOffset, end: endOffset, deadlineNs: request.deadlineNs, isStopping: { [weak self] in
                  (self?.lock.withLock { self?.stopping ?? true } ?? true) || scope.snapshot().revoked
              }) else {
            return nil
        }
        let now = clockNowNs()
        guard !scope.snapshot().revoked, now < request.deadlineNs else { return nil }
        let total = outcome.contentLength ?? UInt64(endOffset)
        guard start < total, start + length <= total, length <= request.maximumBytes,
              UInt64(outcome.data.count) == length else { return nil }
        if start + length < total {
            lock.withLock {
                if !stopping && streamingTail == nil {
                    streamingTail = prefetch
                }
            }
        }
        if start + length == total && prefetch.canWarmMedia { eligibleMediaID = request.id }
        let contentRange = "bytes \(start)-\(start + length - 1)/\(total)"
        let fields = MediaBodyResponse(
            requestId: request.id,
            key: request.key,
            finalUrl: outcome.finalURL,
            status: 206,
            contentLength: length,
            contentRange: contentRange
        )
        let decision = try scope.openMediaBodyWithContinuousDisposition(response: fields, nowNs: clockNowNs())
        guard case let .opened(handle) = decision else {
            throw FetchFailure(cause: CoreError.InvalidState, body: .notAcquired)
        }
        let appendStatus = outcome.data.withUnsafeBytes { bytes in
            tve_rust_buffer_append(1, handle, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(bytes.count), clockNowNs())
        }
        guard appendStatus == 0 else {
            throw FetchFailure(cause: TVERustMediaFailure.status(appendStatus), body: Self.returnFailedFetchBody(handle))
        }
        let sealStatus = tve_rust_buffer_seal(1, handle, length, clockNowNs())
        guard sealStatus == 0 else {
            throw FetchFailure(cause: TVERustMediaFailure.status(sealStatus), body: Self.returnFailedFetchBody(handle))
        }
        let doneNs = clockNowNs()
        let waitMs = max(1, (doneNs &- waitStartNs) / 1_000_000)
        let totalMs = max(1, (doneNs &- outcome.startedNs) / 1_000_000)
        let mbps = Double(start + length) * 8.0 / (Double(totalMs) * 1000.0)

        TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) kind=\(request.kind) status=206 bytes=\(length) wait=\(waitMs)ms total=\(totalMs)ms \(String(format: "%.2f", mbps))Mbps stream_tail=\(start + length == total ? "final" : "chunk")")
        let completion = HttpCompletion(
            requestId: request.id,
            key: request.key,
            finalUrl: outcome.finalURL,
            status: 206,
            contentLength: length,
            contentRange: contentRange,
            actualBytes: length,
            taskReturned: true,
            failed: false
        )
        return .body(handle, completion)
    }

    private final class SpeculativePrefetch: NSObject, SessionTaskDelegate, @unchecked Sendable {
        struct Outcome {
            let finalURL: String
            let status: Int
            let contentLength: UInt64?
            let contentRange: String?
            let data: Data
            let startedNs: UInt64
            let isStreamingPrefix: Bool
        }

        let targetURL: String
        private let url: URL
        private let headers: TVERequestHeaders
        private let pool: SessionPool
        private let mutex = NSLock()
        private let wake = DispatchSemaphore(value: 0)
        private var task: URLSessionDataTask?
        private var response: HTTPURLResponse?
        private var expectedLength: UInt64?
        private var data = Data()
        private var startedNs: UInt64 = 0
        private var cancelled = false
        private var completed = false
        private var multiplexed = false
        func recordProtocol(_ name: String?, redirects: Int) {
            mutex.withLock { multiplexed = redirects == 0 && (name == "h2" || name == "h3") }
        }
        var canWarmMedia: Bool {
            mutex.withLock { completed && !failed && !cancelled && multiplexed &&
                (startupLabel == "ciphertext" || startupLabel == "first") }
        }
        private var firstDataNs: UInt64?
        private var prefixReadyNs: UInt64?
        func reportDelivery(bytes: Int, now: UInt64) {
            guard startupLabel == "ciphertext" || startupLabel == "first" else { return }
            let (first, ready, start) = mutex.withLock { (firstDataNs, prefixReadyNs, startedNs) }
            guard let first else { return }
            let readyTime = ready ?? now
            TVEFlightRecorder.shared.record("NET", "opening bytes=\(bytes) firstDataMS=\((first - start) / 1_000_000) collectMS=\((readyTime - first) / 1_000_000) deliverMS=\((now - readyTime) / 1_000_000)")
        }
        private var prefixBytes: Int?
        private var waitingEndOffset: Int?
        private var failed = false
        private let maxBytes: Int
        private let startupLabel: String?
        var isFresh: Bool {
            mutex.withLock {
                let now = clockNowNs()
                return !cancelled && !failed && startedNs > 0 && now >= startedNs && now - startedNs <= (startupLabel == "ciphertext" ? 4_000_000_000 : 3_000_000_000)
            }
        }

        init(targetURL: URL, headers: TVERequestHeaders, pool: SessionPool,
             startupLabel: String? = nil, maxBytes: Int = 24 * 1024 * 1024) {
            self.startupLabel = startupLabel
            self.maxBytes = maxBytes
            self.targetURL = targetURL.absoluteString
            self.url = targetURL
            self.headers = headers
            self.pool = pool
        }

        func start() {
            var native = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15.0)
            native.httpMethod = "GET"
            if let userAgent = headers.userAgent {
                native.setValue(userAgent, forHTTPHeaderField: "User-Agent")
            }
            if let origin = headers.origin, Receiver.sameOrigin(origin, url), let referer = headers.referer {
                native.setValue(referer, forHTTPHeaderField: "Referer")
            }
            native.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
            let (created, _) = pool.createTask(with: native, receiver: self)
            if let startupLabel {
                created.taskDescription = "early=\(startupLabel)"
                created.priority = URLSessionTask.highPriority
            }
            let alreadyCancelled = mutex.withLock { () -> Bool in
                task = created
                startedNs = clockNowNs()
                return cancelled
            }
            if alreadyCancelled {
                created.cancel()
            } else {
                created.resume()
            }
        }

        func cancel() {
            let activeTask = mutex.withLock { () -> URLSessionDataTask? in
                cancelled = true
                return task
            }
            activeTask?.cancel()
            wake.signal()
        }

        func waitForResult(prefixSize: ((UInt64) -> Int)?, deadlineNs: UInt64, stallTimeoutNs: UInt64? = nil, isStopping: () -> Bool) -> Outcome? {
            var lastProgressCount = mutex.withLock { data.count }
            var lastProgressNs = clockNowNs()
            while true {
                // Never call into the core while holding the delegate lock.
                if let prefixSize, let total = mutex.withLock({ prefixBytes == nil && !completed ? expectedLength : nil }) {
                    let size = prefixSize(total)
                    mutex.withLock { prefixBytes = size }
                }
                let (done, currentCount) = mutex.withLock {
                    (completed || failed || (prefixSize != nil && (prefixBytes ?? 0) > 0
                        && data.count >= (prefixBytes ?? 0)), data.count)
                }
                if done { break }
                if isStopping() || mutex.withLock({ cancelled }) {
                    cancel()
                    return nil
                }
                let now = clockNowNs()
                if currentCount > lastProgressCount {
                    lastProgressCount = currentCount
                    lastProgressNs = now
                } else if let stallTimeoutNs, now >= lastProgressNs, now - lastProgressNs >= stallTimeoutNs {
                    cancel()
                    return nil
                }
                if now >= deadlineNs {
                    cancel()
                    return nil
                }
                var limit = deadlineNs
                if let stallTimeoutNs {
                    let stallAt = lastProgressNs.addingReportingOverflow(stallTimeoutNs)
                    if !stallAt.overflow, stallAt.partialValue < limit {
                        limit = stallAt.partialValue
                    }
                }
                let waitNs = min(UInt64(50_000_000), limit > now ? limit - now : 0)
                _ = wake.wait(timeout: .now() + .nanoseconds(Int(waitNs)))
            }
            return mutex.withLock { () -> Outcome? in
                guard !cancelled, !failed, let http = response, let finalURL = http.url else { return nil }
                if prefixSize != nil, !completed, let size = prefixBytes, size > 0,
                   let total = expectedLength, data.count >= size {
                    return Outcome(
                        finalURL: finalURL.absoluteString,
                        status: http.statusCode,
                        contentLength: total,
                        contentRange: nil,
                        data: data.prefix(size),
                        startedNs: startedNs,
                        isStreamingPrefix: true
                    )
                }
                guard completed else { return nil }
                return Outcome(
                    finalURL: finalURL.absoluteString,
                    status: http.statusCode,
                    contentLength: expectedLength,
                    contentRange: http.value(forHTTPHeaderField: "Content-Range"),
                    data: data,
                    startedNs: startedNs,
                    isStreamingPrefix: false
                )
            }
        }

        func waitForRange(start: Int, end: Int, deadlineNs: UInt64, isStopping: () -> Bool) -> Outcome? {
            mutex.withLock { waitingEndOffset = end }
            defer { mutex.withLock { waitingEndOffset = nil } }
            while true {
                // A final slice must also have the terminal callback and metrics.
                if mutex.withLock({ completed || failed || (data.count >= end && expectedLength != UInt64(end)) }) { break }
                if isStopping() || mutex.withLock({ cancelled }) {
                    cancel()
                    return nil
                }
                let now = clockNowNs()
                if now >= deadlineNs {
                    cancel()
                    return nil
                }
                let waitNs = min(UInt64(50_000_000), deadlineNs - now)
                _ = wake.wait(timeout: .now() + .nanoseconds(Int(waitNs)))
            }
            return mutex.withLock { () -> Outcome? in
                guard !cancelled, !failed, let http = response, let finalURL = http.url,
                      start >= 0, end > start, data.count >= end else { return nil }
                let total = expectedLength ?? UInt64(data.count)
                return Outcome(
                    finalURL: finalURL.absoluteString,
                    status: http.statusCode,
                    contentLength: total,
                    contentRange: nil,
                    data: data.subdata(in: start..<end),
                    startedNs: startedNs,
                    isStreamingPrefix: false
                )
            }
        }

        var completedLength: UInt64? {
            mutex.withLock {
                guard completed, !failed, !cancelled, expectedLength == UInt64(data.count),
                      response?.statusCode == 200 else { return nil }
                return expectedLength
            }
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
            // Defer redirects to the authoritative Receiver path so Rust redirect policy is always enforced.
            mutex.withLock { failed = true }
            completionHandler(nil)
            cancel()
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
            guard let http = response as? HTTPURLResponse,
                  http.statusCode >= 200 && http.statusCode < 300,
                  !mutex.withLock({ cancelled }) else {
                mutex.withLock { failed = true }
                completionHandler(.cancel)
                return
            }
            let encoding = http.value(forHTTPHeaderField: "Content-Encoding")?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let isEncoded = encoding != nil && encoding != "" && encoding != "identity"
            let lengthText = isEncoded ? nil : http.value(forHTTPHeaderField: "Content-Length")
            let parsedLength = lengthText.flatMap(UInt64.init)
            mutex.withLock {
                self.response = http
                self.expectedLength = parsedLength
            }
            wake.signal()
            completionHandler(.allow)
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive chunk: Data) {
            let (overflow, shouldWakePrefix) = mutex.withLock { () -> (Bool, Bool) in
                guard !cancelled, !failed else { return (true, false) }
                if data.count + chunk.count > maxBytes {
                    failed = true
                    return (true, false)
                }
                let before = data.count
                if before == 0 { firstDataNs = clockNowNs() }
                data.append(chunk)
                let wokePrefix = prefixBytes.map { before < $0 && data.count >= $0 } ?? false
                let wokeRange = waitingEndOffset.map { before < $0 && data.count >= $0 } ?? false
                if wokePrefix { prefixReadyNs = clockNowNs() }
                if wokePrefix || wokeRange {
                    return (false, true)
                }
                return (false, false)
            }
            if overflow {
                dataTask.cancel()
            } else if shouldWakePrefix {
                wake.signal()
            }
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            mutex.withLock {
                if error != nil { failed = true }
                self.task = nil
                completed = true
            }
            wake.signal()
        }
    }

#if DEBUG
    private var terminalHook: (@Sendable (TVERustHTTPTerminalObservation) -> Void)?
    var terminalForTesting: (@Sendable (TVERustHTTPTerminalObservation) -> Void)? {
        get { lock.withLock { terminalHook } }
        set { lock.withLock { terminalHook = newValue } }
    }
    private var consumptionHook: (@Sendable () -> Void)?
    var beforeConsumptionForTesting: (@Sendable () -> Void)? {
        get { lock.withLock { consumptionHook } }
        set { lock.withLock { consumptionHook = newValue } }
    }
    private var completionHook: (@Sendable (UInt64, Int?, Int?) -> Void)?
    var didCompleteForTesting: (@Sendable (UInt64, Int?, Int?) -> Void)? {
        get { lock.withLock { completionHook } }
        set { lock.withLock { completionHook = newValue } }
    }
    private var appendHook: (@Sendable (FetchRequest, UInt64) -> Void)?
    var afterAppendForTesting: (@Sendable (FetchRequest, UInt64) -> Void)? {
        get { lock.withLock { appendHook } }
        set { lock.withLock { appendHook = newValue } }
    }
#endif

    private final class Receiver: NSObject, SessionTaskDelegate, @unchecked Sendable {
        let request: FetchRequest
        let scope: ContractScope
        let headers: TVERequestHeaders
        let pool: SessionPool
        private let probeDeadline: UInt64?
        private var isProbe: Bool { probeDeadline != nil }
        private var buffer: UInt64?
        private var headerDrain: (bytes: UInt64, reason: ContinuousHeaderReject)?
        private let mutex = NSLock()
        private let wake = DispatchSemaphore(value: 0)
        private var task: URLSessionDataTask?
        private var cancelled = false
        private var completed = false
        private var invalidated = false
        private var failure: Error?
        private var completedNs: UInt64?
        private var firstNativeErrorNs: UInt64?
        private var nativeError: NSError?
        private var response: HTTPURLResponse?
        private var count: UInt64 = 0
        private var redirects: UInt32 = 0
        private var activePoolGeneration: UInt64 = 0
        private var receivedHeaders = false
        private var probeMaster = false
        private var oversizedMaster = false
        private var liveTsWindowLimit: UInt64?
        private var liveTsCutoffReached = false
        private static let supportsWindows = (abiInfo().capabilities & 0x400) != 0
        private static let firstWindow = 188 * 512
        private static let carryLimit = 1024 * 1024
        private var windowOffset = UInt64(Receiver.firstWindow)
        private var pauseAt = Receiver.firstWindow
        private var carry = Data()
        private var paused = false
        private var directStream: TVEDirectStreamReader?
        private var directURL: String?
        private var redirectedDirectTarget: (actual: URL, coreURL: String)?
        var hasStream: Bool { mutex.withLock { liveTsCutoffReached && Self.supportsWindows } }

        func closeStream() {
            guard hasStream else { return }
            cancel()
            while !mutex.withLock({ completed }) { wake.wait() }
        }

        func nextWindow(_ next: FetchRequest, owner: ContractScope) throws -> FetchReturn {
            guard owner === scope, next.key == request.key, next.kind == .media,
                  next.rangeStart == nil, next.rangeLength == nil,
                  next.maximumBytes > 0, next.maximumBytes <= UInt64(Self.carryLimit),
                  let window = Int(exactly: next.maximumBytes),
                  mutex.withLock({ (directURL ?? response?.url?.absoluteString) == next.url }) else { throw CoreError.InvalidState }
            let part: Data
            while true {
                guard !scope.snapshot().revoked else { throw CoreError.Revoked }
                let now = clockNowNs()
                guard now < next.deadlineNs else { throw CoreError.Expired }
                let slice = try mutex.withLock { () throws -> Data? in
                    guard !cancelled else { throw CoreError.Revoked }
                    pauseAt = window
                    if carry.count == window {
                        let bytes = carry
                        carry = Data()
                        return bytes
                    }
                    if carry.count > window {
                        let bytes = carry.prefix(window)
                        carry.removeFirst(window)
                        return bytes
                    }
                    if let failure { throw failure }
                    if completed {
                        if !carry.isEmpty {
                            let bytes = carry
                            carry = Data()
                            return bytes
                        }
                        throw CoreError.Extent
                    }
                    if paused { paused = false; task?.resume() }
                    return nil
                }
                if let slice { part = slice; break }
                _ = wake.wait(timeout: .now() + .nanoseconds(Int(clamping: next.deadlineNs - now)))
            }
            let finalLength: UInt64? = mutex.withLock {
                windowOffset += UInt64(part.count)
                let known = response?.expectedContentLength ?? -1
                return (completed && carry.isEmpty && failure == nil) || (known > 0 && UInt64(known) == windowOffset)
                    ? UInt64(part.count) : nil
            }
            let fields = MediaBodyResponse(requestId: next.id, key: next.key, finalUrl: next.url,
                status: 200, contentLength: finalLength, contentRange: nil)
            let decision = try scope.openMediaBodyWithContinuousDisposition(response: fields, nowNs: clockNowNs())
            guard case let .opened(handle) = decision else { throw CoreError.InvalidState }
            var status = part.withUnsafeBytes { bytes in
                tve_rust_buffer_append(1, handle, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(bytes.count), clockNowNs())
            }
            if status == 0 { status = tve_rust_buffer_seal(1, handle, UInt64(part.count), clockNowNs()) }
            guard status == 0 else {
                throw FetchFailure(cause: TVERustMediaFailure.status(status),
                    body: TVERustMediaTransport.returnFailedFetchBody(handle))
            }
            return .body(handle, HttpCompletion(requestId: next.id, key: next.key, finalUrl: next.url,
                status: 200, contentLength: finalLength, contentRange: nil, actualBytes: UInt64(part.count),
                taskReturned: true, failed: false))
        }

        // The serial delegate may receive more data after suspend. Never drop the overlap.
        private func enqueue(_ bytes: Data, on task: URLSessionDataTask) {
            mutex.withLock {
                guard !cancelled else { return }
                guard bytes.count <= Self.carryLimit - carry.count else {
                    failure = CoreError.Budget
                    task.cancel()
                    return
                }
                carry.append(bytes)
                if !paused && carry.count >= pauseAt {
                    paused = true
                    task.suspend()
                }
            }
            wake.signal()
        }
        private var startedNs: UInt64 = 0
        private var firstDataNs: UInt64 = 0
        var traceKey = false
        private var multiplexed = false
        var canWarmKey: Bool { mutex.withLock { multiplexed } }
        func recordKeyProtocol(_ name: String?, redirects: Int) {
            mutex.withLock { multiplexed = redirects == 0 && (name == "h2" || name == "h3") }
        }
        private var playlistCapture: Data?
        var capturedPlaylistData: Data? { mutex.withLock { playlistCapture } }

        private let resolvedURL: URL?

        init(request: FetchRequest, scope: ContractScope, headers: TVERequestHeaders, pool: SessionPool, resolvedURL: URL? = nil) {
            self.request = request; self.scope = scope
            self.headers = headers; self.pool = pool; self.resolvedURL = resolvedURL
            var deadline: UInt64 = 0
            self.probeDeadline = tve_rust_abr_deadline(1, scope.resourceScopeHandle(), request.id, &deadline) == 0
                ? deadline : nil
        }
        func markStopping() { mutex.withLock { cancelled = true } }
        func cancel() {
            let (task, direct) = mutex.withLock { cancelled = true; return (self.task, self.directStream) }
            task?.cancel()
            direct?.cancel()
            wake.signal() // A wake is not a didComplete receipt.
        }
        func run(check: TransferCheck?) throws -> FetchReturn {
            do {
                return try runTask(check: check)
            } catch {
                // A parked stream retains its native task separately from the logical body.
                let remaining = mutex.withLock { let value = buffer; buffer = nil; return value }
                throw FetchFailure(cause: error, body: TVERustMediaTransport.returnFailedFetchBody(remaining))
            }
        }

        private func runDirectStream(_ reader: TVEDirectStreamReader, coreURL: String) throws -> FetchReturn {
            let targetBytes = Self.firstWindow
            mutex.withLock {
                directStream = reader
                directURL = coreURL
                liveTsCutoffReached = true
                startedNs = clockNowNs()
            }
            reader.start(
                onData: { [weak self] chunk in
                    guard let self else { return }
                    self.mutex.withLock {
                        guard !self.cancelled else { return }
                        if self.carry.count + chunk.count > Self.carryLimit {
                            let drop = (self.carry.count + chunk.count) - Self.carryLimit
                            if drop < self.carry.count { self.carry.removeFirst(drop) }
                            else { self.carry.removeAll(keepingCapacity: true) }
                        }
                        self.carry.append(chunk)
                    }
                    self.wake.signal()
                },
                onClosed: { [weak self] err in
                    guard let self else { return }
                    self.mutex.withLock {
                        self.completed = true
                        if let err, self.failure == nil { self.failure = err }
                    }
                    self.wake.signal()
                }
            )
            let part: Data
            while true {
                guard !scope.snapshot().revoked else { reader.cancel(); throw CoreError.Revoked }
                let now = clockNowNs()
                guard now < request.deadlineNs else {
                    try? scope.stopMedia(error: .Expired)
                    reader.cancel()
                    throw CoreError.Expired
                }
                let slice = try mutex.withLock { () throws -> Data? in
                    guard !cancelled else { throw CoreError.Revoked }
                    if carry.count >= targetBytes {
                        let bytes = carry.prefix(targetBytes)
                        carry.removeFirst(targetBytes)
                        return Data(bytes)
                    }
                    if let failure { throw failure }
                    if completed {
                        if !carry.isEmpty {
                            let bytes = carry
                            carry = Data()
                            return bytes
                        }
                        throw CoreError.Extent
                    }
                    return nil
                }
                if let slice { part = slice; break }
                _ = wake.wait(timeout: .now() + .nanoseconds(Int(clamping: request.deadlineNs - now)))
            }
            let fields = MediaBodyResponse(requestId: request.id, key: request.key, finalUrl: coreURL,
                status: 200, contentLength: nil, contentRange: nil)
            let decision = try scope.openMediaBodyWithContinuousDisposition(response: fields, nowNs: clockNowNs())
            guard case let .opened(handle) = decision else { reader.cancel(); throw CoreError.InvalidState }
            var status = part.withUnsafeBytes { bytes in
                tve_rust_buffer_append(1, handle, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(part.count), clockNowNs())
            }
            if status == 0 { status = tve_rust_buffer_seal(1, handle, UInt64(part.count), clockNowNs()) }
            guard status == 0 else {
                reader.cancel()
                throw FetchFailure(cause: TVERustMediaFailure.status(status),
                    body: TVERustMediaTransport.returnFailedFetchBody(handle))
            }
            return .body(handle, HttpCompletion(requestId: request.id, key: request.key, finalUrl: coreURL,
                status: 200, contentLength: nil, contentRange: nil, actualBytes: UInt64(part.count),
                taskReturned: true, failed: false))
        }

        private func runTask(check: TransferCheck?) throws -> FetchReturn {
            guard let url = resolvedURL ?? URL(string: request.url) else { throw TVERustMediaFailure.platform("invalid-request-url") }
            let now = clockNowNs()
            guard now < request.deadlineNs else {
                try scope.stopMedia(error: .Expired)
                throw TVERustMediaFailure.platform("request-expired-before-creation")
            }
            let ioDeadline = probeDeadline ?? request.deadlineNs
            guard now < ioDeadline else { throw ProbeFailure() }
            if let reader = TVEDirectStreamReader(url: url, userAgent: headers.userAgent) {
                return try runDirectStream(reader, coreURL: request.url)
            }
            let remainingSec = Double(ioDeadline - now) / 1_000_000_000
            var native = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: max(0.001, remainingSec + 1.0))
            native.httpMethod = "GET"
            applySourceHeaders(to: &native, destination: url)
            native.setValue("identity", forHTTPHeaderField: "Accept-Encoding")
            if let start = request.rangeStart, let length = request.rangeLength {
                let end = start.addingReportingOverflow(length == 0 ? 0 : length - 1)
                guard length > 0, !end.overflow else {
                    throw TVERustMediaFailure.platform("range-overflow")
                }
                native.setValue("bytes=\(start)-\(end.partialValue)", forHTTPHeaderField: "Range")
            }
            let (created, sessionGeneration) = pool.createTask(with: native, receiver: self)
            mutex.withLock { activePoolGeneration = sessionGeneration }
            if request.id <= 4 || traceKey {
                created.taskDescription = "req=\(request.id) kind=\(request.kind)"
                if request.id <= 4 { created.priority = URLSessionTask.highPriority }
            }
            let taskId = created.taskIdentifier
            let stopBeforeResume = mutex.withLock { task = created; startedNs = clockNowNs(); return cancelled }
            if clockNowNs() >= request.deadlineNs, !scope.snapshot().revoked { try? scope.stopMedia(error: .Expired) }
            if stopBeforeResume || scope.snapshot().revoked || clockNowNs() >= request.deadlineNs {
                cancel() // Suspended tasks can be cancelled; never resume just to obtain a receipt.
            } else { created.resume() }
            var nextCheck: UInt64?
            var progressCheckpoint: UInt64?
            var earlyCheckPending = false
            let finalAttempt: Bool
            switch check {
            case .headers:
                let budget = ioDeadline - now
                let cap: UInt64 = (request.kind == .videoPlaylist || request.kind == .audioPlaylist || request.kind == .key)
                    ? 1_800_000_000 : 2_500_000_000
                if !isProbe, budget >= 2_800_000_000 { nextCheck = now + min(budget / 2, cap) }
                finalAttempt = false
            case .progress(let time):
                progressCheckpoint = time
                if time > now + 2_200_000_000 && ioDeadline - now >= 3_500_000_000 {
                    nextCheck = now + 2_000_000_000
                    earlyCheckPending = true
                } else {
                    nextCheck = time
                }
                finalAttempt = false
            case .finalAttempt(let time): nextCheck = time; finalAttempt = true
            case nil: finalAttempt = false
            }
            var halfwayCount: UInt64?
            var recoveryRate: UInt64 = 0
            let renditionBudget = ioDeadline - now
            // Never preempt a first-attempt silent SlowSegment retry with a
            // session-killing SlowRendition reopen; only arm rendition downshift
            // on the final attempt (or when no retry check is active).
            if request.kind == .media, !isProbe, (finalAttempt || check == nil), renditionBudget >= 3_500_000_000 {
                _ = tve_rust_slow_video_recovery_rate(1, scope.resourceScopeHandle(), request.id, &recoveryRate)
            }
            var renditionCheck: UInt64? = recoveryRate > 0 ? now + max(3_500_000_000, renditionBudget / 2) : nil
            while !mutex.withLock({ completed || (liveTsCutoffReached && Self.supportsWindows) }) {
                if mutex.withLock({ cancelled }) {
                    created.cancel()
                    while !mutex.withLock({ completed }) { wake.wait() }
                    break
                }
                let dispatchAnchor = DispatchTime.now()
                let rustNow = clockNowNs()
                if rustNow >= ioDeadline {
                    let expire = mutex.withLock { () -> Bool in
                        guard !completed, !cancelled else { return false }
                        if isProbe {
                            failure = failure ?? ProbeFailure()
                            return true
                        }
                        if !scope.snapshot().revoked { try? scope.stopMedia(error: .Expired) }
                        return true
                    }
                    if expire { cancel() }
                    continue
                }
                if let at = renditionCheck, rustNow >= at {
                    let secondsLeft = ioDeadline - rustNow
                    renditionCheck = secondsLeft > 850_000_000 ? rustNow + 400_000_000 : nil
                    let queuedBytes = (try? scope.mediaSnapshot().queuedBytes) ?? 0
                    let downshift = mutex.withLock { () -> Bool in
                        guard !completed, !cancelled, failure == nil, headerDrain == nil,
                              let length = response?.expectedContentLength, length > 0,
                              count < UInt64(length), secondsLeft >= 400_000_000 else { return false }
                        // Wait until body bytes have been flowing for at least 1.5s so
                        // a brief TTFB/CDN pause does not masquerade as low throughput.
                        guard firstDataNs > 0, rustNow > firstDataNs + 1_500_000_000 else { return false }
                        // Keep playing uninterrupted while healthy buffer remains
                        // (especially under delayed translation playback).
                        if (queuedBytes >= 1_024 * 1024 && secondsLeft > 1_200_000_000)
                            || (queuedBytes >= 512 * 1024 && secondsLeft > 2_000_000_000) {
                            return false
                        }
                        let transferElapsed = rustNow - firstDataNs
                        let projectedRemaining = Double(UInt64(length) - count) * Double(transferElapsed)
                            / Double(max(count, 1))
                        guard projectedRemaining > 1.35 * Double(secondsLeft) else { return false }
                        failure = SlowRendition(recoveryRate: recoveryRate)
                        cancelled = true
                        return true
                    }
                    if downshift {
                        created.cancel()
                        continue
                    }
                }
                if let at = nextCheck, rustNow >= at {
                    nextCheck = nil
                    let isEarly = earlyCheckPending
                    earlyCheckPending = false
                    let restart = mutex.withLock { () -> Bool in
                        guard !completed, !cancelled, failure == nil, headerDrain == nil,
                              ioDeadline - rustNow >= (finalAttempt ? 100_000_000 : 850_000_000) else { return false }
                        if case .headers = check {
                            guard !receivedHeaders, response == nil, buffer == nil, count == 0 else { return false }
                            failure = NoResponse(generation: sessionGeneration)
                            cancelled = true
                            return true
                        }
                        let length = response?.expectedContentLength ?? -1
                        if length > 0 && count >= UInt64(length) { return false }
                        if isEarly {
                            // Early 2.0s rescue: only cancel clearly stalled/congested connections
                            // (zero bytes, or <20% of segment AND <1.5 Mbps), preserving healthy slow-start.
                            let severelySlow = count == 0
                                || (length > 0 && count < UInt64(length) / 5 && count < 375_000)
                            if !severelySlow {
                                nextCheck = progressCheckpoint
                                return false
                            }
                            failure = SlowSegment(generation: sessionGeneration)
                            cancelled = true
                            return true
                        }
                        // Keep transfers on track to finish. Check again at 75%
                        // for a stalled tail, including chunked transfers.
                        // Never abort an actively progressing transfer that is already past
                        // half or has < 2.5s left (restarting from byte 0 needs >2x throughput).
                        let remainNs = ioDeadline > rustNow ? ioDeadline - rustNow : 0
                        let canRestartAhead = remainNs >= 2_500_000_000 && (length <= 0 || count < UInt64(length) / 2)
                        let stalled = count == 0 || count == halfwayCount
                        let behind = length > 0
                            && count < UInt64(length) * (halfwayCount == nil && !finalAttempt ? 1 : 2) / 3
                            && (finalAttempt || canRestartAhead)
                        if !stalled && !behind {
                            if halfwayCount == nil && !finalAttempt {
                                halfwayCount = count
                                nextCheck = at + (ioDeadline - at) / 2
                            }
                            return false
                        }
                        failure = SlowSegment(generation: sessionGeneration)
                        cancelled = true
                        return true
                    }
                    if restart { created.cancel() }
                    continue
                }
                let remaining = min(nextCheck ?? ioDeadline, renditionCheck ?? ioDeadline, ioDeadline) - rustNow
                guard let duration = Int(exactly: remaining) else {
                    try? scope.stopMedia(error: .InvalidTime); cancel(); continue
                }
                let sum = dispatchAnchor.uptimeNanoseconds.addingReportingOverflow(remaining)
                guard !sum.overflow else {
                    try? scope.stopMedia(error: .Overflow); cancel(); continue
                }
                _ = wake.wait(timeout: DispatchTime(uptimeNanoseconds: sum.partialValue))
                _ = duration
            }
#if DEBUG
            beforeConsumptionForTesting?()
#endif
            if let redirected = mutex.withLock({ redirectedDirectTarget }) {
                mutex.withLock {
                    completed = false
                    failure = nil
                    cancelled = false
                    task = nil
                }
                guard let reader = TVEDirectStreamReader(url: redirected.actual, userAgent: headers.userAgent) else {
                    throw CoreError.Unsupported
                }
                return try runDirectStream(reader, coreURL: redirected.coreURL)
            }
            let result = mutex.withLock { if !liveTsCutoffReached || !Self.supportsWindows { task = nil }; return (response, count, failure, cancelled, liveTsCutoffReached) }
            let snapshot = scope.snapshot()
            if let cause = snapshot.firstError { throw cause }
            if let error = result.2 { throw error } // Early errors retain their committed cause across a late drain.
            guard !result.3, !snapshot.revoked else { throw CoreError.Revoked }
            guard clockNowNs() < request.deadlineNs else {
                try scope.stopMedia(error: .Expired)
                throw CoreError.Expired
            }
            guard let response = result.0,
                  let finalURL = response.url else { throw TVERustMediaFailure.platform("cancelled-or-missing-response") }
            let reportedLength = (result.4 || mutex.withLock { probeMaster }) ? nil : response.value(forHTTPHeaderField: "Content-Length").flatMap(UInt64.init)
            if isProbe, let length = reportedLength, result.1 < length { throw ProbeFailure() }
            let completion = HttpCompletion(requestId: request.id, key: request.key, finalUrl: finalURL.absoluteString,
                status: UInt32(response.statusCode), contentLength: reportedLength,
                contentRange: response.value(forHTTPHeaderField: "Content-Range"), actualBytes: result.1,
                taskReturned: true, failed: false)
            if let receipt = try mutex.withLock({ () throws -> ContinuousHeaderDrain? in
                guard let drain = headerDrain else { return nil }
                guard buffer == nil, completed, invalidated, let completedNs,
                      firstNativeErrorNs == nil, count == drain.bytes else { throw CoreError.Extent }
                return ContinuousHeaderDrain(key: request.key, requestId: request.id,
                    reason: drain.reason, actualBytes: count, completedNs: completedNs)
            }) { return .drained(receipt) }
            let body = try mutex.withLock { () throws -> UInt64 in
                guard let value = buffer else { throw CoreError.InvalidHandle }
                buffer = nil
                return value
            }
            return .body(body, completion)
        }
        private func applySourceHeaders(to request: inout URLRequest, destination: URL) {
            if let userAgent = headers.userAgent {
                request.setValue(userAgent, forHTTPHeaderField: "User-Agent")
            }
            let referer = headers.origin.map { Self.sameOrigin($0, destination) } == true ? headers.referer : nil
            request.setValue(referer, forHTTPHeaderField: "Referer")
        }

        static func sameOrigin(_ a: URL, _ b: URL) -> Bool {
            let schemeA = a.scheme?.lowercased()
            let schemeB = b.scheme?.lowercased()
            guard schemeA == schemeB, a.host?.lowercased() == b.host?.lowercased() else { return false }
            let defaultPort: (String?) -> Int? = { $0 == "https" ? 443 : ($0 == "http" ? 80 : nil) }
            return (a.port ?? defaultPort(schemeA)) == (b.port ?? defaultPort(schemeB))
        }

        func urlSession(_ session: URLSession, task: URLSessionTask,
                        willPerformHTTPRedirection response: HTTPURLResponse, newRequest: URLRequest,
                        completionHandler: @escaping (URLRequest?) -> Void) {
            mutex.withLock { receivedHeaders = true }
            do {
                let rawLocation = response.value(forHTTPHeaderField: "Location")?.trimmingCharacters(in: .whitespacesAndNewlines)
                let locationURL: URL? = rawLocation.flatMap { loc in
                    if let base = task.currentRequest?.url {
                        return URL(string: loc, relativeTo: base)?.absoluteURL
                    }
                    return URL(string: loc)
                }
                let candidate = locationURL ?? newRequest.url
                guard let url = candidate, !mutex.withLock({ cancelled }) else {
                    completionHandler(nil); cancel(); return
                }
                guard clockNowNs() < request.deadlineNs else {
                    try scope.stopMedia(error: .Expired); throw CoreError.Expired
                }
                redirects += 1
                if TVELiveProtocol.isDirectScheme(url) {
                    guard let validTarget = TVELiveProtocol.validateLiveURL(url) else {
                        throw CoreError.Unsupported
                    }
                    let coreURL = TVELiveProtocol.canonicalCoreURL(validTarget)
                    try scope.authorizeMediaRedirect(requestId: request.id, url: coreURL,
                        redirects: redirects, nowNs: clockNowNs())
                    mutex.withLock { redirectedDirectTarget = (validTarget, coreURL) }
                    completionHandler(nil)
                    task.cancel()
                    return
                }
                try scope.authorizeMediaRedirect(requestId: request.id, url: url.absoluteString,
                    redirects: redirects, nowNs: clockNowNs())
                var sanitized = newRequest
                applySourceHeaders(to: &sanitized, destination: url)
                if let originalURL = URL(string: request.url), !Self.sameOrigin(originalURL, url) {
                    sanitized.setValue(nil, forHTTPHeaderField: "Authorization")
                    sanitized.setValue(nil, forHTTPHeaderField: "Cookie")
                }
                completionHandler(sanitized)
            } catch {
                if mutex.withLock({ failure is SlowSegment }) { completionHandler(nil); return }
                mutex.withLock { failure = failure ?? error }
                if !scope.snapshot().revoked { try? scope.stopMedia(error: tveRustMediaCause(error)) }
                TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) redirect-rejected n=\(redirects) err=\(tveRustMediaCause(error))")
                completionHandler(nil); cancel()
            }
        }
        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
                        completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
            mutex.withLock { receivedHeaders = true }
            if clockNowNs() >= request.deadlineNs, !scope.snapshot().revoked {
                try? scope.stopMedia(error: .Expired)
            }
            guard let http = response as? HTTPURLResponse, !mutex.withLock({ cancelled }),
                  !scope.snapshot().revoked, clockNowNs() < request.deadlineNs else {
                completionHandler(.cancel); cancel(); return
            }
            if isProbe && http.statusCode >= 400 {
                mutex.withLock { failure = failure ?? ProbeFailure(UInt32(http.statusCode)) }
                completionHandler(.cancel)
                return
            }
            if !isProbe && redirects == 0 && (http.statusCode == 502 || http.statusCode == 503 || http.statusCode == 504 || http.statusCode == 429) {
                let now = clockNowNs()
                if now < request.deadlineNs && request.deadlineNs - now >= 1_200_000_000 {
                    mutex.withLock {
                        failure = failure ?? TransientHTTPStatus(statusCode: http.statusCode, generation: activePoolGeneration)
                        cancelled = true
                    }
                    completionHandler(.cancel)
                    return
                }
            }
            do {
                try mutex.withLock {
                    guard task === dataTask, !cancelled, !completed, buffer == nil, headerDrain == nil else { throw CoreError.Revoked }
                    let encoding = http.value(forHTTPHeaderField: "Content-Encoding")?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
                    let isEncoded = encoding != nil && encoding != "" && encoding != "identity"
                    let lengthText = isEncoded ? nil : http.value(forHTTPHeaderField: "Content-Length")
                    let length = lengthText.flatMap(UInt64.init)
                    if lengthText != nil && length == nil { throw CoreError.Extent }
                    let oversized = length.map { $0 > request.maximumBytes } ?? false
                    oversizedMaster = oversized
                    probeMaster = request.kind == .master && http.statusCode == 200
                        && http.value(forHTTPHeaderField: "Content-Range") == nil
                        && (length == nil || (Self.supportsWindows && oversized))
                    let fields = MediaBodyResponse(requestId: request.id, key: request.key,
                        finalUrl: http.url?.absoluteString ?? request.url, status: UInt32(http.statusCode),
                        contentLength: probeMaster ? nil : length, contentRange: http.value(forHTTPHeaderField: "Content-Range"))
                    let decision = try scope.openMediaBodyWithContinuousDisposition(response: fields, nowNs: clockNowNs())
                    switch decision {
                    case .opened(let handle): buffer = handle
                    case .drainWithoutBody(let key, let id, let extent, let reason):
                        guard key == request.key, id == request.id, extent > 0,
                              extent <= request.maximumBytes else { throw CoreError.InvalidState }
                        headerDrain = (extent, reason)
                    }
                    self.response = http
                }
                completionHandler(.allow)
            } catch {
                if mutex.withLock({ failure is SlowSegment }) { completionHandler(.cancel); return }
                let reported: Error = (!isProbe && http.statusCode >= 400 && (error as? CoreError) == .Extent)
                    ? TVERustMediaFailure.protocolCode("http-\(http.statusCode)")
                    : error
                mutex.withLock { failure = failure ?? reported }
                if !scope.snapshot().revoked { try? scope.stopMedia(error: tveRustMediaCause(reported)) }
                let len = http.value(forHTTPHeaderField: "Content-Length") ?? "nil"
                let rng = http.value(forHTTPHeaderField: "Content-Range") ?? "nil"
                TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) response-rejected status=\(http.statusCode) len=\(len) range=\(rng) err=\(tveRustMediaCause(reported))")
                completionHandler(.cancel)
                cancel()
            }
        }
        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
            if hasStream { enqueue(data, on: dataTask); return }
            if clockNowNs() >= request.deadlineNs, !scope.snapshot().revoked {
                try? scope.stopMedia(error: .Expired)
            }
            guard !mutex.withLock({ cancelled }), !scope.snapshot().revoked,
                  clockNowNs() < request.deadlineNs else { cancel(); return }
            if let drain = mutex.withLock({ headerDrain }) {
                let withinExtent = mutex.withLock {
                    let next = count.addingReportingOverflow(UInt64(data.count))
                    guard !next.overflow, next.partialValue <= drain.bytes else {
                        failure = failure ?? CoreError.Extent
                        return false
                    }
                    count = next.partialValue
                    return true
                }
                if !withinExtent {
                    if !scope.snapshot().revoked { try? scope.stopMedia(error: .Extent) }
                    cancel()
                }
                return
            }
            guard let body = mutex.withLock({ buffer }) else { cancel(); return }
            // Inspect the initial backing once, even if the first callback spans a window.
            let head = mutex.withLock { probeMaster && count < 4608 ? min(data.count, 4608 - Int(count)) : 0 }
            if head > 0 {
                let status = data.prefix(head).withUnsafeBytes { bytes in
                    tve_rust_buffer_append(1, body, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(head), clockNowNs())
                }
                var result = status
                if result == 0 {
                    let ready = mutex.withLock {
                        if firstDataNs == 0 { firstDataNs = clockNowNs() }
                        count += UInt64(head)
                        return count == 4608
                    }
                    if ready {
                        var hint: UInt64 = 0
                        result = tve_rust_buffer_live_hint(1, body, &hint)
                        if result == 0 && hint == 0 && mutex.withLock({ oversizedMaster }) {
                            mutex.withLock { failure = failure ?? CoreError.Budget }
                            if !scope.snapshot().revoked { try? scope.stopMedia(error: .Budget) }
                            cancel(); return
                        }
                        if result == 0 && hint != 0 {
                            mutex.withLock {
                                liveTsWindowLimit = Self.supportsWindows ? UInt64(Self.firstWindow)
                                    : (hint == 1 ? 512 * 1024 / 188 * 188 : 512 * 1024)
                            }
                        }
                    }
                }
                if result != 0 {
                    let error = TVERustMediaFailure.status(result)
                    mutex.withLock { failure = failure ?? error }
                    if !scope.snapshot().revoked { try? scope.stopMedia(error: tveRustMediaCause(error)) }
                    cancel(); return
                }
                if head == data.count {
#if DEBUG
                    afterAppendForTesting?(count)
#endif
                    return
                }
            }
            let data = data.dropFirst(head)
            let (slice, reachedCutoff) = mutex.withLock { () -> (Data, Bool) in
                guard let limit = liveTsWindowLimit else { return (data, false) }
                let remaining = limit > count ? Int(limit - count) : 0
                if data.count >= remaining {
                    return (data.prefix(remaining), true)
                }
                return (data, false)
            }
            if !slice.isEmpty {
                let status = slice.withUnsafeBytes { bytes in
                    tve_rust_buffer_append(1, body, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(bytes.count), clockNowNs())
                }
                if status != 0 {
                    mutex.withLock { failure = failure ?? TVERustMediaFailure.status(status) }
                    if !scope.snapshot().revoked { try? scope.stopMedia(error: tveRustMediaCause(TVERustMediaFailure.status(status))) }
                    cancel(); return
                }
                mutex.withLock {
                    count += UInt64(slice.count)
                    if request.kind == .videoPlaylist || request.kind == .master {
                        if playlistCapture == nil { playlistCapture = Data() }
                        if let existing = playlistCapture, existing.count + slice.count <= 256 * 1024 {
                            playlistCapture?.append(slice)
                        }
                    }
                }
            }
            if reachedCutoff {
                mutex.withLock { liveTsCutoffReached = true }
                if Self.supportsWindows { enqueue(Data(data.dropFirst(slice.count)), on: dataTask) }
                else { dataTask.cancel() }
                return
            }
#if DEBUG
            afterAppendForTesting?(count)
#endif
        }
        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            if mutex.withLock({ redirectedDirectTarget != nil }) {
                mutex.withLock {
                    completed = true
                    self.task = nil
                }
                wake.signal()
                return
            }
            if hasStream {
                mutex.withLock {
                    completed = true
                    failure = failure ?? error
                    self.task = nil
                }
                wake.signal()
                return
            }
            let facts = mutex.withLock { () -> (Int?, UInt64, TVERustHTTPTerminalObservation) in
                // Snapshot precedes the observation timestamp: snapshot may itself
                // reconcile scope expiry. It must not retroactively expire an early error.
                let prior = scope.snapshot()
                let observed = clockNowNs()
                completedNs = observed
                let cutoffCancel = liveTsCutoffReached && (error as NSError?)?.code == NSURLErrorCancelled
                if let error, !cutoffCancel {
                    if firstNativeErrorNs == nil { firstNativeErrorNs = observed; nativeError = error as NSError }
                    if isProbe, failure == nil, let network = error as? URLError {
                        switch network.code {
                        case .timedOut, .cannotFindHost, .cannotConnectToHost, .networkConnectionLost,
                             .dnsLookupFailed, .notConnectedToInternet:
                            failure = ProbeFailure()
                        default: break
                        }
                    }
                    failure = failure ?? error
                }
                // Commit at actual callback observation, before completed becomes
                // visible. A later owner turn must not relabel an early OS error.
                if !cancelled, !prior.revoked, !(failure is ProbeFailure), !(failure is TransientHTTPStatus) {
                    if observed >= request.deadlineNs { try? scope.stopMedia(error: .Expired) }
                    else if error != nil, !cutoffCancel { try? scope.stopMedia(error: .HostFailure) }
                    else if self.task === task, failure == nil, let drain = headerDrain, count != drain.bytes {
                        failure = CoreError.Extent
                        try? scope.stopMedia(error: .Extent)
                    }
                }
                completed = true
                return (response?.statusCode, count, TVERustHTTPTerminalObservation(
                    requestID: request.id, deadlineNs: request.deadlineNs, completedNs: observed,
                    firstNativeErrorNs: firstNativeErrorNs, nativeErrorDomain: nativeError?.domain,
                    nativeErrorCode: nativeError?.code, firstCause: scope.snapshot().firstError))
            }
            let native = error as NSError?
            let elapsedMs = max(1, (facts.2.completedNs &- mutex.withLock { startedNs }) / 1_000_000)
            let mbps = Double(facts.1) * 8.0 / (Double(elapsedMs) * 1000.0)

            TVEFlightRecorder.shared.record("HTTP", "req=\(request.id) kind=\(request.kind) status=\(facts.0 ?? -1) bytes=\(facts.1) \(elapsedMs)ms \(String(format: "%.2f", mbps))Mbps err=\(native?.code ?? 0) gen=\(request.key.hostGeneration)")
#if DEBUG
            terminalForTesting?(facts.2)
            didCompleteForTesting?(facts.0, native?.code)
#endif
            wake.signal()
        }
        func urlSession(_ session: URLSession, didBecomeInvalidWithError error: Error?) {
            mutex.withLock {
                if let error {
                    let prior = scope.snapshot()
                    let observed = clockNowNs()
                    if firstNativeErrorNs == nil { firstNativeErrorNs = observed; nativeError = error as NSError }
                    failure = failure ?? error
                    if !cancelled, !prior.revoked {
                        try? scope.stopMedia(error: observed >= request.deadlineNs ? .Expired : .HostFailure)
                    }
                }
                invalidated = true
            }
            let native = error as NSError?
            wake.signal()
        }
#if DEBUG
        var terminalForTesting: (@Sendable (TVERustHTTPTerminalObservation) -> Void)?
        var beforeConsumptionForTesting: (@Sendable () -> Void)?
        var afterAppendForTesting: (@Sendable (UInt64) -> Void)?
        var didCompleteForTesting: (@Sendable (Int?, Int?) -> Void)?
#endif
    }
}
