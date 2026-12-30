#if DEBUG
import Darwin
import Foundation

extension LibraryModel {
    func verifyRuleFeeds() async {
        #if targetEnvironment(simulator)
        guard ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"] != nil else { return }
        var results = [String]()
        do {
            for programme in [false, true] {
                let file = programme ? "programmes.json" : "channels.json"
                let address = "http://127.0.0.1:18767/" + file
                if programme { await previewProgrammeRules(address: address) }
                else { await loadRulePreview(address: address) }
                guard let token = programme ? programmePreview?.token : rulePreview?.token else {
                    throw IPTVError.importDownload
                }
                try saveRulePack(["token": token], address: address, hours: 24)
                guard let feed = ruleFeeds.first(where: { $0.programme == programme }), feed.hours == 24,
                      feed.id == (programme ? "sample.programmes" : "sample.channels") else {
                    throw IPTVError.core("install")
                }
                for revision in [2, 3] {
                    guard let current = ruleFeeds.first(where: { $0.programme == programme }) else { throw IPTVError.core("missing") }
                    await refreshRuleFeed(current)
                    guard ruleFeeds.contains(where: { $0.credential == feed.credential && $0.revision == revision }) else {
                        throw IPTVError.core("refresh")
                    }
                }
                changeRuleFeed(feed, hours: 0)
                guard ruleFeeds.first?.hours == 0 else { throw IPTVError.core("interval") }
                changeRuleFeed(feed, hours: nil)
                guard ruleFeeds.isEmpty, try SourceKeychain.missing(feed.credential) else { throw IPTVError.core("detach") }
                results.append("PASS " + file)
            }
        } catch { results.append("FAIL " + String(describing: error)) }
        if let support = try? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true) {
            try? results.joined(separator: "\n").write(to: support.appending(path: "feeds-result.txt"), atomically: true, encoding: .utf8)
        }
        #endif
    }

    func verifyP3(base: String) async {
        var record: [String] = []
        func check(_ name: String, _ result: Bool) {
            record.append("\(result ? "PASS" : "FAIL") \(name)")
        }
        let a = await importSnapshot(slot: 1, name: "Primary", namespace: "fixture", address: base + "/primary.m3u")
        let b = await importSnapshot(slot: 2, name: "Backup", namespace: "fixture", address: base + "/backup.m3u")
        check("two live sources and two logical channels", a && b && channels.count == 2 && channels.allSatisfy { $0.line_count == 2 })
        check("M3U EPG hints resolve and deduplicate", guideCandidates().count == 1 && guideCandidates().first?.url.absoluteString == base + "/guide.xml.gz")
        let sample = SourceCredential(address: base + "/panel", username: "user", password: "a+b")
        check("Xtream EPG URL uses panel and escaped credentials", (try? sample.xtreamGuide().absoluteString) == base + "/panel/xmltv.php?username=user&password=a%2Bb")
        let saved = await addGuide(name: "Fixture guide", namespace: "fixture", address: base + "/guide.xml.gz")
        check("gzip XMLTV import", saved && guideFeeds.first?.airings == 6)
        if let channel = channels.first(where: { $0.name == "Fixture B" }) {
            let schedule = channelGuide(channel.id)
            loadGuideFeeds(includeCoverage: true)
            check("two live channels, current and next programme", guideReport?.live == 2 && schedule?.current != nil && schedule?.next != nil)
            let summary = try? await requestAsync(["kind": "channelGuide", "id": channel.id,
                "compact": true, "now": Int64(Date.now.timeIntervalSince1970)]).channel_guide
            check("compact schedule shares current, next and boundary", summary?.current == schedule?.current &&
                summary?.next == schedule?.next && summary?.wake_at != nil && summary?.wake_at == schedule?.wake_at)
            lookupGuideBinding(channel: channel.id)
            check("automatic programme-table binding", guideBinding?.kind == .automatic && guideBinding?.station?.id == "fixture-b")
            searchGuideStations("Manual B")
            let preview = channelGuide(channel.id, preview: guideStations.first)
            check("preview does not commit binding", preview?.station?.id == "manual-b" && guideBinding?.kind == .automatic)
            bindGuide(channel: channel.id, station: guideStations.first, expected: preview?.version)
            check("manual overrides automatic binding", guideBinding?.kind == .manual && guideBinding?.station?.id == "manual-b")
            bindGuide(channel: channel.id, station: nil)
            check("clearing manual restores automatic binding", guideBinding?.kind == .automatic)
        }
        loadProgrammes(text: "Fixture cup")
        await waitForProgrammeRead()
        let initial = guidePage
        let matches = initial?.programmes ?? []
        let live = matches.first { $0.channels.count == 2 }
        let selected = live?.channels.first { $0.name == "Fixture B" }
        check("cross-zone same occurrence merged and repeat separate", matches.count == 2 && live != nil && selected != nil)
        for i in 0..<30 { loadProgrammes(text: "superseded \(i)") }
        loadProgrammes(text: "Fixture news")
        await waitForProgrammeRead()
        check("rapid searches retain latest results and separate unrelated titles", guidePage?.programmes.count == 2)
        loadProgrammes(text: "Fixture cup")
        await waitForProgrammeRead()
        if let page = guidePage, let item = page.programmes.first(where: { $0.channels.count == 2 }),
           let choice = item.channels.first(where: { $0.name == "Fixture B" }) {
            let invalid = await refreshGuide(id: 1)
            check("invalid replacement preserved previous guide", !invalid && guideFeeds.first?.revision == 1)
            let started = selectProgramme(token: page.token, programme: item.id, choice: choice)
            let deadline = ContinuousClock.now + .seconds(14)
            while ContinuousClock.now < deadline {
                if status == .playing && activeSource == "Backup" { break }
                if case .failed = status { break }
                try? await Task.sleep(for: .milliseconds(100))
            }
            check("programme selection played selected channel and switched its line",
                  started && status == .playing && activeSource == "Backup" && selection?.displayName == "Fixture B"
                  && playbackTrace.contains { $0.contains(" start 1 Primary") }
                  && playbackTrace.contains { $0.contains(" release 1 ") } )
            if let channel = selection {
                do {
                    let slots = try playbackSources(for: channel).map(\.slot)
                    let current = media.player.currentItem
                    try switchSource(channel: channel, slot: 2)
                    check("active source does not reopen player", slots == [1, 2] && current === media.player.currentItem)
                    let count = playbackTrace.count
                    try switchSource(channel: channel, slot: 1)
                    let until = ContinuousClock.now + .seconds(14)
                    while ContinuousClock.now < until {
                        if status == .playing && activeSource == "Backup" { break }
                        if case .failed = status { break }
                        try? await Task.sleep(for: .milliseconds(100))
                    }
                    let starts = playbackTrace.dropFirst(count).filter { $0.contains(" start ") }
                    check("manual source failure recovers on same channel",
                          starts.count == 2 && starts.first?.hasSuffix(" Primary") == true &&
                          starts.last?.hasSuffix(" Backup") == true && status == .playing && selection?.id == channel.id)
                } catch { check("source menu", false) }
            }
            let playerItem = media.player.currentItem
            let published = await refreshGuide(id: 1)
            check("successful EPG replacement preserved active playback",
                  published && guideFeeds.first?.revision == 2 && status == .playing && playerItem != nil && media.player.currentItem === playerItem)
            check("old programme selection rejected after replacement",
                  !selectProgramme(token: page.token, programme: item.id, choice: choice) && status == .playing)
            await verifyEditorial(base: base, check: check)
            loadGuideFeeds()
            if let source = guideFeeds.first, let report = guideReport {
                manageGuide(source, report: report, edit: ["operation": "enable", "enabled": false])
                check("suspending EPG preserves player", channelGuide(choice.id)?.kind == .suspended && media.player.currentItem === playerItem)
                if let current = guideReport { manageGuide(source, report: current, edit: ["operation": "enable", "enabled": true]) }
                check("resume restores binding", channelGuide(choice.id)?.kind == .automatic)
            } else { check("missing coverage", false) }
            loadGuideFeeds()
            if let original = guideFeeds.first, let report = guideReport {
                let old = try? request(["kind": "guideAccess", "id": original.id]).guide_access
                let replaced = await addGuide(name: "Changed", namespace: original.namespace, address: base + "/other.xml", replacing: original, preview: report)
                let access = try? request(["kind": "guideAccess", "id": original.id]).guide_access
                let cleared = old.map { (try? SourceKeychain.read($0.credential_ref)) == nil } ?? false
                check("URL replacement retires previous keychain item", replaced && cleared && access?.credential_ref != old?.credential_ref)
                if let current = guideReport, let feed = guideFeeds.first {
                    manageGuide(feed, report: current, edit: ["operation":"delete"])
                    check("confirmed deletion preserves live player and releases secret", guideFeeds.isEmpty &&
                        access.map { (try? SourceKeychain.read($0.credential_ref)) == nil } == true &&
                        media.player.currentItem === playerItem)
                }
            }
            stop()
        }

        let benchChannels = await importSnapshot(slot: 3, name: "Guide benchmark", namespace: "benchmark", address: base + "/benchmark.m3u")
        let start = DispatchTime.now().uptimeNanoseconds
        let bench = await addGuide(name: "Guide benchmark", namespace: "benchmark", address: base + "/benchmark.xml.gz")
        let importMS = (DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
        check("120-channel 24000-airing import \(importMS) ms", benchChannels && bench && guideFeeds.last?.airings == 24_000)
        var timings: [UInt64] = []
        for _ in 0..<20 {
            let start = DispatchTime.now().uptimeNanoseconds
            loadProgrammes(text: "Benchmark")
            await waitForProgrammeRead()
            timings.append((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)
        }
        let count = guidePage?.programmes.count ?? 0
        if let first = guidePage {
            openProgrammes(ProgrammeFilter(text: "Benchmark", scope: .upcoming), window: 5, reference: first.reference)
            await waitForProgrammeRead()
            check("later day lookup uses original reference without making future programmes live",
                  guidePage?.reference == first.reference && (guidePage?.total ?? 0) > 0 &&
                  guidePage?.programmes.first?.channels.first?.live == false)
            loadProgrammes(text: "Benchmark")
            await waitForProgrammeRead()
        }
        if let first = guidePage {
            var ids = Set<String>()
            var durations: [UInt64] = []
            for offset in stride(from: 0, to: first.total, by: first.size) {
                let start = DispatchTime.now().uptimeNanoseconds
                showProgrammePage(offset: offset)
                await waitForProgrammeRead()
                durations.append((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)
                for item in guidePage?.programmes ?? [] { ids.insert(item.id) }
            }
            let p95 = durations.isEmpty ? 0 : durations.sorted()[(durations.count * 95 + 99) / 100 - 1]
            check("all \(ids.count) results reachable once, paging P95 \(p95) ms",
                  first.total > 200 && first.size == 50 && first.total == ids.count && guidePage?.token == first.token)
            filterProgrammes(ProgrammeFilter(text: "Benchmark", scope: .live))
            await waitForProgrammeRead()
            let nowCount = guidePage?.total ?? 0
            filterProgrammes(ProgrammeFilter(text: "Benchmark", scope: .upcoming))
            await waitForProgrammeRead()
            check("time filters partition frozen results", nowCount == 120 && nowCount + (guidePage?.total ?? 0) == first.total)
            loadProgrammes(text: "abandoned")
            closeProgrammes()
            try? await Task.sleep(for: .milliseconds(80))
            check("closed window ignores queued search", guidePage == nil)
            check("closing releases guide page", guidePage == nil)
        } else { check("benchmark discovery", false) }
        programmeRuleAction(["kind": "enableProgrammePack", "id": "beta", "enabled": true])
        let series = await addGuide(name: "Weekly", namespace: "fixture", address: base + "/series.xml")
        if series, let id = guideFeeds.last?.id,
           await refreshGuide(id: id), await refreshGuide(id: id),
           let checked = guideFeeds.last?.checked {
            let early = try? request(["kind": "dueGuides", "now": checked + 3599]).due_guides
            let active = try? request(["kind": "dueGuides", "now": checked + 3600]).due_guides
            let ended = try? request(["kind": "dueGuides", "now": checked + 5700]).due_guides
            check("event discovery only advances the bound feed until event ends",
                  early == [] && active == [id] && ended == [])
            loadProgrammes(text: "Fixture Cup")
            await waitForProgrammeRead()
            if let page = guidePage, let show = page.programmes.first, let choice = show.channels.first {
                let stats = pattern(token: page.token, programme: show.id, choice: choice, now: checked)
                check("three snapshots identify weekly frequency without replaying history",
                      stats?.kind == "stable" && stats?.count == 3 && page.total == 1)
            } else { check("weekly programme available", false) }
        } else { check("weekly guide replacement", false) }
        var usage = rusage()
        _ = getrusage(RUSAGE_SELF, &usage)
        check("window search 20 runs P95 \(timings.sorted()[18]) ms, process peak RSS \(usage.ru_maxrss) bytes", count > 0)
        if let support = try? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true) {
            try? record.joined(separator: "\n").write(to: support.appending(path: "p3-result.txt"), atomically: true, encoding: .utf8)
        }
    }
    private func verifyProgrammePreferences(check: (String, Bool) -> Void) async {
        readProgrammeLibrary()
        let id = "programme:alpha/cup"
        check("programme directory includes installed targets", programmeLibrary?.total == 2)
        editLibrary(["operation": "create", "name": "Sports"])
        editLibrary(["operation": "assign", "id": id, "name": "Sports", "enabled": true])
        editLibrary(["operation": "rename", "name": "Sports", "value": "Cup"])
        editLibrary(["operation": "follow", "id": id, "enabled": true])
        let filter = ProgrammeFilter(followed: true, group: "Cup")
        openProgrammes(filter)
        await waitForProgrammeRead()
        check("follow and group select both occurrences", guidePage?.total == 2)
        editLibrary(["operation": "block", "id": id, "enabled": true])
        openProgrammes(filter)
        await waitForProgrammeRead()
        check("blocked programme hidden, raw guide retained", guidePage?.total == 0 &&
              selection.flatMap { channelGuide($0.id) }?.current != nil)
        editLibrary(["operation": "block", "id": id, "enabled": false])
        let plan: [String: Any] = ["zone": "Asia/Shanghai", "frequency": "daily", "weekdays": [Int](),
                                   "duration": 60, "channels": [String]()]
        editLibrary(["operation": "schedule", "id": id, "value": plan])
        openProgrammes(filter)
        await waitForProgrammeRead()
        check("duration filter retains only authentic future broadcast", guidePage?.total == 1 && guidePage?.current == nil)
        editLibrary(["operation": "schedule", "id": id])
        editLibrary(["operation": "delete", "name": "Cup"])
        editLibrary(["operation": "follow", "id": id, "enabled": false])
        loadProgrammes(text: "Editorial Alpha")
        await waitForProgrammeRead()
        check("restore schedule and remove group", guidePage?.total == 2 && programmeLibrary?.groups.isEmpty == true)
    }

    private func verifyEditorial(base: String, check: (String, Bool) -> Void) async {
        await previewProgrammeRules(address: base + "/programme-alpha.json")
        let isOnlyPreview = programmePreview != nil && programmePacks.isEmpty
        if let preview = programmePreview {
            programmeRuleAction(["kind": "installProgrammePack", "token": preview.token])
        }
        await previewProgrammeRules(address: base + "/programme-beta.json")
        if let preview = programmePreview {
            programmeRuleAction(["kind": "installProgrammePack", "token": preview.token])
        }
        loadProgrammes(text: "Editorial Alpha")
        await waitForProgrammeRead()
        check("programme rule preview installs only on confirmation and first package wins",
              isOnlyPreview && programmePacks.count == 2 && guidePage?.programmes.count == 2)
        filterProgrammes(ProgrammeFilter(text: "Fixture B", scope: .live, category: "Sports → Fixtures"))
        await waitForProgrammeRead()
        check("current channel and category filter retain only the live match",
              guidePage?.total == 1 && guidePage?.current == guidePage?.programmes.first?.id)
        if let page = guidePage, let item = page.programmes.first, let choice = item.channels.first {
            let stats = pattern(token: page.token, programme: item.id, choice: choice, now: page.reference)
            check("frequency evidence is isolated per station", stats?.count == 2 && stats?.kind == "insufficient")
        } else { check("frequency evidence", false) }
        await verifyProgrammePreferences(check: check)
        programmeRuleAction(["kind": "moveProgrammePack", "id": "beta", "up": true])
        currentProgrammeCorrection()
        check("current programme uses winning package and active backup source",
              programmeCorrection?.current?.target.id == "programme:beta/cup" && programmeCorrection?.source == "Backup")
        let unchangedItem = media.player.currentItem
        let choice = applyProgrammeCorrection(["operation": "assign", "target": "programme:alpha/cup"])
        currentProgrammeCorrection()
        check("manual correction wins while the player stays on the same item",
              choice && programmeCorrection?.current?.target.id == "programme:alpha/cup"
              && programmeCorrection?.current?.manual == true && unchangedItem != nil
              && media.player.currentItem === unchangedItem && status == .playing)

        loadProgrammes(text: "Fixture cup")
        await waitForProgrammeRead()
        let separate = guidePage?.programmes ?? []
        let aRemainsAutomatic = separate.contains { item in
            item.recognition?.target.id == "programme:beta/cup" && item.channels.contains { $0.name == "Fixture A" }
        }
        check("manual correction is scoped to the selected source and logical channel", aRemainsAutomatic)
        let categorized = applyProgrammeCorrection(["operation": "category", "value": "精选赛事"])
        currentProgrammeCorrection()
        check("category correction is stored independently", categorized && programmeCorrection?.current?.target.category == "精选赛事")
        let reset = applyProgrammeCorrection(["operation": "category"])
        currentProgrammeCorrection()
        let defaultCategory = programmeCorrection?.current?.target.category == "Sports → Fixtures"
        let restored = applyProgrammeCorrection(["operation": "automatic"])
        currentProgrammeCorrection()
        check("category and recognition can each restore their defaults",
              reset && defaultCategory && restored && programmeCorrection?.current?.target.id == "programme:beta/cup"
              && programmeCorrection?.has_manual == false)

        loadProgrammes(text: "Fixture News")
        await waitForProgrammeRead()
        if let page = guidePage, let news = page.programmes.first, let choice = news.channels.first {
            airingCorrection(token: page.token, programme: news.id, choice: choice)
            let added = applyProgrammeCorrection(["operation": "feature", "category": "我的精选"])
            openProgrammes(ProgrammeFilter(scope: .upcoming, category: "我的精选", featured: true))
            await waitForProgrammeRead()
            if let page = guidePage, let item = page.programmes.first, let choice = item.channels.first {
                let featured = added && item.recognition?.featured == true && item.title == "Fixture News"
                airingCorrection(token: page.token, programme: item.id, choice: choice)
                let removed = applyProgrammeCorrection(["operation": "removeFeatured"])
                loadProgrammes(text: "我的精选")
                await waitForProgrammeRead()
                check("featured programme add and removal preserve the raw schedule",
                      featured && removed && guidePage?.programmes.isEmpty == true)
            } else { check("featured programme add and removal preserve the raw schedule", false) }
        } else { check("featured programme add and removal preserve the raw schedule", false) }
        programmeRuleAction(["kind": "enableProgrammePack", "id": "beta", "enabled": false])
        currentProgrammeCorrection()
        let fallback = programmeCorrection?.current?.target.id == "programme:alpha/cup"
        programmeRuleAction(["kind": "removeProgrammePack", "id": "alpha"])
        currentProgrammeCorrection()
        check("disable then removal restores the unaffected original schedule",
              fallback && programmeCorrection?.current == nil && programmeCorrection?.title == "Fixture Cup"
              && media.player.currentItem === unchangedItem)
    }

}
#endif

#if DEBUG
extension LibraryModel {
    func verifyGuideRefresh(base: String) async {
        var results: [String] = []
        func check(_ name: String, _ pass: Bool) {
            results.append("\(pass ? "PASS" : "FAIL") \(name)")
        }
        func delay(_ seconds: Double) -> Bool {
            abs(schedule.nextGuide.timeIntervalSinceNow - seconds) < 2
        }
        func waitForImport(_ expected: String) async -> Bool {
            let limit = ContinuousClock.now + .seconds(24)
            while ContinuousClock.now < limit {
                if importingGuide, let url = URL(string: base + "/received"),
                   let (data, _) = try? await URLSession.shared.data(from: url),
                   String(decoding: data, as: UTF8.self) == expected { return true }
                try? await Task.sleep(for: .milliseconds(100))
            }
            return false
        }
        check("initial grace and aligned hourly boundary", delay(60) &&
              RefreshSchedule.nextHour(after: Date(timeIntervalSince1970: 3600)).timeIntervalSince1970 == 7200)
        let live = await importSnapshot(slot: 1, name: "Test", namespace: "t", address: base + "/live")
        let first = await addGuide(name: "A", namespace: "t", address: base + "/a")
        let other = await addGuide(name: "B", namespace: "t", address: base + "/b")
        check("input grace and unconditional retry for ineligible 304", live && first && other && delay(30))
        let future = Date.now.addingTimeInterval(7500)
        schedule.setBusy(true)
        await refreshDueGuides(at: future)
        check("busy suppresses automatic checks", !schedule.permitsGuide && schedule.nextGuide == .distantFuture)
        schedule.setBusy(false)
        schedule.setBrowsing(true)
        await refreshDueGuides(at: future)
        check("browsing suppresses automatic checks", !schedule.permitsGuide && schedule.nextGuide == .distantFuture)
        schedule.setBrowsing(false)
        if let b = guideFeeds.last { setGuideAutomatic(b, enabled: false) }
        loadProgrammes(text: "a1")
        await waitForProgrammeRead()
        let old = guidePage
        await refreshDueGuides()
        await refreshDueGuides(at: future)
        if let old, let item = old.programmes.first, let choice = item.channels.first {
            airingCorrection(token: old.token, programme: item.id, choice: choice)
        }
        check("conditional 304 preserves page version, paused B stays unchanged",
              programmeCorrection != nil && guideFeeds.first?.failed == false &&
              guideFeeds.first?.revision == 1 && guideFeeds.last?.revision == 1)
        if let b = guideFeeds.last { setGuideAutomatic(b, enabled: true) }
        let lastGood = guideFeeds.first?.checked
        await refreshDueGuides(at: future)
        check("malformed A preserves success and does not block B", guideFeeds.first?.failed == true &&
              guideFeeds.first?.checked == lastGood && guideFeeds.last?.revision == 2)
        if let a = guideFeeds.first { setGuideAutomatic(a, enabled: false) }
        let forced = await refreshGuide(id: 1)
        check("manual refresh while paused recovers; open page stays frozen", forced &&
              guideFeeds.first?.revision == 2 && guideFeeds.first?.automatic == false &&
              guideFeeds.first?.failed == false && guidePage?.programmes.first?.title == "a1")
        if let a = guideFeeds.first { setGuideAutomatic(a, enabled: true) }
        schedule.verificationDate = future
        schedule.setActive(false, model: self)
        schedule.setActive(true, model: self)
        check("one resume grace", delay(15))
        let start = Date.now
        let pending = await waitForImport("5")
        check("server received scheduled request after \(Int(Date.now.timeIntervalSince(start))) seconds", pending)
        schedule.setActive(false, model: self)
        try? await Task.sleep(for: .seconds(1))
        check("foreground worker cancelled during download", pending && !importingGuide &&
              guideFeeds.first?.revision == 2 && guideFeeds.first?.failed == false && guideFeeds.last?.revision == 2)
        schedule.setActive(true, model: self)
        for _ in 0..<210 {
            if guideFeeds.last?.revision == 3 { break }
            try? await Task.sleep(for: .milliseconds(100))
        }
        schedule.verificationDate = nil
        loadProgrammes(text: "a6")
        await waitForProgrammeRead()
        check("automatic catch-up after resume publishes both and schedules next hour",
              guideFeeds.first?.revision == 3 && guideFeeds.last?.revision == 3 &&
              guidePage?.total == 1 && schedule.nextGuide == RefreshSchedule.nextHour(after: .now))
        let inFlight = Task { await refreshDueGuides(at: future) }
        let received = await waitForImport("7")
        check("more frequently changing B committed before A", received &&
              guideFeeds.first?.revision == 3 && guideFeeds.last?.revision == 4)
        schedule.setBrowsing(true)
        let duplicate = await refreshGuide(id: 1)
        await inFlight.value
        check("opening guide stages in-flight response and rejects duplicate", received && !duplicate &&
              guidePage?.programmes.first?.title == "a6" && guideFeeds.first?.revision == 3 &&
              guideFeeds.last?.revision == 4 && stagedGuide != nil)
        schedule.setBrowsing(false)
        let reused = await refreshGuide(id: 1)
        check("staged response commits once without downloading again", reused && stagedGuide == nil && guideFeeds.first?.revision == 4)
        schedule.setBrowsing(true)
        let checked = guideFeeds.first?.checked
        let timedOut = await refreshGuide(id: 1)
        check("timeout leaves last good guide and date", !timedOut && guideFeeds.first?.failed == true &&
              guideFeeds.first?.revision == 4 && guideFeeds.first?.checked == checked)
        let manual = Task { await refreshGuide(id: 1) }
        let downloading = await waitForImport("9")
        let suspended = ContinuousClock.now
        suspendViewing()
        let completed = await manual.value
        check("exit cancels manual download and releases page", downloading && !completed &&
              ContinuousClock.now - suspended < .seconds(2) && !importingGuide && guidePage == nil &&
              guideFeeds.first?.revision == 4 && guideFeeds.first?.checked == checked)
        schedule.setActive(true, model: self)
        let retried = await refreshGuide(id: 1)
        check("manual retry commits after exit", retried && guideFeeds.first?.revision == 5 &&
              guideFeeds.first?.failed == false)
        schedule.setBrowsing(false)
        if let support = try? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true) {
            try? results.joined(separator: "\n").write(to: support.appending(path: "refresh-result.txt"), atomically: true, encoding: .utf8)
        }
    }
}
#endif
