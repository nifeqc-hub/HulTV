import Foundation
import TVEngineKit

struct CaptionFetch: Sendable, Decodable {
    let id: UInt64
    let url: URL

    func load(_ session: URLSession, agent: String) async -> String {
        do {
            var request = URLRequest(url: url, timeoutInterval: 5)
            if !agent.isEmpty { request.setValue(agent, forHTTPHeaderField: "User-Agent") }
            let (bytes, response) = try await session.bytes(for: request, delegate: OriginRedirects(origin: url))
            guard let http = response as? HTTPURLResponse, http.statusCode == 200,
                  http.url == url, response.expectedContentLength <= 131072 else { return "" }
            var data = Data()
            for try await byte in bytes {
                guard data.count < 131072, !Task.isCancelled else { return "" }
                data.append(byte)
            }
            return String(data: data, encoding: .utf8) ?? ""
        } catch { return "" }
    }
}

// One generation per selection. TVE supplies video timing; the core owns both
// text manifests, cue matching and wake deadlines. No shared cookies or disk cache.
@MainActor
final class EngineCaptions {
    private let engine: TVEnginePlayer
    private let session: URLSession
    private let agent: String
    private var downloads = [UInt64: Task<Void, Never>]()
    private var finished = [(UInt64, String)]()
    private var wake: Task<Void,Never>?
    private var busy = false
    private let generation: UInt64
    private let revision: UInt64
    private let key: [String:UInt64]
    private let worker: DispatchQueue
    private let core: CoreBridge
    private var stopped = false
    private var dirty = false

    func refresh() {
        if busy { dirty = true } else { poll() }
    }
    var update: ((CoreReply?) -> Void)?
    var invalidated: (() -> Void)?
    var trackUnusable: ((String) -> Void)?

    init(_ engine: TVEnginePlayer, core: CoreBridge, worker: DispatchQueue,
         key: [String:UInt64], source: String, agent: String) {
        self.engine = engine
        self.core = core
        self.worker = worker
        self.key = key
        self.agent = agent
        generation = engine.sessionGeneration
        revision = key["source_revision"]!
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.timeoutIntervalForResource = 8
        session = URLSession(configuration: config)
        worker.async {
            _ = try? core.call(["kind":"subtitles","input":["binding":key,"action":"bind"]])
            _ = try? core.call(["kind":"subtitles","input":["binding":key,"action":"renditions","source":source]])
        }
    }

    func stop() {
        stopped = true
        wake?.cancel()
        for job in downloads.values { job.cancel() }
        session.invalidateAndCancel()
    }

    private func schedule(_ ms: Int) {
        wake?.cancel()
        wake = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(ms))
            if !Task.isCancelled { self?.poll() }
        }
    }

    func poll() {
        guard !busy, !stopped else { return }
        wake?.cancel()
        let clock = engine.currentRenderClock()
        guard engine.sessionGeneration == generation, clock.sourceRevision == revision else {
            invalidated?()
            return
        }
        guard engine.state == .playing, clock.isPlaying, clock.renderTime.isNumeric, clock.seconds.isFinite else {
            update?(nil)
            schedule(200)
            return
        }
        let position = Int64(clock.seconds * 1_000_000)
        let now = DispatchTime.now().uptimeNanoseconds / 1_000_000
        let replies = finished
        finished.removeAll()
        dirty = false
        busy = true
        worker.async { [weak self, key, core] in
            let input: [String:Any] = ["binding":key,"action":"poll","now_ms":now,
                "position_us":position,
                "completed":replies.map { ["id":$0.0,"body":$0.1] as [String:Any] }]
            let result = try? core.call(["kind":"subtitles","input":input])
            Task { @MainActor in
                self?.apply(result, position: position)
            }
        }
    }

    private func apply(_ reply: CoreReply?, position: Int64) {
        busy = false
        guard !stopped else { return }
        let clock = engine.currentRenderClock()
        guard let reply, engine.sessionGeneration == generation, clock.sourceRevision == revision else {
            invalidated?()
            return
        }
        if reply.caption_track_unusable == true {
            trackUnusable?(reply.caption_track_reason ?? "unusable")
            return
        }
        for job in reply.caption_fetch ?? [] {
            downloads[job.id] = Task { [weak self, session, agent] in
                let text = await job.load(session, agent: agent)
                guard let self, !Task.isCancelled, !self.stopped else { return }
                self.downloads[job.id] = nil
                self.finished.append((job.id,text))
                self.poll()
            }
        }
        guard clock.isPlaying, engine.state == .playing, clock.renderTime.isNumeric, clock.seconds.isFinite else {
            update?(nil)
            schedule(200)
            return
        }
        let elapsed = Int((clock.seconds * 1_000_000 - Double(position)) / 1000)
        let left = (reply.caption_wait ?? 500) - elapsed
        guard !dirty, left > 0, elapsed >= 0, finished.isEmpty else {
            schedule(1)
            return
        }
        update?(reply)
        schedule(left)
    }
}
