enum LivePanel: Hashable {
    case channels, raw, status, channelInfo, enginePicker, audioChannelPicker, subtitlePicker, translationPicker, playbackTranslationSettings, playbackSources, statusGroups, settings, advanced, general, language, region, channelNames, visibility, captionStyle, translationSettings, backup, sources, sourceEditor, rules
    case favorites, personal, followedProgrammes, about, search, guides, channelGuide, guideBinding, programmes
    case programmeLibrary, programmeRules, programmeCorrection
    case minimalSettings, channelNavigation, channelStyle, captionSettings, channelSettings, programmeSettings, displaySettings, networkSettings, captionDiagnostics

    var browsing: Bool { self == .channels || self == .raw || self == .backup || self == .programmes || self == .programmeCorrection || self == .search }
}

struct LiveNavigation {
    private var path: [LivePanel] = []
    private(set) var returningFrom: LivePanel?
    private(set) var directoryPresentation = 0
    var panel: LivePanel? { path.last }

    var hasProgrammePage: Bool {
        path.contains { [.search, .programmes, .programmeLibrary, .followedProgrammes, .programmeCorrection].contains($0) }
    }

    var needsSelection: Bool { path.contains(.status) }

    mutating func open(_ destination: LivePanel) {
        guard !path.contains(destination) else { return }
        if destination == .channels || destination == .raw { directoryPresentation &+= 1 }
        returningFrom = nil
        path.append(destination)
    }

    mutating func back() {
        returningFrom = path.popLast()
    }

    mutating func live() {
        path.removeAll()
        returningFrom = nil
    }
}

// UIPress timestamps are monotonic. A cancelled or repeated release has no action.
struct SelectPress {
    private var began: Double?

    mutating func begin(at time: Double) {
        if began == nil { began = time }
    }

    mutating func cancel() { began = nil }

    mutating func end(at time: Double) -> LivePanel? {
        defer { cancel() }
        guard let began, time >= began else { return nil }
        return time >= began + 0.55 ? .search : .status
    }
}
