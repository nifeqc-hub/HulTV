import SwiftUI

extension LivePanel {
    var settingsRoot: LivePanel? {
        switch self {
        case .channelSettings, .sources, .sourceEditor, .raw, .personal, .rules: .channelSettings
        case .programmeSettings, .guides, .followedProgrammes, .programmeRules, .programmeLibrary: .programmeSettings
        case .general, .minimalSettings, .displaySettings, .language, .region, .channelNames, .visibility, .backup: .general
        case .about: .about
        case .advanced, .channelNavigation, .channelStyle, .networkSettings: .advanced
        case .captionSettings, .captionStyle, .translationSettings, .captionDiagnostics: .captionSettings
        default: nil
        }
    }

    var isSettingsDetail: Bool {
        switch self {
        case .channelSettings, .programmeSettings, .displaySettings, .networkSettings, .sources, .sourceEditor, .guides, .personal, .followedProgrammes, .about,
             .general, .minimalSettings, .language, .region, .channelNames, .visibility, .backup, .raw,
             .advanced, .channelNavigation, .channelStyle, .captionSettings, .rules, .programmeRules, .programmeLibrary, .captionStyle, .captionDiagnostics, .translationSettings:
            true
        default:
            false
        }
    }
}

struct LiveSettingsSplitView<RawDirectory: View>: View {
    let model: LibraryModel
    let panel: LivePanel?
    let returningFrom: LivePanel?
    @Binding var displayedSettingsPanel: LivePanel?
    let animateSettingsDetailSwap: Bool
    @Binding var showingImportPanel: Bool
    @Binding var showingDiagnosticLogExport: Bool
    let navigateTo: (LivePanel) -> Void
    let back: () -> Void
    let choose: (Channel) -> Void
    let onClearDirectoryCache: () -> Void
    @ViewBuilder let rawDirectory: () -> RawDirectory

    @AppStorage("channelMenuColumns") private var channelMenuColumns = "auto"
    @AppStorage(InterfaceLanguage.key) private var language = InterfaceLanguage.system
    @AppStorage("defaultNames") private var defaultNames = false
    @AppStorage("showAdult") private var showAdult = false
    @AppStorage(InterfaceLanguage.regionKey) private var region = ""

    private enum AboutSubpage: Hashable {
        case privacy, disclaimer, notices, fullNotices
    }

    @State private var editSlot = 1
    @State private var hasRecentDiagnosticCrash = false
    @State private var aboutSubpage: AboutSubpage?
    @State private var fullNoticesChunks: [String] = []
    @FocusState private var menuFocus: LivePanel?
    @FocusState private var generalFocus: LivePanel?
    @FocusState private var choiceFocus: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var activeSettingsRoot: LivePanel? { panel?.settingsRoot }

    var body: some View {
        GeometryReader { geometry in
            // Stay in the scaled viewport coordinate space rather than mixing
            // `.global` (post-scale) coordinates with pre-scale layout metrics.
            settingsSplitContent(viewportWidth: geometry.size.width, height: geometry.size.height)
        }
    }

    private func settingsSplitContent(viewportWidth: CGFloat, height: CGFloat) -> some View {
        let collapsed = panel != .settings
        let detailPanel = collapsed ? (panel ?? displayedSettingsPanel) : displayedSettingsPanel
        let usesOwnSurface = detailPanel == .raw
        let detailWidth = AppTheme.Layout.detailWidth(in: viewportWidth)
        return ZStack(alignment: .leading) {
            Group {
                if let detailPanel {
                    ZStack {
                        settingsDetailContent(for: detailPanel)
                            .id(detailPanel == .sourceEditor ? .sources : detailPanel)
                            .transition(animateSettingsDetailSwap ? settingsDetailTransition : .identity)
                    }
                    .frame(width: detailWidth, height: height)
                    .environment(\.tvDetailHosted, !usesOwnSurface)
                    .modifier(SettingsDetailSurfaceModifier(enabled: !usesOwnSurface))
                }
            }
            .frame(width: detailWidth, height: height)
            .padding(.leading, AppTheme.Layout.collapsedSidebarWidth + 20)
            .offset(x: collapsed || reduceMotion ? 0 : 48)
            .opacity(collapsed ? 1 : 0)
            .allowsHitTesting(collapsed)
            .disabled(!collapsed)
            .accessibilityHidden(!collapsed)
            .zIndex(0)

            settingsSidebar(collapsed: collapsed, height: height)
                .allowsHitTesting(!collapsed)
                .accessibilityHidden(collapsed)
                .zIndex(1)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .onExitCommand(perform: settingsExitAction)
        .task(id: panel) {
            if panel?.isSettingsDetail == true {
                displayedSettingsPanel = panel
            } else if panel == .settings {
                do { try await Task.sleep(for: .milliseconds(320)) } catch { return }
                guard !Task.isCancelled, panel == .settings else { return }
                displayedSettingsPanel = nil
            } else {
                displayedSettingsPanel = nil
            }
        }
    }

    private var settingsExitAction: (() -> Void)? {
        switch panel {
        case .translationSettings, .sources, .sourceEditor, .rules, .programmeRules, .guides, .backup, .raw:
            nil
        default:
            { back() }
        }
    }

    private var settingsDetailTransition: AnyTransition {
        guard !reduceMotion else { return .opacity }
        let returning = returningFrom != nil
        return .asymmetric(
            insertion: .opacity.combined(with: .offset(x: returning ? -44 : 72)),
            removal: .opacity.combined(with: .offset(x: returning ? 72 : -44))
        )
    }

    private func settingsSidebar(collapsed: Bool, height: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                Image(systemName: "tv.fill")
                    .font(.system(size: 24, weight: .semibold))
                    .foregroundStyle(AppTheme.primaryText)
                    .frame(width: 32, height: 32)
                VStack(alignment: .leading, spacing: 3) {
                    Text("Settings")
                        .font(AppTheme.Typography.primaryTitle)
                        .foregroundStyle(AppTheme.primaryText)
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                    Text(verbatim: Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String ?? "HulTV")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(AppTheme.secondaryText)
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .opacity(collapsed ? 0 : 1)
                .accessibilityHidden(collapsed)
            }
            .padding(.leading, collapsed ? 22 : 6)
            .frame(maxWidth: .infinity, minHeight: 52, maxHeight: 52, alignment: .leading)
            .clipped()

            VStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                sidebarRow("General Settings", systemImage: "gearshape.fill", destination: .general, collapsed: collapsed)
                sidebarRow("Playback & Features", systemImage: "slider.horizontal.3", destination: .advanced, collapsed: collapsed)
                sidebarRow("Subtitles & translation", systemImage: "captions.bubble", destination: .captionSettings, collapsed: collapsed)
                sidebarRow("Channels", systemImage: "tv", destination: .channelSettings, collapsed: collapsed)
                sidebarRow("settings.section.programmes", systemImage: "calendar", destination: .programmeSettings, collapsed: collapsed)
                sidebarRow("About", systemImage: "info.circle", destination: .about, collapsed: collapsed)
            }
            .padding(collapsed ? 4 : 6)
        }
        .padding(collapsed ? 14 : 20)
        .frame(
            width: collapsed ? AppTheme.Layout.collapsedSidebarWidth : AppTheme.Layout.sidebarWidth,
            height: height,
            alignment: .topLeading
        )
        .clipped()
        .tvFrostedPanel()
        .focusSection()
        .defaultFocus($menuFocus, returningFrom ?? .general)
        .task(id: collapsed) {
            guard !collapsed else { return }
            let focus = returningFrom ?? .general
            await Task.yield()
            guard !Task.isCancelled, panel == .settings else { return }
            menuFocus = focus
        }
    }

    private func sidebarRow(_ title: LocalizedStringKey, systemImage: String, destination: LivePanel?,
                            collapsed: Bool, action: (() -> Void)? = nil) -> some View {
        let selected = destination != nil && activeSettingsRoot == destination
        return Button {
            if let action { action() }
            else if let destination { navigateTo(destination) }
        } label: {
            TVMenuRowLabel(title: title, systemImage: systemImage, selected: selected,
                           disclosure: destination != nil, collapsed: collapsed)
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
        .disabled(collapsed)
        .accessibilityLabel(title)
        .focused($menuFocus, equals: destination ?? .settings)
    }

    private func generalPreference(_ title: LocalizedStringKey, subtitle: String? = nil, value: String?, systemImage: String, destination: LivePanel) -> some View {
        Button {
            navigateTo(destination)
        } label: {
            TVMenuRowLabel(title: title, subtitle: subtitle, value: value, systemImage: systemImage, disclosure: true)
        }
        .buttonStyle(TVMenuRowButtonStyle())
        .focused($generalFocus, equals: destination)
    }

    @ViewBuilder private func settingsDetailContent(for targetPanel: LivePanel) -> some View {
        switch targetPanel {
        case .channelSettings:
            settingsSection("Channels", systemImage: "tv", initial: .sources) {
                generalPreference(
                    "Channel Sources",
                    subtitle: "Add, refresh, or manage live subscriptions and local playlists",
                    value: model.sources.isEmpty ? String(localized: "None", bundle: InterfaceLanguage.bundle)
                        : String(format: String(localized: "%lld sources", bundle: InterfaceLanguage.bundle), model.sources.count),
                    systemImage: "rectangle.stack",
                    destination: .sources
                )
                generalPreference(
                    "Channel Rules",
                    subtitle: "Merge matching channels and organize groups automatically",
                    value: model.packs.isEmpty ? String(localized: "Built-in Rules", bundle: InterfaceLanguage.bundle)
                        : String(format: String(localized: "%lld packs", bundle: InterfaceLanguage.bundle), model.packs.count),
                    systemImage: "list.bullet.rectangle",
                    destination: .rules
                )
                generalPreference(
                    "Channel Selection",
                    subtitle: "Choose channels to show or hide unwanted ones",
                    value: model.personal.favorites.isEmpty ? nil
                        : String(format: String(localized: "Selected %lld", bundle: InterfaceLanguage.bundle), model.personal.favorites.count),
                    systemImage: "heart",
                    destination: .personal
                )
            }
        case .programmeSettings:
            settingsSection("settings.section.programmes", systemImage: "calendar", initial: .guides) {
                generalPreference(
                    "Programme Sources",
                    subtitle: "Add and update XMLTV programme guide sources",
                    value: nil,
                    systemImage: "calendar.badge.clock",
                    destination: .guides
                )
                generalPreference(
                    "Programme Rules",
                    subtitle: "Recognize live programmes and categories automatically",
                    value: model.programmeRulesSettings.enabled ? "On" : "Off",
                    systemImage: "list.bullet.rectangle",
                    destination: .programmeRules
                )
                generalPreference(
                    "Programme Selection",
                    subtitle: "Filter matched programmes for the right-key schedule",
                    value: nil,
                    systemImage: "star",
                    destination: .followedProgrammes
                )
            }
        case .displaySettings, .general:
            LiveGeneralSettingsView(panel: panel, returningFrom: returningFrom, navigateTo: navigateTo)
        case .networkSettings:
            LiveNetworkSettingsView(panel: panel)
        case .language:
            choices("App Language", systemImage: "globe", options: InterfaceLanguage.allCases.map(\.rawValue), selection: language.rawValue,
                    name: { InterfaceLanguage(rawValue: $0)?.name ?? $0 }) {
                if let value = InterfaceLanguage(rawValue: $0) { changeDisplay($language, to: value) }
            }
        case .region:
            choices("Region", systemImage: "map", options: InterfaceLanguage.regions, selection: region, name: language.regionName) {
                region = $0
            }
        case .channelNames:
            choices("Channel Name Language", systemImage: "textformat", options: ["follow", "default"], selection: defaultNames ? "default" : "follow",
                    name: { LiveSettingsLabels.channelName($0 == "default") }) {
                changeDisplay($defaultNames, to: $0 == "default")
            }
        case .visibility:
            choices("Content Visibility", systemImage: "eye", options: ["hide", "show"], selection: showAdult ? "show" : "hide",
                    name: { LiveSettingsLabels.visibility($0 == "show") }) {
                changeDisplay($showAdult, to: $0 == "show")
            }
        case .minimalSettings:
            LiveMinimalSettingsView(model: model, panel: panel, onClearDirectoryCache: onClearDirectoryCache, back: back)
        case .channelStyle:
            choices("Channel menu layout", systemImage: "rectangle.split.3x1", options: ["auto", "1", "2", "3"],
                    selection: channelMenuColumns, name: LiveSettingsLabels.navigationStyleName, navigationPreview: true) { value in
                channelMenuColumns = value
                back()
            }
        case .captionSettings:
            settingsSection("Subtitles & translation", systemImage: "captions.bubble", initial: .captionStyle) {
                let captions = model.media.captions
                generalPreference("Subtitles", subtitle: LiveSettingsLabels.text("Choose the subtitle source, size and position"),
                                  value: LiveSettingsLabels.text(captions.subtitlesFeatureEnabled ? "On" : "Off"),
                                  systemImage: "captions.bubble", destination: .captionStyle)
                    .accessibilityIdentifier("settings.captionStyle")
                generalPreference("Translation", subtitle: LiveSettingsLabels.text("Choose a service and set the screen translation shortcut"),
                                  value: LiveSettingsLabels.text(captions.translationFeatureEnabled ? "On" : "Off"),
                                  systemImage: "character.bubble", destination: .translationSettings)
                    .accessibilityIdentifier("settings.translation")
                generalPreference("caption.diagnostic.title", subtitle: LiveSettingsLabels.text("Check recognition and translation with sample clips"),
                                  value: nil, systemImage: "waveform", destination: .captionDiagnostics)
                    .accessibilityIdentifier("settings.captionDiagnostics")
            }
        case .captionStyle:
            CaptionPreferences(captions: model.media.captions, close: back)
        case .advanced, .channelNavigation:
            LiveAdvancedSettingsView(
                model: model,
                panel: panel,
                returningFrom: returningFrom,
                navigateTo: navigateTo,
                onClearDirectoryCache: onClearDirectoryCache
            )
        case .about:
            aboutPanel
        case .translationSettings:
            TranslationSettings(captions: model.media.captions, close: back)
        case .captionDiagnostics:
            CaptionDiagnosticsView(captions: model.media.captions, close: back)
        case .backup:
            BackupView(model: model, close: back)
        case .raw:
            rawDirectory()
        case .sources, .sourceEditor:
            ZStack {
                LiveSourcesPanel(
                    model: model,
                    panel: panel,
                    returningFrom: returningFrom,
                    showingImportPanel: $showingImportPanel,
                    onOpenRaw: { navigateTo(.raw) },
                    onEditSource: { slot in
                        editSlot = slot
                        navigateTo(.sourceEditor)
                    },
                    onBack: back
                )
                .opacity(targetPanel == .sources ? 1 : 0)
                .offset(x: targetPanel == .sources || reduceMotion ? 0 : -44)
                .disabled(targetPanel != .sources)
                .accessibilityHidden(targetPanel != .sources)
                if targetPanel == .sourceEditor {
                    SourceEditor(model: model, slot: editSlot, close: back)
                        .id(editSlot)
                        .transition(settingsDetailTransition)
                        .onExitCommand(perform: back)
                }
            }
        case .rules:
            RuleLibraryView(model: model, close: back)
        case .personal:
            PersonalChannelsView(model: model, select: choose, close: back)
        case .guides:
            GuideSourcesView(model: model, close: back)
        case .programmeLibrary:
            ProgrammeLibraryView(model: model)
        case .followedProgrammes:
            ProgrammeSelectionView(model: model, close: back)
        case .programmeRules:
            RuleLibraryView(model: model, domain: .programme, close: back)
        default:
            EmptyView()
        }
    }

    private var aboutPanel: some View {
        VStack(alignment: .leading, spacing: 20) {
            switch aboutSubpage {
            case .privacy:
                aboutTextSubpage(titleKey: "about.privacy_title", icon: "hand.raised", bodyKey: "about.privacy_body")
            case .disclaimer:
                aboutTextSubpage(titleKey: "about.disclaimer_title", icon: "doc.plaintext", bodyKey: "about.disclaimer_body")
            case .notices:
                aboutNoticesSubpage
            case .fullNotices:
                aboutFullNoticesSubpage
            case nil:
                TVPanelHeader(title: "About", systemImage: "info.circle")
                Text(verbatim: LiveAppVersion.label)
                    .font(AppTheme.Typography.rowTitle)
                    .accessibilityIdentifier("about.version")
                Text(verbatim: "Bug Feedback: sybhzwh@gmail.com")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                    .accessibilityIdentifier("about.feedbackEmail")
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                        Button {
                            showingDiagnosticLogExport = true
                        } label: {
                            TVMenuRowLabel(
                                title: hasRecentDiagnosticCrash ? "Export Diagnostic Logs (Crash Detected)" : "Export Diagnostic Logs",
                                subtitle: "Scan QR to download sanitized logs or email the developer",
                                systemImage: "doc.text.magnifyingglass",
                                disclosure: true
                            )
                        }
                        .buttonStyle(TVMenuRowButtonStyle())
                        .task {
                            let crashed = await Task.detached(priority: .utility) {
                                DiagnosticLogExporter.hasRecentCrash()
                            }.value
                            if !Task.isCancelled {
                                hasRecentDiagnosticCrash = crashed
                            }
                        }

                        Button { aboutSubpage = .privacy } label: {
                            TVMenuRowLabel(
                                title: "about.privacy_title",
                                subtitle: String(localized: "about.privacy_sub", bundle: InterfaceLanguage.bundle),
                                systemImage: "hand.raised",
                                disclosure: true
                            )
                        }
                        .buttonStyle(TVMenuRowButtonStyle())

                        Button { aboutSubpage = .disclaimer } label: {
                            TVMenuRowLabel(
                                title: "about.disclaimer_title",
                                subtitle: String(localized: "about.disclaimer_sub", bundle: InterfaceLanguage.bundle),
                                systemImage: "doc.plaintext",
                                disclosure: true
                            )
                        }
                        .buttonStyle(TVMenuRowButtonStyle())

                        Button { aboutSubpage = .notices } label: {
                            TVMenuRowLabel(
                                title: "about.notices_title",
                                subtitle: String(localized: "about.notices_sub", bundle: InterfaceLanguage.bundle),
                                systemImage: "shippingbox",
                                disclosure: true
                            )
                        }
                        .buttonStyle(TVMenuRowButtonStyle())
                    }
                    .padding(.trailing, 12)
                    .padding(.top, 4)
                    .padding(.bottom, 8)
                }
                .tvSettingsScrollFade()
            }
        }
        .padding(28)
        .tvDetailContainer()
        .onExitCommand {
            switch aboutSubpage {
            case .fullNotices: aboutSubpage = .notices
            case .privacy, .disclaimer, .notices: aboutSubpage = nil
            case nil: back()
            }
        }
        .onChange(of: panel) { _, next in
            if next != .about { aboutSubpage = nil }
        }
    }

    private func aboutTextSubpage(titleKey: String.LocalizationValue, icon: String, bodyKey: String.LocalizationValue) -> some View {
        let paragraphs = String(localized: bodyKey, bundle: InterfaceLanguage.bundle)
            .components(separatedBy: "\n\n")
        return Group {
            TVPanelHeader(title: LocalizedStringKey(String(localized: titleKey, bundle: InterfaceLanguage.bundle)), systemImage: icon)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 18) {
                    ForEach(Array(paragraphs.enumerated()), id: \.offset) { _, paragraph in
                        Text(verbatim: paragraph)
                            .font(AppTheme.Typography.rowTitle)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .focusable()
                            .focusEffectDisabled()
                    }
                }
                .padding(.trailing, 12)
                .padding(.top, 8)
                .padding(.bottom, 12)
            }
            .tvSettingsScrollFade()
        }
    }

    private var aboutNoticesSubpage: some View {
        Group {
            TVPanelHeader(title: "about.notices_title", systemImage: "shippingbox")
            ScrollView {
                LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                    Button {
                        aboutSubpage = .fullNotices
                    } label: {
                        TVMenuRowLabel(
                            title: "about.full_notices_title",
                            subtitle: String(localized: "about.full_notices_sub", bundle: InterfaceLanguage.bundle),
                            systemImage: "doc.text",
                            disclosure: true
                        )
                    }
                    .buttonStyle(TVMenuRowButtonStyle())

                    ForEach(openSourceLicenses, id: \.0) { name, license in
                        Text(verbatim: "\(name) - \(license)")
                            .font(AppTheme.Typography.rowTitle)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 5)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .focusable()
                            .focusEffectDisabled()
                    }
                }
                .padding(.trailing, 12)
                .padding(.top, 8)
                .padding(.bottom, 12)
            }
            .tvSettingsScrollFade()
        }
    }

    private var aboutFullNoticesSubpage: some View {
        Group {
            TVPanelHeader(title: "about.full_notices_title", systemImage: "doc.text")
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 10) {
                    ForEach(Array(fullNoticesChunks.enumerated()), id: \.offset) { _, chunk in
                        Text(verbatim: chunk)
                            .font(AppTheme.Typography.rowDetail)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 4)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .focusable()
                            .focusEffectDisabled()
                    }
                }
                .padding(.trailing, 12)
                .padding(.top, 8)
                .padding(.bottom, 12)
            }
            .tvSettingsScrollFade()
            .task {
                guard fullNoticesChunks.isEmpty else { return }
                let chunks = await Task.detached(priority: .utility) { () -> [String] in
                    guard let url = Bundle.main.url(forResource: "THIRD-PARTY-NOTICES", withExtension: "txt"),
                          let raw = try? String(contentsOf: url, encoding: .utf8) else {
                        return ["THIRD-PARTY-NOTICES.txt"]
                    }
                    let lines = raw.components(separatedBy: .newlines)
                    var out: [String] = []
                    var idx = 0
                    while idx < lines.count {
                        let end = min(lines.count, idx + 40)
                        out.append(lines[idx..<end].joined(separator: "\n"))
                        idx = end
                    }
                    return out
                }.value
                if !Task.isCancelled { fullNoticesChunks = chunks }
            }
        }
    }

    private func settingsSection<Rows: View>(_ title: LocalizedStringKey, systemImage: String,
                                             initial: LivePanel, @ViewBuilder rows: () -> Rows) -> some View {
        let section = panel
        let focus = returningFrom ?? initial
        return VStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
            TVPanelHeader(title: title, systemImage: systemImage)
            rows()
        }
        .padding(28)
        .tvDetailContainer()
        .task(id: focus) {
            await restoreSettingsFocus(focus, on: section)
        }
    }

    private func restoreSettingsFocus(_ target: LivePanel, on section: LivePanel?) async {
        await Task.yield()
        guard !Task.isCancelled, panel == section else { return }
        generalFocus = target
    }

    private func changeDisplay<Value: Equatable>(_ preference: Binding<Value>, to value: Value) {
        let old = preference.wrappedValue
        guard value != old else { return }
        preference.wrappedValue = value
        do { try model.updateChannelDisplay() }
        catch {
            preference.wrappedValue = old
            model.showError(error)
        }
    }

    private func navigationThumbnail(_ option: String) -> some View {
        let count = Int(option) ?? 3
        return HStack(spacing: 5) {
            ForEach(0..<count, id: \.self) { index in
                VStack(spacing: 5) {
                    ForEach(0..<3, id: \.self) { row in
                        Capsule().fill(.foreground).frame(height: 4).opacity(row == 1 ? 1 : 0.42)
                    }
                }
                .padding(6)
                .background(.primary.opacity(0.09), in: RoundedRectangle(cornerRadius: 5))
                .opacity(option == "auto" && index == 0 ? 0.35 : 1)
            }
        }
        .frame(width: 120)
        .accessibilityHidden(true)
    }

    private func choices(_ title: LocalizedStringKey, systemImage: String, options: [String], selection: String,
                         name: @escaping (String) -> String, navigationPreview: Bool = false, choose: @escaping (String) -> Void) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: title, systemImage: systemImage)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                    ForEach(options, id: \.self) { option in
                        let selected = selection == option
                        Button { choose(option) } label: {
                            if navigationPreview {
                                HStack {
                                    navigationThumbnail(option)
                                    TVMenuRowLabel(title: LocalizedStringKey(name(option)),
                                                   subtitle: LiveSettingsLabels.navigationStyleHint(option),
                                                   selected: selected, showCheckmarkSlot: true)
                                }
                                .padding(.leading, 16)
                            } else {
                                TVDynamicRowLabel(title: name(option), active: selected, showCheckmarkSlot: true)
                            }
                        }
                        .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
                        .accessibilityAddTraits(selected ? .isSelected : [])
                        .focused($choiceFocus, equals: option)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.top, 14)
                .padding(.bottom, 12)
            }
            .scrollIndicators(.hidden)
            .tvSettingsScrollFade()
        }
        .padding(28)
        .tvDetailContainer()
        .task(id: selection) {
            await Task.yield()
            guard !Task.isCancelled else { return }
            choiceFocus = selection
        }
    }

}

private let openSourceLicenses: [(String, String)] = [
    ("FluidAudio (Core ML Speech)", "Apache License 2.0"),
    ("whisper.cpp & ggml", "MIT License"),
    ("llama.cpp & ggml (b12521)", "MIT License"),
    ("DeepFilterNet 3 & GTCRN", "MIT License"),
    ("Silero VAD", "MIT License"),
    ("CTranslate2", "MIT License"),
    ("SentencePiece & ruy", "Apache License 2.0"),
    ("cpuinfo", "BSD 2-Clause License"),
    ("OpenCC", "Apache License 2.0"),
    ("rusqlite", "MIT License"),
    ("UniFFI", "Mozilla Public License 2.0"),
    ("Rust crates (serde, quick-xml, chrono, flate2, url, sha2, aho-corasick, etc.)", "MIT / Apache-2.0"),
]

private struct LiveNetworkSettingsView: View {
    let panel: LivePanel?
    @AppStorage("playbackAgent") private var agent = ""
    @FocusState private var agentFieldFocused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
            TVPanelHeader(title: "User-Agent", systemImage: "network")
            TextField(String("User-Agent"), text: $agent)
                .font(AppTheme.Typography.rowTitle)
                .focused($agentFieldFocused)
                .padding(.horizontal, 12)
                .onChange(of: agent) { _, value in
                    let clean = String(value.unicodeScalars.filter { (32...126).contains($0.value) }.prefix(256))
                    if agent != clean { agent = clean }
                }
            Text(verbatim: SourceCredential.resolvedUserAgent())
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(AppTheme.secondaryText)
                .lineLimit(1)
                .truncationMode(.tail)
                .padding(.horizontal, 12)
            if !agent.isEmpty {
                Button {
                    agentFieldFocused = true
                    agent = ""
                } label: {
                    TVMenuRowLabel(title: "Reset User-Agent", systemImage: "arrow.counterclockwise")
                }
                .buttonStyle(TVMenuRowButtonStyle())
            }
        }
        .padding(28)
        .tvDetailContainer()
        .task {
            await Task.yield()
            if !Task.isCancelled, panel == .networkSettings { agentFieldFocused = true }
        }
    }
}

private struct LiveAdvancedSettingsView: View {
    let model: LibraryModel
    let panel: LivePanel?
    let returningFrom: LivePanel?
    let navigateTo: (LivePanel) -> Void
    let onClearDirectoryCache: () -> Void

    @AppStorage("optimize") private var optimize = true
    @AppStorage("channelMenuColumns") private var channelMenuColumns = "auto"
    @AppStorage("showSourceTab") private var showSourceTab = true
    @AppStorage("manualEngineSelection") private var manualEngineSelection = false
    @AppStorage("defaultPlaybackEngine") private var defaultPlaybackEngine = "tvEngine"
    @AppStorage("manualSourceSelection") private var manualSourceSelection = false
    @AppStorage("manualAudioChannelSelection") private var manualAudioChannelSelection = false
    @FocusState private var focus: LivePanel?

    var body: some View {
        let section = panel
        let navigationPage = panel == .channelNavigation
        let targetFocus = returningFrom ?? .channelNavigation
        VStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
            TVPanelHeader(title: navigationPage ? "Channel Navigation" : "Playback & Features", systemImage: navigationPage ? "sidebar.left" : "slider.horizontal.3")
            ScrollView {
                LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                    if navigationPage {
                        navigationRows
                    } else {
                        preferenceRow("Channel Navigation", subtitle: LiveSettingsLabels.text("nav.settingsHint"),
                                      value: model.channelNavigationEnabled ? LiveSettingsLabels.navigationStyleName(channelMenuColumns) : LiveSettingsLabels.text("Off"),
                                      systemImage: "sidebar.left", destination: .channelNavigation)
                            .accessibilityIdentifier("settings.channelNavigationPage")
                        playbackRows
                    }
                }
                .padding(.top, 12)
                .padding(.bottom, 8)
            }
            .scrollClipDisabled()
            .tvSettingsScrollFade()
        }
        .padding(28)
        .tvDetailContainer()
        .task(id: targetFocus) {
            await Task.yield()
            guard !Task.isCancelled, panel == section else { return }
            focus = targetFocus
        }
    }

    @AppStorage("navFrequent") private var showFrequent = false
    @AppStorage("navFavorites") private var showFavorites = false

    private func personalToggle(_ title: LocalizedStringKey, hint: String, icon: String, value: Binding<Bool>) -> some View {
        let single = channelMenuColumns == "1"
        let enabled = !single && value.wrappedValue
        return Button { value.wrappedValue.toggle() } label: {
            TVMenuRowLabel(title: title, subtitle: single ? LiveSettingsLabels.text("nav.singleHint") : hint,
                           value: LiveSettingsLabels.text(enabled ? "On" : "Off"),
                           systemImage: icon, selected: enabled)
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: enabled))
        .disabled(single)
        .opacity(single ? 0.5 : 1)
    }

    @ViewBuilder private var navigationRows: some View {
        Button {
            model.setChannelNavigation(!model.channelNavigationEnabled)
            if !model.channelNavigationEnabled {
                onClearDirectoryCache()
            }
        } label: {
            TVMenuRowLabel(
                title: "Channel Navigation",
                subtitle: "Press Left during playback to open the categorized channel directory",
                value: String(localized: model.channelNavigationEnabled ? "On" : "Off",
                              bundle: InterfaceLanguage.bundle),
                systemImage: "sidebar.left",
                selected: model.channelNavigationEnabled
            )
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: model.channelNavigationEnabled))
        .focused($focus, equals: .channelNavigation)
        .accessibilityIdentifier("settings.channelNavigation")
        if model.channelNavigationEnabled {
            preferenceRow("Channel menu layout", subtitle: LiveSettingsLabels.navigationStyleHint(channelMenuColumns),
                          value: LiveSettingsLabels.navigationStyleName(channelMenuColumns),
                          systemImage: "rectangle.split.3x1", destination: .channelStyle)
                .accessibilityIdentifier("settings.channelStyle")

            Button {
                showSourceTab.toggle()
            } label: {
                TVMenuRowLabel(
                    title: "Show Source Tabs",
                    subtitle: "Show raw subscription tabs at the top of the channel menu",
                    value: String(localized: showSourceTab ? "On" : "Off", bundle: InterfaceLanguage.bundle),
                    systemImage: "antenna.radiowaves.left.and.right",
                    selected: showSourceTab
                )
            }
            .buttonStyle(TVMenuRowButtonStyle(isSelected: showSourceTab))
            personalToggle("nav.showFrequent", hint: LiveSettingsLabels.text("nav.frequentHint"),
                           icon: "clock", value: $showFrequent)
            personalToggle("nav.showFavorites", hint: LiveSettingsLabels.text("nav.favoriteHint"),
                           icon: "heart", value: $showFavorites)
        }
    }

    @ViewBuilder private var playbackRows: some View {
        TVSectionHeader("Playback & Routes")
            .padding(.top, 10)
        Button {
            // Legacy "auto" follows the same first choice as an unset preference.
            defaultPlaybackEngine = defaultPlaybackEngine == "system" ? "tvEngine" : "system"
            model.action(["kind": "defaultPlaybackEngine", "engine": defaultPlaybackEngine])
        } label: {
            TVMenuRowLabel(
                title: "playback.defaultPlayer",
                subtitle: String(localized: "playback.defaultPlayer.hint", bundle: InterfaceLanguage.bundle),
                value: defaultPlaybackEngine == "system"
                    ? String(localized: "playback.defaultPlayer.system", bundle: InterfaceLanguage.bundle)
                    : "TVEngine",
                systemImage: "play.rectangle"
            )
        }
        .buttonStyle(TVMenuRowButtonStyle())
        Button {
            manualEngineSelection.toggle()
            if !manualEngineSelection { model.useAutomaticEngine() }
        } label: {
            TVMenuRowLabel(
                title: "Player switching",
                subtitle: LiveSettingsLabels.text("Manual lets you change the player per channel in playback controls"),
                value: String(localized: manualEngineSelection ? "Manual" : "Auto",
                              bundle: InterfaceLanguage.bundle),
                systemImage: "play.rectangle",
                selected: manualEngineSelection
            )
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: manualEngineSelection))
        Button {
            manualSourceSelection.toggle()
            if !manualSourceSelection, let channel = model.selection {
                model.action(["kind": "clearPlaybackPreference", "id": channel.id, "player": false])
            }
        } label: {
            TVMenuRowLabel(
                title: "Stream switching",
                subtitle: LiveSettingsLabels.text("Manual lets you pin a stream per channel in playback controls"),
                value: String(localized: manualSourceSelection ? "Manual" : "Auto",
                              bundle: InterfaceLanguage.bundle),
                systemImage: "antenna.radiowaves.left.and.right",
                selected: manualSourceSelection
            )
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: manualSourceSelection))
        Button {
            manualAudioChannelSelection.toggle()
            if !manualAudioChannelSelection { model.media.resetAudioChannelMode() }
        } label: {
            TVMenuRowLabel(
                title: "Audio channel switching",
                subtitle: LiveSettingsLabels.text("Manual lets you switch stereo or left/right audio channels in playback controls"),
                value: String(localized: manualAudioChannelSelection ? "Manual" : "Auto",
                              bundle: InterfaceLanguage.bundle),
                systemImage: "speaker.wave.2",
                selected: manualAudioChannelSelection
            )
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: manualAudioChannelSelection))
        Button {
            optimize.toggle()
            model.action(["kind": "optimize", "enabled": optimize])
        } label: {
            TVMenuRowLabel(
                title: "Prefer Stable Streams",
                subtitle: "Automatically pick faster, more stable routes based on startup speed",
                value: String(localized: optimize ? "On" : "Off", bundle: InterfaceLanguage.bundle),
                systemImage: "chart.line.uptrend.xyaxis",
                selected: optimize
            )
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: optimize))
        preferenceRow("User-Agent", subtitle: LiveSettingsLabels.text("Change only if the stream requires a specific player identifier"),
                      value: nil, systemImage: "network", destination: .networkSettings)
    }

    private func preferenceRow(_ title: LocalizedStringKey, subtitle: String? = nil, value: String?, systemImage: String, destination: LivePanel) -> some View {
        Button {
            navigateTo(destination)
        } label: {
            TVMenuRowLabel(title: title, subtitle: subtitle, value: value, systemImage: systemImage, disclosure: true)
        }
        .buttonStyle(TVMenuRowButtonStyle())
        .focused($focus, equals: destination)
    }
}
