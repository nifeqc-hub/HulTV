import Foundation
import Observation
import TVEngineKit

struct CaptionJob: Decodable, Sendable {
    let generation, ticket: UInt64
    let source, target, text: String
    let context: [String]?
    let speech_onset_us: Int64?
    let cue_id, cue_revision: UInt64?
    let joined_from_us: Int64?
    let context_mode: String?
    let display_budget_ms: Int?
}

// Provider adapters are injected only after authorization. No audio, clock,
// player, channel identifiers or storage are passed to the provider.
@MainActor @Observable
final class CaptionTranslation {
    enum Layout: String { case translatedOnly, bilingual }
    typealias Provider = @Sendable (String, String, String) async throws -> String
    private typealias ContextProvider = @Sendable (String, String, String, [String]) async throws -> String
    private var provider: ContextProvider?
    private(set) var target: String?
    private(set) var layout = Layout.translatedOnly
    private var fallback = false
    private var generation: UInt64 = 0
    private var key: [String:UInt64]?
    private var worker: DispatchQueue?
    private weak var core: CoreBridge?
    private struct InFlight {
        let job: CaptionJob
        let task: Task<Void, Never>
        let timeout: Task<Void, Never>
    }
    private var inFlight: [UInt64: InFlight] = [:]
    private var highestDispatchedTicket: UInt64 = 0
    private var deferredPreview: CoreReply?
    private var eager = false
    private var joinedSpeech = false
    private var maxInFlight: Int {
        (eager && connection != nil && connection?.backend != .offline) ? 3 : 1
    }
    @ObservationIgnored private(set) var prerollReadyAt: ContinuousClock.Instant?
    var prerollReady: (() -> Void)?
    var startupLead: ((Int64) -> Int?)?
    var startupProfile: [String] = []
    @ObservationIgnored private var earlyStart: Task<Void, Never>?
    private var startupTicket: UInt64?
    private func considerStartup(_ job: CaptionJob) {
        guard eager, prerollReady != nil, prerollReadyAt == nil,
              let onset = job.speech_onset_us, let lead = startupLead?(onset) else { return }
        startupTicket = job.ticket
        let prefs = UserDefaults.standard
        guard prefs.stringArray(forKey: "captions.startProfile") == startupProfile,
              let times = prefs.array(forKey: "captions.startCosts") as? [Int],
              times.count >= 2, let high = times.max(), high > 0, high <= 3500 else { return }
        let remaining = max(0, high + 250 - lead)
        let generation = generation
        earlyStart = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(remaining)) } catch { return }
            guard let self, self.generation == generation, self.inFlight[job.ticket] != nil,
                  self.prerollReadyAt == nil, self.startupLead?(onset) != nil else { return }
            self.prerollReady?()
        }
    }

    private func observeStartup(_ ticket: UInt64, _ ms: Int) {
        guard startupTicket == ticket else { return }
        startupTicket = nil
        earlyStart?.cancel()
        earlyStart = nil
        let prefs = UserDefaults.standard
        let same = prefs.stringArray(forKey: "captions.startProfile") == startupProfile
        let previous = same ? (prefs.array(forKey: "captions.startCosts") as? [Int] ?? []) : []
        prefs.set(startupProfile, forKey: "captions.startProfile")
        prefs.set(ms > 0 ? Array(previous.suffix(4)) + [ms] : [], forKey: "captions.startCosts")
    }
    @ObservationIgnored private(set) var translatedPTS: Int64?
    var repaint: (() -> Void)?
    var serviceTime: ((UInt64, Int32) -> Void)?
    var measuredSpeech: ((Int64, UInt64) -> Void)?
    var clear: (() -> Void)?
    var active: Bool { provider != nil }

    private(set) var origin = ""
    private(set) var model = ""
    private(set) var connection: TranslationService?
    private(set) var unavailable = false

    func authorize(core: CoreBridge, origin: String, model: String, target: String, layout: Layout = .translatedOnly,
                   backend: TranslationBackend? = nil, vault: String = "{}") throws {
        let service = try TranslationService(core: core, origin: origin, model: model,
                                             backend: backend, vault: vault)
        activate(service, origin: origin, model: model, target: target, layout: layout)
    }

    func activate(_ service: TranslationService, origin: String = "", model: String = "",
                  target: String, layout: Layout) {
        service.prepareOffline()
        configureContext(target: target, layout: layout, fallback: true, joinedSpeech: service.joinsSpeech) { text, source, target, context in
            try await service.translate(text, source, target, context: context)
        }
        self.origin = origin
        self.model = model
        connection = service
    }

    func disable() {
        if active { configure(target: nil, provider: nil) }
    }

    func configure(target: String?, layout: Layout = .translatedOnly, fallback: Bool = false,
                   provider: Provider?) {
        var wrapped: ContextProvider?
        if let provider {
            wrapped = { text, source, target, _ in try await provider(text, source, target) }
        }
        configureContext(target: target, layout: layout, fallback: fallback, provider: wrapped)
    }

    private func configureContext(target: String?, layout: Layout = .translatedOnly, fallback: Bool = false,
                                  joinedSpeech: Bool = false, provider: ContextProvider?) {
        cancel()
        translatedPTS = nil
        prerollReadyAt = nil
        connection?.retire()
        connection = nil
        origin = ""
        model = ""
        unavailable = false
        self.target = provider == nil ? nil : target
        self.provider = target == nil ? nil : provider
        self.layout = layout
        self.fallback = fallback
        self.joinedSpeech = joinedSpeech
        clear?()
        if key != nil { configureBinding(); repaint?() }
    }

    func setLayout(_ order: Layout) {
        guard active, order != layout else { return }
        layout = order
        guard let core, let key else { return }
        worker?.async { [generation] in
            let input: [String:Any] = ["action":"translationLayout","binding":key,
                                       "generation":generation,"layout":order.rawValue]
            _ = try? core.call(["kind":"subtitles","input":input])
        }
        repaint?()
    }

    func bind(_ key: [String:UInt64], core: CoreBridge, worker: DispatchQueue, eager: Bool = false) {
        // A new timeline generation cannot complete the previous task.
        cancel()
        translatedPTS = nil
        prerollReadyAt = nil
        unavailable = false
        self.key = key
        self.core = core
        self.worker = worker
        self.eager = eager
        if active { configureBinding() }
    }

    private func configureBinding() {
        guard let core, let key else { return }
        generation += 1
        let concurrency = maxInFlight
        if eager { serviceTime?(generation, 0) }
        worker?.async { [generation, target, layout, fallback, eager, joinedSpeech, concurrency] in
            let input: [String:Any] = ["action":"translate","binding":key,"generation":generation,
                                       "target":target as Any,"layout":layout.rawValue,"fallback":fallback,"eager":eager,
                                       "joined_speech": eager && joinedSpeech,
                                       "readonly_speech": eager && joinedSpeech,
                                       "semantic_hold": eager,
                                       "max_in_flight": concurrency]
            _ = try? core.call(["kind":"subtitles","input":input])
        }
    }

    func unbind() {
        cancel()
        translatedPTS = nil
        prerollReadyAt = nil
        key = nil
        core = nil
        worker = nil
    }

    func cancel() {
        earlyStart?.cancel()
        earlyStart = nil
        startupTicket = nil
        deferredPreview = nil
        for (ticket, entry) in inFlight {
            TVEFlightRecorder.shared.record("TRANSLATION", "cancel ticket=\(ticket) gen=\(generation)")
            CaptionDiagnostics.shared.record("translation_cancelled", [
                "generation": String(generation), "ticket": String(ticket),
                "epoch": key?["epoch"].map(String.init) ?? "",
                "revision": key?["source_revision"].map(String.init) ?? ""
            ])
            entry.task.cancel()
            entry.timeout.cancel()
        }
        inFlight.removeAll()
        highestDispatchedTicket = 0
    }

    // A dropped poll may offer the same ticket again. Never invoke the
    // provider twice for it, including while a reply waits on the worker.
    func acceptEager(_ reply: CoreReply) {
        if eager, (reply.translation_jobs != nil || reply.translation_job != nil) { _ = accept(reply) }
    }

    func accept(_ reply: CoreReply) -> Bool {
        guard let provider else { return reply.translation_generation == nil }
        guard reply.translation_generation == generation,
              reply.translation_layout == layout.rawValue else { return false }
        let offered: [CaptionJob] = reply.translation_jobs ?? (reply.translation_job.map { [$0] } ?? [])
        if offered.isEmpty {
            deferredPreview = nil
            if !eager { cancel() }
            return true
        }
        if !eager {
            let job = offered[0]
            guard job.generation == generation, job.target == target else { return false }
            if inFlight[job.ticket] != nil { return true }
            cancel()
            startJob(job, provider: provider)
            return true
        }
        let limit = maxInFlight
        var deferred: CoreReply?
        for job in offered {
            guard job.generation == generation, job.target == target else { return false }
            if inFlight[job.ticket] != nil || job.ticket <= highestDispatchedTicket { continue }
            if inFlight.count < limit {
                startJob(job, provider: provider)
            } else {
                deferred = reply
                break
            }
        }
        if let deferred {
            let newestDeferred = deferred.translation_jobs?.last?.ticket ?? deferred.translation_job?.ticket ?? 0
            let currentDeferred = deferredPreview?.translation_jobs?.last?.ticket ?? deferredPreview?.translation_job?.ticket ?? 0
            if newestDeferred >= currentDeferred { deferredPreview = deferred }
        }
        return true
    }

    private func startJob(_ job: CaptionJob, provider: @escaping ContextProvider) {
        highestDispatchedTicket = max(highestDispatchedTicket, job.ticket)
        considerStartup(job)
        let requestedAtNs = DispatchTime.now().uptimeNanoseconds
        TVEFlightRecorder.shared.record("TRANSLATION", "req ticket=\(job.ticket) cue_id=\(job.cue_id.map(String.init) ?? "-") lang=\(job.source)->\(job.target) len=\(job.text.count) onset_ms=\(job.speech_onset_us.map { String($0 / 1_000) } ?? "-") inflight=\(inFlight.count + 1)")
        CaptionDiagnostics.shared.record("translation_requested", [
            "generation": String(job.generation), "ticket": String(job.ticket),
            "epoch": key?["epoch"].map(String.init) ?? "",
            "revision": key?["source_revision"].map(String.init) ?? "",
            "speech_start_us": job.speech_onset_us.map(String.init) ?? "",
            "cue_id": job.cue_id.map(String.init) ?? "",
            "cue_revision": job.cue_revision.map(String.init) ?? "",
            "context_mode": job.context_mode ?? "none",
            "joined_from_us": job.joined_from_us.map(String.init) ?? "",
            "source": job.source, "target": job.target, "text": job.text
        ])
        let jobTask = Task { [weak self] in
            do {
                let text = try await provider(job.text, job.source, job.target, job.context ?? [])
                guard !Task.isCancelled else { return }
                self?.finish(job, text: text, outcome: "returned", requestedAtNs: requestedAtNs, errorDetail: nil)
            } catch {
                guard !Task.isCancelled else { return }
                self?.finish(job, text: nil, outcome: "provider_error", requestedAtNs: requestedAtNs, errorDetail: error.localizedDescription)
            }
        }
        let jobTimeout = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(job.display_budget_ms ?? 5_000)) } catch { return }
            self?.finish(job, text: nil, outcome: job.display_budget_ms == nil ? "timeout" : "display_deadline", requestedAtNs: requestedAtNs, errorDetail: nil)
        }
        inFlight[job.ticket] = InFlight(job: job, task: jobTask, timeout: jobTimeout)
    }

    private func finish(_ job: CaptionJob, text: String?, outcome: String, requestedAtNs: UInt64, errorDetail: String?) {
        guard let key, let core, generation == job.generation,
              let entry = inFlight.removeValue(forKey: job.ticket) else { return }
        let completedAt = DispatchTime.now().uptimeNanoseconds
        let costMs = completedAt >= requestedAtNs ? (completedAt - requestedAtNs) / 1_000_000 : 0
        observeStartup(job.ticket, outcome == "returned" ? Int(costMs) : 0)
        if outcome == "returned" {
            TVEFlightRecorder.shared.record("TRANSLATION", "done ticket=\(job.ticket) outcome=ok cost_ms=\(costMs) out_len=\(text?.count ?? 0)")
        } else {
            let detail = errorDetail.map { " err=\($0)" } ?? ""
            TVEFlightRecorder.shared.record("TRANSLATION", "done ticket=\(job.ticket) outcome=\(outcome) cost_ms=\(costMs)\(detail)")
        }
        CaptionDiagnostics.shared.record("translation_finished", [
            "generation": String(job.generation), "ticket": String(job.ticket),
            "epoch": key["epoch"].map(String.init) ?? "",
            "revision": key["source_revision"].map(String.init) ?? "",
            "speech_start_us": job.speech_onset_us.map(String.init) ?? "",
            "outcome": outcome, "text": text ?? ""
        ])
        if outcome != "display_deadline" { unavailable = text == nil }
        entry.task.cancel()
        entry.timeout.cancel()
        worker?.async { [weak self] in
            let input: [String:Any] = ["action":"translated","binding":key,"generation":job.generation,
                                       "ticket":job.ticket,"service_ms":UInt32(clamping: costMs),"complete":text != nil,"text":text as Any]
            let result: CoreReply?
            let reason: String
            do {
                let reply = try core.call(["kind":"subtitles","input":input])
                result = reply
                reason = reply.translation_rejection ?? ""
            } catch IPTVError.core(let code) {
                result = nil
                reason = code == "staleTranslation" ? code : "core_error"
            } catch {
                result = nil
                reason = "bridge_error"
            }
            let warning = result?.translation_warning ?? ""
            if result?.status != "queued" {
                TVEFlightRecorder.shared.record("TRANSLATION", "submit ticket=\(job.ticket) status=\(result?.status ?? "no_reply") reason=\(reason)")
            } else if !warning.isEmpty {
                TVEFlightRecorder.shared.record("TRANSLATION", "submit ticket=\(job.ticket) status=queued warning=\(warning)")
            }
            CaptionDiagnostics.shared.record("translation_submission", [
                "generation": String(job.generation), "ticket": String(job.ticket),
                "epoch": key["epoch"].map(String.init) ?? "",
                "revision": key["source_revision"].map(String.init) ?? "",
                "status": result?.status ?? "no_reply",
                "reason": reason,
                "warning": warning
            ])
            guard result?.refresh_clock == true else { return }
            Task { @MainActor in
                guard let self, self.key == key, self.generation == job.generation,
                      self.eager || self.highestDispatchedTicket == job.ticket else { return }
                if result?.status == "queued", let onset = job.speech_onset_us {
                    self.translatedPTS = max(self.translatedPTS ?? onset, onset)
                    // The first validated, timed translation satisfies the caption
                    // gate. TVE still owns both media readiness and the start PTS.
                    if self.eager, self.prerollReadyAt == nil, let release = self.prerollReady {
                        self.prerollReadyAt = .now
                        release()
                    }
                    if self.eager { self.serviceTime?(job.generation, Int32(clamping: costMs)) }
                    self.measuredSpeech?(onset, completedAt)
                }
                if let result { self.acceptEager(result) }
                self.repaint?()
            }
        }
        if let offer = deferredPreview {
            deferredPreview = nil
            acceptEager(offer)
        }
    }
}
