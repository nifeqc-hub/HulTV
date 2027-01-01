import SwiftUI

enum LiveSettingsLabels {
    static func text(_ key: String.LocalizationValue) -> String {
        String(localized: key, bundle: InterfaceLanguage.bundle)
    }

    static func channelName(_ original: Bool) -> String {
        original ? String(localized: "Default Language", bundle: InterfaceLanguage.bundle) : InterfaceLanguage.system.name
    }

    static func visibility(_ visible: Bool) -> String {
        visible ? String(localized: "Show All Content", bundle: InterfaceLanguage.bundle)
                : String(localized: "Hide Restricted Content", bundle: InterfaceLanguage.bundle)
    }

    static func minimal(_ mode: String) -> LocalizedStringKey {
        switch mode {
        case "none": "Minimal · No list"
        case "single": "Minimal · List"
        default: "Standard (2)"
        }
    }

    static func minimalHint(_ mode: String) -> String {
        switch mode {
        case "none": text("Left no longer opens the list. Up and Down still change channels.")
        case "single": text("Left opens a single channel list. Up and Down change channels.")
        default: text("Restore your previous settings when leaving minimal mode")
        }
    }

    static func navigationStyleName(_ option: String) -> String {
        switch option {
        case "1": text("Channels only")
        case "2": text("Compact (2)")
        case "3": text("Full")
        default: text("Automatic (2)")
        }
    }

    static func navigationStyleHint(_ option: String) -> String {
        switch option {
        case "1": text("Combine all categories into one channel list")
        case "2": text("Show subcategories and channels, hiding main categories")
        case "3": text("Always show categories, subcategories and channels")
        default: text("Show two or three columns based on the categories")
        }
    }
}

struct LiveGeneralSettingsView: View {
    let panel: LivePanel?
    let returningFrom: LivePanel?
    let navigateTo: (LivePanel) -> Void

    @AppStorage("minimalMode") private var minimalMode = "off"
    @AppStorage(InterfaceLanguage.key) private var language = InterfaceLanguage.system
    @AppStorage(InterfaceLanguage.regionKey) private var region = ""
    @AppStorage("defaultNames") private var defaultNames = false
    @AppStorage("showAdult") private var showAdult = false
    @AppStorage("appearanceMode") private var appearanceMode = "dark"
    @AppStorage("interfaceSize") private var interfaceSize = TVInterfaceSize.automatic
    @AppStorage("showHudChannelCard") private var showHudChannelCard = true
    @AppStorage("showHudGuideCard") private var showHudGuideCard = true
    @AppStorage("startupSound") private var startupSound = StartupCue.enabledByDefault
    @FocusState private var generalFocus: LivePanel?

    var body: some View {
        let section = panel
        let focus = returningFrom ?? .language
        VStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
            TVPanelHeader(title: "General Settings", systemImage: "gearshape.fill")
            ScrollViewReader { scroll in
                ScrollView {
                    generalRows
                        .padding(.top, 12)
                }
                .scrollClipDisabled()
                .tvSettingsScrollFade()
                .onChange(of: interfaceSize) {
                    scroll.scrollTo("settings.interfaceSize", anchor: .center)
                }
            }
        }
        .padding(28)
        .tvDetailContainer()
        .task(id: focus) {
            await Task.yield()
            guard !Task.isCancelled, panel == section else { return }
            generalFocus = focus
        }
    }

    private var generalRows: some View {
        VStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
            TVSectionHeader("Usage Mode")
            Button { navigateTo(.minimalSettings) } label: {
                TVMenuRowLabel(title: "Minimal mode",
                               subtitle: LiveSettingsLabels.text("Review what turns off and choose whether to keep the channel list"),
                               value: minimalMode == "none" ? LiveSettingsLabels.text("Minimal · No list")
                                   : minimalMode == "single" ? LiveSettingsLabels.text("Minimal · List") : LiveSettingsLabels.text("Standard (2)"),
                               systemImage: "sparkles", disclosure: true)
            }
            .buttonStyle(TVMenuRowButtonStyle())
            .accessibilityIdentifier("settings.minimal")
            .focused($generalFocus, equals: .minimalSettings)

            TVSectionHeader("Language & Appearance")
                .padding(.top, 10)
            preferenceRow("App Language", value: language.name, systemImage: "character.bubble", destination: .language)
                .accessibilityIdentifier("settings.language")
            preferenceRow("Region", value: language.regionName(region), systemImage: "globe.asia.australia", destination: .region)
                .accessibilityIdentifier("settings.region")
            preferenceRow("Channel Name Language", value: LiveSettingsLabels.channelName(defaultNames), systemImage: "textformat", destination: .channelNames)
                .accessibilityIdentifier("settings.channelNames")
            preferenceRow("Content Visibility", value: LiveSettingsLabels.visibility(showAdult), systemImage: "eye", destination: .visibility)
                .accessibilityIdentifier("settings.visibility")
            Button {
                appearanceMode = appearanceMode == "dark" ? "light" : appearanceMode == "light" ? "system" : "dark"
            } label: {
                TVMenuRowLabel(
                    title: "Appearance",
                    value: appearanceMode == "light" ? "Light" : appearanceMode == "system" ? "System Default" : "Dark",
                    systemImage: "circle.lefthalf.filled"
                )
            }
            .buttonStyle(TVMenuRowButtonStyle())
            .accessibilityIdentifier("settings.appearanceMode")

            Button {
                interfaceSize = interfaceSize.next
            } label: {
                TVMenuRowLabel(title: "Interface Size", value: interfaceSize.title,
                               systemImage: "textformat.size")
            }
            .buttonStyle(TVMenuRowButtonStyle())
            .accessibilityIdentifier("settings.interfaceSize")
            .accessibilityValue(Text(verbatim: interfaceSize.title))
            .id("settings.interfaceSize")

            if minimalMode == "off" {
                TVSectionHeader("Display")
                    .padding(.top, 10)
                Button {
                    showHudChannelCard.toggle()
                } label: {
                    TVMenuRowLabel(
                        title: "Playback HUD: Channel Card",
                        subtitle: "Show the current channel card at the top-left of the playback menu",
                        value: String(localized: showHudChannelCard ? "On" : "Off", bundle: InterfaceLanguage.bundle),
                        systemImage: "tv",
                        selected: showHudChannelCard
                    )
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: showHudChannelCard))

                Button {
                    showHudGuideCard.toggle()
                } label: {
                    TVMenuRowLabel(
                        title: "Playback HUD: Programme Card",
                        subtitle: "Show current and next programmes at the bottom-right of the playback menu",
                        value: String(localized: showHudGuideCard ? "On" : "Off", bundle: InterfaceLanguage.bundle),
                        systemImage: "calendar",
                        selected: showHudGuideCard
                    )
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: showHudGuideCard))

                Button {
                    startupSound.toggle()
                } label: {
                    TVMenuRowLabel(
                        title: "Startup Sound",
                        subtitle: "Play a chime when opening the live playback screen",
                        value: String(localized: startupSound ? "On" : "Off", bundle: InterfaceLanguage.bundle),
                        systemImage: startupSound ? "speaker.wave.2" : "speaker.slash",
                        selected: startupSound
                    )
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: startupSound))
                .accessibilityIdentifier("settings.startupSound")
                .accessibilityValue(startupSound ? Text("On") : Text("Off"))
            }

            TVSectionHeader("Data")
                .padding(.top, 10)
            preferenceRow("Backup and Restore", value: nil, systemImage: "externaldrive.badge.timemachine", destination: .backup)
        }
        .padding(.vertical, 8)
    }

    private func preferenceRow(_ title: LocalizedStringKey, subtitle: String? = nil, value: String?, systemImage: String, destination: LivePanel) -> some View {
        Button {
            navigateTo(destination)
        } label: {
            TVMenuRowLabel(title: title, subtitle: subtitle, value: value, systemImage: systemImage, disclosure: true)
        }
        .buttonStyle(TVMenuRowButtonStyle())
        .focused($generalFocus, equals: destination)
    }
}

struct LiveMinimalSettingsView: View {
    let model: LibraryModel
    let panel: LivePanel?
    let onClearDirectoryCache: () -> Void
    let back: () -> Void

    @AppStorage("minimalMode") private var minimalMode = "off"
    @AppStorage("channelMenuColumns") private var channelMenuColumns = "auto"
    @AppStorage("showSourceTab") private var showSourceTab = true
    @AppStorage("showHudChannelCard") private var showHudChannelCard = true
    @AppStorage("showHudGuideCard") private var showHudGuideCard = true
    @AppStorage("manualEngineSelection") private var manualEngineSelection = false
    @AppStorage("manualSourceSelection") private var manualSourceSelection = false
    @AppStorage("manualAudioChannelSelection") private var manualAudioChannelSelection = false
    @AppStorage("startupSound") private var startupSound = StartupCue.enabledByDefault
    @FocusState private var choiceFocus: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: "Minimal mode", systemImage: "sparkles")
            VStack(alignment: .leading, spacing: 8) {
                Text("Both minimal modes turn off subtitles, translation, programme rules and startup sound.")
                Text("Source tabs, channel and programme cards, and manual player and stream controls are hidden.")
            }
            .font(AppTheme.Typography.rowDetail)
            .foregroundStyle(AppTheme.secondaryText)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 16)

            ScrollView {
                LazyVStack(spacing: AppTheme.Layout.rowSpacing) {
                    ForEach(["off", "single", "none"], id: \.self) { option in
                        let selected = option == minimalMode
                        Button {
                            if !selected { applyMinimalMode(option) }
                            back()
                        } label: {
                            TVMenuRowLabel(title: LiveSettingsLabels.minimal(option),
                                           subtitle: LiveSettingsLabels.minimalHint(option),
                                           selected: selected, showCheckmarkSlot: true)
                        }
                        .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
                        .accessibilityIdentifier("settings.minimal." + option)
                        .accessibilityAddTraits(selected ? .isSelected : [])
                        .focused($choiceFocus, equals: option)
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
        .task {
            await Task.yield()
            guard panel == .minimalSettings, !Task.isCancelled else { return }
            choiceFocus = minimalMode
        }
    }

    private func applyMinimalMode(_ next: String) {
        let defaults = UserDefaults.standard
        let captions = model.media.captions
        if minimalMode == "off" && next != "off" {
            defaults.set(model.channelNavigationEnabled, forKey: "minimal.prev.channelNav")
            defaults.set(model.programmeRulesSettings.enabled, forKey: "minimal.prev.programmeRules")
            defaults.set(channelMenuColumns, forKey: "minimal.prev.columns")
            defaults.set(showSourceTab, forKey: "minimal.prev.showSourceTab")
            defaults.set(showHudChannelCard, forKey: "minimal.prev.hudChannel")
            defaults.set(showHudGuideCard, forKey: "minimal.prev.hudGuide")
            defaults.set(captions.subtitlesFeatureEnabled, forKey: "minimal.prev.subtitles")
            defaults.set(captions.translationFeatureEnabled, forKey: "minimal.prev.translation")
            defaults.set(manualEngineSelection, forKey: "minimal.prev.manualEngine")
            defaults.set(manualSourceSelection, forKey: "minimal.prev.manualSource")
            defaults.set(manualAudioChannelSelection, forKey: "minimal.prev.manualAudioChannel")
            defaults.set(startupSound, forKey: "minimal.prev.startupSound")
        }
        minimalMode = next
        if next == "off" {
            model.setChannelNavigation(defaults.object(forKey: "minimal.prev.channelNav") as? Bool ?? true)
            let prevProg = defaults.object(forKey: "minimal.prev.programmeRules") as? Bool ?? true
            model.action(["kind": "programmeRulesSettings", "enabled": prevProg])
            channelMenuColumns = defaults.string(forKey: "minimal.prev.columns") ?? "auto"
            showSourceTab = defaults.object(forKey: "minimal.prev.showSourceTab") as? Bool ?? true
            showHudChannelCard = defaults.object(forKey: "minimal.prev.hudChannel") as? Bool ?? true
            showHudGuideCard = defaults.object(forKey: "minimal.prev.hudGuide") as? Bool ?? true
            captions.setFeatureEnabled(defaults.object(forKey: "minimal.prev.subtitles") as? Bool ?? true, translating: false)
            captions.setFeatureEnabled(defaults.object(forKey: "minimal.prev.translation") as? Bool ?? true, translating: true)
            manualEngineSelection = defaults.object(forKey: "minimal.prev.manualEngine") as? Bool ?? false
            manualSourceSelection = defaults.object(forKey: "minimal.prev.manualSource") as? Bool ?? false
            manualAudioChannelSelection = defaults.object(forKey: "minimal.prev.manualAudioChannel") as? Bool ?? false
            startupSound = defaults.object(forKey: "minimal.prev.startupSound") as? Bool ?? true
        } else {
            let wantSingle = next == "single"
            model.setChannelNavigation(wantSingle)
            if !wantSingle {
                onClearDirectoryCache()
            } else {
                channelMenuColumns = "1"
            }
            model.action(["kind": "programmeRulesSettings", "enabled": false])
            showSourceTab = false
            showHudChannelCard = false
            showHudGuideCard = false
            captions.setFeatureEnabled(false, translating: false)
            captions.setFeatureEnabled(false, translating: true)
            manualEngineSelection = false
            manualSourceSelection = false
            manualAudioChannelSelection = false
            startupSound = false
        }
    }
}
