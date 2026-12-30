import Foundation

/// A single foreground wake serves the live subscriptions and the guide.
@MainActor
final class RefreshSchedule {
    enum Trigger: UInt32 {
        case initial, resumed, input, hourly

        func deadline(after date: Date = .now) -> Date {
            let ms = iptv_guide_deadline(rawValue, Int64(date.timeIntervalSince1970 * 1000))
            return Date(timeIntervalSince1970: Double(ms) / 1000)
        }
    }

    private weak var model: LibraryModel?
    private var worker: Task<Void, Never>?
    private var curatedWork: Task<Void, Never>?
    #if DEBUG
    var verificationDate: Date?
    #endif
    private var running = false
    private var started = false
    private var nextSources = Date.distantPast
    private(set) var nextGuide = Date.distantFuture
    private(set) var active = false
    private var busy = false
    private var browsing = false
    private var firstGuide = Date.distantPast
    private var prepareAt = Date.distantFuture
    private var quietAfter = Date.distantPast
    private var resumeAfter = Date.distantPast
    var canPrepare: Bool { active && !busy && browsing && quietAfter <= .now }

    func input() {
        quietAfter = Date.now.addingTimeInterval(1.5)
    }
    var permitsGuide: Bool { iptv_can_refresh(active, busy, browsing) && quietAfter <= .now }

    static func nextHour(after date: Date) -> Date {
        Trigger.hourly.deadline(after: date)
    }

    func setActive(_ value: Bool, model: LibraryModel) {
        guard active != value else { return }
        active = value
        self.model = model
        if !active {
            worker?.cancel()
            curatedWork?.cancel()
            nextGuide = .distantFuture
            model.stagedGuide = nil
            return
        }
        // Freeze background source/rule refresh for the first 5s of cold start
        // so intro animation and first video frame get 100% CPU, network & DB bandwidth.
        nextSources = started ? .distantPast : Date.now.addingTimeInterval(5)
        firstGuide = started ? .distantPast : Trigger.initial.deadline()
        resumeAfter = started ? Trigger.resumed.deadline() : .distantPast
        changed(started ? .resumed : .initial)
    }

    func setBusy(_ value: Bool) {
        guard busy != value else { return }
        busy = value
        // Recheck an interrupted batch after playback settles, without a tight retry loop.
        if !value {
            resumeAfter = Trigger.resumed.deadline()
            nextSources = min(nextSources, resumeAfter)
        }
        changed(started ? .resumed : .initial)
    }

    func setBrowsing(_ value: Bool) {
        guard browsing != value else { return }
        browsing = value
        prepareAt = value ? Trigger.initial.deadline() : .distantFuture
        if !value { resumeAfter = Trigger.resumed.deadline() }
        changed(.resumed)
    }

    func changed(_ trigger: Trigger) {
        if trigger == .input { firstGuide = .distantPast }
        if active && !busy && !browsing {
            nextGuide = max(firstGuide, trigger.deadline())
            started = true
        } else {
            nextGuide = .distantFuture
        }
        arm()
        scheduleCurated()
    }

    // Never start a catalogue scan during tuning, stalls, navigation or background playback.
    // A fresh selection supersedes the previous quiet period.
    func scheduleCurated() {
        curatedWork?.cancel()
        guard active, !busy, !browsing, let model, model.status == .playing,
              model.programmeRulesSettings.state == "ready" else { return }
        curatedWork = Task(priority: .utility) { [weak self, weak model] in
            do { try await Task.sleep(for: .seconds(4)) } catch { return }
            guard let self, let model, !Task.isCancelled, permitsGuide, model.status == .playing,
                  !model.importingGuide, model.guidePage == nil, model.pendingWindow == nil else { return }
            await model.prepareCurated()
        }
    }

    private func arm() {
        guard active, !running else { return }
        worker?.cancel()
        guard !busy else { return }
        let target = browsing ? prepareAt : min(nextSources, nextGuide)
        guard target != .distantFuture else { return }
        let delay = max(0, max(target, quietAfter, resumeAfter).timeIntervalSinceNow)
        worker = Task(priority: .utility) { [weak self] in
            do { try await Task.sleep(for: .seconds(delay), tolerance: .milliseconds(250)) }
            catch { return }
            guard !Task.isCancelled, let self, let model, active else { return }
            running = true
            defer {
                running = false
                arm()
            }
            if browsing {
                guard canPrepare else { return }
                prepareAt = Self.nextHour(after: .now)
                await model.prepareDueGuide()
                return
            }
            guard permitsGuide else { return }
            if nextSources <= .now {
                let plan = await model.refreshPlan(busy: busy, browsing: browsing)
                guard !Task.isCancelled else { return }
                nextSources = plan.map { Date.now.addingTimeInterval($0.check_after) } ?? Trigger.resumed.deadline()
                if let plan, plan.check_rules {
                    for source in plan.sources {
                        guard permitsGuide, !Task.isCancelled else { nextSources = .distantPast; break }
                        // A manual refresh may have completed while an earlier source downloaded.
                        guard let current = model.sources.first(where: { $0.slot == source.slot }),
                              current.last_success == source.last_success,
                              current.kind == source.kind,
                              current.namespace == source.namespace,
                              current.name == source.name else { continue }
                        await model.refresh(current, automatic: true)
                    }
                    if permitsGuide && !Task.isCancelled { await model.refreshRuleFeeds() }
                }
            }
            guard permitsGuide, !Task.isCancelled else { return }
            await model.publishRefreshBatch()
            guard !Task.isCancelled, permitsGuide, nextGuide <= .now else { return }
            nextGuide = Self.nextHour(after: .now)
            if model.importingGuide {
                changed(.resumed)
            } else {
                #if DEBUG
                await model.refreshDueGuides(at: verificationDate ?? .now)
                #else
                await model.refreshDueGuides()
                #endif
            }
        }
    }
}
