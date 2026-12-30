#if DEBUG && targetEnvironment(simulator)
import Foundation
import AVFoundation
import Speech

private actor DelayedCaptionReply {
    private(set) var started = 0
    private(set) var completed = 0
    private let delay: Duration

    init(delay: Duration) { self.delay = delay }

    func translate() async -> String {
        started += 1
        // A provider may finish after the host has cancelled its request.
        await Task.detached { [delay] in try? await Task.sleep(for: delay) }.value
        completed += 1
        return "Expired translation from previous channel"
    }
}

extension LibraryModel {
    func verifyAppleTextTranslation() async {
        let report = URL.cachesDirectory.appending(path: "apple-text-translation.txt")
        let captions = media.captions
        let requireEngine = ProcessInfo.processInfo.arguments.contains("--require-tvengine")
        var lines: [String] = []
        func record(_ label: String) {
            lines.append(label)
            try? (lines.joined(separator: "\n") + "\n").write(to: report, atomically: true, encoding: .utf8)
        }
        func check(_ label: String, _ ok: Bool) { record("\(ok ? "PASS" : "FAIL") \(label)") }
        func wait(_ seconds: Int, until condition: () async -> Bool) async -> Bool {
            let deadline = ContinuousClock.now + .seconds(seconds)
            while !Task.isCancelled && ContinuousClock.now < deadline {
                if await condition() { return true }
                try? await Task.sleep(for: .milliseconds(25))
            }
            return await condition()
        }
        func playing(_ channel: Channel) -> Bool {
            status == .playing && selection?.id == channel.id
        }
        func measurePlayback(_ channel: Channel, from start: Double, frames: UInt64,
                             until predicate: () -> Bool) async {
            var stayedOnEngine = true
            let engine = media.enginePlayer
            let ended = await wait(18) {
                stayedOnEngine = stayedOnEngine && playing(channel) && activeEngine == .tvEngine
                let checked = predicate()
                return !stayedOnEngine || (engine.currentTime - start >= 15 && checked)
            }
            let delta = engine.currentTime - start
            let displayed = engine.displayedVideoFrames - min(frames, engine.displayedVideoFrames)
            check("TVEngine continuous playback \(channel.name), \(String(format: "%.2f", delta)) s, \(displayed) additional frames",
                  ended && stayedOnEngine && displayed > 0)
        }
        func hasHan(_ text: String) -> Bool {
            text.unicodeScalars.contains { (0x3400...0x9fff).contains($0.value) }
        }
        func text() -> String { captions.rows.map(\.body).joined(separator: "\n") }
        record("Apple HLS text-track verification")
        defer {
            if captions.diagnosticRunning { captions.finishDiagnostics() }
            stop()
            record("Finished")
        }
        let base = "https://devstreaming-cdn.apple.com/videos/streaming/examples/"
        let samples = [
            ("Apple Bip Bop 16:9", "bipbop_16x9/bipbop_16x9_variant.m3u8"),
            ("Apple Advanced fMP4", "img_bipbop_adv_example_fmp4/master.m3u8"),
        ]
        for (index, sample) in samples.enumerated() {
            let credential = SourceCredential(address: base + sample.1, username: "", password: "",
                                              liveInput: .direct, liveChannelName: sample.0)
            let stored = await saveSource(slot: 195 + index, name: sample.0, namespace: "", kind: .m3u,
                                          credential: credential)
            check("import \(sample.0)", stored)
            if !stored { return }
        }
        guard let first = channels.first(where: { $0.name == samples[0].0 }),
              let second = channels.first(where: { $0.name == samples[1].0 }) else {
            check("two Apple sample channels available", false)
            return
        }
        captions.setFeatureEnabled(true, translating: false)
        captions.setFeatureEnabled(true, translating: true)
        captions.setLanguage("en", translating: false)
        captions.setLanguage("zh-Hans", translating: true)
        captions.setOrder(0)
        captions.setMode(1)
        select(first)
        guard await wait(40, until: { playing(first) }) else {
            check("first Apple stream playing", false)
            playbackTrace.suffix(12).forEach(record)
            return
        }
        record("First playback engine: \(activeEngine.rawValue)")
        if requireEngine {
            let rendered = activeEngine == .tvEngine && media.enginePlayer.displayedVideoFrames > 0
            check("TVEngine first frame \(first.name)", rendered)
            if !rendered { playbackTrace.suffix(12).forEach(record); return }
        }
        let firstStart = media.enginePlayer.currentTime
        let firstFrames = media.enginePlayer.displayedVideoFrames
        captions.discover()
        guard await wait(15, until: { !captions.names.isEmpty }) else {
            check("Apple subtitle renditions discovered", false)
            return
        }
        record("Discovered renditions: \(captions.names.joined(separator: ", "))")
        captions.startDiagnostics(duration: .seconds(300))
        captions.startTranslation()
        guard captions.translation.active else {
            check("configured offline translation", false)
            return
        }
        record("Production translation backend: \(captions.translation.connection?.backend.rawValue ?? "unknown")")
        var translatedCues = Set<String>()
        var firstStayedOnEngine = true
        _ = await wait(28) {
            firstStayedOnEngine = firstStayedOnEngine && playing(first) && activeEngine == .tvEngine
            let value = text()
            if hasHan(value) { translatedCues.insert(value) }
            return translatedCues.count >= 8
        }
        check("English text translated into Chinese (\(translatedCues.count) distinct captions)", !translatedCues.isEmpty)
        check("translation used the text track", captions.selected != nil && captions.speechLanguage == nil)
        if requireEngine {
            check("TVEngine remained active during first translation window", firstStayedOnEngine)
            await measurePlayback(first, from: firstStart, frames: firstFrames) { true }
        }

        let delayed = DelayedCaptionReply(delay: requireEngine ? .seconds(3) : .milliseconds(1_100))
        captions.translation.configure(target: "zh-Hans", fallback: true) { _, _, _ in await delayed.translate() }
        captions.enable()
        let expired = "Expired translation from previous channel"
        var originals = Set<String>()
        var stale = false
        let slowed = await wait(18) {
            let value = text()
            stale = stale || value.contains(expired)
            if value.lowercased().contains("english subtitle") { originals.insert(value) }
            let completed = await delayed.completed
            return completed > 0 && originals.count >= 2
        }
        check("late response preserves original cues and discards expired translation", slowed && !stale)

        let switching = DelayedCaptionReply(delay: .seconds(3))
        captions.translation.configure(target: "zh-Hans", fallback: true) { _, _, _ in await switching.translate() }
        captions.enable()
        let pending = await wait(18) {
            let started = await switching.started
            let completed = await switching.completed
            return started > completed && text().lowercased().contains("english subtitle")
        }
        check("old channel provider request is in flight before switch", pending)
        select(second)
        check("old caption clears when switching", captions.rows.isEmpty)
        let secondPlaying = await wait(40) { playing(second) }
        check("second Apple stream playing", secondPlaying)
        guard secondPlaying else { playbackTrace.suffix(12).forEach(record); return }
        record("Second playback engine: \(activeEngine.rawValue)")
        if requireEngine {
            let rendered = activeEngine == .tvEngine && media.enginePlayer.displayedVideoFrames > 0
            check("TVEngine first frame \(second.name)", rendered)
            if !rendered { playbackTrace.suffix(12).forEach(record); return }
        }
        let secondStart = media.enginePlayer.currentTime
        let secondFrames = media.enginePlayer.displayedVideoFrames
        captions.setLanguage("en", translating: false)
        captions.setLanguage("zh-Hans", translating: true)
        captions.startTranslation()
        var wrongChannel = false
        let clean = await wait(12) {
            let value = text()
            wrongChannel = wrongChannel || value.contains(expired) || value.lowercased().contains("english subtitle")
            let completed = await switching.completed
            return completed > 0 && !value.isEmpty
        }
        check("old request completes without replacing the new channel captions", pending && clean && !wrongChannel)
        if requireEngine {
            var secondTranslated = hasHan(text())
            await measurePlayback(second, from: secondStart, frames: secondFrames) {
                let value = text()
                wrongChannel = wrongChannel || value.contains(expired) || value.lowercased().contains("english subtitle")
                secondTranslated = secondTranslated || hasHan(value)
                return true
            }
            check("second TVEngine text track translated without old-channel captions", secondTranslated && !wrongChannel)
        }
    }
}

extension LibraryModel {
    func verifyWatch() async {
        var results: [String] = []
        func check(_ label: String, _ ok: Bool) { results.append((ok ? "PASS " : "FAIL ") + label) }
        func wait(_ matches: () -> Bool) async -> Bool {
            let deadline = ContinuousClock.now + .seconds(30)
            while !Task.isCancelled && ContinuousClock.now < deadline {
                if matches() { return true }
                try? await Task.sleep(for: .milliseconds(100))
            }
            return matches()
        }
        func playing(_ channel: Channel, _ slot: Int) async -> Bool {
            await wait { selection?.id == channel.id && status == .playing && activeProgrammeSource == slot }
        }
        func failed() -> Bool {
            if case .failed = status { return true }
            return false
        }
        defer {
            stop()
            check("stopped and detached", media.cleared && status == .idle)
            let output = (results + playbackTrace).joined(separator: "\n") + "\n"
            try? output.write(to: URL.documentsDirectory.appending(path: "watch.txt"), atomically: true, encoding: .utf8)
        }
        loadGuideFeeds()
        guard sources.isEmpty && guideFeeds.isEmpty else { check("requires empty simulator", false); return }
        let base = "http://127.0.0.1:18767/"
        for (slot, name) in [(1, "primary"), (2, "backup")] {
            let ok = await importSnapshot(slot: slot, name: name, namespace: "fixture", address: base + name + ".m3u")
            check("import " + name, ok)
        }
        let guide = await addGuide(name: "Fixture", namespace: "fixture", address: base + "guide.xml.gz")
        check("four merged channels and XMLTV", guide && channels.count == 4 && channels.allSatisfy { $0.line_count == 2 })
        func path(_ name: String) -> Channel? { channels.first { $0.name == "Path " + name } }
        guard let a = path("A"), let b = path("B"), let c = path("C"), let d = path("D")
        else { check("channel IDs", false); return }
        setPlaybackActive(false)
        select(a)
        let moving = await wait { media.player.timeControlStatus == .playing }
        try? await Task.sleep(for: .milliseconds(450))
        check("muted preview without history", moving && media.player.isMuted &&
              status == .preparing && personal.last_channel == nil)
        setPlaybackActive(true)
        check("A primary", await playing(a, 1) && !media.player.isMuted)
        check("first output updates history", personal.last_channel == a.id)
        trimPreviews()
        check("memory trim preserves output", await playing(a, 1))
        for cycle in 1...3 {
            suspendViewing()
            setPlaybackActive(true)
            schedule.setActive(true, model: self)
            try? await Task.sleep(for: .milliseconds(250))
            check("suspended \(cycle)", selection == nil && media.cleared && status == .idle && personal.last_channel == a.id)
            select(b)
        }
        suspendViewing()
        setPlaybackActive(true)
        schedule.setActive(true, model: self)
        try? await Task.sleep(for: .milliseconds(500))
        check("late start discarded", media.cleared && selection == nil && personal.last_channel == a.id)
        var expired = false
        check("resume preview", previewLastChannel { expired = true })
        try? await Task.sleep(for: .milliseconds(3300))
        check("inactive deadline releases item", expired && media.cleared && selection == nil)
        expired = false
        check("second preview", previewLastChannel { expired = true })
        cancelPreview()
        setPlaybackActive(true)
        check("cancel before activation", media.cleared && selection == nil)
        setPlaybackActive(false)
        select(c)
        try? await Task.sleep(for: .seconds(1))
        check("inactive failure does not switch", activeProgrammeSource == 1 && status == .preparing)
        setPlaybackActive(true)
        check("active failure exhausts lines", await wait { failed() })
        stop()
        check("preview for activation", previewLastChannel { expired = true })
        setPlaybackActive(true)
        check("active resume", await playing(a, 1))
        try? await Task.sleep(for: .milliseconds(3100))
        check("old deadline cannot stop playback", !expired && status == .playing)
        do {
            try switchSource(channel: a, slot: 2)
            check("A manual backup", await playing(a, 2))
            let item = media.player.currentItem
            try switchSource(channel: a, slot: 2)
            check("same source keeps item", item != nil && media.player.currentItem === item)
            let recent = await wait {
                guard let folder = ShelfCard.folder else { return false }
                return ShelfCard.read(at: folder).contains { self.shelf?.channel(for: $0.action) == a.id }
            }
            if recent, let folder = ShelfCard.folder,
               let card = ShelfCard.read(at: folder).first(where: { shelf?.channel(for: $0.action) == a.id }) {
                let duplicate = openRecent(card.action)
                let unknown = openRecent(ShelfCard(key: UUID(), title: "Missing", poster: UUID()).action)
                check("duplicate and expired shelf links keep item", duplicate && !unknown && media.player.currentItem === item)
            } else { check("recent publication", false) }
            let regroup = #"{"version":1,"id":"regroup","name":"Test","rules":[{"field":"channelId","equals":"A","target":{"key":"regroup","name":"Regrouped","group":"Test"}}]}"#
            guard let token = try request(["kind": "previewRules", "text": regroup]).preview?.token else {
                check("regroup preview", false)
                return
            }
            apply(try request(["kind": "installRules", "token": token]))
            check("regroup keeps native item", selection?.id == "rule:regroup" && media.player.currentItem === item && status == .playing)
            apply(try request(["kind": "removeRules", "id": "regroup"]))
            check("undo regroup keeps native item", selection?.id == a.id && media.player.currentItem === item && status == .playing)
            loadProgrammes(text: "Cup")
            await waitForProgrammeRead()
            guard let page = guidePage, page.programmes.count == 1, let cup = page.programmes.first,
                  cup.channels.count == 2, let choice = cup.channels.first(where: { $0.id == b.id })
            else { check("Cup choices", false); return }
            check("browsing keeps item", media.player.currentItem === item)
            check("Cup selects B", selectProgramme(token: page.token, programme: cup.id, choice: choice))
            check("B fallback", await playing(b, 2))
            try switchSource(channel: b, slot: 1)
            check("B manual failure recovers", await playing(b, 2))
            loadProgrammes(text: "Offline")
            await waitForProgrammeRead()
            guard let next = guidePage, let offline = next.programmes.first, let target = offline.channels.first,
                  target.id == c.id else { check("Offline choice", false); return }
            check("Offline selects C", selectProgramme(token: next.token, programme: offline.id, choice: target))
            check("C exhausted", await wait(failed) && media.cleared && selection?.id == c.id)
            check("failed selection preserves history", personal.last_channel == b.id)
            loadProgrammes(text: "Short")
            await waitForProgrammeRead()
            let start = playbackTrace.count
            retry()
            let exhausted = await wait(failed)
            let attempts = playbackTrace.dropFirst(start).filter { $0.contains(" start ") }
            check("C retry after page replacement", exhausted && selection?.id == c.id && attempts.count == 2 && media.cleared)
            select(d)
            check("D primary output", await playing(d, 1))
            check("D end switches to spare", await playing(d, 2))
            select(c)
            select(a)
            check("latest channel wins", await playing(a, 1))
            select(b)
            stop()
            try? await Task.sleep(for: .milliseconds(600))
            check("stop during preparation", media.cleared && selection == nil && status == .idle)
            let session = UUID().uuidString
            for (slot, lane) in [(1, "main"), (2, "spare")] {
                let credential = SourceCredential(address: base + "rotate/" + session + "/" + lane + ".m3u",
                                                  username: "", password: "")
                guard await saveSource(slot: slot, name: lane, namespace: "rotation", kind: .m3u,
                                       credential: credential) else { check("rotation subscription", false); return }
            }
            guard let rotating = channels.first, channels.count == 1, sources.count == 2 else {
                check("rotation merge", false); return
            }
            let offset = playbackTrace.count
            select(rotating)
            check("rotation primary", await playing(rotating, 1))
            let live = media.player.currentItem
            for source in sources { await refresh(source) }
            check("both updates preserve item", live != nil && live === media.player.currentItem && status == .playing)
            let restored = await wait {
                playbackTrace.dropFirst(offset).contains { $0.contains(" refresh ") } && status == .playing
            }
            let trace = playbackTrace.dropFirst(offset)
            check("rotation recovers once", restored && trace.filter { $0.contains(" refresh ") }.count == 1 &&
                  trace.filter { $0.contains(" start ") }.count == 4)
        } catch { check("source action", false) }
    }
}
#endif

#if DEBUG && targetEnvironment(simulator)
import TVEngineKit

extension LibraryModel {
    func verifyEngines() async {
        let file = URL.temporaryDirectory.appending(path: "engines.txt")
        var log = ""
        func record(_ text: String) {
            log += text + "\n"
            try? log.write(to: file, atomically: true, encoding: .utf8)
        }
        func wait(_ label: String, _ matches: () -> Bool) async -> Bool {
            let end = ContinuousClock.now + .seconds(25)
            while ContinuousClock.now < end, !Task.isCancelled {
                if matches() { record("PASS " + label); return true }
                try? await Task.sleep(for: .milliseconds(100))
            }
            record("FAIL \(label) \(status) \(media.enginePlayer.state) \(playbackTrace)")
            return false
        }
        defer { stop() }
        let ok = await importSource(slot: 1, name: "Local", namespace: "test",
                                    address: "http://127.0.0.1:18768/list.m3u")
        guard ok, let fixed = channels.first(where: { $0.name == "Fixed" }),
              let ts = channels.first(where: { $0.name == "Transport" }) else {
            record("FAIL fixture"); return
        }
        select(fixed)
        guard await wait("system default", { status == .playing && activeEngine == .system }) else { return }
        switchEngine()
        guard await wait("engine playing", {
            status == .playing && activeEngine == .tvEngine && media.enginePlayer.currentTime > 1 &&
            media.enginePlayer.renderingView.window != nil && media.player.currentItem == nil
        }) else { return }
        try? await Task.sleep(for: .seconds(3))
        guard media.enginePlayer.currentTime > 3 else { record("FAIL progress"); return }
        let previousTrace = playbackTrace.count
        let replacement = """
        #EXTM3U
        #EXTINF:-1 tvg-id="1",Fixed
        http://127.0.0.1:18768/fixed/master.m3u8?revision=2
        #EXTINF:-1 tvg-id="2",Transport
        http://127.0.0.1:18768/transport.m3u8
        """
        do {
            apply(try await requestAsync(["kind": "import", "slot": 1, "name": "Local",
                                          "namespace": "test", "text": replacement]))
        } catch { record("FAIL rotation import"); return }
        guard playbackTrace.count == previousTrace, status == .playing, activeEngine == .tvEngine else {
            record("FAIL TVE continuity"); return
        }
        record("PASS TVE continuity")
        switchEngine()
        guard await wait("manual return", { status == .playing && activeEngine == .system && media.enginePlayer.state == .idle }) else { return }
        guard (media.player.currentItem?.asset as? AVURLAsset)?.url.query == "revision=2" else {
            record("FAIL stale route on return"); return
        }
        record("PASS refreshed route on return")
        switchEngine()
        guard await wait("reopen engine", { status == .playing && activeEngine == .tvEngine }) else { return }
        select(ts)
        guard await wait("change to TS", { status == .playing && activeEngine == .system && selection?.id == ts.id }) else { return }
        switchEngine()
        guard await wait("same line fallback", {
            status == .playing && activeEngine == .system && selection?.id == ts.id &&
            playbackTrace.filter { $0.contains(" start ") }.count == 7
        }) else { return }
        select(fixed)
        guard await wait("fixed again", { status == .playing && selection?.id == fixed.id }) else { return }
        switchEngine()
        guard await wait("active before stop", { status == .playing && activeEngine == .tvEngine }) else { return }
        stop()
        guard await wait("stopped", { media.cleared && media.enginePlayer.state == .idle && status == .idle }) else { return }
        record(playbackTrace.joined(separator: "\n"))
        record("PASS engines")
    }
}
#endif

#if DEBUG && targetEnvironment(simulator)
import UIKit

extension LibraryModel {
    func verifySourceCaptions() async {
        let file = URL.temporaryDirectory.appending(path: "captions.txt")
        let captions = media.captions
        var log = ""
        func record(_ line: String) {
            log += line + "\n"
            try? log.write(to: file, atomically: true, encoding: .utf8)
        }
        func wait(_ label: String, attempts: Int = 180, _ condition: () -> Bool) async -> Bool {
            for _ in 0..<attempts {
                if condition() { record("PASS " + label); return true }
                try? await Task.sleep(for: .milliseconds(60))
            }
            record("FAIL " + label)
            return false
        }
        defer { stop() }
        if ProcessInfo.processInfo.arguments.contains("--verify-translation-faults") {
            guard let bridge = captions.bridge else { record("FAIL bridge"); return }
            do {
                for (name, attempts) in [("401",2), ("403",2), ("456",2), ("429",2), ("503",2), ("500",4),
                                         ("redirect",1), ("oversize",1), ("timeout",1), ("ready",1)] {
                    let adapter = try TranslationService(core: bridge, origin: "http://127.0.0.1:18775", model: "")
                    for _ in 0..<attempts {
                        let value = try? await adapter.translate(name, "en", "zh-Hans")
                        guard value == (name == "ready" ? "就绪" : nil) else { record("FAIL " + name); return }
                    }
                }
                record("PASS complete")
            } catch { record("FAIL service") }
            return
        }
        let recovery = ProcessInfo.processInfo.arguments.contains("--speech-recovery")
        if recovery {
            guard await importSource(slot: 2, name: "Fallback", namespace: "test",
                                     address: "http://127.0.0.1:18769/fallback.m3u")
            else { record("FAIL backup"); return }
        }
        guard await importSource(slot: 1, name: "Fixture", namespace: "test",
                                 address: "http://127.0.0.1:18769/list.m3u"),
              let channel = channels.first(where: { $0.name == "CaptionFixture" })
        else { record("FAIL import"); return }
        select(channel)
        guard await wait("TVEngine", { activeEngine == .tvEngine && status == .playing }) else { return }
        let translating = ProcessInfo.processInfo.arguments.contains("--verify-translation")
        let subtitlesWereEnabled = captions.subtitlesFeatureEnabled
        let translationWasEnabled = captions.translationFeatureEnabled
        captions.setFeatureEnabled(!translating, translating: false)
        captions.setFeatureEnabled(translating, translating: true)
        defer {
            captions.setFeatureEnabled(subtitlesWereEnabled, translating: false)
            captions.setFeatureEnabled(translationWasEnabled, translating: true)
        }
        let real = translating && ProcessInfo.processInfo.arguments.contains("--verify-real-translation")
        let chat = real && ProcessInfo.processInfo.arguments.contains("--verify-chat")
        let readyGate = ProcessInfo.processInfo.arguments.contains("--verify-caption-ready-gate")
        let gateTimeout = ProcessInfo.processInfo.arguments.contains("--verify-caption-gate-timeout")
        if real {
            guard let bridge = captions.bridge else { record("FAIL bridge"); return }
            do {
                try captions.translation.authorize(core: bridge,
                    origin: chat ? "http://127.0.0.1:18774" : "http://127.0.0.1:18773",
                    model: chat ? "qwen" : "", target: "zh-Hans")
            } catch { record("FAIL service"); return }
        } else if translating {
            captions.translation.configure(target: "zh-Hans") { text, source, target in
                try await Task.sleep(for: .milliseconds(135))
                guard source.hasPrefix("en"), target == "zh-Hans" else { throw CancellationError() }
                if gateTimeout { throw CancellationError() }
                if readyGate { return "测试字幕。" }
                if text == "Not over yet." { return "比赛还没结束。" }
                if text.lowercased().contains("news") { return "早上好，欢迎收看早间新闻。" }
                throw CancellationError()
            }
        }
        if ProcessInfo.processInfo.arguments.contains("--verify-caption-delay-restart") {
            guard captions.translation.active else { record("FAIL translation configuration"); return }
            let defaults = UserDefaults.standard
            let automatic = defaults.object(forKey: SourceCaptions.automaticDelayKey)
            let manual = defaults.object(forKey: SourceCaptions.manualDelayKey)
            defer {
                defaults.set(automatic, forKey: SourceCaptions.automaticDelayKey)
                defaults.set(manual, forKey: SourceCaptions.manualDelayKey)
            }
            defaults.set(readyGate || gateTimeout, forKey: SourceCaptions.automaticDelayKey)
            defaults.set(3_000, forKey: SourceCaptions.manualDelayKey)
            captions.setMode(0)
            captions.setLanguage("en", translating: false)
            if ProcessInfo.processInfo.arguments.contains("--verify-caption-track") {
                captions.discover()
                guard captions.names.contains("English") else { record("FAIL channel subtitle fixture"); return }
            }
            let before = captions.speechAttempt
            let started = ContinuousClock.now
            guard captions.enable(), status != .playing, playbackActivity == .captionDelay else {
                record("FAIL live restart or preparation state")
                return
            }
            guard await wait("delay applied", {
                guard captions.speechAttempt != before else { return false }
                if readyGate || gateTimeout {
                    if case .translation = media.enginePlayer.liveAudioDelay { return true }
                    return false
                }
                return media.enginePlayer.liveAudioDelay == .fixed(milliseconds: 3_000)
            }) else { return }
            guard await wait("live resumed", attempts: 360, { status == .playing && activeEngine == .tvEngine }) else {
                record(playbackTrace.joined(separator: "\n"))
                return
            }
            let elapsed = started.duration(to: .now)
            let readyAt = captions.translation.prerollReadyAt
            let accepted = readyAt.map { $0 >= started && $0 <= .now } == true &&
                captions.translation.translatedPTS != nil
            let expectedDelay = readyGate ? elapsed < .seconds(15) && accepted
                : elapsed >= (gateTimeout ? .milliseconds(14_900) : .milliseconds(2_900))
            guard expectedDelay, selection?.id == channel.id else {
                record("FAIL playback delay or channel elapsed=\(elapsed) accepted=\(accepted)")
                return
            }
            if readyGate, let readyAt {
                record("captionAcceptedToPlaying=\(readyAt.duration(to: .now))")
            }
            if ProcessInfo.processInfo.arguments.contains("--verify-caption-timing-readout") {
                var presentationError: Int64?
                guard await wait("displayed subtitle timing sample", attempts: 360, {
                    presentationError = captions.displayedCaptionErrorUs
                    return presentationError != nil
                }), let presentationError else { return }
                record("subtitlePresentationErrorUs=\(presentationError)")
            }
            record("PASS complete elapsed=\(started.duration(to: .now))")
            return
        }
        let measure = ProcessInfo.processInfo.arguments.contains("--verify-sync")
        var events: [(String, Int, Int64)] = []
        if measure { captions.traceRows = { events.append(($0,$1,$2)) } }
        defer {
            captions.traceRows = nil
            if measure {
                for event in events { record("\(event.0) rows=\(event.1) ptsUs=\(event.2)") }
            }
        }
        if ProcessInfo.processInfo.arguments.contains("--verify-speech") {
            if #available(tvOS 26, *) { record("SpeechTranscriber available=\(SpeechTranscriber.isAvailable)") }
            let language = SpeechCaptions.languages.first { ProcessInfo.processInfo.arguments.contains("--" + $0) } ?? "en"
            let start = ContinuousClock.now
            if translating { captions.translation.setLayout(.bilingual) }
            captions.recognize(language)
            guard await wait("speech words", {
                let line = captions.rows.first?.body.lowercased() ?? ""
                switch language {
                case "zh-Hans": return line.contains("新闻")
                case "zh-Hant": return line.contains("新聞")
                case "ja": return line.contains("ニュース")
                case "es": return line.contains("noticias")
                case "ko": return line.contains("뉴스")
                default: return line.contains("morning") && line.contains("news")
                }
            }) else { record(captions.speechMetrics); record("active=\(captions.speechLanguage != nil) error=\(captions.speechFailed)"); return }
            guard let lag = captions.speechLag, lag >= 0 else { record("FAIL speech time"); return }
            let render = Int64(media.enginePlayer.currentRenderClock().seconds * 1_000_000)
            record("renderLagUs=\(lag) observedUs=\(render)")
            record(captions.speechMetrics)
            if translating {
                guard await wait("speech bilingual", {
                    captions.rows.count == 2 && captions.rows[0].body.lowercased().contains("news")
                        && (real ? captions.rows[1].body.contains("新闻") : captions.rows[1].body == "早上好，欢迎收看早间新闻。")
                }) else { return }
                record("bilingualLagUs=\(captions.speechLag ?? -1)")
                if measure {
                    guard await wait("speech clear", { events.last?.0 == "view" && events.last?.1 == 0 }),
                          let first = events.first(where: { $0.0 == "view" && $0.1 == 2 }),
                          let end = events.last, end.2 - first.2 >= 600_000
                    else { record("FAIL reading window"); return }
                    record("readUs=\(end.2 - first.2)")
                }
            }
            if recovery {
                let old = captions.speechAttempt
                guard channel.line_count == 2 else { record("FAIL merge"); return }
                media.onEvent?(old, .failure, nil)
                guard captions.rows.isEmpty else { record("FAIL stale"); return }
                guard await wait("system fallback", { captions.speechAttempt != old &&
                        status == .playing && activeEngine == .system }) else { return }
                let fallback = captions.speechAttempt
                guard captions.rows.isEmpty, media.enginePlayer.onAudioPacket == nil
                else { record("FAIL dormant"); return }
                media.onEvent?(fallback, .failure, nil)
                guard await wait("rebound", { captions.speechAttempt != fallback &&
                        status == .playing && activeEngine == .tvEngine }),
                      await wait("new speech", { captions.speechLanguage == language &&
                         captions.rows.first?.body.lowercased().contains("news") == true })
                else { return }
            }
            record("elapsed=\(start.duration(to: .now))")
            captions.choose(nil, custom: false)
            try? await Task.sleep(for: .milliseconds(600))
            guard captions.rows.isEmpty, captions.speechLanguage == nil, status == .playing
            else { record("FAIL speech cleanup"); return }
            record("PASS complete")
            return
        }
        captions.discover()
        if measure && translating {
            guard let index = captions.names.firstIndex(of: "English") else { record("FAIL track"); return }
            captions.translation.setLayout(.bilingual)
            captions.choose(index, custom: true)
            guard await wait("three cue intervals", { media.enginePlayer.currentRenderClock().seconds >= 8.25 })
            else { return }
            let view = events.filter { $0.0 == "view" }
            let starts = view.filter { $0.1 == 2 }.map { $0.2 }
            let clears = view.filter { $0.1 == 0 }.map { $0.2 }
            let expected: [Int64] = [1_000_000,4_000_000,7_000_000]
            let ok = starts.count == 3 && clears.count == 3 && expected.indices.allSatisfy { i in
                let end = expected[i] + 1_000_000
                return starts[i] >= expected[i] && starts[i] <= end - 600_000 &&
                    clears[i] >= end && clears[i] < end + 100_000
            }
            record(ok && status == .playing ? "PASS complete" : "FAIL sync")
            return
        }
        if translating {
            let en = "Not over yet.", zh = real ? (chat ? "尚未过。" : "还没完呢") : "比赛还没结束。"
            guard let index = captions.names.firstIndex(of: "English") else { record("FAIL rendition"); return }
            captions.choose(index, custom: true)
            guard await wait("TVE default translated only", { captions.rows.map(\.body) == [zh] && !captions.reservesTranslation }) else { return }
            captions.translation.setLayout(.bilingual)
            guard await wait("TVE original first", { captions.rows.map(\.body) == [en,zh] && captions.reservesTranslation }),
                  await wait("TVE clear", { captions.rows.isEmpty }) else { return }
            captions.choose(nil, custom: false)
            switchEngine(to: .system)
            guard await wait("AVPlayer", { activeEngine == .system && status == .playing }) else { return }
            captions.discover()
            guard await wait("tracks", { captions.names.count >= 2 }) else { return }
            captions.choose(captions.names.firstIndex(of: "English") ?? 1, custom: true)
            guard await wait("AVPlayer translated", { captions.rows.map(\.body) == [en,zh] }) else { return }
            captions.translation.setLayout(.translatedOnly)
            guard await wait("AVPlayer translated only", { captions.rows.map(\.body) == [zh] }),
                  await wait("AVPlayer clear", { captions.rows.isEmpty }) else { return }
            captions.translation.configure(target: nil, provider: nil)
            guard await wait("AVPlayer original", { captions.rows.map(\.body) == [en] }) else { return }
            captions.choose(nil, custom: false)
            guard captions.rows.isEmpty else { record("FAIL close"); return }
            record("PASS complete")
            return
        }
        guard let pair = captions.names.firstIndex(of: "Chinese + English") else { record("FAIL TVE tracks"); return }
        captions.choose(pair, custom: true)
        guard await wait("TVE pair", { captions.rows.map(\.body) == ["比赛还没结束。", "Not over yet."] }) else { return }
        guard await wait("TVE primary only", { captions.rows.map(\.body) == ["比赛还没结束。"] }),
              await wait("TVE clear", { captions.rows.isEmpty }) else { return }
        captions.choose(nil, custom: false)
        guard captions.selected == nil, captions.rows.isEmpty else { record("FAIL TVE close"); return }
        switchEngine(to: .system)
        guard await wait("AVPlayer", { activeEngine == .system && status == .playing }) else { return }
        captions.discover()
        guard await wait("tracks", { captions.names.count >= 2 }) else { return }
        captions.choose(captions.names.firstIndex(of: "Bilingual") ?? 0, custom: true)
        guard await wait("bilingual", { captions.rows.first?.body == "比赛还没结束。" && captions.rows.count == 2 }) else { return }
        let font = UIFont.systemFont(ofSize: 48, weight: .medium)
        guard let lines = captions.rows[0].wrap(width: 210, font: font),
              lines.count > 1, lines.joined() == captions.rows[0].body,
              !lines.contains(where: { $0.hasPrefix("。") })
        else { record("FAIL measured wrap"); return }
        record("PASS measured wrap")
        let style = captions.style
        style.reset()
        guard style.opacity == 0, style.value(.size) == 100 else { record("FAIL default style"); return }
        for option in CaptionStyle.Option.allCases { style.next(option) }
        let adjusted = style.font(48)
        guard adjusted.pointSize > 48, style.opacity == 0.1, style.kern(adjusted) > 0,
              style.gap(adjusted) > 4, CaptionStyle().value(.font) == 1,
              let split = captions.rows[0].wrap(width: 220, font: adjusted, kern: style.kern(adjusted)),
              split.joined() == captions.rows[0].body, !split.contains(where: { $0.hasPrefix("。") })
        else { record("FAIL style"); return }
        guard style.color == .black, style.plate == .white else { record("FAIL black on white"); return }
        style.next(.background)
        guard style.color == .black, style.plate == .black, style.opacity == 0.1 else { record("FAIL independent colors"); return }
        style.reset()
        record("PASS style")
        guard await wait("clear", { captions.rows.isEmpty }) else { return }
        captions.choose(captions.names.firstIndex(of: "English") ?? 1, custom: true)
        guard await wait("single track", { captions.rows.count == 1 && captions.rows[0].body == "Not over yet." }) else { return }
        captions.choose(1, custom: false)
        guard !captions.custom, captions.rows.isEmpty else { record("FAIL native"); return }
        captions.choose(nil, custom: false)
        stop()
        guard captions.names.isEmpty && captions.rows.isEmpty else { record("FAIL cleanup"); return }
        record("PASS complete")
    }
}
#endif
