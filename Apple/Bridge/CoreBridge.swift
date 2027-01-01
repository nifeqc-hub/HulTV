import Foundation

final class Channel: Decodable, Identifiable, Sendable {
    let id: String
    let name: String
    let category: String?
    let folder: String?
    let folder_region: String?
    let line_count: Int
    let canonical_id: String?
    let adult: Bool?

    init(renaming channel: Channel, to label: String) {
        id = channel.id
        name = label
        category = channel.category
        folder = channel.folder
        folder_region = channel.folder_region
        line_count = channel.line_count
        canonical_id = channel.canonical_id
        adult = channel.adult
    }

    var displayName: String { name.isEmpty ? String(localized: "Unnamed Channel", bundle: InterfaceLanguage.bundle) : name }
}

struct LiveSource: Decodable, Equatable {
    var needsCredentials: Bool { kind != nil && last_success == nil }
    let slot: Int
    let name: String
    let namespace: String
    let kind: SourceKind?
    let last_success: UInt64?
    let channel_count: Int?
    let instance: String?
    private let enabled: Bool?
    var isEnabled: Bool { enabled ?? true }
}

struct Subscription: Decodable {
    let kind: SourceKind
    let credential_ref: String
    let revision: UInt64
    let etag: String?
    let modified: String?
}

struct RuleMember: Decodable {
    let title: String
    let channel: String
}

struct RuleUsage: Decodable {
    struct Group: Decodable, Identifiable {
        let name: String
        let channels: Int
        var id: String { name }
    }
    let channels: Int
    let groups: [Group]
}

struct BuiltinChannelRules: Decodable {
    var ordinary = true
    var supplemental = true
}

struct RuleSummary: Identifiable, Decodable, Equatable, Hashable {
    let id: String
    let name: String
    let enabled: Bool
    let count: Int
    let content_version: String?
    let hidden_count: Int?

    private enum CodingKeys: String, CodingKey {
        case id, name, enabled, count, content_version, hidden_count
    }

    init(id: String, name: String, enabled: Bool, count: Int, content_version: String?, hidden_count: Int? = nil) {
        self.id = id
        self.name = name
        self.enabled = enabled
        self.count = count
        self.content_version = content_version
        self.hidden_count = hidden_count
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        count = try c.decodeIfPresent(Int.self, forKey: .count) ?? 0
        content_version = try c.decodeIfPresent(String.self, forKey: .content_version)
        hidden_count = try c.decodeIfPresent(Int.self, forKey: .hidden_count)
    }
}

struct RulePreview: Decodable {
    let id: String
    let token: UInt64
    let name: String
    let rules: Int
    let replacing: Bool
    let before: Int
    let after: Int
    let mapped: Int
}

struct PersonalDirectory: Decodable {
    struct Group: Decodable, Identifiable {
        let name: String
        let channels: [String]
        var id: String { name }
    }
    let favorites: [String]
    let groups: [Group]
    let last_channel: String?
}


struct RuleFeed: Decodable {
    let id: String
    let programme: Bool
    let credential: String
    let hours: Int
    let revision: UInt64
    let checked: UInt64
    let due: Bool
    let etag: String?
    let modified: String?
}

struct ChannelPage: Decodable {
    let ids: [String]
    let offset, size, total: Int
}

struct RefreshPlan: Decodable {
    let sources: [LiveSource]
    let check_after: TimeInterval
    let check_rules: Bool
}

struct ProgrammeRulesSettings: Decodable {
    let enabled: Bool
    let ordinary_enabled: Bool
    let state: String
    let revision: UInt64
}

typealias PackSelectionTab = RuleSummary

struct PackChannelEntry: Decodable, Identifiable, Hashable {
    let key: String
    let name: String
    let visible: Bool
    var id: String { key }
}

struct PackChannelFolder: Decodable, Identifiable, Hashable {
    let name: String
    let channels: [PackChannelEntry]
    var id: String { name }
}

struct PackChannelCategory: Decodable, Identifiable, Hashable {
    let name: String
    let folders: [PackChannelFolder]?
    let items: [PackProgrammeItem]?
    var id: String { name }
}

struct PackProgrammeItem: Decodable, Identifiable, Hashable {
    let id: String
    let name: String
    let visible: Bool
}

struct PackProgrammeCategory: Decodable, Identifiable, Hashable {
    let name: String
    let items: [PackProgrammeItem]
    var id: String { name }
}

struct FavoriteCandidate: Decodable, Identifiable, Hashable {
    let keyword: String
    let saved: Bool
    var id: String { keyword }
}

struct CoreReply: Decodable {
    let speech_route: String?
    let status: String?
    let saved: Bool?
    let candidates: [FavoriteCandidate]?
    let curated_ready: Bool?
    let active_pack: String?
    let total: Int?
    let visible_count: Int?
    let categories: [PackChannelCategory]?
    let curated_reused: Bool?
    let caption_languages: [String]?
    let caption_index: Int?
    let caption_names: [String]?
    let caption_revision, caption_epoch: UInt64?
    let caption_fetch: [CaptionFetch]?
    let caption_wait: Int?
    let caption_track_unusable: Bool?
    let caption_track_reason: String?
    let next_us: Int64?
    let service_url, service_body, service_text: String?
    let service_provider, service_meter, service_vault, service_session: String?
    let service_headers: [String:String]?
    let service_budget_ms, service_max_body_bytes, service_corrective_min_ms, service_retry_ms: Int?
    let service_blocked: Bool?
    let service_status: Int?
    let caption_delay_ms: UInt32?
    let translation_job: CaptionJob?
    let translation_jobs: [CaptionJob]?
    let translation_preroll_ready: Bool?
    let caption_start_ready: Bool?
    let caption_start_phase: String?
    let caption_start_timed_out: Bool?
    let translation_rejection: String?
    let translation_warning: String?
    let translation_generation, translation_id: UInt64?
    let translation_native_id: UInt64?
    let translation_start_by: Int64?
    let translation_original: CaptionLine?
    let caption_presentation_us: Int64?
    let translation_layout: String?
    let reserved_rows: Int?
    let refresh_clock: Bool?
    let companion_text, companion_language: String?
    let rows: [CaptionLine]?
    let speech_end_us: Int64?
    let speech_start_us, speech_start_by_us, speech_visible_until_us: Int64?
    let speech_natural_until_us: Int64?
    struct SpeechDrop: Decodable, Sendable {
        let cue_id, cue_revision: UInt64
        let start_us, end_us, deadline_us: Int64
        let clock_us: Int64?
        let reason: String
    }
    let speech_drops: [SpeechDrop]?
    struct Binding: Decodable { let id: String?; let stop: Bool }
    let playback_binding: Binding?
    let choices: [ProgrammeSummary.Choice]?
    let catalog_changed: Bool?
    let catalog_version: UInt64?
    let channel_names: [String: String]?
    let channel_page: ChannelPage?
    let refresh_plan: RefreshPlan?
    let rule_intervals: [Int]?
    let frequent_channels: [String]?
    let directory: [ChannelDirectory.Section]?
    let channel_navigation_enabled: Bool?
    let builtin_channel_rules: BuiltinChannelRules?
    let has_classified_channels: Bool?
    let upload_url: String?
    let upload: String?
    let upload_name: String?
    let count: Int?
    let entries: Int?
    let rule_feeds: [RuleFeed]?
    let rule_usage: [String: RuleUsage]?
    let rule_categories: [String: [String]]?
    let rule_members: [RuleMember]?
    let unchanged: Bool?
    let backup_document: String?
    let backup_preview: BackupPreview?
    let retired_sources: [String]?
    let cleared_slots: [Int]?
    let channels: [Channel]?
    let resume_channel: Channel?
    let sources: [LiveSource]?
    let raw_channels: [Channel]?
    let subscription: Subscription?
    let packs: [RuleSummary]?
    let preview: RulePreview?
    struct History: Decodable { let last_channel: String? }
    let history: History?
    let history_failed: Bool?
    let recent_route_pending: Bool?
    let personal: PersonalDirectory?
    let default_user_agent: String?
    struct SourceDetails: Decodable {
        let pinned_engine: PlaybackEngine?
        struct Item: Decodable, Identifiable {
            let slot: Int
            let status: String
            let startup_ms: Int?
            let recommended: Bool
            var id: Int { slot }
        }
        let pinned_slot: Int?
        let items: [Item]
    }
    let channel_sources: [Int]?
    let channel_source_details: SourceDetails?
    let channel_guide: ChannelGuide?
    let guide_report: GuideReport?
    let guide_candidates: [[Int]]?
    let guide_links: GuideLinks?
    let guide_feed: GuideFeed?
    let due_guides: [Int]?
    let guide_feeds: [GuideFeed]?
    let guide_coverage_snapshot: GuideCoverageSnapshot?
    let guide_owner_version: GuideOwnerVersion?
    let reuse_staged_guide: Bool?
    let guide_access: GuideAccess?
    let guide_binding: GuideBinding?
    let guide_stations: [GuideStation]?
    let fixture_channels: [String]?
    let guide_page: GuidePage?
    let programme_pattern: ProgrammePattern?
    let programme_library: ProgrammeLibrary?
    let programme_packs: [RuleSummary]?
    let programme_rules_settings: ProgrammeRulesSettings?
    let programme_preview: ProgrammeRulePreview?
    let programme_correction: ProgrammeCorrectionMenu?
    let command: PlaybackCommand?
    let error: String?
}

enum PlaybackEngine: String, Decodable {
    case system, tvEngine
}

struct PlaybackCommand: Decodable {
    let continuing: Bool?
    let engine: PlaybackEngine?
    enum Kind: String, Decodable { case start, release, playing, refresh, end }
    let kind: Kind
    let attempt: UInt64?
    let slots: [Int]?
    let timeout_ms: Int?
    let address: String?
    let credential_ref: String?
    let source: String?
    let source_slot: Int?
    let agent_ref: String?
    let reason: String?
    let recovery: String?
    let failure: String?
    let line_count: Int?
    let engine_count: Int?
    let last_engine: PlaybackEngine?
}

/// Rust synchronizes the shared handle. Only background work queues here.
/// A queued call retains this bridge until its owned reply has been decoded.
final class CoreBridge: @unchecked Sendable {
    private let handle: OpaquePointer
    private let jobs = DispatchQueue(label: "iptv.catalog.requests", qos: .utility)

    init(path: String, language: String? = nil, showAdult: Bool = false, allowResume: Bool = false) throws {
        let opened = if let language {
            language.withCString { iptv_open_display(path, $0, showAdult, allowResume) }
        } else {
            iptv_open_display(path, nil, showAdult, allowResume)
        }
        guard let handle = opened else { throw IPTVError.core("catalogUnavailable") }
        self.handle = handle
    }

    deinit {
        // A running call keeps the bridge alive. Only disposal remains here.
        let address = UInt(bitPattern: handle)
        jobs.async { iptv_close(OpaquePointer(bitPattern: address)) }
    }

    func call(_ request: [String: Any]) throws -> CoreReply {
        let data = try JSONSerialization.data(withJSONObject: request)
        let input = String(decoding: data, as: UTF8.self)
        return try perform(input)
    }

    // Request builders use value-type JSON trees. Keep the captured snapshot
    // immutable across the serial worker boundary, including during encoding.
    private final class Job: @unchecked Sendable {
        let fields: [String: Any]
        private let lock = NSLock()
        private var cancelled = false

        init(fields: [String: Any]) { self.fields = fields }

        func cancel() { lock.withLock { cancelled = true } }

        func run(on bridge: CoreBridge) throws -> CoreReply {
            // Once admitted, let Rust finish and return the real transaction outcome.
            if lock.withLock({ cancelled }) { throw CancellationError() }
            return try bridge.call(fields)
        }
    }

    @MainActor
    func callAsync(_ request: [String: Any]) async throws -> CoreReply {
        let job = Job(fields: request)
        // Drain a committed batch even when the foreground worker was cancelled.
        let drain = request["kind"] as? String == "snapshot"
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                jobs.async { continuation.resume(with: Result { try job.run(on: self) }) }
            }
        } onCancel: {
            if !drain { job.cancel() }
        }
    }

    private func perform(_ input: String) throws -> CoreReply {
        let result = withExtendedLifetime(self) { iptv_request(handle, input) }
        guard let output = result else { throw IPTVError.core("catalogUnavailable") }
        return try Self.decode(output)
    }

    static func importGuide(path: String, update: GuideImport) throws -> GuideFeed {
        let data = try JSONEncoder().encode(update)
        let input = String(decoding: data, as: UTF8.self)
        guard let output = iptv_import_guide(path, input, nil, { _ in Task.isCancelled }), let feed = try decode(output).guide_feed else {
            throw IPTVError.core("guideUnavailable")
        }
        return feed
    }

    private static func decode(_ output: UnsafeMutablePointer<CChar>) throws -> CoreReply {
        defer { iptv_free_reply(output) }
        let reply = try JSONDecoder().decode(CoreReply.self, from: Data(bytes: output, count: strlen(output)))
        if let error = reply.error { throw IPTVError.core(error) }
        return reply
    }
}

enum IPTVError: Error {
    case core(String)
    case invalidAddress
    case importDownload

    var message: String {
        switch self {
        case .invalidAddress: "Enter an HTTP or HTTPS URL."
        case .importDownload: "Can’t read the M3U file."
        case .core("liveStreamUseDirect"): "source.useDirect"
        case .core("emptyTuner"): "source.emptyTuner"
        case .core("tvheadendAddress"): "source.tvheadendAddressError"
        case .core("tvheadendLogin"): "source.tvheadendLogin"
        case .core("tvheadendResponse"): "source.tvheadendResponse"
        case .core("tvheadendEmpty"): "source.tvheadendEmpty"
        case .core("boxCastChannel"): "source.boxCastChannelError"
        case .core("boxCastResponse"): "source.boxCastResponse"
        case .core("boxCastOffAir"): "source.boxCastOffAir"
        case .core("playlistTooLarge"): "M3U file exceeds 8 MB."
        case .core("unsupportedLine"): "Unsupported stream. Use HTTP or HTTPS."
        case .core("channelUnavailable"): "Channel unavailable."
        case .core("invalidXtream"): "Xtream login failed or list is invalid."
        case .core("invalidCredentials"): "Enter a valid Xtream username and password."
        case .core("credentialUnavailable"): "Credentials unavailable. Save the source again."
        case .core("staleSource"): "Source changed. Update discarded."
        case .core("stalePreview"): "List or rules changed. Preview again."
        case .core("invalidRules"): "Invalid rules or duplicate conditions."
        case .core("invalidGroup"): "Use up to 80 characters for the group name."
        case .core("duplicateGroup"): "Group name already in use."
        case .core("invalidProgrammeRules"): "Invalid programme rules or conflicting conditions."
        case .core("programmeRuleLimit"): "Too many programme rules or file too large."
        case .core("staleProgrammeRules"): "Data changed. Preview again. (2)"
        case .core("programmeRulesDisabled"): "Off"
        case .core("programmeRulesUnavailable"): "Programme rule error"
        case .core("invalidSchedule"): "Check time zone, start and duration."
        case .core("invalidProgrammePreference"): "Enter a unique name"
        case .core("programmeStorage"): "Can’t read or save rules and corrections."
        case .core("invalidProgrammeCorrection"): "Correction or category expired. Select again."
        case .core("noProgrammeCorrection"): "No current show to correct"
        case .core("ambiguousProgrammeCorrection"): "Overlapping airings. Choose one from the list."
        case .core("invalidGuide"): "Invalid or empty guide. Previous guide kept."
        case .core("guideUnavailable"): "Can’t load guide"
        case .core("guideUnreadable"): "Can’t read XMLTV file."
        case .core("guideLimit"): "Guide too large or too many entries."
        case .core("duplicateGuide"): "URL already added. Refresh the existing source."
        case .core("invalidGuideSource"): "Enter a valid guide name and URL."
        case .core("staleGuideSource"): "Source changed. Refresh again."
        case .core("guideStationUnavailable"): "Content updated. Select again."
        case .core("staleProgramme"): "Guide or channel changed. Reopen the list."
        case .core("programmeNotLive"): "Not live. Refresh the list."
        case .core("invalidSource"): "Enter a source name."
        case .core("catalogUnavailable"): "Can’t load channel list"
        case .core("internalError"): "Action unavailable."
        default: "Action unavailable."
        }
    }
}

#if DEBUG && targetEnvironment(simulator)
extension CoreBridge {
    // Replay raw protocol replies in a fresh database, independent of the live app.
    static func replayDecisions() throws {
        let documents = URL.documentsDirectory
        let root = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let path = root.appending(path: "catalog.sqlite").path
        let bridge = try CoreBridge(path: path)
        let data = try Data(contentsOf: documents.appending(path: "decisions.json"))
        guard let steps = try JSONSerialization.jsonObject(with: data) as? [[String: Any]] else {
            throw IPTVError.core("invalidRequest")
        }
        var replies: [Any] = []
        for var step in steps {
            let xml = step.removeValue(forKey: "xml") as? String
            if let xml {
                let file = root.appending(path: "input.xml")
                try xml.write(to: file, atomically: true, encoding: .utf8)
                step["file"] = file.path
            }
            let input = String(decoding: try JSONSerialization.data(withJSONObject: step), as: UTF8.self)
            let reply = xml == nil ? iptv_request(bridge.handle, input) : iptv_import_guide(path, input, nil, { _ in false })
            guard let reply else { throw IPTVError.core("invalidRequest") }
            defer { iptv_free_reply(reply) }
            replies.append(try JSONSerialization.jsonObject(with: Data(String(cString: reply).utf8)))
        }
        try JSONSerialization.data(withJSONObject: replies).write(to: documents.appending(path: "reply.json"), options: .atomic)
    }
}
#endif
