import SwiftUI

struct PlaybackStatusOverlay: View {
    enum ControlFocus: Hashable {
        case settings
        case channelInfo
        case infoRow(String)
        case guideSummary
        case guide(ChannelGuideView.Target)
        case sources
        case engine
        case engineChoice(PlaybackEngine)
        case automaticEngine
        case captions, translation, audioChannel, audioChannelChoice(Int), captionOption(Int)
    }

    let model: LibraryModel
    let panel: LivePanel
    let back: () -> Void
    let initialFocus: LivePanel?
    let open: (LivePanel) -> Void
    let returnToLive: () -> Void
    private var showingTranslationSettings: Bool { panel == .playbackTranslationSettings }
    private var infoExpanded: Bool { panel == .channelInfo }
    private static let controlHeight = TVPlaybackLayout.controlHeight
    private static let controlPopupOffset = TVPlaybackLayout.popupOffset
    @State private var guideDays: ChannelGuideDays?
    @State private var returnToGuide = 0
    @State private var currentProgrammeFavorited = false
    @State private var choosingFavoriteKeyword = false
    @State private var favoriteCandidates: [FavoriteCandidate] = []
    @State private var choosingLanguage = false
    @State private var choosingDiagnosticDuration = false
    @AppStorage("interfaceSize") private var interfaceSize = TVInterfaceSize.automatic
    @Environment(\.tvInterfaceViewport) private var viewport
    private var guideHidesChrome: Bool {
        panel == .channelGuide && (interfaceSize == .extraLarge || interfaceSize == .huge)
    }
    private var detailedGuideChannel: String? {
        guard panel == .channelGuide, let channel = model.selection else { return nil }
        return channel.canonical_id ?? channel.id
    }
    private var guide: ChannelGuide? {
        guard let channel = model.selection, let snapshot = model.playbackGuide,
              snapshot.channelID == (channel.canonical_id ?? channel.id) else { return nil }
        return snapshot.guide
    }
    private var currentProgrammeTitle: String? {
        guard let guide, let id = guide.current else { return nil }
        let title = guide.rows.first(where: { $0.id == id })?.title.trimmingCharacters(in: .whitespacesAndNewlines)
        return (title?.isEmpty == false) ? title : nil
    }
    @FocusState private var focus: ControlFocus?
    @State private var channelArrivalControl: ControlFocus?
    @State private var captionReadiness: CaptionReadiness?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private var showsTranslationSetup: Bool {
        let captions = model.media.captions
        let setupFromReadiness = captionReadiness?.needsTranslationSetup == true
        return !captions.speechFailed && !captions.missingSource
            && (captions.needsSetup || captions.translation.unavailable || setupFromReadiness)
    }
    private var pickerTransition: AnyTransition {
        reduceMotion ? .opacity : .opacity.combined(with: .offset(y: 10))
    }

    @AppStorage("manualEngineSelection") private var manualEngineSelection = false
    @AppStorage("manualSourceSelection") private var manualSourceSelection = false
    @AppStorage("manualAudioChannelSelection") private var manualAudioChannelSelection = false
    @AppStorage("showHudChannelCard") private var showHudChannelCard = true
    @AppStorage("showHudGuideCard") private var showHudGuideCard = true

    private var showsChannelCard: Bool { model.selection != nil && showHudChannelCard }
    private var showsGuideCard: Bool { model.selection != nil && showHudGuideCard }

    private var bottomControls: [ControlFocus] {
        var controls: [ControlFocus] = []
        if model.selection != nil && manualSourceSelection { controls.append(.sources) }
        if manualEngineSelection { controls.append(.engine) }
        if model.media.captions.subtitlesFeatureEnabled { controls.append(.captions) }
        if model.media.captions.translationFeatureEnabled { controls.append(.translation) }
        if manualAudioChannelSelection { controls.append(.audioChannel) }
        return controls
    }

    private var defaultControlFocus: ControlFocus {
        showsGuideCard ? .guideSummary : (bottomControls.first ?? (showsChannelCard ? .channelInfo : .settings))
    }

    private var channelDownControl: ControlFocus? {
        let controls = bottomControls
        if let channelArrivalControl, controls.contains(channelArrivalControl) {
            return channelArrivalControl
        }
        return controls.last
    }

    private var settingsButton: some View {
        Button {
            open(.settings)
        } label: {
            Label("Settings", systemImage: "gearshape")
                .font(AppTheme.Typography.statusTitle)
                .padding(.horizontal, 24)
                .frame(minWidth: 148, minHeight: Self.controlHeight, maxHeight: Self.controlHeight)
        }
        .buttonStyle(PlaybackGlassTileButtonStyle(cornerRadius: 24, anchor: .topTrailing))
        .focused($focus, equals: .settings)
        .accessibilityIdentifier("playback.settings")
        .onMoveCommand { direction in
            switch direction {
            case .down: focus = defaultControlFocus
            case .left:
                if showsChannelCard { focus = .channelInfo }
            default: break
            }
        }
    }

    private func moveFromBottom(_ control: ControlFocus, direction: MoveCommandDirection) {
        let controls = bottomControls
        guard let index = controls.firstIndex(of: control) else { return }
        switch direction {
        case .up: focus = showsChannelCard ? .channelInfo : .settings
        case .left:
            if index > 0 { focus = controls[index - 1] }
        case .right:
            if index + 1 < controls.count { focus = controls[index + 1] }
            else if showsGuideCard { focus = .guideSummary }
        default: break
        }
    }

    private var playbackControls: some View {
        let channel = model.selection
        let captions = model.media.captions
        let guideSize = TVPlaybackLayout.guideSize(in: viewport, buttonCount: bottomControls.count)
        return ZStack {
            if panel == .status {
                settingsButton
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
            }
            if let channel, showsChannelCard, !guideHidesChrome {
                channelStatusCard(channel)
                    .disabled(panel != .status)
                    .overlay(alignment: .topLeading) {
                        if infoExpanded {
                            channelInfoPanel(channel)
                                .offset(y: Self.controlHeight + 14)
                                .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(y: -10)))
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
            if channel != nil, showsGuideCard {
                if guideHidesChrome {
                    let expandedWidth = min(max(guideSize.width, viewport.width * 0.66), 1240)
                    let expandedHeight = min(max(guideSize.height, viewport.height * 0.84), 860)
                    ChannelGuideView(model: model, schedule: guideDays, focus: $focus, returnToGuide: returnToGuide)
                        .frame(width: expandedWidth, height: expandedHeight)
                        .playbackGlass(cornerRadius: AppTheme.Layout.panelCornerRadius)
                        .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.98)))
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .center)
                } else {
                    VStack(alignment: .trailing, spacing: TVPlaybackLayout.guideSpacing) {
                        if panel == .channelGuide {
                            ChannelGuideView(model: model, schedule: guideDays, focus: $focus, returnToGuide: returnToGuide)
                                .frame(width: guideSize.width, height: guideSize.height)
                                .playbackGlass(cornerRadius: AppTheme.Layout.panelCornerRadius)
                                .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(y: 10)))
                        }
                        programmeSummaryCard(width: guideSize.width)
                            .disabled(panel != .status && panel != .channelGuide)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
                }
            }
            if !guideHidesChrome {
                HStack(spacing: TVPlaybackLayout.spacing) {
                if let channel, manualSourceSelection {
                    circularTile(id: .sources, title: "Playback Source", value: model.activeSource,
                                 systemImage: "antenna.radiowaves.left.and.right") {
                        open(.playbackSources)
                    }
                    .accessibilityIdentifier("playback.sources")
                    .overlay(alignment: .bottomLeading) {
                        if panel == .playbackSources {
                            PlaybackSourcesView(model: model, channel: channel, close: back, didChoose: returnToLive)
                                .offset(y: -Self.controlPopupOffset)
                                .transition(pickerTransition)
                        }
                    }
                    .zIndex(1)
                }
                if manualEngineSelection {
                    circularTile(id: .engine, title: "Player", value: model.activeEngine == .system ? "AVPlayer" : "TVEngine",
                                 systemImage: "play.rectangle") { open(.enginePicker) }
                        .accessibilityIdentifier("playback.engine")
                }
                if captions.subtitlesFeatureEnabled {
                    circularTile(id: .captions, title: "Subtitles", value: nil,
                                 systemImage: "captions.bubble", active: captions.standaloneActive) {
                        open(.subtitlePicker)
                    }
                    .accessibilityIdentifier("playback.captions")
                }
                if captions.translationFeatureEnabled {
                    circularTile(id: .translation, title: "Translation", value: nil,
                                 systemImage: "character.bubble", active: captions.translation.active) {
                        open(.translationPicker)
                    }
                    .accessibilityIdentifier("playback.translation")
                }
                if manualAudioChannelSelection {
                    circularTile(
                        id: .audioChannel,
                        title: "Audio Channel",
                        value: audioChannelValueLabel(model.media.audioChannelMode),
                        systemImage: "speaker.wave.2",
                        active: model.media.audioChannelMode != 0
                    ) {
                        open(.audioChannelPicker)
                    }
                    .accessibilityIdentifier("playback.audioChannel")
                }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
            }

            if panel == .enginePicker && manualEngineSelection {
                let engineLeading = channel != nil && manualSourceSelection ? Self.controlHeight + TVPlaybackLayout.spacing : 0
                engineChoices
                    .focusSection()
                    .padding(.bottom, Self.controlPopupOffset)
                    .padding(.leading, engineLeading)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                    .transition(pickerTransition)
            }

            if panel == .audioChannelPicker && manualAudioChannelSelection {
                let precedingCount = bottomControls.firstIndex(of: .audioChannel) ?? 0
                let leading = CGFloat(precedingCount) * (Self.controlHeight + TVPlaybackLayout.spacing)
                audioChannelChoices
                    .focusSection()
                    .padding(.bottom, Self.controlPopupOffset)
                    .padding(.leading, leading)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                    .transition(pickerTransition)
            }

            if (panel == .subtitlePicker && captions.subtitlesFeatureEnabled)
                || (panel == .translationPicker && captions.translationFeatureEnabled) {
                captionChoices
                    .focusSection()
                    .padding(.bottom, Self.controlPopupOffset)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                    .transition(pickerTransition)
            }
        }
    }

    var body: some View {
        let channel = model.selection
        let captions = model.media.captions
        return playbackControls
            .defaultFocus($focus, defaultControlFocus)
            .onChange(of: focus) { previous, current in
                guard panel == .status, current == .channelInfo else { return }
                if let previous, bottomControls.contains(previous) {
                    channelArrivalControl = previous
                } else if previous == .settings || previous == .guideSummary {
                    channelArrivalControl = nil
                }
            }
            .opacity(showingTranslationSettings ? 0 : 1)
            .disabled(showingTranslationSettings)
            .accessibilityHidden(showingTranslationSettings)
            .overlay(alignment: .center) {
                if showingTranslationSettings {
                    TranslationSettings(captions: model.media.captions, close: back)
                        .transition(pickerTransition)
                }
            }
            .animation(reduceMotion ? nil : AppTheme.Motion.panel, value: panel)
            .task(id: detailedGuideChannel) {
                guideDays = nil
                guard let id = detailedGuideChannel else { return }
                let reference = Date()
                do {
                    guard let result = try await model.channelSchedule(id, at: Int64(reference.timeIntervalSince1970)),
                          !Task.isCancelled else { return }
                    guideDays = ChannelGuideDays(result, reference: reference)
                } catch {
                    guard !Task.isCancelled else { return }
                    model.guideError(error)
                }
            }
            .task(id: panel) {
                await Task.yield()
                guard !Task.isCancelled else { return }
                switch panel {
                case .subtitlePicker:
                    if !captions.subtitlesFeatureEnabled { back(); return }
                    focus = .captionOption(-1)
                case .translationPicker:
                    if !captions.translationFeatureEnabled { back(); return }
                    focus = .captionOption(initialFocus == .playbackTranslationSettings && showsTranslationSetup ? -4 : -1)
                case .enginePicker: focus = .engineChoice(model.activeEngine)
                case .audioChannelPicker: focus = .audioChannelChoice(model.media.audioChannelMode)
                case .channelInfo:
                    switch initialFocus {
                    case .statusGroups: focus = .infoRow("groups")
                    case .guideBinding: focus = .infoRow("binding")
                    case .programmeCorrection: focus = model.status == .playing ? .infoRow("correction") : .infoRow("favorite")
                    default: focus = .infoRow("favorite")
                    }
                case .status:
                    switch initialFocus {
                    case .settings: focus = .settings
                    case .channelGuide: focus = showsGuideCard ? .guideSummary : defaultControlFocus
                    case .channelInfo: focus = channel != nil ? .channelInfo : defaultControlFocus
                    case .subtitlePicker: focus = captions.subtitlesFeatureEnabled ? .captions : defaultControlFocus
                    case .translationPicker: focus = captions.translationFeatureEnabled ? .translation : defaultControlFocus
                    case .enginePicker: focus = manualEngineSelection ? .engine : defaultControlFocus
                    case .audioChannelPicker: focus = manualAudioChannelSelection ? .audioChannel : defaultControlFocus
                    case .playbackSources: focus = (channel != nil && manualSourceSelection) ? .sources : defaultControlFocus
                    default: focus = defaultControlFocus
                    }
                default: break
                }
            }
            .onExitCommand(perform: panelExitAction)
            .accessibilityElement(children: .contain)
    }

    private var panelExitAction: (() -> Void)? {
        let captions = model.media.captions
        if showingTranslationSettings
            || (panel == .subtitlePicker && captions.subtitlesFeatureEnabled)
            || (panel == .translationPicker && captions.translationFeatureEnabled) { return nil }
        return { closePanel() }
    }

    private func closePanel() {
        if panel == .status { returnToLive() }
        else { back() }
    }

    private func closeCaptionPage() {
        if choosingLanguage { closeLanguages() }
        else if choosingDiagnosticDuration {
            choosingDiagnosticDuration = false
            Task { @MainActor in await Task.yield(); focus = .captionOption(-3) }
        } else { back() }
    }

    private func channelStatusCard(_ channel: Channel) -> some View {
        let title = channelStatusName(channel)
        return Button {
            open(.channelInfo)
        } label: {
            HStack(spacing: 14) {
                Image(systemName: "tv")
                    .font(.system(size: 28, weight: .medium))
                    .frame(width: 42, height: 42)
                VStack(alignment: .leading, spacing: 4) {
                    Text(verbatim: title)
                        .font(AppTheme.Typography.statusTitle)
                        .lineLimit(2)
                        .minimumScaleFactor(0.9)
                    if model.status == .completed {
                        Text("playback_fail_ended")
                            .font(AppTheme.Typography.statusDetail)
                            .lineLimit(1)
                            .opacity(0.82)
                    } else if case let .failed(failure) = model.status {
                        Text(verbatim: failure.message)
                            .font(AppTheme.Typography.statusDetail)
                            .lineLimit(2)
                            .minimumScaleFactor(0.75)
                            .opacity(0.82)
                    }
                }
                Spacer(minLength: 12)
                Image(systemName: infoExpanded ? "chevron.up" : "chevron.down")
                    .font(.system(size: 16, weight: .semibold))
                    .opacity(0.65)
            }
            .padding(.horizontal, 22)
            .frame(width: min(600, max(360, viewport.width * 0.44)), height: Self.controlHeight, alignment: .leading)
        }
        .buttonStyle(PlaybackGlassTileButtonStyle(cornerRadius: AppTheme.Layout.floatingCornerRadius, anchor: .topLeading))
        .focused($focus, equals: .channelInfo)
        .onMoveCommand { direction in
            switch direction {
            case .right: focus = .settings
            case .down where bottomControls.isEmpty: focus = .guideSummary
            default: break
            }
        }
        .accessibilityLabel("Channel Information")
        .accessibilityValue(Text(verbatim: title))
        .accessibilityIdentifier("playback.channelInfo")
    }

    private func channelStatusName(_ channel: Channel) -> String {
        let logical = model.channelIndex[channel.canonical_id ?? channel.id]?.name
        for candidate in [logical, channel.name] {
            guard let candidate else { continue }
            let name = candidate.trimmingCharacters(in: .whitespacesAndNewlines)
                .replacingOccurrences(of: "(?i)^ch\\s*[0-9]+(?:\\s*[\\u{00B7}\\u{2022}:\\u{FF1A}\\u{2013}\\u{2014}-]\\s*|\\s*$)",
                                      with: "", options: .regularExpression)
            if !name.isEmpty { return name }
        }
        return String(localized: "Unnamed Channel", bundle: InterfaceLanguage.bundle)
    }

    private func channelInfoPanel(_ channel: Channel) -> some View {
        let identifier = channel.canonical_id ?? channel.id
        let favorite = model.personal.favorites.contains(identifier)
        return VStack(alignment: .leading, spacing: 6) {
            Text("Channel Information")
                .font(AppTheme.Typography.statusTitle)
                .foregroundStyle(AppTheme.secondaryText)
                .padding(.horizontal, 14)
                .padding(.bottom, 4)

            if choosingFavoriteKeyword, let programmeTitle = currentProgrammeTitle {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Choose Keyword to Save")
                        .font(AppTheme.Typography.sectionTitle)
                    Text(verbatim: programmeTitle)
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(AppTheme.secondaryText)
                        .lineLimit(2)
                }
                .padding(.horizontal, 12)
                .padding(.bottom, 6)

                ForEach(favoriteCandidates) { candidate in
                    Button {
                        _ = model.setProgrammeFavorite(candidate.keyword, enabled: !candidate.saved)
                        favoriteCandidates = model.programmeFavoriteCandidates(programmeTitle)
                        currentProgrammeFavorited = favoriteCandidates.contains(where: \.saved)
                    } label: {
                        TVMenuRowLabel(
                            title: LocalizedStringKey(candidate.keyword),
                            value: candidate.saved ? "Saved" : nil,
                            systemImage: candidate.saved ? "star.fill" : "star",
                            selected: candidate.saved
                        )
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: candidate.saved))
                    .focused($focus, equals: .infoRow("fav.\(candidate.keyword)"))
                }

                Button {
                    choosingFavoriteKeyword = false
                    focus = .infoRow("favoriteProgramme")
                } label: {
                    TVMenuRowLabel(title: "Done", systemImage: "checkmark")
                }
                .buttonStyle(TVMenuRowButtonStyle())
                .focused($focus, equals: .infoRow("fav.done"))
            } else {
                Button {
                    model.action(["kind": "favorite", "id": identifier, "enabled": !favorite])
                } label: {
                    TVMenuRowLabel(
                        title: LocalizedStringKey(favorite ? "Remove from Favourites" : "Add to Favourites"),
                        systemImage: favorite ? "heart.fill" : "heart",
                        selected: favorite
                    )
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: favorite))
                .focused($focus, equals: .infoRow("favorite"))

                if let programmeTitle = currentProgrammeTitle {
                    Button {
                        let candidates = model.programmeFavoriteCandidates(programmeTitle)
                        if candidates.count > 1 {
                            favoriteCandidates = candidates
                            choosingFavoriteKeyword = true
                            if let first = candidates.first {
                                focus = .infoRow("fav.\(first.keyword)")
                            }
                        } else {
                            currentProgrammeFavorited = model.setProgrammeFavorite(
                                programmeTitle,
                                enabled: !currentProgrammeFavorited
                            )
                        }
                    } label: {
                        TVMenuRowLabel(
                            title: LocalizedStringKey(currentProgrammeFavorited ? "Saved Programme" : "Save Current Programme"),
                            value: programmeTitle,
                            systemImage: currentProgrammeFavorited ? "star.fill" : "star",
                            selected: currentProgrammeFavorited
                        )
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: currentProgrammeFavorited))
                    .focused($focus, equals: .infoRow("favoriteProgramme"))
                }

                Button { open(.statusGroups) } label: {
                    TVMenuRowLabel(title: "My Groups", systemImage: "folder", disclosure: true)
                }
                .buttonStyle(TVMenuRowButtonStyle())
                .focused($focus, equals: .infoRow("groups"))

                Button { open(.guideBinding) } label: {
                    TVMenuRowLabel(
                        title: "Link Guide",
                        value: guide?.station?.name,
                        systemImage: "link",
                        disclosure: true
                    )
                }
                .buttonStyle(TVMenuRowButtonStyle())
                .focused($focus, equals: .infoRow("binding"))
                .accessibilityIdentifier("playback.guideBinding")

                if model.status == .playing {
                    Button {
                        model.currentProgrammeCorrection()
                        open(.programmeCorrection)
                    } label: {
                        TVMenuRowLabel(title: "Correct Current Show", systemImage: "pencil.and.list.clipboard", disclosure: true)
                    }
                    .buttonStyle(TVMenuRowButtonStyle())
                    .focused($focus, equals: .infoRow("correction"))
                }
            }
        }
        .padding(16)
        .boundedPlaybackPopup(in: viewport, width: 540, alignment: .topLeading,
                              cornerRadius: AppTheme.Layout.floatingCornerRadius)
        .onExitCommand {
            if choosingFavoriteKeyword {
                choosingFavoriteKeyword = false
                focus = .infoRow("favoriteProgramme")
            } else {
                back()
            }
        }
        .task(id: currentProgrammeTitle) {
            choosingFavoriteKeyword = false
            favoriteCandidates = []
            currentProgrammeFavorited = currentProgrammeTitle.map { model.isProgrammeFavorited($0) } ?? false
        }
    }

    private func programmeSummaryCard(width: CGFloat) -> some View {
        let liveRow = guide?.rows.first(where: \.live)
        let nextRow = guide?.rows.first(where: { $0.id == guide?.next })
        return Button {
            if panel == .channelGuide { back() }
            else { open(.channelGuide) }
        } label: {
            Group {
                if liveRow != nil || nextRow != nil {
                    HStack(alignment: .center, spacing: 0) {
                        programmeColumn(liveRow, label: "Live now", current: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Rectangle()
                            .fill(AppTheme.borderStroke)
                            .frame(width: 1, height: 48)
                            .padding(.horizontal, 14)
                        programmeColumn(nextRow, label: "Up Next", current: false)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                } else {
                    HStack(spacing: 12) {
                        Image(systemName: "list.bullet.rectangle")
                            .font(.system(size: 24, weight: .medium))
                        Text("Channel Guide")
                            .font(AppTheme.Typography.statusTitle)
                        Spacer()
                        Image(systemName: "chevron.right")
                            .font(.system(size: 16, weight: .semibold))
                            .opacity(0.55)
                    }
                }
            }
            .padding(.horizontal, 22)
            .frame(width: width, height: Self.controlHeight, alignment: .leading)
        }
        .buttonStyle(PlaybackGlassTileButtonStyle(cornerRadius: AppTheme.Layout.floatingCornerRadius, anchor: .bottomTrailing))
        .focused($focus, equals: .guideSummary)
        .onMoveCommand { direction in
            if panel == .channelGuide {
                if direction == .up { returnToGuide &+= 1 }
                return
            }
            switch direction {
            case .up: focus = .settings
            case .left:
                if let last = bottomControls.last { focus = last }
            default: break
            }
        }
        .accessibilityIdentifier("playback.guideSummary")
    }

    private func programmeColumn(_ row: ChannelGuide.Row?, label: LocalizedStringKey, current: Bool) -> some View {
        let title = row?.title ?? "—"
        let font = Font.system(size: 24, weight: current ? .semibold : .regular)
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Text(label)
                    .font(AppTheme.Typography.statusDetail)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                    .opacity(current ? 0.90 : 0.65)
                Spacer(minLength: 6)
                if let row {
                    Text(Date(timeIntervalSince1970: Double(row.start)), style: .time)
                        .font(AppTheme.Typography.statusDetail)
                        .monospacedDigit()
                        .fixedSize()
                        .opacity(0.68)
                }
            }
            Group {
                if focus == .guideSummary && !reduceMotion {
                    TVMarqueeText(text: title, font: font, color: AppTheme.focusedForeground, active: true)
                        .id(title)
                } else {
                    Text(verbatim: title)
                        .font(font)
                        .lineLimit(1)
                }
            }
            .frame(height: 32, alignment: .leading)
        }
    }

    private func closeLanguages() {
        choosingLanguage = false
        Task { @MainActor in await Task.yield(); focus = .captionOption(-2) }
    }

    private func languageName(_ tag: String) -> String {
        if tag == "zh-Hans" || tag == "zh-Hant" {
            return InterfaceLanguage(rawValue: tag)?.name ?? tag
        }
        return InterfaceLanguage.presentationLocale.localizedString(forIdentifier: tag)
            ?? SpeechCaptions.options.first { $0.language == tag }?.title ?? tag
    }

    private var captionChoices: AnyView {
        let captions = model.media.captions
        let translating = panel == .translationPicker
        let active = translating ? captions.translation.active : captions.standaloneActive
        let canStop = translating ? captions.canStopTranslation : active
        let title: LocalizedStringKey = translating ? "Translation" : "Subtitles"
        let language: LocalizedStringKey = translating ? "Translate to" : "Audio language"
        let selected = translating ? captions.target : captions.source
        let choices = ["auto"] + SpeechCaptions.options.map { $0.language }
        let auto = translating ? String(localized: "App language", bundle: InterfaceLanguage.bundle)
                               : String(localized: "Auto", bundle: InterfaceLanguage.bundle)
        let resolved = translating ? captions.effectiveTarget : captions.detected
        let detail = resolved.isEmpty || ["auto", "und"].contains(resolved) ? auto : auto + " · " + languageName(resolved)
        let canConfigureTranslation = translating && showsTranslationSetup
        let readiness = captionReadiness ?? captions.evaluateReadiness(translating: translating)
        let canEnable = readiness.state == .ready
        let canInteractToggle = canStop || canEnable
        let readinessColor: Color = switch readiness.state {
        case .ready: .green
        case .checking: .orange
        case .notReady: .red
        }
        return AnyView(VStack(alignment: .leading, spacing: 8) {
            Text(choosingDiagnosticDuration ? "Diagnostic Duration" : choosingLanguage ? language : title)
                .font(AppTheme.Typography.statusTitle).padding(.horizontal, 14)
            if !choosingDiagnosticDuration && !choosingLanguage {
                HStack(spacing: 10) {
                    Circle().fill(readinessColor).frame(width: 12, height: 12)
                    Text(LocalizedStringKey(readiness.labelKey), bundle: InterfaceLanguage.bundle)
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                .padding(.horizontal, 14)
                .padding(.bottom, 2)
                .accessibilityIdentifier("playback.captionReadiness")
            }
            if choosingDiagnosticDuration {
                ForEach(CaptionDiagnostics.durationOptions, id: \.self) { minutes in
                    Button {
                        choosingDiagnosticDuration = false
                        captions.startDiagnostics(duration: .seconds(minutes * 60))
                        returnToLive()
                    } label: {
                        Text(String(format: NSLocalizedString("caption.diagnostics.minutes", bundle: InterfaceLanguage.bundle, comment: ""), minutes))
                            .frame(maxWidth: .infinity, alignment: .leading).padding(14)
                    }
                    .buttonStyle(TVMenuRowButtonStyle())
                    .accessibilityIdentifier("playback.captionDuration.\(minutes)")
                    .focused($focus, equals: .captionOption(minutes))
                }
            } else if choosingLanguage {
                ScrollView {
                    VStack(spacing: 6) {
                        ForEach(choices.indices, id: \.self) { i in
                            let tag = choices[i]
                            captionButton(i, tag == "auto" ? auto : languageName(tag), selected == tag) {
                                if tag != selected { captions.setLanguage(tag, translating: translating) }
                                closeLanguages()
                            }
                        }
                    }.padding(6)
                }.frame(height: min(420, max(0, TVPlaybackLayout.popupHeight(in: viewport) - 92)))
            } else {
                Button {
                    if !canStop && !canEnable { return }
                    if canStop {
                        captions.stopChannelFeature(translating: translating)
                        if translating { returnToLive() }
                    }
                    else if translating {
                        if captions.startTranslation() || captions.translation.active { returnToLive() }
                        else if captions.systemPlayerLacksSpeechTranslation {
                            Task { @MainActor in await Task.yield(); focus = .captionOption(-5) }
                        }
                    }
                    else { captions.enableSubtitles() }
                } label: {
                    HStack {
                        Text(translating ? (canStop ? LocalizedStringKey("Turn off translation") : LocalizedStringKey("Translate subtitles"))
                             : LocalizedStringKey("Show subtitles"))
                        Spacer()
                        Capsule().fill(active ? Color.green : Color.gray.opacity(0.6))
                            .frame(width: 54, height: 32)
                            .overlay(alignment: active ? .trailing : .leading) {
                                Circle().fill(.white).frame(width: 26, height: 26).padding(3)
                            }
                    }
                    .padding(14)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .disabled(!canInteractToggle)
                .opacity(canInteractToggle ? 1 : 0.45)
                .accessibilityValue(active ? Text("On") : Text("Off"))
                .accessibilityIdentifier("playback.captionToggle")
                .buttonStyle(TVMenuRowButtonStyle())
                .focused($focus, equals: .captionOption(-1))
                if translating && captions.systemPlayerLacksSpeechTranslation {
                    Text("caption.tvengine.prompt")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 14)
                        .fixedSize(horizontal: false, vertical: true)
                    Button {
                        captions.rememberTranslationForEngineSwitch()
                        model.switchEngine(to: .tvEngine)
                        returnToLive()
                    } label: {
                        TVMenuRowLabel(title: "caption.tvengine.action", systemImage: "play.rectangle")
                    }
                    .buttonStyle(TVMenuRowButtonStyle())
                    .accessibilityIdentifier("playback.captionSwitchToTVEngine")
                    .focused($focus, equals: .captionOption(-5))
                }
                Button {
                    choosingLanguage = true
                    let index = choices.firstIndex(of: selected) ?? 0
                    Task { @MainActor in await Task.yield(); focus = .captionOption(index) }
                } label: {
                    HStack {
                        Text(language).lineLimit(1).layoutPriority(1)
                        Spacer()
                        Text(verbatim: selected == "auto" ? detail : languageName(selected))
                            .lineLimit(1).minimumScaleFactor(0.8).opacity(0.72)
                        Image(systemName: "chevron.right").font(.system(size: 18))
                    }
                    .padding(14)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .buttonStyle(TVMenuRowButtonStyle())
                .accessibilityIdentifier("playback.captionLanguage")
                .focused($focus, equals: .captionOption(-2))
                if !translating {
                    Button {
                        captions.style.next(.backgroundEnabled)
                    } label: {
                        TVMenuRowLabel(title: CaptionStyle.Option.backgroundEnabled.title,
                                       value: captions.style.label(.backgroundEnabled),
                                       selected: captions.style.showsBackground)
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: captions.style.showsBackground))
                    .accessibilityIdentifier("playback.captionBackground")
                    .focused($focus, equals: .captionOption(-7))
                    if captions.style.showsBackground {
                        Button {
                            captions.style.next(.background)
                        } label: {
                            TVMenuRowLabel(title: CaptionStyle.Option.background.title,
                                           value: captions.style.label(.background))
                        }
                        .buttonStyle(TVMenuRowButtonStyle())
                        .accessibilityIdentifier("playback.captionBackgroundColor")
                        .focused($focus, equals: .captionOption(-8))
                        Button {
                            captions.style.next(.transparency)
                        } label: {
                            TVMenuRowLabel(title: CaptionStyle.Option.transparency.title,
                                           value: captions.style.label(.transparency))
                        }
                        .buttonStyle(TVMenuRowButtonStyle())
                        .accessibilityIdentifier("playback.captionBackgroundTransparency")
                        .focused($focus, equals: .captionOption(-9))
                    }
                }
                if translating {
                    Button {
                        captions.translateCurrentScreen()
                        returnToLive()
                    } label: {
                        TVMenuRowLabel(title: "Translate screen now", systemImage: "text.viewfinder")
                    }
                    .buttonStyle(TVMenuRowButtonStyle())
                    .accessibilityIdentifier("playback.translateScreen")
                    .focused($focus, equals: .captionOption(-6))
                    Button {
                        if captions.diagnosticRunning { captions.finishDiagnostics() }
                        else {
                            choosingDiagnosticDuration = true
                            Task { @MainActor in await Task.yield(); focus = .captionOption(2) }
                        }
                    } label: {
                        TVMenuRowLabel(title: captions.diagnosticRunning ? "Stop Caption Diagnostics" : "Capture Caption Diagnostics",
                                       systemImage: "waveform.path", disclosure: !captions.diagnosticRunning)
                    }
                    .buttonStyle(TVMenuRowButtonStyle())
                    .accessibilityIdentifier("playback.captionDiagnostics")
                    .focused($focus, equals: .captionOption(-3))
                }
                if translating && active {
                    Divider()
                        .overlay(AppTheme.borderStroke)
                        .padding(.horizontal, 8)
                        .padding(.top, 4)
                    TranslationClockReadout(captions: captions)
                        .id(model.selection?.id)
                }
                // Status and recovery actions share one slot so changing a value never moves the controls.
                ZStack(alignment: .leading) {
                    Color.clear.accessibilityHidden(true)
                    if captions.speechModelDownloading {
                        Text("Downloading the offline model").font(AppTheme.Typography.rowDetail).padding(.horizontal, 14)
                    } else if captions.speechModelDownloadFailed {
                        Text("Speech model download failed. Please try again later.").font(AppTheme.Typography.rowDetail).padding(.horizontal, 14)
                    } else if captions.speechFailed {
                        Text("Speech recognition unavailable").font(AppTheme.Typography.rowDetail).padding(.horizontal, 14)
                    } else if captions.missingSource && !(translating && captions.needsTVEngineForSpeech) {
                        Text("No subtitles available in this player").font(AppTheme.Typography.rowDetail).padding(.horizontal, 14)
                    } else if canConfigureTranslation {
                        Button { open(.playbackTranslationSettings) } label: {
                            if captions.needsSetup {
                                TVMenuRowLabel(title: "Configure service", systemImage: "gearshape", disclosure: true)
                            } else if let reasonKey = captions.translation.unavailableReasonKey {
                                TVMenuRowLabel(title: LocalizedStringKey(reasonKey), systemImage: "gearshape", disclosure: true)
                            } else {
                                TVMenuRowLabel(title: "Translation unavailable", systemImage: "gearshape", disclosure: true)
                            }
                        }
                        .buttonStyle(TVMenuRowButtonStyle())
                        .focused($focus, equals: .captionOption(-4))
                    } else if translating {
                        Text("Saves speech and translation snippets locally only.")
                            .font(AppTheme.Typography.rowDetail).padding(.horizontal, 14)
                    }
                }
                .lineLimit(2)
                .minimumScaleFactor(0.8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .frame(height: AppTheme.Layout.rowHeight)
                .onChange(of: canConfigureTranslation) { _, available in
                    if !available && focus == .captionOption(-4) { focus = .captionOption(-3) }
                }
            }
        }
        .font(.system(size: 24, weight: .medium))
        .padding(18)
        .boundedPlaybackPopup(in: viewport, width: 520, alignment: .bottomLeading)
        .onExitCommand(perform: closeCaptionPage)
        .task(id: panel) {
            let initial = captions.evaluateReadiness(translating: translating)
            captionReadiness = initial
            guard initial.state == .checking,
                  initial.lanAsrEndpoint != nil || initial.lanTranslationEndpoint != nil else { return }
            let resolved: CaptionReadiness
            if let asrUrl = initial.lanAsrEndpoint, let asrErr = await SourceCaptions.probeLanAsr(asrUrl) {
                resolved = CaptionReadiness(
                    state: .notReady,
                    labelKey: asrErr,
                    needsTranslationSetup: false,
                    lanAsrEndpoint: nil,
                    lanTranslationEndpoint: nil
                )
            } else if let trUrl = initial.lanTranslationEndpoint, !(await SourceCaptions.probeLanTranslation(trUrl)) {
                resolved = CaptionReadiness(
                    state: .notReady,
                    labelKey: "caption.readiness.translation_unreachable",
                    needsTranslationSetup: true,
                    lanAsrEndpoint: nil,
                    lanTranslationEndpoint: nil
                )
            } else {
                resolved = CaptionReadiness(
                    state: .ready,
                    labelKey: translating ? "caption.readiness.translation_ready" : "caption.readiness.ready",
                    needsTranslationSetup: false,
                    lanAsrEndpoint: nil,
                    lanTranslationEndpoint: nil
                )
            }
            guard !Task.isCancelled else { return }
            captionReadiness = resolved
        })
    }

    private func captionButton(_ index: Int, _ title: String, _ selected: Bool,
                               _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack {
                Image(systemName: "checkmark").opacity(selected ? 1 : 0)
                Text(verbatim: title).lineLimit(2)
            }.font(.system(size: 24)).padding(14).frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
        .accessibilityAddTraits(selected ? .isSelected : [])
        .focused($focus, equals: .captionOption(index))
    }

    private var engineChoices: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Player").font(AppTheme.Typography.statusTitle).padding(.horizontal, 16)
            Button {
                model.useAutomaticEngine()
                returnToLive()
            } label: {
                TVMenuRowLabel(title: "Auto", selected: false, showCheckmarkSlot: true)
            }
            .buttonStyle(TVMenuRowButtonStyle(isSelected: false))
            .focused($focus, equals: .automaticEngine)
            .onMoveCommand { direction in
                if direction == .down { focus = .engineChoice(.tvEngine) }
            }
            ForEach([PlaybackEngine.tvEngine, .system], id: \.self) { engine in
                let name = engine == .system ? "AVPlayer" : "TVEngine"
                let selected = engine == model.activeEngine
                Button {
                    model.switchEngine(to: engine)
                    returnToLive()
                } label: {
                    TVMenuRowLabel(title: LocalizedStringKey(name), selected: selected, showCheckmarkSlot: true)
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
                .accessibilityLabel(name)
                .accessibilityAddTraits(selected ? .isSelected : [])
                .focused($focus, equals: .engineChoice(engine))
                .onMoveCommand { direction in
                    switch (engine, direction) {
                    case (.tvEngine, .up): focus = .automaticEngine
                    case (.tvEngine, .down): focus = .engineChoice(.system)
                    case (.system, .up): focus = .engineChoice(.tvEngine)
                    default: break
                    }
                }
            }
        }
        .padding(16)
        .frame(width: 300)
        .fixedSize(horizontal: true, vertical: true)
        .playbackGlass()
    }

    private func audioChannelValueLabel(_ mode: Int) -> String {
        switch mode {
        case 1: return String(localized: "Stereo", bundle: InterfaceLanguage.bundle)
        case 2: return String(localized: "Left Channel", bundle: InterfaceLanguage.bundle)
        case 3: return String(localized: "Right Channel", bundle: InterfaceLanguage.bundle)
        default: return String(localized: "Auto", bundle: InterfaceLanguage.bundle)
        }
    }

    private var audioChannelChoices: AnyView {
        let items: [(Int, LocalizedStringKey)] = [
            (0, "Auto"),
            (1, "Stereo"),
            (2, "Left Channel"),
            (3, "Right Channel"),
        ]
        return AnyView(
            VStack(alignment: .leading, spacing: 8) {
                Text("Audio Channel").font(AppTheme.Typography.statusTitle).padding(.horizontal, 16)
                ForEach(items, id: \.0) { mode, title in
                    let selected = model.media.audioChannelMode == mode
                    Button {
                        model.media.setAudioChannelMode(mode)
                        returnToLive()
                    } label: {
                        TVMenuRowLabel(title: title, selected: selected, showCheckmarkSlot: true)
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
                    .accessibilityAddTraits(selected ? .isSelected : [])
                    .focused($focus, equals: .audioChannelChoice(mode))
                    .onMoveCommand { direction in
                        if direction == .up, mode > 0 { focus = .audioChannelChoice(mode - 1) }
                        else if direction == .down, mode < 3 { focus = .audioChannelChoice(mode + 1) }
                    }
                }
            }
            .padding(16)
            .frame(width: 320)
            .fixedSize(horizontal: true, vertical: true)
            .playbackGlass()
        )
    }

    private func circularTile(id: ControlFocus, title: LocalizedStringKey, value: String?,
                              systemImage: String, active: Bool = false, destructive: Bool = false,
                              action: @escaping () -> Void) -> some View {
        // Give the return button a closer native focus target for a move down from the channel card.
        // The outer padding keeps the button row at its existing visual position.
        let entryHeight: CGFloat = panel == .status && id == channelDownControl ? Self.controlHeight : 0
        return Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 30, weight: .medium))
                .frame(width: Self.controlHeight, height: Self.controlHeight)
                .overlay(alignment: .bottom) {
                    if active { Circle().fill(Color.blue).frame(width: 9, height: 9).padding(.bottom, 9) }
                }
        }
        .buttonStyle(PlaybackGlassTileButtonStyle(cornerRadius: Self.controlHeight / 2, anchor: .bottomLeading, destructive: destructive))
        .disabled(panel != .status)
        .focused($focus, equals: id)
        .accessibilityLabel(title)
        .onMoveCommand { direction in
            guard panel == .status else { return }
            moveFromBottom(id, direction: direction)
        }
        .overlay(alignment: .bottomLeading) {
            if focus == id && panel == .status {
                VStack(alignment: .trailing, spacing: 3) {
                    Text(title)
                        .font(AppTheme.Typography.statusDetail)
                        .lineLimit(1)
                    if let value, !value.isEmpty {
                        Text(verbatim: value)
                            .font(AppTheme.Typography.rowDetail)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                            .frame(maxWidth: 260, alignment: .trailing)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .fixedSize(horizontal: true, vertical: true)
                .playbackGlass(cornerRadius: 14)
                .offset(y: -(Self.controlHeight + 14))
                .allowsHitTesting(false)
                .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(y: 6)))
            }
        }
        .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: focus == id)
        .padding(.top, entryHeight)
        .focusSection()
        .padding(.top, -entryHeight)
    }
}

private extension View {
    func boundedPlaybackPopup(in viewport: CGSize, width: CGFloat, alignment: Alignment,
                              cornerRadius: CGFloat = AppTheme.Layout.panelCornerRadius) -> some View {
        // An overlay normally proposes the trigger's height. Give it the space
        // between the two rows, and scroll only if its natural height exceeds it.
        ViewThatFits(in: .vertical) {
            fixedSize(horizontal: false, vertical: true)
            ScrollView { self }
        }
        .playbackGlass(cornerRadius: cornerRadius)
        .frame(width: width, height: TVPlaybackLayout.popupHeight(in: viewport), alignment: alignment)
    }
}

private struct TranslationClockReadout: View {
    let captions: SourceCaptions
    @State private var recent: Int64?

    var body: some View {
        let sample = captions.displayedCaptionErrorUs
        let value = (sample ?? recent).map(formatted)
            ?? String(localized: "No recent reading", bundle: InterfaceLanguage.bundle)
        VStack(alignment: .leading, spacing: 6) {
            Text("Relative to video playback").foregroundStyle(.secondary)
            HStack {
                Text("Subtitles").layoutPriority(1)
                Spacer(minLength: 12)
                Text(verbatim: value).monospacedDigit().foregroundStyle(.secondary)
                    .minimumScaleFactor(0.75)
            }
            .lineLimit(1)
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("playback.captionTiming")
        }
        .font(AppTheme.Typography.rowDetail)
        .padding(.horizontal, 14)
        .padding(.vertical, 4)
        .task(id: sample) {
            // A new cue clears the measurement until its first displayed frame.
            // Keep the last reading briefly in this popup only, never in diagnostics.
            if let sample { recent = sample; return }
            guard recent != nil else { return }
            try? await Task.sleep(for: .seconds(3))
            guard !Task.isCancelled else { return }
            recent = nil
        }
    }

    private func formatted(_ us: Int64) -> String {
        let ms = Int64((Double(us) / 1_000).rounded())
        let sign = ms < 0 ? "−" : ms > 0 ? "+" : ""
        if abs(ms) < 1_000 { return sign + String(format: "%03lld ms", abs(ms)) }
        return sign + String(format: "%.3f s", locale: InterfaceLanguage.presentationLocale, Double(abs(ms)) / 1_000)
    }
}

private struct PlaybackGlass: ViewModifier {
    let cornerRadius: CGFloat
    let focused: Bool
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    private var base: Color {
        if focused { return AppTheme.focusedFill }
        return colorScheme == .dark
            ? Color(red: 0.155, green: 0.176, blue: 0.220)
            : Color(red: 0.914, green: 0.929, blue: 0.949)
    }

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        if reduceTransparency {
            content.background(base, in: shape)
        } else if #available(tvOS 26.0, *) {
            content.glassEffect(.regular.tint(base.opacity(focused ? 0.94 : 0.82)), in: shape)
        } else {
            content
                .background {
                    shape.fill(.thickMaterial)
                    shape.fill(base.opacity(focused ? 1 : 0.82))
                }
                .overlay { shape.strokeBorder(AppTheme.panelBorder(for: colorScheme), lineWidth: 1) }
        }
    }
}

private extension View {
    func playbackGlass(cornerRadius: CGFloat = AppTheme.Layout.panelCornerRadius, focused: Bool = false) -> some View {
        modifier(PlaybackGlass(cornerRadius: cornerRadius, focused: focused))
    }
}

private struct PlaybackGlassTileButtonStyle: ButtonStyle {
    let cornerRadius: CGFloat
    let anchor: UnitPoint
    var destructive = false
    @Environment(\.isFocused) private var isFocused
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(foreground)
            .tint(foreground)
            .playbackGlass(cornerRadius: cornerRadius, focused: isFocused)
            .shadow(
                color: isFocused ? AppTheme.focusShadow(for: colorScheme) : AppTheme.panelShadow(for: colorScheme),
                radius: isFocused ? 22 : 16,
                y: isFocused ? 10 : 8
            )
            .scaleEffect(configuration.isPressed ? 0.97 : (isFocused ? 1.03 : 1.0), anchor: anchor)
            .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: isFocused)
            .focusEffectDisabled()
    }

    private var foreground: Color {
        if isFocused { return destructive ? AppTheme.destructiveColor(for: .light) : AppTheme.focusedForeground }
        if destructive { return AppTheme.destructiveColor(for: colorScheme) }
        return AppTheme.primaryText
    }
}

struct PlaybackSourcesView: View {
    @Environment(\.tvInterfaceViewport) private var viewport
    private enum RowFocus: Hashable {
        case auto
        case source(Int)
    }

    let model: LibraryModel
    let channel: Channel
    let close: () -> Void
    let didChoose: () -> Void
    @State private var choices: [LibraryModel.SourceChoice] = []
    @State private var pinnedSlot: Int?
    @State private var problem: String?
    @FocusState private var focused: RowFocus?

    private func containsFocus(_ target: RowFocus) -> Bool {
        switch target {
        case .auto: showAutoRow || choices.isEmpty
        case .source(let slot): choices.contains { $0.source.slot == slot }
        }
    }

    private var showAutoRow: Bool { !choices.isEmpty && !channel.id.hasPrefix("raw:") }
    private var isAutoMode: Bool { pinnedSlot == nil }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Image(systemName: "antenna.radiowaves.left.and.right")
                    .font(.system(size: 24, weight: .semibold))
                    .foregroundStyle(AppTheme.primaryText)
                Text("Playback Source")
                    .font(AppTheme.Typography.statusTitle)
                    .lineLimit(1)
                Text("·")
                    .font(AppTheme.Typography.statusTitle)
                    .foregroundStyle(.secondary)
                Text(verbatim: channel.displayName)
                    .font(AppTheme.Typography.statusDetail)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 12)
                if showAutoRow {
                    Text(isAutoMode ? "Auto" : "Pinned")
                        .font(.system(size: 18, weight: .medium))
                        .foregroundStyle(isAutoMode ? Color.secondary : Color.accentColor)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 4)
                        .background(
                            Capsule(style: .continuous)
                                .fill(isAutoMode ? Color.primary.opacity(0.08) : Color.accentColor.opacity(0.16))
                        )
                }
            }
            .padding(.horizontal, 6)

            if let problem { TVNoticeBanner(message: LocalizedStringKey(problem), systemImage: "exclamationmark.circle") }

            if choices.isEmpty {
                Button("Back", action: close)
                    .buttonStyle(TVMenuRowButtonStyle())
                    .focused($focused, equals: .auto)
                    .padding(6)
            } else {
            ScrollView {
                VStack(spacing: AppTheme.Layout.rowSpacing) {
                    if showAutoRow {
                        Button {
                            do {
                                try model.switchSource(channel: channel, slot: nil)
                                pinnedSlot = nil
                                didChoose()
                            } catch { problem = "Source changed. Choose the channel again." }
                        } label: {
                            HStack(spacing: 12) {
                                Image(systemName: "checkmark")
                                    .font(.system(size: 20, weight: .semibold))
                                    .frame(width: 24)
                                    .opacity(isAutoMode ? 1 : 0)
                                Text("Auto Best")
                                    .font(AppTheme.Typography.rowTitle)
                                    .lineLimit(1)
                                Spacer(minLength: 12)
                                if isAutoMode, let activeName = model.activeSource, !activeName.isEmpty {
                                    Text(verbatim: "\(String(localized: "Current", bundle: InterfaceLanguage.bundle)) · \(activeName)")
                                        .font(AppTheme.Typography.rowDetail)
                                        .opacity(0.70)
                                        .lineLimit(1)
                                }
                            }
                            .padding(.horizontal, 16)
                            .padding(.vertical, 12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(TVMenuRowButtonStyle(isSelected: isAutoMode))
                        .accessibilityAddTraits(isAutoMode ? .isSelected : [])
                        .focused($focused, equals: .auto)

                        Rectangle()
                            .fill(AppTheme.borderStroke)
                            .frame(height: 1)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 2)
                    }

                    ForEach(choices) { item in
                        let active = item.source.slot == model.activeProgrammeSource
                        let pinned = pinnedSlot == item.source.slot
                        Button {
                            do {
                                try model.switchSource(channel: channel, slot: item.source.slot)
                                pinnedSlot = item.source.slot
                                didChoose()
                            } catch { problem = "Source changed. Choose the channel again." }
                        } label: {
                            HStack(spacing: 12) {
                                Image(systemName: pinned ? "pin.fill" : "checkmark")
                                    .font(.system(size: pinned ? 18 : 20, weight: .semibold))
                                    .frame(width: 24)
                                    .opacity((pinned || active) ? 1 : 0)
                                Text(verbatim: item.source.name)
                                    .font(AppTheme.Typography.rowTitle)
                                    .lineLimit(1)
                                    .truncationMode(.tail)
                                Spacer(minLength: 12)
                                if let badge = qualityBadge(for: item) {
                                    Text(verbatim: badge.text)
                                        .font(.system(size: 18, weight: .medium))
                                        .monospacedDigit()
                                        .foregroundStyle(badge.tint)
                                        .lineLimit(1)
                                }
                            }
                            .padding(.horizontal, 16)
                            .padding(.vertical, 12)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(TVMenuRowButtonStyle(isSelected: pinned || (isAutoMode && active)))
                        .accessibilityAddTraits(active ? .isSelected : [])
                        .accessibilityIdentifier("playback.source.\(item.source.slot)")
                        .focused($focused, equals: .source(item.source.slot))
                    }
                }
                .padding(6)
            }
            .frame(maxHeight: 480)
            }
        }
        .padding(24)
        .frame(width: 580, height: min(580, TVPlaybackLayout.popupHeight(in: viewport),
                                      120 + CGFloat(choices.count + (showAutoRow ? 1 : 0)) * 66), alignment: .leading)
        .playbackGlass()
        .fixedSize(horizontal: true, vertical: true)
        .focusSection()
        .task(id: channel.id) {
            do {
                let list = try model.playbackSourceList(for: channel)
                choices = list.items
                pinnedSlot = list.pinnedSlot
                problem = choices.isEmpty ? "No sources available." : nil
                await Task.yield()
                guard !Task.isCancelled else { return }
                if let focused, containsFocus(focused) { return }
                if let pinned = list.pinnedSlot, choices.contains(where: { $0.source.slot == pinned }) {
                    focused = .source(pinned)
                } else if let active = choices.first(where: { $0.source.slot == model.activeProgrammeSource }) {
                    focused = .source(active.source.slot)
                } else if showAutoRow {
                    focused = .auto
                } else if let first = choices.first {
                    focused = .source(first.source.slot)
                } else {
                    focused = .auto
                }
            } catch {
                choices = []; pinnedSlot = nil; problem = "Can’t load playback sources."
                await Task.yield()
                if !Task.isCancelled && focused == nil { focused = .auto }
            }
        }
    }

    private func qualityBadge(for item: LibraryModel.SourceChoice) -> (text: String, tint: Color)? {
        if item.status == "failed" {
            return (String(localized: "Unavailable", bundle: InterfaceLanguage.bundle), .secondary)
        }
        let speed = item.startupMs.map { String(format: "%.1fs", Double($0) / 1000.0) }
        if item.recommended {
            let label = String(localized: "Recommended", bundle: InterfaceLanguage.bundle)
            return (speed.map { "\(label) · \($0)" } ?? label, .green)
        }
        if item.status == "stable" {
            let label = String(localized: "Stable", bundle: InterfaceLanguage.bundle)
            return (speed.map { "\(label) · \($0)" } ?? label, .secondary)
        }
        if let speed {
            return (speed, .secondary)
        }
        return nil
    }
}
