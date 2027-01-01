import Foundation

struct GuideFeed: Decodable, Equatable, Identifiable, Sendable {
    let id: Int
    let name: String
    let namespace: String
    let revision: UInt64
    let airings: Int
    let skipped: Int
    let offset_minutes: Int
    let enabled: Bool
    let automatic: Bool
    let checked: Int64?
    let failed: Bool
}

struct GuideSubscriptionGroup: Identifiable {
    let source: LiveSource
    let feeds: [GuideFeed]
    let status: String
    let suggestedAddress: URL?
    var id: Int { source.slot }
}

struct GuideSourceGroups {
    var independent: [GuideFeed] = []
    var subscriptions: [GuideSubscriptionGroup] = []
}

struct GuideGroupInputs: Equatable {
    let sources: [LiveSource]
    let feeds: [GuideFeed]
    let linksRevision: Int
}

struct PlaybackGuideSnapshot {
    let channelID: String
    let guide: ChannelGuide
}

struct GuideAccess: Decodable {
    let feed: GuideFeed
    let etag: String?
    let modified: String?
    let credential_ref: String
}

struct GuideStation: Decodable {
    let feed: Int
    let id: String
    let name: String
    let source: String

    var key: String { "\(feed):\(id)" }
}

struct GuideBinding: Decodable {
    enum Kind: String, Decodable { case automatic, manual, unbound, ambiguous, missing, suspended, review }
    let kind: Kind
    let station: GuideStation?

    var title: String {
        switch kind {
        case .automatic: String(localized: "Automatic Link", bundle: InterfaceLanguage.bundle)
        case .manual: String(localized: "Manual Link", bundle: InterfaceLanguage.bundle)
        case .unbound: String(localized: "Not Linked", bundle: InterfaceLanguage.bundle)
        case .ambiguous: String(localized: "Multiple matches. Choose a station.", bundle: InterfaceLanguage.bundle)
        case .suspended: String(localized: "Guide source disabled", bundle: InterfaceLanguage.bundle)
        case .review: String(localized: "Source changed. Confirm again.", bundle: InterfaceLanguage.bundle)
        case .missing: String(localized: "Linked station unavailable", bundle: InterfaceLanguage.bundle)
        }
    }
}

struct ProgrammeFilter {
    enum Scope: String { case all, live, upcoming }
    var text = ""
    var compact = false
    var scope = Scope.all
    var category: String?
    var categoryRoot: String?
    var followed = false
    var group: String?
    var featured = false
    var recognized = false
    var curated = false
    var personalPicks = false
    var progressiveSchedule = false
    var previousScheduleWindow = false
    var fixtureTerms = ""

    var fields: [String: Any] {
        var result: [String: Any] = ["text": text, "compact": compact, "scope": scope.rawValue,
                                     "featured": featured, "recognized": recognized, "curated": curated]
        let language = InterfaceLanguage.current
        result["language"] = language == .system ? (Bundle.main.preferredLocalizations.first ?? "en") : language.rawValue
        result["followed"] = followed
        if personalPicks { result["personalPicks"] = true }
        if progressiveSchedule { result["progressiveSchedule"] = true }
        if previousScheduleWindow { result["previousScheduleWindow"] = true }
        result["group"] = group
        result["category"] = category
        result["categoryRoot"] = categoryRoot
        if !fixtureTerms.isEmpty { result["fixtureTerms"] = fixtureTerms }
        return result
    }
}

struct ProgrammeWake: Equatable {
    let token: UInt64
    let reference: Int64
    let deadline: Int64

    func wait() async -> Bool {
        while !Task.isCancelled {
            let now = Date.now.timeIntervalSince1970
            if now < Double(reference) || now >= Double(deadline) { return true }
            do { try await Task.sleep(for: .seconds(Double(deadline) - now)) }
            catch { return false }
        }
        return false
    }
}

struct GuidePage: Decodable {
    let window_count: Int
    let schedule_window: Int?
    let from: Int64
    let until: Int64
    let wake_at: Int64?
    var wake: ProgrammeWake? {
        wake_at.map { ProgrammeWake(token: token, reference: reference, deadline: $0) }
    }
    let restored: String?
    let total: Int
    let offset: Int
    let size: Int
    let reference: Int64
    let current: String?
    let categories: [String]
    let branches: [String: [String]]
    let next_change: Int64?

    var date: Date { Date(timeIntervalSince1970: TimeInterval(from)) }

    let token: UInt64
    var programmes: [ProgrammeSummary]
    let truncated: Bool
}

struct ProgrammeSummary: Decodable, Identifiable {
    struct Choice: Decodable {
        let id: String
        let name: String
        let start: Int64
        let stop: Int64?
        let source_slot: Int
        let source_name: String
        let distinguish_source: Bool?

        var key: String { "\(id)@\(start)@\(stop ?? 0)" }

        let live: Bool
    }

    let live: Bool
    let id: String
    let title: String
    let subtitle: String
    let description: String
    let editorial_description: String?
    struct Artwork: Decodable {
        let preview, full: String
    }
    let artwork: [Artwork]?
    var displayDescription: String {
        [description, editorial_description ?? ""].filter { !$0.isEmpty }.joined(separator: "\n")
    }
    let start: Int64
    let stop: Int64?
    let channels: [Choice]
    let choice_total: Int?
    let channel_count: Int?
    let default_choice: Choice?
    let can_play_default: Bool?
    struct Poster: Decodable {
        let title: String
        let summary: String
        let category: String
    }
    let poster: Poster?
    var choicePage: [Choice]?
    var candidates: [Choice] { choicePage ?? channels }
    var choiceOffset: Int?
    var choiceSize: Int?
    var offset: Int { choiceOffset ?? 0 }
    var step: Int { choiceSize ?? channels.count }
    var hasNext: Bool { offset + candidates.count < (choice_total ?? channels.count) }
    let recognition: ProgrammeRecognition?
}

struct GuideValidation: Encodable, Sendable {
    let checked: Int64
    let etag: String?
    let modified: String?

    var fields: [String: Any] {
        var values: [String: Any] = ["checked": checked]
        values["etag"] = etag
        values["modified"] = modified
        return values
    }
}

struct GuideImport: Encodable, Sendable {
    let id: Int
    let name: String
    let namespace: String
    let credential_ref: String
    let expected_revision: UInt64
    let replacement_version: UInt64?
    let file: String
    let validation: GuideValidation

    var fields: [String: Any] {
        var fields: [String: Any] = [
            "id": id, "name": name, "namespace": namespace, "credential_ref": credential_ref,
            "expected_revision": expected_revision, "file": file, "validation": validation.fields
        ]
        fields["replacement_version"] = replacement_version
        return fields
    }
}

struct GuideOwnerVersion: Decodable, Sendable {
    let catalog: UInt64
    let guide: UInt64

    var fields: [String: UInt64] { ["catalog": catalog, "guide": guide] }
}

struct ProgrammeTarget: Decodable, Identifiable {
    let id: String
    let name: String
    let category: String
    let language: String?

    var localizedLanguage: String? {
        guard let code = language, !code.isEmpty else { return nil }
        let locale = InterfaceLanguage.presentationLocale
        let display = locale.localizedString(forLanguageCode: code) ?? code
        return display.isEmpty ? nil : display
    }

    var categoryWithLanguage: String {
        guard let lang = localizedLanguage else { return category }
        return category.isEmpty ? lang : "\(category) · \(lang)"
    }
}

struct ProgrammeRecognition: Decodable {
    let target: ProgrammeTarget
    let manual: Bool
    let featured: Bool
    let category_overridden: Bool
}

struct ProgrammeCorrectionMenu: Decodable {
    let token: UInt64
    let title: String
    let channel: String
    let source: String
    let current: ProgrammeRecognition?
    let has_manual: Bool
    let options: [ProgrammeTarget]
    let categories: [String]
}

struct ProgrammeRulePreview: Decodable {
    let id: String
    let token: UInt64
    let name: String
    let count: Int
    let content_version: String
    let replacing: Bool
}

struct GuideReport: Decodable {
    let version: UInt64
    let catalog: UInt64
    let feeds: [GuideFeed]
    let counts: [String: Int]
    let affected: [String: Int]
    let next: Int
    let total: Int
    let live: Int
    let coverage_snapshot: GuideCoverageSnapshot?
}

struct GuideCoverageSnapshot: Decodable {
    let checked: Int64
    let live: Int
    let total: Int
}

struct ChannelGuide: Decodable {
    let wake_at: Int64?
    struct Row: Decodable, Identifiable, Equatable {
        let id: Int64
        let start: Int64
        let stop: Int64?
        let title: String
        let subtitle: String
        let description: String
        let live: Bool
    }
    let version: UInt64
    let kind: GuideBinding.Kind
    let station: GuideStation?
    let rows: [Row]
    let current: Int64?
    let next: Int64?
    let truncated: Bool?
}

// Index one full channelGuide response, keeping the original row IDs for focus and live badges.
struct ChannelGuideDays {
    let guide: ChannelGuide
    let today: Date
    let dates: [Date]
    let labels: [Date: String]
    let rows: [Date: [ChannelGuide.Row]]

    init(_ guide: ChannelGuide, reference: Date, calendar: Calendar = .current) {
        let day = calendar.startOfDay(for: reference)
        var groups = Dictionary(grouping: guide.rows) { row in
            calendar.startOfDay(for: Date(timeIntervalSince1970: Double(row.start)))
        }
        if groups[day] == nil { groups[day] = [] }
        if let current = guide.rows.first(where: { $0.id == guide.current }),
           current.start < Int64(day.timeIntervalSince1970) {
            groups[day, default: []].insert(current, at: 0)
        }
        self.guide = guide
        today = day
        let dates = guide.rows.isEmpty ? [] : groups.keys.sorted()
        self.dates = dates
        rows = groups
        let locale = InterfaceLanguage.presentationLocale
        let relative = DateFormatter()
        relative.locale = locale
        relative.calendar = calendar
        relative.dateStyle = .short
        relative.doesRelativeDateFormatting = true
        labels = Dictionary(uniqueKeysWithValues: dates.map { date in
            let offset = calendar.dateComponents([.day], from: day, to: date).day ?? 0
            let label = abs(offset) <= 1 ? relative.string(from: date)
                : date.formatted(.dateTime.month(.defaultDigits).day().locale(locale))
            return (date, label)
        })
    }
}

struct ProgrammeLibrary: Decodable {
    struct Category: Decodable, Identifiable {
        let name: String
        let count: Int
        var id: String { name }
    }
    let categories: [Category]?
    struct Row: Decodable, Identifiable {
        let target: ProgrammeTarget
        let preference: Preference?
        var id: String { target.id }
    }
    struct Preference: Decodable {
        let followed: Bool
        let blocked: Bool
        let groups: Set<String>
        let schedule: Schedule?
    }
    struct Schedule: Decodable {
        var zone = TimeZone.current.identifier
        var frequency = "irregular"
        var weekdays: Set<Int> = []
        var minute: Int?
        var duration: Int?
        var channels: Set<String> = []
    }
    let version: UInt64
    let groups: [String]
    let rows: [Row]
    let total: Int
}

struct ProgrammePattern: Decodable {
    let kind: String
    let count: Int
    let interval: Double?
    let partial: Bool

    var summary: String {
        let prefix = partial ? String(localized: "Partial Data", bundle: InterfaceLanguage.bundle) + " · " : ""
        guard let interval else { return prefix + String(localized: "Not enough airings on this channel.", bundle: InterfaceLanguage.bundle) }
        let hours = (interval / 3600).formatted(.number.precision(.fractionLength(0...1)).locale(InterfaceLanguage.presentationLocale))
        let state = kind == "stale" ? "Past pattern expired" : (kind == "frequent" ? "Frequent Airings" : "Regular Schedule")
        return prefix + NSLocalizedString(state, bundle: InterfaceLanguage.bundle, comment: "") + " · " + String(localized: "同台 \(count) 次，间隔约 \(hours) 小时", bundle: InterfaceLanguage.bundle)
    }
}
