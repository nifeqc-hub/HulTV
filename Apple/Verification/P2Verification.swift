#if DEBUG
import Foundation

extension LibraryModel {
    func verifyP2(base: String) async {
        var record: [String] = []
        func check(_ label: String, _ passed: Bool) {
            record.append("\(passed ? "PASS" : "FAIL") \(label)")
        }
        let source = SourceCredential(address: base + "/p2.m3u", username: "", password: "")
        let added = await saveSource(slot: 1, name: "P2 M3U", namespace: "fixture", kind: .m3u, credential: source)
        check("M3U subscription saved through Keychain", added)
        if let current = sources.first(where: { $0.slot == 1 }),
           let channel = channels.first(where: { $0.name == "Fixture News" }) {
            select(channel)
            let deadline = ContinuousClock.now + .seconds(12)
            while status != .playing && ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(100))
            }
            check("M3U decoded output", status == .playing)
            let currentItem = media.player.currentItem
            let prior = (try? request(["kind": "subscription", "slot": 1]))?.subscription?.revision
            await refresh(current)
            let revision = (try? request(["kind": "subscription", "slot": 1]))?.subscription?.revision
            check("conditional refresh preserved current playback", status == .playing && currentItem != nil
                  && media.player.currentItem === currentItem && prior.map { $0 + 1 } == revision)

            await refresh(current)
            check("bad refresh preserved directory and playback", sourceErrors[1] != nil
                  && channelIndex[channel.id] != nil && media.player.currentItem === currentItem)
            action(["kind": "favorite", "id": channel.id, "enabled": true])
            action(["kind": "createGroup", "name": "Fixture Favorites"])
            action(["kind": "setMember", "name": "Fixture Favorites", "id": channel.id, "enabled": true])
            await loadRulePreview(address: base + "/p2-rules.json")
            if let rulePreview { action(["kind": "installRules", "token": rulePreview.token]) }
            let renamed = channelPage("fixture renamed", offset: 0)?.ids.first
            check("rule preview, search, raw library and personal facts", renamed == "rule:fixture-news"
                  && personal.favorites.contains(renamed ?? "") && personal.last_channel == renamed
                  && personal.groups.contains { $0.channels.contains(renamed ?? "") }
                  && rawChannels.contains { $0.name == "Fixture News" })
            stop()
        } else {
            record.append("FAIL M3U catalog: \(sourceErrors[1] ?? "empty")")
        }
        let xtream = SourceCredential(address: base, username: "fixture-user", password: "fixture-secret")
        let loggedIn = await saveSource(slot: 2, name: "P2 Xtream", namespace: "", kind: .xtream, credential: xtream)
        check("Xtream authentication and live catalog", loggedIn)
        if let channel = channels.first(where: { $0.name == "Fixture Sports" }) {
            select(channel)
            let deadline = ContinuousClock.now + .seconds(12)
            while status != .playing && ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(100))
            }
            check("Xtream playback using credential reference", status == .playing)
            stop()
        } else {
            record.append("FAIL Xtream catalog: \(sourceErrors[2] ?? "empty")")
        }
        if let broken = channels.first(where: { $0.name == "Fixture Broken" }) {
            select(broken)
            let deadline = ContinuousClock.now + .seconds(13)
            while ContinuousClock.now < deadline {
                if case .failed = status { break }
                try? await Task.sleep(for: .milliseconds(100))
            }
            if case .failed = status { check("Xtream media failure surfaced", true) }
            else { check("Xtream media failure surfaced", false) }
            stop()
        } else {
            check("Xtream media failure surfaced", false)
        }
        let rejected = await saveSource(slot: 2, name: "Invalid", namespace: "", kind: .xtream,
                                        credential: SourceCredential(address: base, username: "fixture-user", password: "invalid"))
        check("failed Xtream edit retained prior source", !rejected && sources.contains { $0.slot == 2 && $0.name == "P2 Xtream" })

        if let url = URL(string: base + "/p2-large.m3u"),
           let response = try? await SourceDownload.fetch(url),
           let playlist = response.text {
            let start = DispatchTime.now().uptimeNanoseconds
            let imported = try? request(["kind": "import", "slot": 3, "name": "Large fixture", "namespace": "", "text": playlist,
                                         "base": url.absoluteString])
            if let imported { apply(imported) }
            let milliseconds = (DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
            let found = channels.count >= 12_000
            check("2000 additional entries publish in \(milliseconds) ms", found && milliseconds <= 2_000)
            var delays: [UInt64] = []
            var matched = true
            for index in 0..<20 {
                let start = DispatchTime.now().uptimeNanoseconds
                if channelPage("Benchmark \(index)", offset: 0)?.ids.isEmpty != false { matched = false }
                delays.append((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)
            }
            let p95 = delays.sorted()[18]
            check("12000-entry search P95 \(p95) ms", found && matched && p95 <= 200)
        } else {
            record.append("FAIL benchmark fixture")
        }

        #if targetEnvironment(simulator)
        if ProcessInfo.processInfo.arguments.contains("--verify-backup") { verifyBackup(check) }
        #endif
        let result = record.joined(separator: "\n")
        if let support = try? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true) {
            try? result.write(to: support.appending(path: "p2-result.txt"), atomically: true, encoding: .utf8)
        }
    }

    #if targetEnvironment(simulator)
    private func verifyBackup(_ check: (String, Bool) -> Void) {
        let file = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: file) }
        do {
            let reply = try request(["kind": "createBackup", "compact": false, "created": 777])
            guard let doc = reply.backup_document else { throw IPTVError.core("invalidBackup") }
            try BackupFile.write(doc, to: file)
            let text = try BackupFile.read(file)
            check("backup excludes media URLs, secrets and validators",
                  text == doc && !text.contains("://") && !text.contains("fixture-secret") &&
                  !text.contains("fixture-user") && !text.contains("credential_ref") && !text.contains("etag"))
            var bytes = try Data(contentsOf: file)
            bytes[0] ^= 1
            try bytes.write(to: file, options: .atomic)
            check("damaged local checksum rejected", (try? BackupFile.read(file)) == nil)
            let count = channels.count
            guard let preview = try inspectBackup(text) else { throw IPTVError.core("invalidBackup") }
            check("M3U and Xtream retain Keychain links", preview.sources == 2 && preview.pending == 0 &&
                  preview.channels == 1 && preview.groups == 1 && !preview.compact)
            try restore(preview)
            check("restore retains one-time imports and favourites", channels.count == count &&
                  personal.favorites.contains("rule:fixture-news") && sources.count == 3)
            // A new, deliberately nonexistent reference belongs only to this synthetic slot.
            let update: [String: Any] = ["slot": 4, "name": "Missing", "namespace": "", "kind": "m3u",
                "credential_ref": UUID().uuidString, "expected_revision": 0, "checked_at": 1,
                "body": "#EXTM3U\n#EXTINF:-1,Missing\nhttps://example.invalid/test"]
            apply(try request(["kind": "commitSource", "update": update]))
            guard let more = try request(["kind": "createBackup", "compact": true, "created": 778]).backup_document,
                  let pending = try inspectBackup(more) else { throw IPTVError.core("invalidBackup") }
            try restore(pending)
            check("missing Keychain entry becomes pending", pending.pending == 1 &&
                  sources.contains { $0.slot == 4 && $0.needsCredentials } && channels.count == count)
            guard let earlier = try inspectBackup(text) else { throw IPTVError.core("invalidBackup") }
            try restore(earlier)
            check("repeat restore removes only extra subscription", earlier.removed == 1 &&
                  sources.count == 3 && channels.count == count)
        } catch { check("backup round trip", false) }
    }
    #endif
}
#endif

#if DEBUG && targetEnvironment(simulator)
extension LibraryModel {
    func verifyLiveProviders(base: String) async {
        if ProcessInfo.processInfo.environment["TVL_BOXCAST_TEST_ORIGIN"] != nil {
            await verifyBoxCast(base: base)
            return
        }
        var results: [String] = []
        let report = URL.cachesDirectory.appending(path: "live-providers-qa.txt")
        func check(_ label: String, _ pass: Bool) {
            results.append("\(pass ? "PASS" : "FAIL") \(label)")
            try? results.joined(separator: "\n").write(to: report, atomically: true, encoding: .utf8)
        }
        let tvh = SourceCredential(address: base + "/tvh", username: "viewer", password: "fixture-only",
                                   liveInput: .tvheadend)
        let invalid = SourceCredential(address: tvh.address, username: tvh.username, password: "wrong",
                                       liveInput: .tvheadend)
        let rejected = await testSource(slot: 201, kind: .m3u, credential: invalid)
        check("Tvheadend rejected wrong credentials", rejected == nil && sourceErrors[201] == "source.tvheadendLogin")
        let preview = await testSource(slot: 201, kind: .m3u, credential: tvh)
        check("Tvheadend authenticates and previews two enabled channels over three pages", preview?.count == 2)
        let saved = await saveSource(slot: 201, name: "Tvheadend fixture", namespace: "",
                                     kind: .m3u, credential: tvh, preloaded: preview)
        check("Tvheadend saved in catalog and Keychain", saved && sourceCredential(slot: 201) == tvh
              && sources.first(where: { $0.slot == 201 })?.channel_count == 2)
        check("Tvheadend disabled channel excluded", !channels.contains(where: { $0.name == "Tvheadend Disabled" }))

        for (name, seconds) in [("Tvheadend One", 25), ("Tvheadend Two", 12)] {
            guard let channel = channels.first(where: { $0.name == name }) else {
                check("\(name) present", false)
                continue
            }
            select(channel)
            let deadline = ContinuousClock.now + .seconds(20)
            while status != .playing && ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(100))
            }
            let decoded = status == .playing && selection?.id == channel.id && activeEngine == .tvEngine
            guard decoded else { check("\(name) decoded", false); continue }
            let start = media.enginePlayer.currentTime
            let frames = media.enginePlayer.displayedVideoFrames
            var playing = true
            for _ in 0..<(seconds * 2) {
                try? await Task.sleep(for: .milliseconds(500))
                playing = playing && status == .playing && selection?.id == channel.id
            }
            let elapsed = media.enginePlayer.currentTime - start
            check("\(name) decoded and sustained \(seconds)s",
                  playing && elapsed >= Double(seconds) * 0.9 && media.enginePlayer.displayedVideoFrames > frames)
        }
        stop()
        if let source = sources.first(where: { $0.slot == 201 }) {
            let before = try? request(["kind": "subscription", "slot": 201]).subscription?.revision
            await refresh(source)
            let after = try? request(["kind": "subscription", "slot": 201]).subscription?.revision
            check("Tvheadend refresh uses the authenticated API", before.map { $0 + 1 } == after && sourceErrors[201] == nil)
        }
        if let url = URL(string: base + "/tvh/status"),
           let state = try? await SourceDownload.fetch(url),
           let json = try? JSONSerialization.jsonObject(with: Data((state.text ?? "").utf8)) as? [String: Int] {
            check("Selecting two channels used distinct tickets on the configured origin", json["streamed"] == 2)
        } else {
            check("Fixture reports the tickets used during playback", false)
        }
    }

    private func verifyBoxCast(base: String) async {
        let report = URL.cachesDirectory.appending(path: "boxcast-qa.txt")
        var results: [String] = []
        func check(_ label: String, _ passed: Bool) {
            results.append("\(passed ? "PASS" : "FAIL") \(label)")
            try? results.joined(separator: "\n").write(to: report, atomically: true, encoding: .utf8)
        }
        let credential = SourceCredential(address: "partner-fixture", username: "", password: "",
                                          liveInput: .boxCast, liveChannelName: "BoxCast fixture channel")
        let preview = await testSource(slot: 203, kind: .m3u, credential: credential)
        check("BoxCast previews the authorized channel while off air", preview?.count == 1)
        let saved = await saveSource(slot: 203, name: "BoxCast fixture", namespace: "", kind: .m3u,
                                     credential: credential, preloaded: preview)
        check("BoxCast retains the channel and its credential", saved && sourceCredential(slot: 203) == credential)
        let catalogURL = "https://api.boxcast.com/channels/partner-fixture"
        do {
            _ = try await BoxCastLive.playableURL(catalogURL, credential: credential)
            check("BoxCast reports off air before a live event starts", false)
        } catch {
            check("BoxCast reports off air before a live event starts",
                  (error as? IPTVError)?.message == "source.boxCastOffAir")
        }
        guard let control = URL(string: base + "/boxcast-test/go-live"),
              (try? await SourceDownload.fetch(control)) != nil,
              let channel = channels.first(where: { $0.name == "BoxCast fixture channel" }) else {
            check("BoxCast fixture is ready to tune", false)
            return
        }
        let now = Int64(Date.now.timeIntervalSince1970)
        let guide = try? await channelSchedule(channel.id, at: now)
        let compact = try? await channelSchedule(channel.id, at: now, compact: true)
        check("BoxCast guide shows public current and upcoming programmes",
              guide?.rows.map(\.title) == ["Live studio & guests", "Next live event", "Evening live event"])
        check("BoxCast playback guide resolves now and next using publisher times",
              compact?.rows.map(\.title) == ["Live studio & guests", "Next live event"]
              && compact?.current == compact?.rows.first?.id && compact?.next == compact?.rows.last?.id
              && compact?.rows.first?.description == "From the publisher")
        if let start = guide?.rows.last?.start {
            let later = try? await channelSchedule(channel.id, at: start, compact: true)
            check("BoxCast guide recomputes the current programme at the next boundary",
                  later?.rows.map(\.title) == ["Evening live event"] && later?.current == later?.rows.first?.id)
        } else {
            check("BoxCast guide has a valid upcoming programme boundary", false)
        }
        select(channel)
        let deadline = ContinuousClock.now + .seconds(20)
        while status != .playing && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(100))
        }
        let decoded = status == .playing && selection?.id == channel.id && activeEngine == .tvEngine
        check("BoxCast selects the current broadcast through the channel catalog", decoded)
        if decoded {
            let start = media.enginePlayer.currentTime
            let frames = media.enginePlayer.displayedVideoFrames
            var playing = true
            for _ in 0..<40 {
                try? await Task.sleep(for: .milliseconds(500))
                playing = playing && status == .playing && selection?.id == channel.id
            }
            check("BoxCast continued playing for 20 seconds",
                  playing && media.enginePlayer.currentTime - start >= 18 && media.enginePlayer.displayedVideoFrames > frames)
        }
        stop()
        if let url = URL(string: base + "/boxcast-test/views"),
           let text = (try? await SourceDownload.fetch(url))?.text,
           let views = try? JSONDecoder().decode([String].self, from: Data(text.utf8)) {
            check("BoxCast skips ticketed and private events and rejects recorded playback",
                  views == ["finished", "authorized-live"])
        } else {
            check("BoxCast fixture reports requested events", false)
        }
    }

    func verifyLiveInputs(base: String, publicStream: String) async {
        var lines: [String] = []
        let report = URL.cachesDirectory.appending(path: "live-inputs-qa.txt")
        func writeReport() {
            try? lines.joined(separator: "\n").write(to: report, atomically: true, encoding: .utf8)
        }
        func check(_ label: String, _ passed: Bool) {
            lines.append("\(passed ? "PASS" : "FAIL") \(label)")
            writeReport()
        }
        func verify(_ mode: LiveSourceInput, at slot: Int, address: String,
                    name: String, channelName: String, seconds: Int) async {
            let credential = SourceCredential(address: address, username: "", password: "",
                                              liveInput: mode == .m3u ? nil : mode,
                                              liveChannelName: mode == .direct ? channelName : nil)
            let preview = await testSource(slot: slot, kind: .m3u, credential: credential)
            check("\(mode) inspect yields one channel", preview?.count == 1)
            let saved = await saveSource(slot: slot, name: name, namespace: "",
                                         kind: .m3u, credential: credential, preloaded: preview)
            check("\(mode) source saved", saved && sourceCredential(slot: slot) == credential)
            guard saved, let channel = channels.first(where: { $0.name == channelName }) else {
                lines.append("detail: \(sourceErrors[slot] ?? "channel missing")")
                writeReport()
                return
            }
            check("\(mode) source catalog excludes fragments / protected channels",
                  sources.first(where: { $0.slot == slot })?.channel_count == 1)
            select(channel)
            let timeout = ContinuousClock.now + .seconds(45)
            while status != .playing, ContinuousClock.now < timeout {
                try? await Task.sleep(for: .milliseconds(100))
            }
            check("\(mode) selected channel decodes (\(activeEngine.rawValue))",
                  status == .playing && selection?.id == channel.id)
            if status == .playing {
                func clock() -> Double {
                    activeEngine == .tvEngine ? media.enginePlayer.currentTime : media.player.currentTime().seconds
                }
                let start = clock()
                let engine = activeEngine
                let initialFrames = engine == .tvEngine ? media.enginePlayer.displayedVideoFrames : 0
                var continuous = true
                for _ in 0..<(seconds * 2) {
                    try? await Task.sleep(for: .milliseconds(500))
                    let rendering = engine == .tvEngine ? media.enginePlayer.state == .playing
                        : media.player.timeControlStatus == .playing
                    continuous = continuous && status == .playing && activeEngine == engine
                        && selection?.id == channel.id && rendering
                }
                let advanced = clock() - start
                let framesAdvanced = engine != .tvEngine || media.enginePlayer.displayedVideoFrames > initialFrames
                check("\(mode) \(seconds)s window, clock advanced \(String(format: "%.1f", advanced))s",
                      continuous && framesAdvanced && advanced >= Double(seconds) * 0.90)
            } else {
                lines.append("detail: \(status)")
                lines.append(contentsOf: playbackTrace.suffix(12))
            }
        }
        writeReport()
        await verify(.direct, at: 101, address: publicStream, name: "Direct fixture", channelName: "Direct public test", seconds: 60)
        await verify(.m3u, at: 102, address: base + "/channels.m3u", name: "List fixture", channelName: "List public test", seconds: 60)
        let tunerAddress = base.hasPrefix("http://") ? String(base.dropFirst("http://".count)) : base
        await verify(.hdHomeRun, at: 103, address: tunerAddress, name: "Tuner fixture", channelName: "Simulated HDHomeRun", seconds: 25)
        if let tuner = sources.first(where: { $0.slot == 103 }) {
            let before = try? request(["kind": "subscription", "slot": 103]).subscription?.revision
            await refresh(tuner)
            let after = try? request(["kind": "subscription", "slot": 103]).subscription?.revision
            check("HDHomeRun refresh uses lineup adapter", before.map { $0 + 1 } == after && sourceErrors[103] == nil)
        }
        stop()
        let relative = SourceCredential(address: base + "/redirect-playlist", username: "", password: "")
        let relativePreview = await testSource(slot: 104, kind: .m3u, credential: relative)
        check("M3U preview resolves a relative channel against the redirected list", relativePreview?.count == 1)
        let hls = SourceCredential(address: base + "/live.m3u8", username: "", password: "")
        let hlsPreview = await testSource(slot: 105, kind: .m3u, credential: hls)
        check("HLS manifest rejected as a channel list", hlsPreview == nil && sourceErrors[105] != nil)
        writeReport()
    }

    #if targetEnvironment(simulator)
    func exerciseAppReviewSample(base: String) async {
        let report = URL.cachesDirectory.appending(path: "app-review-qa.txt")
        let requireTVEngine = ProcessInfo.processInfo.environment["HULTV_VERIFY_TVE_ONLY"] == "1"
        var lines: [String] = []
        func record(_ line: String) {
            lines.append(line)
            try? (lines.joined(separator: "\n") + "\n").write(to: report, atomically: true, encoding: .utf8)
        }
        func check(_ label: String, _ passed: Bool) {
            record("\(passed ? "PASS" : "FAIL") \(label)")
        }
        func wait(_ seconds: Int, until condition: () -> Bool) async -> Bool {
            let deadline = ContinuousClock.now + .seconds(seconds)
            while !condition(), ContinuousClock.now < deadline, !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(100))
            }
            return condition()
        }
        func time() -> Double {
            activeEngine == .tvEngine ? media.enginePlayer.currentTime : media.player.currentTime().seconds
        }
        func rendering(_ channel: Channel) -> Bool {
            guard status == .playing, selection?.id == channel.id else { return false }
            return activeEngine == .tvEngine ? media.enginePlayer.state == .playing
                : media.player.timeControlStatus == .playing
        }
        func renderingNewSelection(_ channel: Channel, after previousGeneration: UInt64) -> Bool {
            guard rendering(channel), time().isFinite else { return false }
            if activeEngine != .tvEngine { return !requireTVEngine }
            let player = media.enginePlayer
            return player.sessionGeneration != previousGeneration
                && player.presentation == .playing && player.displayedVideoFrames > 0
        }
        func verifyVideo(_ channel: Channel, after previousGeneration: UInt64) async {
            let started = await wait(40) { renderingNewSelection(channel, after: previousGeneration) }
            guard started else {
                check("playback of \(channel.name)", false)
                playbackTrace.suffix(8).forEach(record)
                return
            }
            let engine = activeEngine
            let begin = time()
            let frames = media.enginePlayer.displayedVideoFrames
            var playing = true
            for _ in 0..<20 {
                try? await Task.sleep(for: .milliseconds(500))
                playing = playing && rendering(channel) && activeEngine == engine
            }
            let delta = time() - begin
            check("\(channel.name) decoded for 10 s (\(engine.rawValue), clock +\(String(format: "%.2f", delta)) s)",
                  playing && delta >= 9 && (engine != .tvEngine || media.enginePlayer.displayedVideoFrames > frames))
        }

        record("Starting App Review sample exercise")
        defer { stop(); record("Finished App Review sample exercise") }
        let slot = 191
        let credential = SourceCredential(address: base + "/review.m3u", username: "", password: "")
        let preview = await testSource(slot: slot, kind: .m3u, credential: credential)
        check("M3U URL previews exactly two channels", preview?.count == 2)
        let saved = await saveSource(slot: slot, name: "App Review Live", namespace: "", kind: .m3u,
                                     credential: credential, preloaded: preview)
        check("M3U URL saved with two channels", saved && sources.first { $0.slot == slot }?.channel_count == 2)
        guard saved else {
            record(sourceErrors[slot] ?? "No source saved")
            return
        }
        let directory = originalDirectory()
        let groups = directory.regions[.source, default: []].filter { $0.slot == slot }
            .flatMap { directory.providers[$0, default: []] }
        let members = Dictionary(uniqueKeysWithValues: groups.map { group in
            (group.provider, directory.rows[group, default: []].map { directory.raw[$0].name })
        })
        check("original source groups Studio and Events", members == ["Studio": ["Review Studio"], "Events": ["Review Events"]])
        let reviewChannels = directory.raw.filter { ["Review Studio", "Review Events"].contains($0.name) }
        guard reviewChannels.count == 2 else { check("two review channels available", false); return }
        let first = reviewChannels[0]
        let second = reviewChannels[1]

        await syncSourceGuides()
        let guideReady = await wait(20) {
            reviewChannels.allSatisfy { channel in
                let guide = channelGuide(channel.canonical_id ?? channel.id)
                return guide?.current != nil && guide?.next != nil
            }
        }
        check("playlist automatically imports XMLTV and binds both channels", guideReady)
        for channel in reviewChannels {
            let now = Int64(Date.now.timeIntervalSince1970)
            let guide = try? await channelSchedule(channel.canonical_id ?? channel.id, at: now, compact: true)
            let current = guide?.rows.first { $0.id == guide?.current }
            let next = guide?.rows.first { $0.id == guide?.next }
            check("\(channel.name) guide shows current and next programmes",
                  current?.title.hasPrefix(channel.name) == true && current?.live == true
                  && next?.title.hasPrefix(channel.name) == true && next?.start == current?.stop)
        }

        let beforeFirst = media.enginePlayer.sessionGeneration
        select(first)
        await verifyVideo(first, after: beforeFirst)
        let beforeSecond = media.enginePlayer.sessionGeneration
        adjacent(1)
        check("next-channel action selects \(second.name)", selection?.id == second.id)
        await verifyVideo(second, after: beforeSecond)
        let beforeReturn = media.enginePlayer.sessionGeneration
        adjacent(-1)
        let returned = await wait(40) { renderingNewSelection(first, after: beforeReturn) }
        check("previous-channel action returns to playing \(first.name)", returned)
        let captions = media.captions
        captions.setFeatureEnabled(true, translating: false)
        captions.enableSubtitles()
        let expectedCaption = first.name + " — English test captions"
        let shown = await wait(25) {
            rendering(first) && captions.standaloneActive && captions.rows.contains { $0.body == expectedCaption }
        }
        check("English HLS WebVTT text reaches the playback overlay (\(activeEngine.rawValue))", shown)
        if !shown { record("Discovered subtitles: \(captions.names); selected: \(String(describing: captions.selected))") }
    }
    #endif
}
#endif
