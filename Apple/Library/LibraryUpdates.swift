import Foundation

struct TestedSource {
    let kind: SourceKind
    let credential: SourceCredential
    let download: SourceDownload
    let categories: String?
    let count: Int
}

extension LibraryModel {
    func testSource(slot: Int, kind: SourceKind, credential: SourceCredential) async -> TestedSource? {
        var tested: TestedSource?
        let ok = await updateSource(slot: slot) {
            let content = try await self.fetchSource(kind: kind, credential: credential, previous: nil)
            guard let text = content.download.text else { throw IPTVError.importDownload }
            let count: Int
            if kind == .m3u {
                var fields: [String: Any] = ["kind": "inspectPlaylist", "text": text]
                fields["base"] = content.download.base?.absoluteString
                guard let entries = try await self.requestAsync(fields).entries, entries > 0 else {
                    throw IPTVError.core("emptyPlaylist")
                }
                count = entries
            } else {
                let list = (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [Any]
                guard let list, !list.isEmpty else { throw IPTVError.core("emptyPlaylist") }
                count = list.count
            }
            tested = TestedSource(kind: kind, credential: credential, download: content.download,
                                  categories: content.categories, count: count)
        }
        return ok ? tested : nil
    }

    func saveSource(slot: Int, name: String, namespace: String, kind: SourceKind,
                    credential: SourceCredential, preloaded: TestedSource? = nil) async -> Bool {
        await updateSource(slot: slot) {
            let previous = try self.request(["kind": "subscription", "slot": slot]).subscription
            let content: (download: SourceDownload, categories: String?)
            if let preloaded, preloaded.kind == kind, preloaded.credential == credential {
                content = (preloaded.download, preloaded.categories)
            } else {
                content = try await self.fetchSource(kind: kind, credential: credential, previous: nil)
            }
            let ref = try SourceKeychain.insert(credential)
            do {
                try await self.commitSource(slot: slot, name: name, namespace: namespace, kind: kind, ref: ref,
                                            revision: previous?.revision ?? 0, content: content)
            } catch {
                // A reply failure after commit must leave the newly referenced item intact.
                if let stored = try? self.request(["kind": "subscription", "slot": slot]),
                   stored.subscription?.credential_ref != ref {
                    SourceKeychain.delete(ref)
                }
                throw error
            }
            if let former = previous?.credential_ref { self.retiredCredentials.insert(former) }
            if self.selection == nil { self.clearRetiredCredentials() }
            if kind == .xtream { Task { await self.syncSourceGuides() } }
        }
    }

    func importSnapshot(slot: Int, name: String, namespace: String, address: String, userAgent: String? = nil) async -> Bool {
        await updateSource(slot: slot) {
            let former = try self.request(["kind": "subscription", "slot": slot]).subscription
            let credential = SourceCredential(address: address, username: "", password: "", playbackUserAgent: userAgent)
            let content = try await self.fetchSource(kind: .m3u, credential: credential, previous: nil)
            guard let text = content.download.text else { throw IPTVError.importDownload }
            var fields: [String: Any] = ["kind": "import", "slot": slot, "name": name, "namespace": namespace, "text": text]
            fields["base"] = content.download.base?.absoluteString
            self.apply(try await self.requestAsync(fields))
            if let former { self.retiredCredentials.insert(former.credential_ref) }
            if self.selection == nil { self.clearRetiredCredentials() }
        }
    }

    func sourceCredential(slot: Int) -> SourceCredential? {
        guard let ref = try? request(["kind": "subscription", "slot": slot]).subscription?.credential_ref else { return nil }
        return try? SourceKeychain.read(ref)
    }

    func setSourceEnabled(_ source: LiveSource) {
        guard !refreshing.contains(source.slot) else { return }
        do {
            apply(try request(["kind": "setSourceEnabled", "slot": source.slot, "enabled": !source.isEnabled]))
            sourceErrors.removeValue(forKey: source.slot)
            schedule.changed(.input)
            if !source.isEnabled { Task { await self.syncSourceGuides() } }
        } catch {
            sourceErrors[source.slot] = (error as? IPTVError)?.message ?? "Action unavailable."
        }
    }

    func removeSource(slot: Int) -> Bool {
        guard !refreshing.contains(slot) else { return false }
        sourceErrors.removeValue(forKey: slot)
        do {
            let reply = try request(["kind": "removeSource", "slot": slot])
            apply(reply)
            for cleared in reply.cleared_slots ?? [slot] {
                GuideLinks.clear(slot: cleared)
            }
            retiredCredentials.formUnion(reply.retired_sources ?? [])
            if selection == nil { clearRetiredCredentials() }
            return true
        } catch {
            sourceErrors[slot] = (error as? IPTVError)?.message ?? "Action unavailable."
            return false
        }
    }

    func recoverSources(_ slots: [Int]) async {
        // Join downloads already owned by a manual update or the foreground schedule.
        let inFlight = refreshing.intersection(slots)
        for slot in slots {
            guard !Task.isCancelled, schedule.active else { return }
            if inFlight.contains(slot) || refreshing.contains(slot) {
                if refreshing.contains(slot) {
                    await withCheckedContinuation { sourceWaiters[slot, default: []].append($0) }
                }
            } else if let source = sources.first(where: { $0.slot == slot }) {
                await refresh(source, automatic: true, recovery: true)
            }
        }
        await publishRefreshBatch()
    }

    func refresh(_ source: LiveSource, automatic: Bool = false, recovery: Bool = false, recheckGuideHints: Bool = false) async {
        guard source.kind != nil, !source.needsCredentials,
              !automatic || sources.first(where: { $0.slot == source.slot })?.isEnabled == true else { return }
        _ = await updateSource(slot: source.slot) {
            guard let subscription = try await self.requestAsync(["kind": "subscription", "slot": source.slot]).subscription else {
                throw IPTVError.core("staleSource")
            }
            guard !automatic || self.schedule.permitsGuide || (self.schedule.active && (recovery || self.sourceWaiters[source.slot] != nil)) else { return }
            let credential = try SourceKeychain.read(subscription.credential_ref)
            let missingHints = subscription.kind == .m3u && (recheckGuideHints || !GuideLinks.hasSnapshot(slot: source.slot))
            let content = try await self.fetchSource(kind: subscription.kind, credential: credential,
                                                     previous: missingHints ? nil : subscription)
            guard !automatic || self.schedule.permitsGuide || (self.schedule.active && (recovery || self.sourceWaiters[source.slot] != nil)) else { return }
            if content.download.text == nil {
                self.apply(try await self.requestAsync(["kind": "unchangedSource", "slot": source.slot,
                                             "revision": subscription.revision, "checked_at": Self.now]))
            } else {
                try await self.commitSource(slot: source.slot, name: source.name, namespace: source.namespace,
                                            kind: subscription.kind, ref: subscription.credential_ref,
                                            revision: subscription.revision, content: content, automatic: automatic)
            }
        }
    }

    func refreshPlan(busy: Bool, browsing: Bool) async -> RefreshPlan? {
        try? await requestAsync(["kind": "refreshPlan", "now": Self.now, "busy": busy, "browsing": browsing]).refresh_plan
    }

    func clearRetiredCredentials() {
        guard !retiredCredentials.isEmpty else { return }
        checkpoint(.catalog, retiring: retiredCredentials)
        retiredCredentials.removeAll()
    }

    func loadRulePreview(address: String) async {
        notice = nil
        rulePreview = nil
        do {
            let url = try SourceCredential(address: address, username: "", password: "").base
            let content = try await SourceDownload.fetch(url, restrictedOrigin: true)
            try Task.checkCancellation()
            guard let text = content.text else { throw IPTVError.importDownload }
            rulePreview = try await requestAsync(["kind": "previewRules", "text": text]).preview
        } catch is CancellationError {
        } catch {
            showError(error)
        }
    }

    func action(_ fields: [String: Any]) {
        notice = nil
        do {
            apply(try request(fields))
        } catch {
            showError(error)
        }
    }

    private static var now: UInt64 { UInt64(Date().timeIntervalSince1970) }

    private func updateSource(slot: Int, operation: () async throws -> Void) async -> Bool {
        guard refreshing.insert(slot).inserted else { return false }
        sourceErrors.removeValue(forKey: slot)
        defer {
            refreshing.remove(slot)
            for waiter in sourceWaiters.removeValue(forKey: slot) ?? [] { waiter.resume() }
        }
        do {
            try await operation()
            return true
        } catch {
            if !Task.isCancelled {
                sourceErrors[slot] = (error as? IPTVError)?.message ?? "Can’t read the source. Previous list kept."
            }
            return false
        }
    }

    private func fetchSource(kind: SourceKind, credential: SourceCredential, previous: Subscription?) async throws
    -> (download: SourceDownload, categories: String?) {
        let ua = credential.playbackUserAgent
        if kind == .m3u {
            let result: SourceDownload
            switch credential.liveInput {
            case .direct:
                result = try LiveInputDownload.direct(credential)
            case .jellyfin, .emby:
                result = try await MediaServerLive.lineup(credential)
            case .channelsDVR:
                result = try await LiveInputDownload.channelsDVR(credential, previous: previous)
            case .plex:
                result = try await PlexLive.lineup(credential)
            case .hdHomeRun:
                result = try await LiveInputDownload.tuner(credential, previous: previous)
            case .enigma2:
                result = try await LiveInputDownload.enigma2(credential)
            case .mirakurun:
                result = try await LiveInputDownload.mirakurun(credential)
            case .nextPVR:
                result = try await LiveInputDownload.nextPVR(credential, previous: previous)
            case .dvbViewer:
                result = try await LiveInputDownload.dvbViewer(credential, previous: previous)
            case .fritzBox:
                result = try await LiveInputDownload.fritzBox(credential)
            case .tvheadend:
                result = try await Tvheadend.lineup(credential)
            case .boxCast:
                result = try await BoxCastLive.lineup(credential)
            default:
                result = try await SourceDownload.fetch(credential.base, previous: previous, userAgent: ua)
                if let text = result.text { try LiveInputDownload.channelList(text) }
            }
            try Task.checkCancellation()
            return (result, nil)
        }
        let auth = try await SourceDownload.fetch(credential.xtreamRequest(), restrictedOrigin: true, userAgent: ua)
        try Task.checkCancellation()
        guard let text = auth.text else { throw IPTVError.core("invalidXtream") }
        _ = try await requestAsync(["kind": "validateXtream", "text": text])
        async let categories = SourceDownload.fetch(credential.xtreamRequest(action: "get_live_categories"), restrictedOrigin: true, userAgent: ua)
        async let streams = SourceDownload.fetch(credential.xtreamRequest(action: "get_live_streams"), restrictedOrigin: true, userAgent: ua)
        let result = try await (streams, categories)
        try Task.checkCancellation()
        return (result.0, result.1.text)
    }

    private func commitSource(slot: Int, name: String, namespace: String, kind: SourceKind, ref: String,
                              revision: UInt64, content: (download: SourceDownload, categories: String?), automatic: Bool = false) async throws {
        guard let text = content.download.text else { throw IPTVError.importDownload }
        var update: [String: Any] = [
            "slot": slot, "name": name, "namespace": namespace, "kind": kind.rawValue,
            "credential_ref": ref, "expected_revision": revision, "checked_at": Self.now, "body": text
        ]
        update["etag"] = content.download.etag
        update["modified"] = content.download.modified
        update["categories"] = content.categories
        if kind == .m3u { update["base"] = content.download.base?.absoluteString }
        apply(try await requestAsync(["kind": automatic ? "refreshSource" : "commitSource", "update": update]))
    }
}

extension LibraryModel {
    private func feedFields(_ operation: String, _ fields: [String: Any] = [:]) -> [String: Any] {
        var requestFields = fields
        requestFields["kind"] = "ruleFeed"
        requestFields["operation"] = operation
        requestFields["now"] = UInt64(Date.now.timeIntervalSince1970)
        return requestFields
    }

    func feedRequest(_ operation: String, _ fields: [String: Any] = [:]) throws -> CoreReply {
        try request(feedFields(operation, fields))
    }

    func readRuleFeeds() throws {
        let reply = try feedRequest("list")
        ruleIntervals = reply.rule_intervals ?? []
        ruleFeeds = reply.rule_feeds ?? []
    }

    func changeRuleFeed(_ feed: RuleFeed, hours: Int?) {
        do {
            var fields: [String: Any] = ["credential": feed.credential]
            fields["hours"] = hours
            ruleFeeds = try feedRequest("change", fields).rule_feeds ?? []
            if hours == nil { checkpoint(.catalog, retiring: [feed.credential]) }
        } catch { showError(error) }
    }

    func saveRulePack(_ fields: [String: Any], address: String?, hours: Int) throws {
        try readRuleFeeds()
        let old = ruleFeeds
        let reply: CoreReply
        if let address, let token = fields["token"] {
            let key = try SourceKeychain.insert(SourceCredential(address: address, username: "", password: ""))
            do {
                reply = try feedRequest("subscribe", ["token": token, "credential": key, "hours": hours])
            } catch {
                if let saved = try? feedRequest("list").rule_feeds, !saved.contains(where: { $0.credential == key }) {
                    SourceKeychain.delete(key)
                }
                throw error
            }
        } else { reply = try request(fields) }
        applyRuleResult(reply)
        try readRuleFeeds()
        for feed in old where !ruleFeeds.contains(where: { $0.credential == feed.credential }) {
            checkpoint(.catalog, retiring: [feed.credential])
        }
    }

    private func applyRuleResult(_ result: CoreReply) {
        if let packs = result.programme_packs {
            programmePacks = packs
            readProgrammeRulesSettings()
            schedule.changed(.resumed)
        }
        apply(result)
    }

    func refreshRuleFeeds() async {
        guard let list = try? await requestAsync(feedFields("list")) else { return }
        for feed in list.rule_feeds ?? [] where feed.due {
            guard !Task.isCancelled, schedule.permitsGuide else { return }
            await refreshRuleFeed(feed, automatic: true)
        }
    }

    func refreshRuleFeed(_ feed: RuleFeed, automatic: Bool = false) async {
        guard !feed.programme || programmeRulesSettings.enabled else { return }
        guard refreshingRules.insert(feed.credential).inserted else { return }
        defer { refreshingRules.remove(feed.credential) }
        if feed.programme {
            let task = Task { await fetchRuleFeed(feed, automatic: automatic) }
            programmeRuleRefreshes[feed.credential] = task
            defer { programmeRuleRefreshes.removeValue(forKey: feed.credential) }
            await withTaskCancellationHandler {
                await task.value
            } onCancel: { task.cancel() }
        } else {
            await fetchRuleFeed(feed, automatic: automatic)
        }
    }

    private func fetchRuleFeed(_ feed: RuleFeed, automatic: Bool) async {
        do {
            try Task.checkCancellation()
            let url = try SourceKeychain.read(feed.credential).base
            let previous = Subscription(kind: .m3u, credential_ref: feed.credential, revision: feed.revision,
                                        etag: feed.etag, modified: feed.modified)
            let data = try await SourceDownload.fetch(url, previous: previous, restrictedOrigin: true)
            try Task.checkCancellation()
            guard (!feed.programme || programmeRulesSettings.enabled),
                  !automatic || schedule.permitsGuide else { return }
            var fields: [String: Any] = ["credential": feed.credential, "revision": feed.revision]
            fields["summary"] = automatic
            fields["text"] = data.text
            fields["etag"] = data.etag
            fields["modified"] = data.modified
            applyRuleResult(try await requestAsync(feedFields("update", fields)))
            let list = try await requestAsync(feedFields("list"))
            ruleIntervals = list.rule_intervals ?? []
            ruleFeeds = list.rule_feeds ?? []
            if !automatic { notice = nil }
        } catch {
            if !automatic && !Task.isCancelled { showError(error) }
        }
    }
}
