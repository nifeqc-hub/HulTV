import CoreImage
import TVEngineKit
import Foundation
import Observation

@MainActor @Observable
final class LibraryModel {
    private(set) var channels: [Channel] = []
    private(set) var channelIndex: [String: Channel] = [:]
    private(set) var directory = ChannelDirectory()
    private(set) var channelNavigationEnabled = true
    private(set) var builtinChannelRules = BuiltinChannelRules()
    private(set) var hasClassifiedChannels = false
    private(set) var rawChannels: [Channel] = []
    private(set) var packs: [RuleSummary] = []
    private(set) var personal = PersonalDirectory(favorites: [], groups: [], last_channel: nil)
    @ObservationIgnored private var catalogVersion: UInt64?
    private(set) var channelRevision: UInt64 = 0
    var refreshing: Set<Int> = []
    @ObservationIgnored var sourceWaiters: [Int: [CheckedContinuation<Void, Never>]] = [:]
    var sourceErrors: [Int: String] = [:]
    var retiredCredentials: Set<String> = []
    var notice: String?
    var rulePreview: RulePreview?
    private(set) var sources: [LiveSource] = []
    private(set) var programmeRulesSettings = ProgrammeRulesSettings(enabled: true, ordinary_enabled: true, state: "ready", revision: 0)
    private let playback = PlaybackSession()
    @ObservationIgnored private var previewTimeout: Task<Void, Never>?
    let schedule = RefreshSchedule()
    var selection: Channel? { pendingZapChannel ?? playback.selection }
    var resumableLiveID: String? { playback.resumableLiveID }
    var activeSource: String? { playback.activeSource }
    var activeProgrammeSource: Int? { playback.activeProgrammeSource }
    var activeEngine: PlaybackEngine { playback.activeEngine }
    var status: PlaybackSession.Status { playback.status }
    var playbackActivity: PlaybackSession.Activity? { playback.activity }
    var speechModelNoticeKey: String? { playback.speechModelNoticeKey }
    var captionDelayFollowsChannelLoad: Bool { playback.captionDelayFollowsChannelLoad }
    var playbackEngineDescription: String? { playback.engineDescription }
    var media: MediaAdapter { playback.media }
    var posterRevision: Int { playback.posterRevision }
    private(set) var importError: String?
    private(set) var importing = false
    func switchEngine() { playback.switchEngine() }
    func switchEngine(to engine: PlaybackEngine) { playback.switchEngine(to: engine) }
    func skipSpeechModelWait() { playback.skipSpeechModelWait() }
    func useAutomaticEngine() {
        do { try playback.useAutomaticEngine() }
        catch { showError(error) }
    }

    func manualEngine() -> PlaybackEngine? {
        guard let id = selection?.id else { return nil }
        return (try? request(["kind": "channelSources", "id": id]))?.channel_source_details?.pinned_engine
    }

    private(set) var shelf: RecentShelf?
    enum Startup { case opening, ready, failed }
    private(set) var startup = Startup.opening
    private(set) var hasFullCatalog = false
    @ObservationIgnored private var loading: Task<Void, Never>?
    @ObservationIgnored private var fullCatalogLoading: Task<Void, Never>?
    @ObservationIgnored private var hasStoredGuide = false
    func waitForStartup() async { await loading?.value }
    func prepareFullCatalog() {
        guard startup == .ready, !hasFullCatalog, fullCatalogLoading == nil, let bridge else { return }
        let hasGuide = hasStoredGuide
        fullCatalogLoading = Task { [weak self] in
            let full = await Task.detached(priority: .utility) {
                try? Self.loadFullNavigation(bridge: bridge, hasGuide: hasGuide)
            }.value
            guard let self else { return }
            self.fullCatalogLoading = nil
            guard let full else {
                TVEFlightRecorder.shared.record("APP", "deferred catalogue unavailable")
                return
            }
            self.shelf = full.shelf
            self.apply(full.reply, prepared: full)
            self.hasFullCatalog = true
        }
    }

    func waitForFullCatalog() async {
        prepareFullCatalog()
        await fullCatalogLoading?.value
    }
    private struct Opened {
        let path: String
        let bridge: CoreBridge
        let recovery: DeviceRecovery?
        let navigation: Navigation
        let deferredFullCatalog: Bool
    }
    private struct Navigation {
        let reply: CoreReply
        let index: [String: Channel]
        let directory: ChannelDirectory
        let shelf: RecentShelf?
        let hasGuide: Bool
    }
    private(set) var bridge: CoreBridge?
    private(set) var databasePath: String?
    @ObservationIgnored private var recovery: DeviceRecovery?
    var guideReport: GuideReport?
    var guideCoverageSnapshot: GuideCoverageSnapshot?
    var guideGroups = GuideSourceGroups()
    @ObservationIgnored var guideGroupInputs: GuideGroupInputs?
    @ObservationIgnored var discoveringGuideSources = false
    var guideLinksRevision = 0
    var playbackGuideRevision = 0
    var playbackGuide: PlaybackGuideSnapshot?
    @ObservationIgnored var guideOwnersReady = false
    var guideFeeds: [GuideFeed] = [] {
        didSet {
            if guideFeeds != oldValue {
                guideOwnersReady = false
                playbackGuideRevision &+= 1
            }
        }
    }
    var guideBinding: GuideBinding?
    var guideStations: [GuideStation] = []
    var guidePage: GuidePage?
    var programmeLoadError: String?
    @ObservationIgnored var choiceRead: Task<Void, Never>?
    @ObservationIgnored var programmeRead: Task<Void, Never>?
    @ObservationIgnored var libraryRead: Task<Void, Never>?
    @ObservationIgnored var pendingWindow: [String: Any]?
    var guideNotice: String?
    var importingGuide = false
    var automaticGuideWork = false
    var manualGuideBusy: Bool { importingGuide && !automaticGuideWork }
    @ObservationIgnored var guideInteractionRevision: UInt64 = 0
    @ObservationIgnored var guideIdleWaiters: [CheckedContinuation<Void, Never>] = []
    @ObservationIgnored var guideWork: Task<Void, Error>?
    @ObservationIgnored var preparingGuide = false
    @ObservationIgnored var stagedGuide: StagedGuide?
    var programmeLibrary: ProgrammeLibrary?
    var followedProgrammes: ProgrammeLibrary?
    var programmePacks: [RuleSummary] = []
    var ruleIntervals: [Int] = []
    var ruleFeeds: [RuleFeed] = []
    var refreshingRules = Set<String>()
    @ObservationIgnored var programmeRuleRefreshes: [String: Task<Void, Never>] = [:]
    var programmePreview: ProgrammeRulePreview?
    var programmeCorrection: ProgrammeCorrectionMenu?
    var programmeNotice: String?

    #if DEBUG
    var playbackTrace: [String] { playback.playbackTrace }
    #endif

    init() {
        playback.delegate = self
        let opening = Task.detached(priority: .userInitiated) { try Self.openCatalog() }
        loading = Task { [weak self] in
            do {
                let opened = try await opening.value
                guard let self else { return }
                databasePath = opened.path
                bridge = opened.bridge
                media.captions.bridge = opened.bridge
                recovery = opened.recovery
                let prepared = opened.navigation
                shelf = prepared.shelf
                apply(prepared.reply, prepared: prepared)
                hasFullCatalog = !opened.deferredFullCatalog
                hasStoredGuide = prepared.hasGuide
                startup = .ready
                let shouldCheckpointGuide = prepared.hasGuide
                Task(priority: .utility) { [weak self] in
                    try? await Task.sleep(for: .seconds(5))
                    guard !Task.isCancelled, let self else { return }
                    self.checkpoint(.catalog)
                    if shouldCheckpointGuide { self.checkpoint(.guide) }
                }
                #if DEBUG
                await importGuideBatchIfRequested()
                if ProcessInfo.processInfo.environment["IPTV_GUIDE_TIMING"] == "1" {
                    await measureGuideIfRequested(path: opened.path, bridge: opened.bridge)
                }
                #endif
            } catch {
                self?.importError = "Can’t load channel list"
                self?.startup = .failed
            }
        }
    }

    nonisolated private static func openCatalog() throws -> Opened {
        let files = FileManager.default
        // On Apple TV, Application Support can be unavailable on a physical device.
        let support: URL
        if let appSupport = try? files.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                           appropriateFor: nil, create: true) {
            support = appSupport
        } else {
            support = URL.cachesDirectory
        }
        let root = support.appending(path: "IPTV", directoryHint: .isDirectory)
        try files.createDirectory(at: root, withIntermediateDirectories: true,
                                  attributes: [.posixPermissions: 0o700])
        try files.setAttributes([.posixPermissions: 0o700], ofItemAtPath: root.path)
        var path = root.appending(path: "catalog.sqlite").path
        var recover = true
        #if DEBUG && targetEnvironment(simulator)
        let fixture = ProcessInfo.processInfo.environment["IPTV_REMOTE_FIXTURE"]
        let xml = ProcessInfo.processInfo.environment["IPTV_REMOTE_GUIDE"]
        recover = fixture == nil && !ProcessInfo.processInfo.arguments.contains { $0.hasPrefix("--verify-") }
        if fixture != nil {
            path = xml == nil ? ":memory:" : files.temporaryDirectory.appending(path: UUID().uuidString).path
        }
        #endif
        #if SPEECH_PAUSE_QA
        if SemanticPlaybackQA.active {
            path = ":memory:"
            recover = false
        }
        #endif
        var recovery: DeviceRecovery?
        if recover {
            let device = DeviceRecovery(path: path)
            try device.prepare()
            recovery = device
        }
        let startupDisplay = displayFields("startup", version: nil)
        var useFastStartup: Bool
        #if DEBUG && targetEnvironment(simulator)
        useFastStartup = fixture == nil && !ProcessInfo.processInfo.arguments.contains { $0.hasPrefix("--verify-") }
        #else
        useFastStartup = true
        #endif
        #if SPEECH_PAUSE_QA
        if SemanticPlaybackQA.active { useFastStartup = false }
        #endif
        let bridge = try CoreBridge(path: path, language: startupDisplay["language"] as? String,
                                    showAdult: startupDisplay["show_adult"] as? Bool ?? false, allowResume: useFastStartup)
        #if SPEECH_PAUSE_QA
        if let playlist = SemanticPlaybackQA.playlist {
            _ = try bridge.call(["kind": "import", "slot": 1, "name": "Semantic QA",
                                 "namespace": "semantic-qa", "text": playlist])
        }
        #endif
        #if DEBUG && targetEnvironment(simulator)
        if fixture == "", let requested = ProcessInfo.processInfo.environment["IPTV_REMOTE_SOURCE_COUNT"],
           let count = Int(requested), (1...20).contains(count) {
            let playlist = "#EXTM3U\n#EXTINF:-1,Fixture Channel\nhttp://127.0.0.1:1/fixture.m3u8"
            for slot in 1...count {
                _ = try bridge.call(["kind": "import", "slot": slot, "name": "Fixture Source \(slot)",
                                     "namespace": "fixture", "text": playlist])
                _ = try bridge.call(["kind": "setSourceEnabled", "slot": slot, "enabled": false])
            }
        }
        if let fixture, !fixture.isEmpty {
            _ = try bridge.call(["kind": "import", "slot": 1, "name": "Remote", "namespace": "fixture", "text": fixture])
            if let xml {
                let url = files.temporaryDirectory.appending(path: UUID().uuidString)
                defer { try? files.removeItem(at: url) }
                try xml.write(to: url, atomically: true, encoding: .utf8)
                var guideName = "Test"
                var guideRef = "fixture"
                if let base = ProcessInfo.processInfo.environment["IPTV_REMOTE_GUIDE_FOCUS"] {
                    for (index, label) in ["Guide enabled", "Missing guide", "Pending guide"].enumerated() {
                        _ = try bridge.call(["kind": "commitSource", "update": [
                            "slot": index + 1, "name": label, "namespace": "fixture", "kind": "m3u",
                            "credential_ref": "fixture-source-\(index)", "expected_revision": 0,
                            "checked_at": 1, "body": fixture
                        ]])
                    }
                    let sources = try bridge.call(["kind": "snapshot"]).sources
                    let instance = sources?.first { $0.slot == 1 }?.instance
                    guideName = "Guide enabled"
                    guideRef = try SourceKeychain.insert(SourceCredential(address: base + "/imported.xml",
                        username: "", password: "", guideSubscriptionID: instance))
                    try GuideLinks(slot: 3, addresses: [base + "/pending.xml"]).replace()
                }
                let update = GuideImport(id: 1, name: guideName, namespace: "fixture", credential_ref: guideRef,
                                         expected_revision: 0, replacement_version: nil, file: url.path,
                                         validation: GuideValidation(checked: Int64(Date.now.timeIntervalSince1970),
                                                                     etag: nil, modified: nil))
                _ = try CoreBridge.importGuide(path: path, update: update)
            }
            if let pack = ProcessInfo.processInfo.environment["IPTV_REMOTE_PROGRAMME_RULES"],
               let preview = try bridge.call(["kind": "previewProgrammePack", "text": pack]).programme_preview {
                _ = try bridge.call(["kind": "installProgrammePack", "token": preview.token])
            }
            if let rules = ProcessInfo.processInfo.environment["IPTV_REMOTE_RULES"],
               let preview = try bridge.call(["kind": "previewRules", "text": rules]).preview {
                _ = try bridge.call(["kind": "installRules", "token": preview.token])
            }
        }
        #endif
        _ = try bridge.call(["kind": "optimize", "enabled": UserDefaults.standard.object(forKey: "optimize") as? Bool ?? true])
        if let player = UserDefaults.standard.string(forKey: "defaultPlaybackEngine"),
           PlaybackEngine(rawValue: player) != nil {
            _ = try bridge.call(["kind": "defaultPlaybackEngine", "engine": player])
        }
        if let legacy = UserDefaults.standard.object(forKey: "channelNavigationEnabled") as? Bool {
            _ = try bridge.call(["kind": "channelNavigation", "legacy_enabled": legacy])
        }
        let hasGuide = recovery?.hasGuide() == true
        if useFastStartup,
           let fastReply = try? bridge.call(startupDisplay),
           let resume = fastReply.resume_channel, resume.adult == false {
            let navigation = Navigation(
                reply: fastReply,
                index: [resume.id: resume],
                directory: ChannelDirectory(),
                shelf: nil,
                hasGuide: hasGuide
            )
            return Opened(path: path, bridge: bridge, recovery: recovery, navigation: navigation, deferredFullCatalog: true)
        }
        let navigation = try loadFullNavigation(bridge: bridge, hasGuide: hasGuide)
        return Opened(path: path, bridge: bridge, recovery: recovery, navigation: navigation, deferredFullCatalog: false)
    }

    nonisolated private static func loadFullNavigation(bridge: CoreBridge, hasGuide: Bool) throws -> Navigation {
        let reply = try bridge.call(["kind": "snapshot"])
        let channels = reply.channels ?? []
        return Navigation(reply: reply,
            index: Dictionary(uniqueKeysWithValues: channels.map { ($0.id, $0) }),
            directory: ChannelDirectory(reply.directory ?? [], channels: channels, raw: reply.raw_channels ?? []),
            shelf: RecentShelf(), hasGuide: hasGuide)
    }

    func importSource(slot: Int, name: String, namespace: String, address: String) async -> Bool {
        guard !importing else { return false }
        importing = true
        importError = nil
        defer { importing = false }
        do {
            let url = try playlistURL(address)
            let data: Data
            if url.isFileURL {
                data = try Self.readPlaylist(url)
            } else {
                let cfg = URLSessionConfiguration.ephemeral
                cfg.timeoutIntervalForRequest = 15
                cfg.timeoutIntervalForResource = 45
                let session = URLSession(configuration: cfg)
                defer { session.invalidateAndCancel() }
                let (file, response) = try await session.download(from: url)
                defer { try? FileManager.default.removeItem(at: file) }
                guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
                    throw IPTVError.importDownload
                }
                data = try Self.readPlaylist(file)
            }
            try Task.checkCancellation()
            guard let text = String(data: data, encoding: .utf8) else { throw IPTVError.core("invalidPlaylist") }
            apply(try await requestAsync(["kind": "import", "slot": slot, "name": name, "namespace": namespace, "text": text]))
            return true
        } catch is CancellationError {
            return false
        } catch {
            importError = (error as? IPTVError)?.message ?? "Can’t read the M3U file."
            return false
        }
    }

    private func playlistURL(_ address: String) throws -> URL {
        guard let url = URL(string: address.trimmingCharacters(in: .whitespacesAndNewlines)) else {
            throw IPTVError.invalidAddress
        }
        #if DEBUG
        if url.isFileURL { return url }
        #endif
        guard ["http", "https"].contains(url.scheme), url.host() != nil,
              url.user() == nil, url.password() == nil else { throw IPTVError.invalidAddress }
        return url
    }

    private static func readPlaylist(_ file: URL) throws -> Data {
        let attributes = try file.resourceValues(forKeys: [.fileSizeKey])
        guard let size = attributes.fileSize, size <= 8 * 1024 * 1024 else {
            throw IPTVError.core("playlistTooLarge")
        }
        return try Data(contentsOf: file, options: .mappedIfSafe)
    }

    @ObservationIgnored private var zapCommitTask: Task<Void, Never>?
    private var pendingZapChannel: Channel?

    func select(_ channel: Channel) {
        zapCommitTask?.cancel()
        zapCommitTask = nil
        pendingZapChannel = nil
        clearPreviewDeadline()
        playback.select(channel)
    }

    struct SourceChoice: Identifiable {
        let source: LiveSource
        let status: String
        let startupMs: Int?
        let recommended: Bool
        var id: Int { source.slot }
    }

    struct SourceList {
        let pinnedSlot: Int?
        let items: [SourceChoice]
    }

    func playbackSources(for channel: Channel) throws -> [LiveSource] {
        try playbackSourceList(for: channel).items.map(\.source)
    }

    func playbackSourceList(for channel: Channel) throws -> SourceList {
        let reply = try request(["kind": "channelSources", "id": channel.id])
        if let details = reply.channel_source_details {
            let items = details.items.compactMap { item -> SourceChoice? in
                guard let source = sources.first(where: { $0.slot == item.slot }) else { return nil }
                return SourceChoice(
                    source: source,
                    status: item.status,
                    startupMs: item.startup_ms,
                    recommended: item.recommended
                )
            }
            return SourceList(pinnedSlot: details.pinned_slot, items: items)
        }
        let slots = reply.channel_sources ?? []
        let items = slots.compactMap { slot -> SourceChoice? in
            guard let source = sources.first(where: { $0.slot == slot }) else { return nil }
            return SourceChoice(source: source, status: "unknown", startupMs: nil, recommended: false)
        }
        return SourceList(pinnedSlot: nil, items: items)
    }

    func switchSource(channel: Channel, slot: Int?) throws {
        try playback.switchSource(channel: channel, slot: slot)
    }

    func selectProgramme(token: UInt64, programme: String, choice: ProgrammeSummary.Choice,
                         reuseCurrent: Bool = false) -> Bool {
        zapCommitTask?.cancel()
        zapCommitTask = nil
        pendingZapChannel = nil
        guideNotice = nil
        guard let channel = channelIndex[choice.id] else {
            guideNotice = IPTVError.core("staleProgramme").message
            return false
        }
        do {
            let target = guidePage?.token == token
                ? guidePage?.programmes.first(where: { $0.id == programme })?.recognition?.target.id : nil
            let now = Int64(Date.now.timeIntervalSince1970)
            let airingNow = choice.live && choice.start <= now && now < (choice.stop ?? .max)
            let capture = target.flatMap { airingNow ? ProgrammeCapture(target: $0, stop: choice.stop) : nil }
            if reuseCurrent, choice.live, status == .playing, (selection?.canonical_id ?? selection?.id) == choice.id {
                if let capture, channel.adult == false { playback.refreshProgrammeCapture(capture) }
                return true
            }
            try playback.programme(channel, token: token, programme: programme, source: choice.source_slot,
                                   poster: channel.adult == false ? capture : nil)
            return true
        } catch {
            guideNotice = (error as? IPTVError)?.message ?? "Playback unavailable. (2)"
            return false
        }
    }

    func adjacent(_ offset: Int) {
        let active = pendingZapChannel ?? selection
        let currentID = active?.id
        let chosen = personal.favorites.compactMap { channelIndex[$0] }
        let order: [Channel]
        if active?.canonical_id != nil {
            order = rawChannels
        } else if !chosen.isEmpty && (currentID == nil || chosen.contains { $0.id == currentID }) {
            order = chosen
        } else {
            order = channels
        }
        guard !order.isEmpty else { return }
        let current = order.firstIndex { $0.id == currentID } ?? (offset > 0 ? -1 : order.count)
        let next = current + offset
        guard order.indices.contains(next) else { return }
        let target = order[next]
        pendingZapChannel = target
        zapCommitTask?.cancel()
        zapCommitTask = Task { @MainActor [weak self] in
            do { try await Task.sleep(for: .milliseconds(240)) } catch { return }
            guard let self, !Task.isCancelled, self.pendingZapChannel?.id == target.id else { return }
            self.pendingZapChannel = nil
            self.clearPreviewDeadline()
            self.playback.select(target)
        }
    }

    func openRecent(_ url: URL) -> Bool {
        guard let id = shelf?.channel(for: url) else {
            TVEFlightRecorder.shared.record("PLAY_ENTRY", "source=topShelf result=cardUnavailable")
            return false
        }
        guard let channel = shelfChannel(id), channel.adult == false else {
            TVEFlightRecorder.shared.record("PLAY_ENTRY", "source=topShelf result=channelUnavailable")
            return false
        }
        if selection?.id == id, status == .playing || status == .preparing || status == .switching {
            TVEFlightRecorder.shared.record("PLAY_ENTRY", "source=topShelf result=keptCurrent")
            if status == .playing { playback.refreshShelfCapture() }
            return true
        }
        TVEFlightRecorder.shared.record("PLAY_ENTRY", "source=topShelf result=select")
        select(channel)
        return true
    }

    func previewLastChannel(expired: @escaping @MainActor () -> Void) -> Bool {
        guard startup == .ready, selection == nil else { return false }
        playback.setSceneActive(false)
        let deadline = ContinuousClock.now + .seconds(3)
        guard resumeLastChannel() else { return false }
        previewTimeout = Task { [weak self] in
            do { try await Task.sleep(until: deadline, tolerance: .milliseconds(20)) } catch { return }
            guard let self, !Task.isCancelled else { return }
            stop()
            expired()
        }
        return true
    }

    func cancelPreview() {
        if previewTimeout != nil { stop() }
    }

    func setPlaybackActive(_ active: Bool) {
        if active { clearPreviewDeadline() }
        playback.setSceneActive(active)
    }

    private func clearPreviewDeadline() {
        previewTimeout?.cancel()
        previewTimeout = nil
    }

    func resumeLastChannel() -> Bool {
        resumeLive(id: personal.last_channel)
    }

    func resumeLive(id: String?) -> Bool {
        guard startup == .ready, selection == nil, let id,
              let channel = channelIndex[id] ?? rawChannels.first(where: { $0.id == id }), channel.adult == false else { return false }
        select(channel)
        return selection?.id == id
    }

    func retry() {
        if let selection {
            select(channels.first { $0.id == selection.id } ?? selection)
        }
    }

    func suspendViewing() {
        setPlaybackActive(false)
        schedule.setActive(false, model: self)
        guideWork?.cancel()
        stagedGuide = nil
        libraryRead?.cancel()
        libraryRead = nil
        closeProgrammes()
        if selection != nil { stop() }
    }

    func trimPreviews() {
        if preparingGuide { guideWork?.cancel() }
        stagedGuide = nil
        Task { _ = try? await requestAsync(["kind": "trimMemory"]) }
    }

    func stop() {
        zapCommitTask?.cancel()
        zapCommitTask = nil
        pendingZapChannel = nil
        clearPreviewDeadline()
        playback.stop()
        clearRetiredCredentials()
    }

    func updateChannelDisplay() throws {
        apply(try request(Self.displayFields("channelDisplay", version: catalogVersion)))
    }

    nonisolated private static func displayFields(_ kind: String, version: UInt64?) -> [String: Any] {
        let defaults = UserDefaults.standard
        let language = InterfaceLanguage.current
        var fields: [String: Any] = ["kind": kind, "show_adult": defaults.bool(forKey: "showAdult")]
        fields["known_catalog"] = version
        if !defaults.bool(forKey: "defaultNames") {
            fields["language"] = language == .system ? (Bundle.main.preferredLocalizations.first ?? "en") : language.rawValue
        }
        return fields
    }

    @ObservationIgnored private var pendingCatalog = false

    func publishRefreshBatch() async {
        guard pendingCatalog else { return }
        do {
            let snapshot = try await requestAsync(["kind": "snapshot"])
            let navigation = await Task.detached(priority: .utility) {
                let rows = snapshot.channels ?? []
                return Navigation(reply: snapshot, index: Dictionary(uniqueKeysWithValues: rows.map { ($0.id, $0) }),
                    directory: ChannelDirectory(snapshot.directory ?? [], channels: rows, raw: snapshot.raw_channels ?? []),
                    shelf: nil, hasGuide: false)
            }.value
            guard schedule.permitsGuide else { return }
            apply(snapshot, prepared: navigation)
            checkpoint(.catalog)
            pendingCatalog = false
        } catch { showError(error) }
    }

    func apply(_ reply: CoreReply) { apply(reply, prepared: nil) }

    func setChannelNavigation(_ enabled: Bool) {
        do { apply(try request(["kind": "channelNavigation", "enabled": enabled])) }
        catch { showError(error) }
    }

    func originalDirectory() -> ChannelDirectory {
        if directory.modes.contains(.source) { return directory }
        let sections = (try? request(["kind": "originalChannelDirectory"]).directory) ?? []
        return ChannelDirectory(sections, raw: rawChannels)
    }

    private func saveGuideLinks(_ links: GuideLinks?) {
        guard let links else { return }
        do {
            guard try links.replace() else { return }
            guideOwnersReady = false
            guideLinksRevision &+= 1
            playbackGuideRevision &+= 1
            if !links.addresses.isEmpty { Task { await self.syncSourceGuides() } }
        } catch {
            guideOwnersReady = false
            notice = "Source imported. Couldn’t save guide URLs."
        }
    }

    private func apply(_ reply: CoreReply, prepared: Navigation?) {
        if let settings = reply.programme_rules_settings, settings.revision >= programmeRulesSettings.revision {
            programmeRulesSettings = settings
            if !settings.enabled {
                programmeRuleRefreshes.values.forEach { $0.cancel() }
            }
        }
        if reply.catalog_changed == true {
            pendingCatalog = true
            // A batched refresh can defer rebuilding menus, never withdrawal of access.
            if let id = selection?.id,
               let binding = try? request(["kind": "playbackBinding", "original": id.hasPrefix("raw:")]).playback_binding,
               binding.stop { stop() }
            saveGuideLinks(reply.guide_links)
            return
        }
        if let version = reply.catalog_version {
            if let previous = catalogVersion, previous > version { return }
            catalogVersion = version
        }
        if let enabled = reply.channel_navigation_enabled { channelNavigationEnabled = enabled }
        if let rules = reply.builtin_channel_rules { builtinChannelRules = rules }
        if let classified = reply.has_classified_channels { hasClassifiedChannels = classified }
        if let names = reply.channel_names, !names.isEmpty {
            for index in channels.indices {
                let row = channels[index]
                guard let name = names[row.id] else { continue }
                let updated = Channel(renaming: row, to: name)
                channels[index] = updated
                channelIndex[row.id] = updated
                if selection?.id == row.id { playback.refreshSelection(updated) }
            }
            directory.channels = channels
            channelRevision &+= 1
        }
        saveGuideLinks(reply.guide_links)
        if let channels = reply.channels {
            schedule.changed(.input)
            channelRevision &+= 1
            self.channels = channels
            channelIndex = prepared?.index ?? Dictionary(uniqueKeysWithValues: channels.map { ($0.id, $0) })
        } else if let resume = reply.resume_channel, self.channels.isEmpty {
            self.channels = [resume]
            self.channelIndex = [resume.id: resume]
            self.personal = PersonalDirectory(favorites: personal.favorites, groups: personal.groups, last_channel: resume.id)
        }
        if let sources = reply.sources {
            self.sources = sources
            guideOwnersReady = false
        }
        if let raw = reply.raw_channels { rawChannels = raw }
        if reply.channels != nil || reply.raw_channels != nil {
            directory = prepared?.directory ?? ChannelDirectory(reply.directory ?? [], channels: channels, raw: rawChannels)
            if let id = selection?.id,
               let binding = try? request(["kind": "playbackBinding", "original": id.hasPrefix("raw:")]).playback_binding {
                if binding.stop { stop() }
                else if let next = binding.id, let updated = channelIndex[next] ?? rawChannels.first(where: { $0.id == next }) {
                    playback.refreshSelection(updated)
                }
            }
        }
        if reply.channels != nil || reply.raw_channels != nil || reply.channel_names?.isEmpty == false {
            shelf?.reconcile { shelfChannel($0) }
        }
        if let packs = reply.packs { self.packs = packs }
        if let personal = reply.personal { self.personal = personal }
        if let defaultUA = reply.default_user_agent { SourceCredential.setDefaultUserAgent(defaultUA) }
    }

    func checkpoint(_ domain: DeviceRecovery.Domain, retiring: Set<String> = []) {
        guard let recovery else {
            for ref in retiring { SourceKeychain.delete(ref) }
            return
        }
        recovery.save(domain, retiring: retiring) { [weak self] in self?.notice = "Can’t read or save the backup" }
    }

    private func recordChanges(_ fields: [String: Any], _ result: CoreReply) -> CoreReply {
        // History is a live projection, independent of device recovery.
        if let history = result.history {
            personal = PersonalDirectory(favorites: personal.favorites, groups: personal.groups,
                                         last_channel: history.last_channel)
            checkpoint(.catalog)
        }
        if result.history_failed == true { notice = "Action unavailable." }
        if fields["kind"] as? String == "bindGuide" {
            playbackGuideRevision &+= 1
        }
        guard recovery != nil else { return result }
        if result.catalog_changed == true { return result }
        switch fields["kind"] as? String {
        case "manageGuide", "automaticGuide", "bindGuide":
            checkpoint(.guide)
            // Row-based guide bindings also need channel identity evidence.
            if fields["kind"] as? String == "bindGuide" { checkpoint(.catalog) }
        case "restoreBackup", "import", "commitSource", "removeSource", "setSourceEnabled", "installRules", "setRulesEnabled", "removeRules",
             "moveRules", "favorite", "favoriteBatch", "moveFavorite", "createGroup", "renameGroup", "removeGroup", "setMember",
             "channelNavigation", "programmeRulesSettings",
             "editLibrary", "installProgrammePack", "enableProgrammePack", "removeProgrammePack",
             "moveProgrammePack", "favoriteProgramme", "moveNavChannel", "moveNavProvider",
             "setPackChannelVisibility", "setPackProgrammeVisibility", "applyProgrammeCorrection":
            checkpoint(.catalog)
        case "ruleFeed":
            if fields["operation"] as? String != "list", result.unchanged != true { checkpoint(.catalog) }
        default: break
        }
        return result
    }

    func channelPage(_ text: String, offset: Int, schedule: Bool = false) -> ChannelPage? {
        do {
            return try request(["kind": "channelPage", "text": text, "offset": offset, "schedule": schedule]).channel_page
        } catch { showError(error); return nil }
    }

    func request(_ fields: [String: Any]) throws -> CoreReply {
        guard let bridge else { throw IPTVError.core("catalogUnavailable") }
        try prepareGuideOwners(for: fields, bridge: bridge)
        return recordChanges(fields, try bridge.call(fields))
    }

    func requestAsync(_ fields: [String: Any]) async throws -> CoreReply {
        guard let bridge else { throw IPTVError.core("catalogUnavailable") }
        try await prepareGuideOwnersAsync(for: fields, bridge: bridge)
        return recordChanges(fields, try await bridge.callAsync(fields))
    }

    func moveNavChannel(mode: String, channelId: String, targetRegion: String, targetProvider: String, targetOrder: [String]) {
        action([
            "kind": "moveNavChannel",
            "mode": mode,
            "channel_id": channelId,
            "target_region": targetRegion,
            "target_provider": targetProvider,
            "target_order": targetOrder,
        ])
    }

    func moveNavProvider(mode: String, sourceRegion: String, provider: String, targetRegion: String, targetOrder: [String]) {
        action([
            "kind": "moveNavProvider",
            "mode": mode,
            "source_region": sourceRegion,
            "provider": provider,
            "target_region": targetRegion,
            "target_order": targetOrder,
        ])
    }

    @ObservationIgnored private var noticeDismissTask: Task<Void, Never>?

    func showError(_ error: Error) {
        let message = (error as? IPTVError)?.message ?? "Action unavailable."
        notice = message
        noticeDismissTask?.cancel()
        noticeDismissTask = Task { @MainActor [weak self] in
            do { try await Task.sleep(for: .seconds(5)) } catch { return }
            guard !Task.isCancelled, let self, self.notice == message else { return }
            self.notice = nil
            self.noticeDismissTask = nil
        }
    }

    func isProgrammeFavorited(_ title: String) -> Bool {
        guard !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return false }
        return (try? request(["kind": "programmeFavoriteStatus", "title": title]).saved) ?? false
    }

    func programmeFavoriteCandidates(_ title: String) -> [FavoriteCandidate] {
        guard !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return [] }
        return (try? request(["kind": "programmeFavoriteCandidates", "title": title]).candidates) ?? []
    }

    @discardableResult
    func setProgrammeFavorite(_ title: String, enabled: Bool) -> Bool {
        do {
            let reply = try request(["kind": "favoriteProgramme", "title": title, "enabled": enabled])
            if let settings = reply.programme_rules_settings {
                programmeRulesSettings = settings
            }
            let saved = reply.saved ?? enabled
            notice = String(localized: saved ? "programme.saved_toast" : "programme.unsaved_toast", bundle: InterfaceLanguage.bundle)
            return saved
        } catch {
            showError(error)
            return !enabled
        }
    }
}

extension LibraryModel: PlaybackDelegate {
    func playbackBusy(_ busy: Bool) { schedule.setBusy(busy) }

    func flushRecentRoutes() {
        Task(priority: .utility) { [weak self] in
            _ = try? await self?.requestAsync(["kind": "flushRecentRoutes"])
        }
    }

    private func shelfChannel(_ id: String) -> Channel? {
        channelIndex[id] ?? rawChannels.first(where: { $0.id == id })
    }

    func didPlay(_ selected: Channel) -> Bool {
        schedule.scheduleCurated()
        guard let channel = shelfChannel(selected.canonical_id ?? selected.id) ?? shelfChannel(selected.id) else { return false }
        return shelf?.record(channel) ?? false
    }

    func didCaptureShelfFrame(_ picture: CIImage, for selected: Channel) async -> Bool {
        guard let channel = shelfChannel(selected.canonical_id ?? selected.id) ?? shelfChannel(selected.id),
              let shelf else { return false }
        return await shelf.updateScreenshot(picture, for: channel)
    }
}
