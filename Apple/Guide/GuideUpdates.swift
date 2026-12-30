import Foundation
import TVEngineKit

// One application-private download at most. Never hold a data transaction while browsing.
final class StagedGuide {
    let update: GuideImport
    init(_ update: GuideImport) { self.update = update }
    deinit { try? FileManager.default.removeItem(atPath: update.file) }
}

extension LibraryModel {
    func loadGuideFeeds(includeCoverage: Bool = false) {
        guideNotice = nil
        do {
            let reply = try request(includeCoverage
                ? ["kind": "guideReport", "now": Int64(Date.now.timeIntervalSince1970)]
                : ["kind": "guideSourceList"])
            applyGuideSources(reply.guide_report)
        }
        catch { guideError(error) }
    }

    var guideGroupInput: GuideGroupInputs {
        GuideGroupInputs(sources: sources, feeds: guideFeeds, linksRevision: guideLinksRevision)
    }

    func prepareGuideGroups(_ input: GuideGroupInputs) async {
        guard guideGroupInputs != input else { return }
        do {
            let feeds = if guideGroupInputs == nil {
                try await requestAsync(["kind": "guideFeeds"]).guide_feeds ?? input.feeds
            } else {
                input.feeds
            }
            try Task.checkCancellation()
            let groups = await guideSourceGroupsAsync(sources: input.sources, feeds: feeds)
            guard !Task.isCancelled, guideGroupInput == input else { return }
            guideGroups = groups
            guideGroupInputs = GuideGroupInputs(sources: input.sources, feeds: feeds, linksRevision: input.linksRevision)
            guideFeeds = feeds
        } catch {
            if !Task.isCancelled { guideError(error) }
        }
    }

    private func applyGuideSources(_ report: GuideReport?) {
        guard let report else { return }
        guideReport = report
        guideFeeds = report.feeds
        if let snapshot = report.coverage_snapshot,
           snapshot.checked >= (guideCoverageSnapshot?.checked ?? .min) {
            guideCoverageSnapshot = snapshot
        }
    }

    func loadGuideSourceListAsync() async {
        let input = guideGroupInput
        do {
            let reply = try await requestAsync(["kind": "guideSourceList"])
            guard !Task.isCancelled, guideGroupInput == input else { return }
            applyGuideSources(reply.guide_report)
        } catch {
            if !Task.isCancelled { guideError(error) }
        }
    }

    func watchPlaybackGuide(_ id: String) async {
        await watchSchedule(id, compact: true) { result, _ in
            playbackGuide = PlaybackGuideSnapshot(channelID: id, guide: result)
        }
    }

    func manageGuide(_ feed: GuideFeed, report: GuideReport, edit: [String: Any]) {
        guard !importingGuide else { return }
        do {
            let ref = try request(["kind": "guideAccess", "id": feed.id]).guide_access?.credential_ref
            _ = try request(["kind": "manageGuide", "id": feed.id, "version": report.version, "catalog": report.catalog, "edit": edit])
            if edit["operation"] as? String == "delete", let ref { checkpoint(.guide, retiring: [ref]) }
            schedule.changed(.input)
            loadGuideFeeds()
        } catch { loadGuideFeeds(); guideError(error) }
    }

    func saveGuideSettings(_ feed: GuideFeed, report: GuideReport, name: String, minutes: Int) async -> Bool {
        let saved = await guideUpdate {
            _ = try await self.requestAsync(["kind": "manageGuide", "id": feed.id,
                "version": report.version, "catalog": report.catalog,
                "edit": ["operation": "rename", "name": name, "offset_minutes": minutes]])
            self.schedule.changed(.input)
        }
        let failure = guideNotice
        loadGuideFeeds()
        if !saved { guideNotice = failure }
        return saved
    }

    func channelGuide(_ channel: String, preview: GuideStation? = nil) -> ChannelGuide? {
        var input: [String: Any] = ["kind": "channelGuide", "id": channel, "now": Int64(Date.now.timeIntervalSince1970)]
        input["feed"] = preview?.feed
        input["station"] = preview?.id
        do { return try request(input).channel_guide }
        catch { guideError(error); return nil }
    }

    func channelSchedule(_ id: String, at now: Int64, compact: Bool = false) async throws -> ChannelGuide? {
        let reply = try await requestAsync(["kind": "channelGuide", "id": id, "now": now, "compact": compact])
        guard let guide = reply.channel_guide, guide.kind == .unbound, guide.rows.isEmpty else { return reply.channel_guide }
        // An explicitly selected or ambiguous guide keeps its existing behavior. A merged channel
        // can show schedules from another provider, so use BoxCast only for a dedicated channel.
        let sourceReply = try await requestAsync(["kind": "channelSources", "id": id])
        let slots = sourceReply.channel_source_details?.items.map(\.slot) ?? sourceReply.channel_sources ?? []
        guard slots.count == 1, let slot = slots.first,
              let source = sources.first(where: { $0.slot == slot && $0.isEnabled && !$0.needsCredentials }),
              let ref = try await requestAsync(["kind": "subscription", "slot": slot]).subscription?.credential_ref else { return guide }
        let credential = await Task.detached(priority: .utility) { try? SourceKeychain.read(ref) }.value
        try Task.checkCancellation()
        guard let credential, credential.liveInput == .boxCast else { return guide }
        let events = (try? await BoxCastLive.schedule(credential)) ?? []
        try Task.checkCancellation()
        guard sources.contains(where: { $0.slot == source.slot && $0.instance == source.instance && $0.isEnabled }),
              try await requestAsync(["kind": "subscription", "slot": slot]).subscription?.credential_ref == ref else { return guide }
        let rows = events.filter { $0.stop > now }.map { event in
            ChannelGuide.Row(id: event.id, start: event.start, stop: event.stop, title: event.title,
                             subtitle: "", description: event.description, live: event.start <= now)
        }
        let current = rows.last(where: \.live)
        let next = rows.first(where: { $0.start > now })
        let wake = min(current?.stop ?? .max, next?.start ?? .max, now + 120)
        let visible = compact ? [current, next].compactMap { $0 } : rows
        return ChannelGuide(wake_at: wake, version: guide.version, kind: guide.kind, station: guide.station,
                            rows: visible, current: current?.id, next: next?.id, truncated: nil)
    }

    func watchSchedule(_ id: String, compact: Bool, publish: (ChannelGuide, Date) -> Void) async {
        while !Task.isCancelled {
            let now = Int64(Date.now.timeIntervalSince1970)
            do {
                guard let result = try await channelSchedule(id, at: now, compact: compact), !Task.isCancelled else { return }
                if let wake = result.wake_at, wake > now, wake <= Int64(Date.now.timeIntervalSince1970) { continue }
                let reference = Date(timeIntervalSince1970: Double(now))
                publish(result, reference)
                var deadline = result.wake_at
                // A programme can span midnight without any start or end event.
                if !compact, let midnight = Calendar.current.dateInterval(of: .day, for: reference)?.end {
                    deadline = min(deadline ?? Int64.max, Int64(midnight.timeIntervalSince1970))
                }
                guard let at = deadline, at > now else { return }
                let wake = ProgrammeWake(token: result.version, reference: now, deadline: at)
                guard await wake.wait() else { return }
            } catch {
                if !Task.isCancelled { guideError(error) }
                return
            }
        }
    }

    func addGuide(name: String, namespace: String, address: String, replacing: GuideFeed? = nil,
                  preview: GuideReport? = nil, silent: Bool = false, subscriptionID: String? = nil) async -> Bool {
        await guideUpdate(automatic: silent) {
            guard let report = try await self.requestAsync(["kind": "guideSourceList"]).guide_report else {
                throw IPTVError.core("guideUnavailable")
            }
            if replacing != nil && (preview?.version != report.version || preview?.catalog != report.catalog) {
                throw IPTVError.core("staleGuideSource")
            }
            let id = replacing?.id ?? report.next
            let old = try self.request(["kind": "guideAccess", "id": id]).guide_access
            let inheritedID = replacing.flatMap { self.guideSubscriptionID(for: $0) }
            let credential = SourceCredential(address: address, username: "", password: "",
                                              guideSubscriptionID: subscriptionID ?? inheritedID ?? "")
            let url = try credential.base
            for feed in report.feeds where feed.id != id {
                if let item = try await self.requestAsync(["kind": "guideAccess", "id": feed.id]).guide_access,
                   let previous = try? SourceKeychain.read(item.credential_ref).base, previous == url {
                    throw IPTVError.core("duplicateGuide")
                }
            }
            let ref = try SourceKeychain.insert(credential)
            do {
                try await self.importGuide(id: id, name: name, namespace: namespace, ref: ref, url: url,
                                           previous: old, replacement: replacing == nil ? nil : report.version)
                if let old { self.checkpoint(.guide, retiring: [old.credential_ref]) }
                if !silent { await self.loadGuideSourceListAsync() }
                self.schedule.changed(.input)
            } catch {
                if let reply = try? self.request(["kind": "guideAccess", "id": id]),
                   reply.guide_access?.credential_ref != ref {
                    SourceKeychain.delete(ref)
                }
                throw error
            }
        }
    }

    func setGuideAutomatic(_ feed: GuideFeed, enabled: Bool) {
        guard !importingGuide else { return }
        do {
            _ = try request(["kind": "automaticGuide", "id": feed.id, "enabled": enabled])
            loadGuideFeeds()
            schedule.changed(.resumed)
        } catch { guideError(error) }
    }

    func prepareCurated() async {
        guard programmeRulesSettings.state == "ready" else { return }
        let start = DispatchTime.now().uptimeNanoseconds
        do {
            let reply = try await requestAsync(["kind": "prepareCurated", "now": Int64(Date.now.timeIntervalSince1970)])
            let ms = (DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
            TVEFlightRecorder.shared.record("GUIDE", "prepare ms=\(ms) ready=\(reply.curated_ready == true) reused=\(reply.curated_reused == true)")
        } catch {
            if !Task.isCancelled { TVEFlightRecorder.shared.record("GUIDE", "prepare unavailable") }
        }
    }

    func prepareDueGuide() async {
        guard programmeRulesSettings.enabled, stagedGuide == nil, !importingGuide, schedule.canPrepare,
              let id = try? await requestAsync(["kind": "dueGuides", "now": Int64(Date.now.timeIntervalSince1970)]).due_guides?.first,
              schedule.canPrepare, !Task.isCancelled else { return }
        _ = await refreshGuide(id: id, automatic: true, prepare: true)
    }

    func refreshDueGuides(at date: Date = .now) async {
        guard schedule.permitsGuide, !Task.isCancelled, !importingGuide else { return }
        await syncSourceGuides()
        guard schedule.permitsGuide, !Task.isCancelled, !importingGuide else { return }
        let batch = schedule.nextGuide
        do {
            let due = try await requestAsync(["kind": "dueGuides", "now": Int64(date.timeIntervalSince1970)]).due_guides ?? []
            if let stagedGuide, !due.contains(stagedGuide.update.id) { self.stagedGuide = nil }
            for id in due {
                guard schedule.permitsGuide, schedule.nextGuide == batch, !Task.isCancelled else { return }
                _ = await refreshGuide(id: id, automatic: true)
            }
            guard programmeRulesSettings.enabled, schedule.permitsGuide, !Task.isCancelled else { return }
            var fields: [String: Any] = ["kind": "prepareGuideWindow", "now": Int64(date.timeIntervalSince1970)]
            fields["current"] = selection?.canonical_id ?? selection?.id
            _ = try? await requestAsync(fields)
            if schedule.permitsGuide, !Task.isCancelled,
               let reply = try? await requestAsync(["kind": "updateGuideCoverageSnapshot",
                                                   "now": Int64(Date.now.timeIntervalSince1970)]),
               let snapshot = reply.guide_coverage_snapshot {
                guideCoverageSnapshot = snapshot
            }
            if !Task.isCancelled { schedule.scheduleCurated() }
        } catch { guideError(error) }
    }

    func refreshGuide(id: Int, automatic: Bool = false, prepare: Bool = false) async -> Bool {
        await guideUpdate(automatic: automatic, preparing: prepare) {
            guard let access = try await self.requestAsync(["kind": "guideAccess", "id": id]).guide_access else {
                throw IPTVError.core("staleGuideSource")
            }
            guard !automatic || (prepare ? self.schedule.canPrepare : self.schedule.permitsGuide) else { return }
            let feed = access.feed
            if automatic && (!feed.enabled || !feed.automatic) { return }
            do {
                if let staged = self.stagedGuide, staged.update.id == id {
                    self.stagedGuide = nil
                    let update = staged.update
                    if try await self.requestAsync(["kind": "reuseStagedGuide", "update": update.fields,
                                                   "now": Int64(Date.now.timeIntervalSince1970)]).reuse_staged_guide == true,
                       let path = self.databasePath {
                        defer { withExtendedLifetime(staged) {} }
                        try await self.publishGuide(path: path, update: update)
                        return
                    }
                }
                let credential = try SourceKeychain.read(access.credential_ref)
                try await self.importGuide(id: id, name: feed.name, namespace: feed.namespace,
                                           ref: access.credential_ref, url: credential.base, previous: access, automatic: automatic, prepare: prepare)
            } catch {
                if !prepare, !Task.isCancelled {
                    _ = try? await self.requestAsync(["kind": "failedGuide", "id": id, "revision": feed.revision])
                    self.guideFeeds = try await self.requestAsync(["kind": "guideFeeds"]).guide_feeds ?? []
                }
                throw error
            }
        }
    }

    func lookupGuideBinding(channel: String) {
        guideNotice = nil
        guideBinding = nil
        do { guideBinding = try request(["kind": "guideBinding", "id": channel]).guide_binding }
        catch { guideError(error) }
    }

    func searchGuideStations(_ text: String, feed: Int? = nil, offset: Int = 0) {
        var input: [String: Any] = ["kind": "guideStations", "text": text, "offset": offset]
        input["feed"] = feed
        do { guideStations = try request(input).guide_stations ?? [] }
        catch { guideError(error) }
    }

    func bindGuide(channel: String, station: GuideStation?, expected: UInt64? = nil) {
        guideNotice = nil
        var fields: [String: Any] = ["kind": "bindGuide", "id": channel]
        fields["expected"] = expected
        if let station {
            fields["feed"] = station.feed
            fields["station"] = station.id
        }
        do {
            guideBinding = try request(fields).guide_binding
            schedule.changed(.input)
        }
        catch { guideError(error) }
    }

    func loadProgrammes(text: String) {
        openProgrammes(ProgrammeFilter(text: text))
    }

    func pattern(token: UInt64, programme: String, choice: ProgrammeSummary.Choice, now: Int64) -> ProgrammePattern? {
        do {
            return try request(["kind": "programmePattern", "token": token, "programme": programme,
                                "channel": choice.id, "source": choice.source_slot, "now": now]).programme_pattern
        } catch { guideError(error); return nil }
    }

    func openProgrammes(_ filter: ProgrammeFilter, window: Int = 0, reference: Int64? = nil,
                        anchor: [String: Any]? = nil, completion: ((GuidePage) -> Void)? = nil) {
        let now = reference ?? Int64(Date.now.timeIntervalSince1970)
        var fields: [String: Any] = ["kind": "programmeWindow", "index": window, "reference": now,
                                     "filter": filter.fields]
        fields["current"] = selection?.canonical_id ?? selection?.id
        pendingWindow = fields
        readProgrammes(fields, anchor: anchor, completion: completion)
    }

    func filterProgrammes(_ filter: ProgrammeFilter) {
        if var window = pendingWindow {
            window["filter"] = filter.fields
            pendingWindow = window
            readProgrammes(window)
            return
        }
        guard let page = guidePage else { return }
        readProgrammes(["kind": "filterProgrammes", "token": page.token, "filter": filter.fields])
    }

    func moveChoices(_ item: ProgrammeSummary, token: UInt64, by direction: Int, moved: (() -> Void)? = nil) {
        let offset = item.offset + direction * item.step
        guard guidePage?.token == token, offset >= 0, offset < (item.choice_total ?? 0) else { return }
        schedule.input()
        choiceRead?.cancel()
        choiceRead = Task {
            do {
                guard let choices = try await requestAsync(["kind": "programmeChoices", "token": token,
                        "programme": item.id, "offset": offset]).choices,
                      !Task.isCancelled, guidePage?.token == token,
                      let index = guidePage?.programmes.firstIndex(where: { $0.id == item.id && $0.offset == item.offset })
                else { return }
                guidePage?.programmes[index].choiceOffset = offset
                guidePage?.programmes[index].choiceSize = item.step
                guidePage?.programmes[index].choicePage = offset == 0 ? nil : choices
                moved?()
            } catch { if !Task.isCancelled { guideError(error) } }
        }
    }

    func showProgrammePage(offset: Int, completion: ((GuidePage) -> Void)? = nil) {
        guard let page = guidePage, pendingWindow == nil else { return }
        readProgrammes(["kind": "programmePage", "token": page.token, "offset": offset], completion: completion)
    }

    func closeProgrammes() {
        programmeLoadError = nil
        choiceRead?.cancel()
        programmeRead?.cancel()
        programmeRead = nil
        pendingWindow = nil
        guard let token = guidePage?.token else { return }
        guidePage = nil
        Task { _ = try? await requestAsync(["kind": "closeProgrammes", "token": token]) }
    }

    func waitForProgrammeRead() async { await programmeRead?.value }

    private func readProgrammes(_ fields: [String: Any], anchor: [String: Any]? = nil,
                                completion: ((GuidePage) -> Void)? = nil) {
        choiceRead?.cancel()
        programmeRead?.cancel()
        guideNotice = nil
        programmeLoadError = nil
        programmeRead = Task { [weak self] in
            guard let self else { return }
            defer {
                if !Task.isCancelled {
                    pendingWindow = nil
                    programmeRead = nil
                }
            }
            do {
                #if DEBUG && targetEnvironment(simulator)
                if guidePage == nil, ProcessInfo.processInfo.environment["IPTV_REMOTE_SLOW_GUIDE"] == "1" {
                    try await Task.sleep(for: .seconds(3))
                }
                #endif
                if guidePage != nil { try await Task.sleep(for: .milliseconds(45)) }
                let start = DispatchTime.now().uptimeNanoseconds
                let reply = try await requestAsync(fields)
                if let reused = reply.curated_reused {
                    let ms = (DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
                    TVEFlightRecorder.shared.record("GUIDE", "open ms=\(ms) reused=\(reused)")
                }
                guard var next = reply.guide_page else {
                    throw IPTVError.core("guideUnreadable")
                }
                if let anchor, !Task.isCancelled {
                    let locate: [String: Any] = ["kind": "locateAiring", "token": next.token, "anchor": anchor]
                    if let restored = try? await requestAsync(locate).guide_page { next = restored }
                }
                guard !Task.isCancelled else {
                    if guidePage == nil {
                        let token = next.token
                        Task { _ = try? await self.requestAsync(["kind": "closeProgrammes", "token": token]) }
                    }
                    return
                }
                guidePage = next
                completion?(next)
            } catch {
                guard !Task.isCancelled else { return }
                guideError(error)
                if guidePage == nil { programmeLoadError = guideNotice }
            }
        }
    }

    func interruptAutomaticGuideWork() {
        guideInteractionRevision &+= 1
        if automaticGuideWork { guideWork?.cancel() }
    }

    func prepareManualGuideAction() async -> Bool {
        interruptAutomaticGuideWork()
        if automaticGuideWork {
            await withCheckedContinuation { guideIdleWaiters.append($0) }
        }
        return !importingGuide && !Task.isCancelled
    }

    private func guideUpdate(automatic: Bool = false, preparing: Bool = false,
                             _ operation: @escaping @MainActor () async throws -> Void) async -> Bool {
        if !automatic {
            guard await prepareManualGuideAction() else { return false }
        }
        guard !importingGuide, !Task.isCancelled else { return false }
        automaticGuideWork = automatic
        importingGuide = true
        preparingGuide = preparing
        if !automatic { guideNotice = nil }
        let work = Task {
            try Task.checkCancellation()
            try await operation()
        }
        guideWork = work
        defer {
            importingGuide = false
            automaticGuideWork = false
            preparingGuide = false
            guideWork = nil
            let waiters = guideIdleWaiters
            guideIdleWaiters.removeAll()
            for waiter in waiters { waiter.resume() }
        }
        do {
            try await withTaskCancellationHandler { try await work.value } onCancel: { work.cancel() }
            return true
        } catch {
            if !automatic && !Task.isCancelled && !work.isCancelled { guideError(error) }
            return false
        }
    }

    private func importGuide(id: Int, name: String, namespace: String, ref: String, url: URL,
                             previous: GuideAccess? = nil, replacement: UInt64? = nil, automatic: Bool = false, prepare: Bool = false) async throws {
        guard let path = databasePath else { throw IPTVError.core("catalogUnavailable") }
        let revision = previous?.feed.revision ?? 0
        for attempt in 0..<2 {
            try Task.checkCancellation()
            var download = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 30)
            download.setValue(SourceCredential.resolvedUserAgent(), forHTTPHeaderField: "User-Agent")
            let conditional = replacement == nil && attempt == 0 && (previous?.etag != nil || previous?.modified != nil)
            if conditional {
                download.setValue(previous?.etag, forHTTPHeaderField: "If-None-Match")
                download.setValue(previous?.modified, forHTTPHeaderField: "If-Modified-Since")
            }
            let delegate = BoundedDownloadDelegate(origin: url.query == nil ? nil : url, maxBytes: 64 * 1024 * 1024)
            let (file, response): (URL, URLResponse)
            do {
                (file, response) = try await SourceDownload.ephemeralSession.download(for: download, delegate: delegate)
            } catch {
                if delegate.exceededLimit { throw IPTVError.core("guideUnreadable") }
                throw error
            }
            defer { try? FileManager.default.removeItem(at: file) }
            try Task.checkCancellation()
            guard let http = response as? HTTPURLResponse else { throw IPTVError.core("guideUnreadable") }
            let validation = GuideValidation(checked: Int64(Date.now.timeIntervalSince1970),
                                             etag: http.value(forHTTPHeaderField: "ETag"),
                                             modified: http.value(forHTTPHeaderField: "Last-Modified"))
            if http.statusCode == 304 {
                guard conditional else {
                    if attempt == 0 { continue }
                    throw IPTVError.core("guideUnreadable")
                }
                _ = try await requestAsync(["kind": "unchangedGuide", "id": id, "revision": revision, "validation": validation.fields])
            } else {
                guard http.statusCode == 200 else { throw IPTVError.core("guideUnreadable") }
                let deferImport = prepare || (automatic && !schedule.permitsGuide)
                let target = deferImport ? URL.temporaryDirectory.appending(path: UUID().uuidString) : file
                if deferImport {
                    guard schedule.active else { return }
                    try FileManager.default.moveItem(at: file, to: target)
                }
                let update = GuideImport(id: id, name: name, namespace: namespace, credential_ref: ref,
                                         expected_revision: revision, replacement_version: replacement,
                                         file: target.path, validation: validation)
                if deferImport { stagedGuide = StagedGuide(update); return }
                try await publishGuide(path: path, update: update)
                return
            }
            guideFeeds = try await requestAsync(["kind": "guideFeeds"]).guide_feeds ?? []
            return
        }
    }

    private func publishGuide(path: String, update: GuideImport) async throws {
        let task = Task.detached(priority: Task.currentPriority) {
            try CoreBridge.importGuide(path: path, update: update)
        }
        _ = try await withTaskCancellationHandler { try await task.value } onCancel: { task.cancel() }
        checkpoint(.guide)
        guideFeeds = try await requestAsync(["kind": "guideFeeds"]).guide_feeds ?? []
    }

    func guideError(_ error: Error) {
        guideNotice = (error as? IPTVError)?.message ?? "Guide update failed. Try again later."
    }
}

extension LibraryModel {
    private func subscriptionGuideAddresses(_ source: LiveSource) -> [URL] {
        guard !source.needsCredentials else { return [] }
        if source.kind == .xtream {
            return (try? sourceCredential(slot: source.slot)?.xtreamGuide()).map { [$0] } ?? []
        }
        return GuideLinks.addresses(slot: source.slot)
    }

    private func guideCredential(_ feed: GuideFeed) -> SourceCredential? {
        guard let ref = try? request(["kind": "guideAccess", "id": feed.id]).guide_access?.credential_ref
        else { return nil }
        return try? SourceKeychain.read(ref)
    }

    func prepareGuideOwnersAsync(for fields: [String: Any], bridge: CoreBridge) async throws {
        guard Self.needsGuideOwners(for: fields) else { return }
        for _ in 0..<2 {
            guard !guideOwnersReady else { return }
            let input = guideGroupInput
            let (owners, version) = try await Task.detached(priority: .userInitiated) {
                try Self.readGuideOwners(sources: input.sources, bridge: bridge)
            }.value
            try Task.checkCancellation()
            guard !guideOwnersReady else { return }
            guard guideGroupInput == input else { continue }
            _ = try await bridge.callAsync(["kind": "guideOwners", "version": version.fields,
                                           "owners": owners.map { [$0.0, $0.1] as [Any] }])
            if guideGroupInput == input {
                guideOwnersReady = true
                return
            }
        }
        throw IPTVError.core("staleGuideSource")
    }

    nonisolated private static func needsGuideOwners(for fields: [String: Any]) -> Bool {
        guard let kind = fields["kind"] as? String else { return false }
        switch kind {
        case "ruleMembers", "ruleUsage":
            return fields["programme"] as? Bool == true
        case "programmeSelection":
            return fields["followed_only"] as? Bool != true
        case "guideReport", "updateGuideCoverageSnapshot", "guideBinding", "bindGuide", "channelGuide", "guideCoverage",
             "prepareCurated", "prepareGuideWindow", "programmeWindow", "guideWindow", "programmeLibrary", "dueGuides":
            return true
        default:
            return false
        }
    }

    nonisolated private static func readGuideOwners(sources: [LiveSource], bridge: CoreBridge) throws -> ([(Int, String)], GuideOwnerVersion) {
        let reply = try bridge.call(["kind": "guideFeeds"])
        guard let version = reply.guide_owner_version else { throw IPTVError.core("guideUnavailable") }
        return (resolveOwners(feeds: reply.guide_feeds ?? [], sources: sources, bridge: bridge), version)
    }

    nonisolated private static func resolveOwners(feeds: [GuideFeed], sources: [LiveSource], bridge: CoreBridge) -> [(Int, String)] {
        let subscriptions = sources.filter { $0.kind != nil }
        var links: [Int: [URL]] = [:]
        var owners: [(Int, String)] = []
        for feed in feeds {
            guard let ref = try? bridge.call(["kind": "guideAccess", "id": feed.id]).guide_access?.credential_ref,
                  let credential = try? SourceKeychain.read(ref) else { continue }
            if let id = credential.guideSubscriptionID {
                if id.isEmpty { continue }
                owners.append((feed.id, id))
            }
            guard let address = try? credential.base else { continue }
            for source in subscriptions {
                guard let id = source.instance, id != credential.guideSubscriptionID else { continue }
                if links[source.slot] == nil {
                    if source.needsCredentials {
                        links[source.slot] = []
                    } else if source.kind == .xtream {
                        let credRef = try? bridge.call(["kind": "subscription", "slot": source.slot]).subscription?.credential_ref
                        let cred = credRef.flatMap { try? SourceKeychain.read($0) }
                        links[source.slot] = (try? cred?.xtreamGuide()).map { [$0] } ?? []
                    } else {
                        links[source.slot] = GuideLinks.addresses(slot: source.slot)
                    }
                }
                if links[source.slot]?.contains(address) == true { owners.append((feed.id, id)) }
            }
        }
        return owners
    }

    // Defer vault access until the guide is needed. Rust receives only stable
    // subscription identities, never the URL or a name-based guess.
    func prepareGuideOwners(for fields: [String: Any], bridge: CoreBridge) throws {
        guard !guideOwnersReady, Self.needsGuideOwners(for: fields) else { return }
        let (owners, version) = try Self.readGuideOwners(sources: sources, bridge: bridge)
        _ = try bridge.call(["kind": "guideOwners", "version": version.fields,
                            "owners": owners.map { [$0.0, $0.1] as [Any] }])
        guideOwnersReady = true
    }

    #if DEBUG
    func measureGuideIfRequested(path: String, bridge: CoreBridge) async {
        // Give playback priority during boot. Never time a batch import.
        guard ProcessInfo.processInfo.environment["IPTV_GUIDE_BATCH"] != "1" else { return }
        do {
            try await Task.sleep(for: .seconds(8))
            let feeds = try bridge.call(["kind": "guideFeeds"]).guide_feeds ?? []
            let owners = Self.resolveOwners(feeds: feeds, sources: sources, bridge: bridge)
            let independent = Set(feeds.filter { $0.enabled && guideCredential($0)?.guideSubscriptionID == "" }.map(\.id))
            await Task.detached(priority: .utility) {
                GuideTiming.run(path: path, owners: owners, independent: independent)
            }.value
        } catch { GuideTiming.failure("preparation") }
    }
    #endif

    private func guideSubscriptionID(for feed: GuideFeed) -> String? {
        guard let credential = guideCredential(feed) else { return nil }
        if let id = credential.guideSubscriptionID { return id }
        guard let address = try? credential.base else { return nil }
        return sources.first {
            $0.kind != nil && $0.namespace == feed.namespace && subscriptionGuideAddresses($0).contains(address)
        }?.instance
    }

    func guideSourceGroups() -> GuideSourceGroups {
        let subscriptions = sources.filter { $0.kind != nil }
        let addresses = Dictionary(uniqueKeysWithValues: subscriptions.map { ($0.slot, subscriptionGuideAddresses($0)) })
        let slots = Dictionary(uniqueKeysWithValues: subscriptions.compactMap { source in
            source.instance.map { ($0, source.slot) }
        })
        var independent: [GuideFeed] = []
        var attached: [Int: [GuideFeed]] = [:]
        var sharedAddresses = Set<URL>()
        for feed in guideFeeds {
            let credential = guideCredential(feed)
            let address = try? credential?.base
            let instance = credential?.guideSubscriptionID ?? subscriptions.first { source in
                source.namespace == feed.namespace && address.map { addresses[source.slot]?.contains($0) == true } == true
            }?.instance
            if let address { sharedAddresses.insert(address) }
            if let instance, let slot = slots[instance] {
                attached[slot, default: []].append(feed)
            } else {
                independent.append(feed)
            }
        }
        return GuideSourceGroups(independent: independent, subscriptions: subscriptions.map { source in
            let feeds = attached[source.slot] ?? []
            let links = addresses[source.slot] ?? []
            let status: String
            if !feeds.isEmpty { status = "" }
            else if source.needsCredentials { status = "Account details needed" }
            else if links.isEmpty && source.kind == .m3u && GuideLinks.hasSnapshot(slot: source.slot) { status = "No guide included" }
            else if links.contains(where: { sharedAddresses.contains($0) }) { status = "Shared guide" }
            else { status = "Guide temporarily unavailable" }
            return GuideSubscriptionGroup(source: source, feeds: feeds, status: status, suggestedAddress: links.first)
        })
    }

    private func guideSourceGroupsAsync(sources: [LiveSource], feeds: [GuideFeed]) async -> GuideSourceGroups {
        let subscriptions = sources.filter { $0.kind != nil }
        var xtreamRefs: [Int: String] = [:]
        for source in subscriptions where !source.needsCredentials && source.kind == .xtream {
            if let ref = try? await requestAsync(["kind": "subscription", "slot": source.slot]).subscription?.credential_ref {
                xtreamRefs[source.slot] = ref
            }
        }
        var feedRefs: [Int: String] = [:]
        for feed in feeds {
            if let ref = try? await requestAsync(["kind": "guideAccess", "id": feed.id]).guide_access?.credential_ref {
                feedRefs[feed.id] = ref
            }
        }
        let xtreamMap = xtreamRefs
        let feedMap = feedRefs
        return await Task.detached(priority: .userInitiated) {
            var addresses: [Int: [URL]] = [:]
            for source in subscriptions where !source.needsCredentials {
                if source.kind == .xtream {
                    if let ref = xtreamMap[source.slot],
                       let url = try? SourceKeychain.read(ref).xtreamGuide() {
                        addresses[source.slot] = [url]
                    } else {
                        addresses[source.slot] = []
                    }
                } else {
                    addresses[source.slot] = GuideLinks.addresses(slot: source.slot)
                }
            }
            let slots = Dictionary(uniqueKeysWithValues: subscriptions.compactMap { source in
                source.instance.map { ($0, source.slot) }
            })
            var independent: [GuideFeed] = []
            var attached: [Int: [GuideFeed]] = [:]
            var sharedAddresses = Set<URL>()
            for feed in feeds {
                let credential = feedMap[feed.id].flatMap { try? SourceKeychain.read($0) }
                let address = try? credential?.base
                let instance = credential?.guideSubscriptionID ?? subscriptions.first { source in
                    source.namespace == feed.namespace && address.map { addresses[source.slot]?.contains($0) == true } == true
                }?.instance
                if let address { sharedAddresses.insert(address) }
                if let instance, let slot = slots[instance] {
                    attached[slot, default: []].append(feed)
                } else {
                    independent.append(feed)
                }
            }
            return GuideSourceGroups(independent: independent, subscriptions: subscriptions.map { source in
                let feeds = attached[source.slot] ?? []
                let links = addresses[source.slot] ?? []
                let status: String
                if !feeds.isEmpty { status = "" }
                else if source.needsCredentials { status = "Account details needed" }
                else if links.isEmpty && source.kind == .m3u && GuideLinks.hasSnapshot(slot: source.slot) { status = "No guide included" }
                else if links.contains(where: { sharedAddresses.contains($0) }) { status = "Shared guide" }
                else { status = "Guide temporarily unavailable" }
                return GuideSubscriptionGroup(source: source, feeds: feeds, status: status, suggestedAddress: links.first)
            })
        }.value
    }

    func guideCandidates() -> [GuideCandidate] {
        guard let bridge else { return [] }
        return Self.readGuideCandidates(sources, bridge: bridge)
    }

    nonisolated private static func readGuideCandidates(_ sources: [LiveSource], bridge: CoreBridge) -> [GuideCandidate] {
        var hints: [String: [String]] = [:]
        var items: [Int: [GuideCandidate]] = [:]
        for source in sources where !source.needsCredentials {
            let urls: [URL]
            if source.kind == .xtream {
                let ref = try? bridge.call(["kind": "subscription", "slot": source.slot]).subscription?.credential_ref
                let login = ref.flatMap { try? SourceKeychain.read($0) }
                urls = (try? login?.xtreamGuide()).map { [$0] } ?? []
            } else {
                urls = GuideLinks.addresses(slot: source.slot)
            }
            hints[String(source.slot)] = urls.map(\.absoluteString)
            items[source.slot] = urls.enumerated().map { index, url in
                GuideCandidate(id: "\(source.slot).\(index)", source: source.name,
                               namespace: source.namespace, url: url, subscriptionID: source.kind == nil ? nil : source.instance)
            }
        }
        guard let positions = try? bridge.call(["kind": "guideCandidates", "hints": hints]).guide_candidates else { return [] }
        return positions.compactMap { pair in
            guard pair.count == 2, let list = items[pair[0]], list.indices.contains(pair[1]) else { return nil }
            return list[pair[1]]
        }
    }

    func guideAddress(id: Int) -> String? {
        guard let access = try? request(["kind": "guideAccess", "id": id]).guide_access,
              let credential = try? SourceKeychain.read(access.credential_ref) else { return nil }
        return credential.address
    }

    func syncSourceGuides() async {
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains(where: { $0.hasPrefix("--verify-") }) { return }
        #endif
        guard !importingGuide, !discoveringGuideSources, let bridge else { return }
        discoveringGuideSources = true
        defer { discoveringGuideSources = false }
        let interaction = guideInteractionRevision
        let currentSources = sources
        let currentLinks = guideLinksRevision
        let currentFeeds = guideFeeds
        let (candidates, existing) = await Task.detached(priority: .utility) {
            let candidates = Self.readGuideCandidates(currentSources, bridge: bridge)
            let feeds = (try? bridge.call(["kind": "guideFeeds"]).guide_feeds) ?? currentFeeds
            let urls = Set(feeds.compactMap { feed in
                guard let ref = try? bridge.call(["kind": "guideAccess", "id": feed.id]).guide_access?.credential_ref
                else { return nil as URL? }
                return try? SourceKeychain.read(ref).base
            })
            return (candidates, urls)
        }.value
        guard !Task.isCancelled, sources == currentSources, guideLinksRevision == currentLinks else { return }
        var known = existing
        for item in candidates {
            guard !Task.isCancelled, interaction == guideInteractionRevision,
                  sources == currentSources, guideLinksRevision == currentLinks else { break }
            if known.insert(item.url).inserted {
                _ = await addGuide(name: item.source, namespace: item.namespace,
                                   address: item.url.absoluteString, silent: true, subscriptionID: item.subscriptionID)
            }
        }
    }

}

#if DEBUG
// Paired-device provisioning only. The source list and optional first snapshots
// live in the app data container and never enter the application bundle.
extension LibraryModel {
    private struct GuideBatch: Decodable {
        struct Item: Decodable {
            let name: String
            let url: String
        }
        let items: [Item]
    }

    func importGuideBatchIfRequested() async {
        guard ProcessInfo.processInfo.environment["IPTV_GUIDE_BATCH"] == "1",
              let path = databasePath, !importingGuide else { return }
        let folder = URL.cachesDirectory.appending(path: "GuideBatch")
        let receipt = URL.cachesDirectory.appending(path: "GuideBatchResult.json")
        func record(_ status: String, _ values: [String: Any] = [:]) {
            var fields = values
            fields["status"] = status
            try? JSONSerialization.data(withJSONObject: fields).write(to: receipt, options: .atomic)
        }
        record("opening")
        importingGuide = true
        defer { importingGuide = false }
        do {
            let file = folder.appending(path: "manifest.json")
            let batch = try JSONDecoder().decode(GuideBatch.self, from: Data(contentsOf: file))
            guard (1...64).contains(batch.items.count),
                  let before = try await requestAsync(["kind": "guideReport", "now": Int64(Date.now.timeIntervalSince1970)]).guide_report else {
                throw IPTVError.core("invalidGuideSource")
            }
            var seen = Set(before.feeds.compactMap { feed -> String? in
                guard guideSubscriptionID(for: feed) == "" else { return nil }
                return guideAddress(id: feed.id)
            })
            var entries: [[String]] = []
            do {
                for item in batch.items where seen.insert(item.url).inserted {
                    let credential = SourceCredential(address: item.url, username: "", password: "", guideSubscriptionID: "")
                    _ = try credential.base
                    entries.append([item.name, try SourceKeychain.insert(credential)])
                }
                if !entries.isEmpty {
                    _ = try request(["kind": "registerGuides", "version": before.version, "items": entries])
                    checkpoint(.guide)
                }
            } catch {
                for pair in entries { SourceKeychain.delete(pair[1]) }
                throw error
            }
            guideFeeds = try await requestAsync(["kind": "guideFeeds"]).guide_feeds ?? []
            let originals = Set(before.feeds.map(\.id))
            var ids: [Int] = []
            for (index, item) in batch.items.enumerated() {
                let snapshot = folder.appending(path: String(index))
                guard let feed = guideFeeds.first(where: { guideAddress(id: $0.id) == item.url && guideSubscriptionID(for: $0) == "" }),
                      let access = try request(["kind": "guideAccess", "id": feed.id]).guide_access else { continue }
                ids.append(feed.id)
                record("importing", ["registered": entries.count, "index": index])
                if feed.enabled && feed.automatic && feed.airings == 0 {
                    let update = GuideImport(id: feed.id, name: feed.name, namespace: feed.namespace,
                        credential_ref: access.credential_ref, expected_revision: feed.revision, replacement_version: nil,
                        file: snapshot.path, validation: GuideValidation(checked: Int64(Date.now.timeIntervalSince1970), etag: nil, modified: nil))
                    try? await publishGuide(path: path, update: update)
                }
                try? FileManager.default.removeItem(at: snapshot)
            }
            guard let after = try await requestAsync(["kind": "guideReport", "now": Int64(Date.now.timeIntervalSince1970)]).guide_report else {
                throw IPTVError.core("guideUnavailable")
            }
            guideFeeds = after.feeds
            let imported = after.feeds.filter { ids.contains($0.id) }
            record("finished", ["registered": entries.count, "retained": after.feeds.filter { originals.contains($0.id) }.count,
                  "before": before.feeds.count, "independent": guideSourceGroups().independent.filter { ids.contains($0.id) }.count,
                  "airings": imported.map(\.airings), "offsets": imported.map(\.offset_minutes),
                  "liveBefore": before.live, "live": after.live, "total": after.total,
                  "manualBefore": before.counts["manual"] ?? 0, "manual": after.counts["manual"] ?? 0])
            try? FileManager.default.removeItem(at: file)
            schedule.changed(.input)
        } catch {
            record("failed")
            guideError(error)
        }
    }
}
#endif
