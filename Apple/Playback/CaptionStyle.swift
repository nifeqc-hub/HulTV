import SwiftUI
import UIKit
import Observation

@Observable final class CaptionStyle {
    enum Option: String, CaseIterable {
        case size, font, spacing, lines, ink, backgroundEnabled, background, transparency

        var title: LocalizedStringKey {
            switch self {
            case .size: "Text size"
            case .font: "Font"
            case .spacing: "Letter spacing"
            case .lines: "Line spacing"
            case .ink: "Text color"
            case .backgroundEnabled: "caption.background_enabled"
            case .background: "Background color"
            case .transparency: "Background transparency"
            }
        }
        var values: [Int] {
            switch self {
            case .size: [100, 110, 125, 150, 75, 90]
            case .spacing: [0, 3, 6, 10]
            case .lines: [8, 15, 25, 35, 0]
            case .transparency: [25, 50, 75, 90, 0]
            case .font: [0, 1, 2, 3]
            case .ink: [0, 4, 1, 2, 3]
            case .backgroundEnabled, .background: [0, 1]
            }
        }
    }

    private var choices = UserDefaults.standard.dictionary(forKey: "captionStyle") as? [String:Int] ?? [:] {
        didSet { UserDefaults.standard.set(choices, forKey: "captionStyle") }
    }
    func value(_ option: Option) -> Int {
        let stored = choices[option.rawValue] ?? defaultValue(option)
        return option.values.contains(stored) ? stored : option.values[0]
    }
    private func defaultValue(_ option: Option) -> Int {
        if option == .backgroundEnabled, let transparency = choices[Option.transparency.rawValue] {
            return Option.transparency.values.contains(transparency) ? 1 : 0
        }
        return option.values[0]
    }

    func next(_ option: Option) {
        let values = option.values
        let current = values.firstIndex(of: value(option)) ?? 0
        choices[option.rawValue] = values[(current + 1) % values.count]
    }
    func reset() { choices = [:] }

    func label(_ option: Option) -> String {
        let labels: [String.LocalizationValue]
        switch option {
        case .font: labels = ["Sans serif", "Serif", "Bold", "Monospace"]
        case .ink: labels = ["White", "Pale yellow", "Light blue", "Light green", "Black"]
        case .backgroundEnabled: labels = ["Off", "On"]
        case .background: labels = ["Black", "White"]
        default: return "\(value(option))%"
        }
        return String(localized: labels[value(option)], bundle: InterfaceLanguage.bundle)
    }
    func font(_ base: CGFloat) -> UIFont {
        let size = base * CGFloat(value(.size)) / 100
        let system = UIFont.systemFont(ofSize: size, weight: .medium)
        switch value(.font) {
        case 1:
            guard let descriptor = system.fontDescriptor.withDesign(.serif) else { return system }
            return UIFont(descriptor: descriptor, size: size)
        case 2: return .boldSystemFont(ofSize: size)
        case 3: return .monospacedSystemFont(ofSize: size, weight: .medium)
        default: return system
        }
    }
    var color: Color {
        [.white, Color(red: 1, green: 0.91, blue: 0.54), Color(red: 0.63, green: 0.88, blue: 1),
         Color(red: 0.68, green: 1, blue: 0.76), .black][value(.ink)]
    }
    var plate: Color { value(.background) == 0 ? .black : .white }
    var shadow: Color { value(.ink) == 4 ? .white : .black }
    var showsBackground: Bool { value(.backgroundEnabled) == 1 }
    var opacity: Double { showsBackground ? Double(100 - value(.transparency)) / 100 : 0 }
    func kern(_ font: UIFont) -> CGFloat { font.pointSize * CGFloat(value(.spacing)) / 100 }
    func gap(_ font: UIFont) -> CGFloat { font.pointSize * CGFloat(value(.lines)) / 100 }
}

struct CaptionText: View {
    let style: CaptionStyle
    let font: UIFont
    let text: String
    var body: some View {
        Text(verbatim: text)
            .font(Font(font))
            .kerning(style.kern(font))
            .fixedSize()
            .foregroundStyle(style.color)
            .shadow(color: style.shadow.opacity(0.95), radius: 1.5, y: 1)
            .shadow(color: style.shadow.opacity(0.8), radius: 2.5, y: 1)
            .padding(.horizontal, 12)
            .background(style.plate.opacity(style.opacity), in: RoundedRectangle(cornerRadius: 6))
    }
}

struct CaptionPreferences: View {
    let captions: SourceCaptions
    let close: () -> Void
    private enum Section: String, Hashable {
        case source = "Subtitle source"
        case style = "Subtitle style"
        case model = "Speech recognition model"
        case remoteAsr = "speech.remote_api"
        case manageModels = "speech.manage_models"
        case addCustomGguf = "speech.add_custom_gguf"
    }
    private enum FocusTarget: Hashable { case feature, section(Section), source, layout, model(SpeechModelTier), ane(CoreMlAsrPack), gguf(GgufAsrPack), semantic(SemanticModelPack), mirror, remoteAsr, manageModels, addCustomGguf }
    @State private var section: Section?
    @State private var origin: FocusTarget = .feature
    @FocusState private var focus: FocusTarget?
    private var style: CaptionStyle { captions.style }
    @State private var activeSpeechModel = SpeechModelStore.active
    @State private var downloadingTier: SpeechModelTier?
    @State private var downloadTask: Task<Void, Never>?
    @Environment(\.scenePhase) private var scenePhase
    @State private var downloadPercent = 0
    @State private var downloadFailed = false
    @State private var showMirror = false
    @State private var mirrorTier: SpeechModelTier?
    @State private var remoteAsrConfig = RemoteAsrConfig.load()
    @State private var selectedCoreMlPack = CoreMlAsrModelStore.selected
    @State private var downloadingCoreMlPack: CoreMlAsrPack?
    @State private var coreMlDownloadPercent = 0
    @State private var selectedGgufPack = GgufAsrModelStore.selected
    @State private var downloadingGgufPack: GgufAsrPack?
    @State private var ggufDownloadPercent = 0
    @State private var selectedSemanticPack = SemanticModelStore.selected
    @State private var downloadingSemanticPack: SemanticModelPack?
    @State private var semanticDownloadPercent = 0
    @State private var visibilityVersion = 0
    @State private var customGgufName = ""
    @State private var customGgufModelUrl = ""
    @State private var customGgufMmprojUrl = ""
    @State private var customGgufInvalid = false
    private var sourceLabels: [String.LocalizationValue] { ["Auto", "Channel subtitles", "On-device recognition", "On-screen subtitles (OCR)"] }
    private var ocrRegionLabels: [String.LocalizationValue] { ["Bottom (2)", "Top (2)", "Full screen"] }
    private var orderLabels: [String.LocalizationValue] { ["Translation only", "Bilingual · Original above", "Bilingual · Translation above"] }

    private func speechModelTitle(_ tier: SpeechModelTier) -> String {
        switch tier {
        case .base: "Base · 60 MB"
        case .small: "Small · 190 MB"
        case .turbo: "Large-v3-Turbo · 574 MB"
        }
    }

    private func speechModelHint(_ tier: SpeechModelTier) -> String {
        let hint: String.LocalizationValue = switch tier {
        case .base: "Prioritizes speed. May miss details in difficult audio."
        case .small: "Balances speed and accuracy"
        case .turbo: "Favors accuracy. Processing may take longer."
        }
        let memory = String(localized: "Device RAM", bundle: InterfaceLanguage.bundle)
        return String(localized: hint, bundle: InterfaceLanguage.bundle) + "  ·  \(memory) ≥ \(tier.minRamGB) GB"
    }

    private func speechModelStatus(_ tier: SpeechModelTier) -> String? {
        if downloadingTier == tier {
            return downloadPercent == 100
                ? String(localized: "Verifying", bundle: InterfaceLanguage.bundle)
                : (Double(downloadPercent) / 100).formatted(.percent)
        }
        if activeSpeechModel == tier && tier.installed && selectedCoreMlPack == nil && selectedGgufPack == nil && !remoteAsrConfig.isReady {
            return String(localized: "Active", bundle: InterfaceLanguage.bundle)
        }
        if !GgufAsrModelStore.runtimeAvailable && tier == (SpeechModelTier.turbo.supportedOnDevice ? .turbo : .small) {
            return String(localized: "Recommended", bundle: InterfaceLanguage.bundle)
        }
        return tier == .base && tier.installed
            ? String(localized: "Switch & clean up", bundle: InterfaceLanguage.bundle)
            : String(localized: "Download & install", bundle: InterfaceLanguage.bundle)
    }

    private func disableRemoteAsr() {
        UserDefaults.standard.set(false, forKey: "speech.remote.enabled")
        remoteAsrConfig.enabled = false
    }

    private func activateWhisper() {
        disableRemoteAsr()
        CoreMlAsrModelStore.selected = nil
        GgufAsrModelStore.selected = nil
        selectedCoreMlPack = nil
        selectedGgufPack = nil
        captions.turnOff()
        activeSpeechModel = SpeechModelStore.active
    }

    private func selectSpeechModel(_ tier: SpeechModelTier) {
        if downloadingTier == tier {
            downloadTask?.cancel()
            return
        }
        guard downloadingTier == nil, downloadingCoreMlPack == nil, downloadingGgufPack == nil else { return }
        if tier == activeSpeechModel && tier.installed {
            activateWhisper()
            return
        }
        downloadFailed = false
        downloadingTier = tier
        downloadPercent = 0
        downloadTask = Task {
            defer {
                downloadTask = nil
                downloadingTier = nil
            }
            do {
                try await SpeechModelStore.install(tier) { percent in
                    Task { @MainActor in
                        if downloadingTier == tier { downloadPercent = max(downloadPercent, percent) }
                    }
                }
                activateWhisper()
            } catch {
                downloadFailed = !Task.isCancelled
            }
        }
    }
    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: LocalizedStringKey(section?.rawValue ?? "Subtitles"), systemImage: "captions.bubble")
            if section == .style { preview }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                    switch section {
                    case .source: sourceSettings
                    case .style: styleSettings
                    case .model: models
                    case .remoteAsr:
                        RemoteAsrEditor(
                            onSaved: {
                                captions.turnOff()
                                remoteAsrConfig = RemoteAsrConfig.load()
                                section = .model
                            },
                            onCancel: { section = .model }
                        )
                    case .manageModels: manageModelsView
                    case .addCustomGguf: addCustomGgufView
                    case nil: overview
                    }
                }
                .padding(.horizontal, 12)
                .padding(.top, 12)
                .padding(.bottom, 8)
            }
            .scrollIndicators(.hidden)
            .tvSettingsScrollFade()
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .defaultFocus($focus, initialFocus)
        .task(id: section) {
            await Task.yield()
            if !Task.isCancelled { focus = initialFocus }
        }
        .onExitCommand {
            if section == .model { cancelDownload() }
            if section == .addCustomGguf { section = .manageModels }
            else if section == .manageModels || section == .remoteAsr { section = .model }
            else if section == nil { close() }
            else { section = nil }
        }
        .onAppear {
            if captions.subtitlesFeatureEnabled { captions.discover() }
            activeSpeechModel = SpeechModelStore.active
            mirrorTier = SpeechModelStore.mirror?.tier
            remoteAsrConfig = RemoteAsrConfig.load()
            selectedCoreMlPack = CoreMlAsrModelStore.selected
            selectedGgufPack = GgufAsrModelStore.selected
        }
        .sheet(isPresented: $showMirror, onDismiss: { focus = .mirror }) {
            if let core = captions.bridge {
                TranslationSetup(core: core, backend: .speechMirror) { mirrorTier = SpeechModelStore.mirror?.tier }
            }
        }
        .onChange(of: scenePhase) { _, next in
            if next == .background { cancelDownload() }
        }
        .onDisappear(perform: cancelDownload)
    }

    private var initialFocus: FocusTarget {
        switch section {
        case .source: .source
        case .style: .layout
        case .model: .remoteAsr
        case .remoteAsr: .remoteAsr
        case .manageModels: .addCustomGguf
        case .addCustomGguf: .addCustomGguf
        case nil: origin
        }
    }

    private var overview: some View {
        Group {
            Button {
                let enabled = !captions.subtitlesFeatureEnabled
                captions.setFeatureEnabled(enabled, translating: false)
                if enabled { captions.discover() }
                else { cancelDownload() }
            } label: {
                TVMenuRowLabel(title: "Subtitles (2)",
                               value: String(localized: captions.subtitlesFeatureEnabled ? "On" : "Off",
                                             bundle: InterfaceLanguage.bundle),
                               systemImage: "captions.bubble", selected: captions.subtitlesFeatureEnabled)
            }
            .buttonStyle(TVMenuRowButtonStyle(isSelected: captions.subtitlesFeatureEnabled))
            .accessibilityIdentifier("settings.subtitlesFeature")
            .focused($focus, equals: .feature)

            if captions.subtitlesFeatureEnabled {
                sectionRow(.source, value: String(localized: sourceLabels[min(captions.mode, sourceLabels.count - 1)], bundle: InterfaceLanguage.bundle))
                sectionRow(.style)
                let modelSummary = remoteAsrConfig.isReady
                    ? remoteAsrConfig.provider.displayName
                    : (selectedCoreMlPack?.displayName ?? GgufAsrModelStore.active?.displayName ?? speechModelTitle(activeSpeechModel))
                sectionRow(.model, value: modelSummary)
            }
        }
    }

    private func sectionRow(_ destination: Section, value: String? = nil) -> some View {
        Button {
            origin = .section(destination)
            section = destination
        } label: {
            TVMenuRowLabel(title: LocalizedStringKey(destination.rawValue), value: value, disclosure: true)
        }
        .buttonStyle(TVMenuRowButtonStyle())
        .focused($focus, equals: .section(destination))
    }

    private func cancelDownload() {
        downloadTask?.cancel()
    }

    private func selectCoreMlPack(_ pack: CoreMlAsrPack) {
        if downloadingCoreMlPack == pack {
            downloadTask?.cancel()
            return
        }
        guard downloadingTier == nil, downloadingCoreMlPack == nil, downloadingGgufPack == nil else { return }
        if !remoteAsrConfig.isReady && selectedCoreMlPack == pack && pack.installed {
            if SpeechModelWarmupState.shared.isFailed(pack.rawValue) {
                CoreMlAsrModelStore.warmupSelectedIfInstalled(priority: .userInitiated)
                return
            }
            CoreMlAsrModelStore.selected = nil
            selectedCoreMlPack = nil
            captions.turnOff()
            return
        }
        downloadFailed = false
        downloadingCoreMlPack = pack
        coreMlDownloadPercent = 0
        downloadTask = Task {
            defer {
                downloadTask = nil
                downloadingCoreMlPack = nil
            }
            do {
                try await CoreMlAsrModelStore.install(pack) { pct in
                    Task { @MainActor in
                        if downloadingCoreMlPack == pack { coreMlDownloadPercent = max(coreMlDownloadPercent, pct) }
                    }
                }
                disableRemoteAsr()
                GgufAsrModelStore.selected = nil
                selectedGgufPack = nil
                captions.turnOff()
                selectedCoreMlPack = CoreMlAsrModelStore.selected
                CoreMlAsrModelStore.warmupSelectedIfInstalled(priority: .userInitiated)
            } catch {
                downloadFailed = !Task.isCancelled
            }
        }
    }

    private func selectSemanticPack(_ pack: SemanticModelPack) {
        if downloadingSemanticPack == pack {
            downloadTask?.cancel()
            return
        }
        guard downloadingTier == nil, downloadingCoreMlPack == nil,
              downloadingGgufPack == nil, downloadingSemanticPack == nil else { return }
        if selectedSemanticPack == pack && pack.installed {
            SemanticModelStore.selected = nil
            selectedSemanticPack = nil
            captions.turnOff()
            return
        }
        downloadFailed = false
        downloadingSemanticPack = pack
        semanticDownloadPercent = 0
        downloadTask = Task {
            defer {
                downloadTask = nil
                downloadingSemanticPack = nil
            }
            do {
                try await SemanticModelStore.install(pack) { pct in
                    Task { @MainActor in
                        if downloadingSemanticPack == pack { semanticDownloadPercent = max(semanticDownloadPercent, pct) }
                    }
                }
                captions.turnOff()
                selectedSemanticPack = SemanticModelStore.selected
            } catch {
                downloadFailed = !Task.isCancelled
            }
        }
    }

    private func selectGgufPack(_ pack: GgufAsrPack) {
        if downloadingGgufPack == pack {
            downloadTask?.cancel()
            return
        }
        guard downloadingTier == nil, downloadingCoreMlPack == nil, downloadingGgufPack == nil,
              GgufAsrModelStore.runtimeAvailable else { return }
        if !remoteAsrConfig.isReady && selectedGgufPack == pack && pack.installed {
            GgufAsrModelStore.selected = nil
            selectedGgufPack = nil
            captions.turnOff()
            return
        }
        downloadFailed = false
        downloadingGgufPack = pack
        ggufDownloadPercent = 0
        downloadTask = Task {
            defer {
                downloadTask = nil
                downloadingGgufPack = nil
            }
            do {
                try await GgufAsrModelStore.install(pack) { pct in
                    Task { @MainActor in
                        if downloadingGgufPack == pack { ggufDownloadPercent = max(ggufDownloadPercent, pct) }
                    }
                }
                disableRemoteAsr()
                CoreMlAsrModelStore.selected = nil
                selectedCoreMlPack = nil
                captions.turnOff()
                selectedGgufPack = GgufAsrModelStore.selected
            } catch {
                downloadFailed = !Task.isCancelled
            }
        }
    }

    private var preview: some View {
        let font = style.font(32)
        return VStack(spacing: style.gap(font)) {
            if captions.order == 1 { CaptionText(style: style, font: font, text: "Not over yet.") }
            CaptionText(style: style, font: font, text: String(localized: "caption.preview_sample", bundle: InterfaceLanguage.bundle))
            if captions.order == 2 { CaptionText(style: style, font: font, text: "Not over yet.") }
        }
        .frame(maxWidth: .infinity, minHeight: 112)
    }

    private var sourceSettings: some View {
        Group {
            Button { captions.setMode((captions.mode + 1) % 4) } label: {
                TVMenuRowLabel(title: "Subtitle source", value: String(localized: sourceLabels[min(captions.mode, sourceLabels.count - 1)], bundle: InterfaceLanguage.bundle))
            }
            .buttonStyle(TVMenuRowButtonStyle())
            .focused($focus, equals: .source)
            if captions.mode == 1 && !captions.names.isEmpty {
                Button {
                    let next = (captions.pinnedTrack.flatMap { captions.names.firstIndex(of: $0) } ?? -1) + 1
                    captions.setMode(1, track: next < captions.names.count ? captions.names[next] : nil)
                } label: {
                    TVMenuRowLabel(title: "Subtitle track", value: captions.pinnedTrack ?? String(localized: "Auto", bundle: InterfaceLanguage.bundle))
                }
                .buttonStyle(TVMenuRowButtonStyle())
            }
            if captions.mode == 3 {
                Button { captions.setOcrRegion((captions.ocrRegion + 1) % 3) } label: {
                    TVMenuRowLabel(title: "Scan area", value: String(localized: ocrRegionLabels[min(captions.ocrRegion, ocrRegionLabels.count - 1)], bundle: InterfaceLanguage.bundle))
                }
                .buttonStyle(TVMenuRowButtonStyle())
            } else {
                Button { captions.setOcrCompanion(!captions.ocrCompanion) } label: {
                    TVMenuRowLabel(title: "Also read headlines at the top of the screen",
                                   value: String(localized: captions.ocrCompanion ? "On" : "Off", bundle: InterfaceLanguage.bundle),
                                   selected: captions.ocrCompanion)
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: captions.ocrCompanion))
            }
        }
    }

    private var styleSettings: some View {
        Group {
            Button { captions.top.toggle() } label: {
                TVMenuRowLabel(title: "Position", value: String(localized: captions.top ? "Top" : "Bottom", bundle: InterfaceLanguage.bundle))
            }
            .buttonStyle(TVMenuRowButtonStyle())
            .focused($focus, equals: .layout)
            Button { captions.setOrder((captions.order + 1) % 3) } label: {
                TVMenuRowLabel(title: "Translation layout", value: String(localized: orderLabels[captions.order], bundle: InterfaceLanguage.bundle))
            }
            .buttonStyle(TVMenuRowButtonStyle())
            ForEach(CaptionStyle.Option.allCases.filter {
                style.showsBackground || ($0 != .background && $0 != .transparency)
            }, id: \.self) { option in
                Button { style.next(option) } label: {
                    TVMenuRowLabel(title: option.title, value: style.label(option))
                }
                .buttonStyle(TVMenuRowButtonStyle())
                .accessibilityIdentifier("caption.style." + option.rawValue)
            }
            Button { style.reset() } label: {
                TVMenuRowLabel(title: "Reset", systemImage: "arrow.counterclockwise")
            }
            .buttonStyle(TVMenuRowButtonStyle())
        }
    }

    private var models: some View {
        let _ = visibilityVersion
        let localNmt = captions.translation.connection?.backend == .offline
        let visibleAne = CoreMlAsrPack.allCases.filter { !SpeechModelVisibility.isHidden($0.rawValue) }
        let visibleGguf = GgufAsrPack.allCases.filter { !SpeechModelVisibility.isHidden($0.id) }
        let visibleWhisper = SpeechModelTier.allCases.filter { !SpeechModelVisibility.isHidden("whisper_" + $0.rawValue) }
        return Group {
            TVSectionHeader("speech.section_remote")
            Button { section = .remoteAsr } label: {
                TVMenuRowLabel(title: "speech.remote_api",
                               subtitle: String(localized: "speech.remote_api_subtitle", bundle: InterfaceLanguage.bundle),
                               value: RemoteAsrConfig.statusSummary(remoteAsrConfig),
                               selected: remoteAsrConfig.isReady,
                               disclosure: true)
            }
            .buttonStyle(TVMenuRowButtonStyle(isSelected: remoteAsrConfig.isReady))
            .focused($focus, equals: .remoteAsr)
            .disabled(downloadingTier != nil || downloadingCoreMlPack != nil || downloadingGgufPack != nil)

            if !visibleAne.isEmpty {
                TVSectionHeader("speech.section_ane")
                ForEach(visibleAne) { pack in
                    let isSelected = !remoteAsrConfig.isReady && selectedCoreMlPack == pack && pack.installed
                    let supported = pack.supportedOnDevice
                    let hintKey: String.LocalizationValue = switch pack {
                    case .cohereNano, .cohere2B: "speech.ane_hint_cohere"
                    case .parakeetTdtV3: "speech.ane_hint_parakeet"
                    case .nemotron35: "speech.ane_hint_nemotron"
                    }
                    let hint = String(localized: hintKey, bundle: InterfaceLanguage.bundle)
                        + " >= \(pack.minRamGB) GB"
                    let status: String = {
                        if downloadingCoreMlPack == pack {
                            return (Double(coreMlDownloadPercent) / 100).formatted(.percent)
                        }
                        if SpeechModelWarmupState.shared.isLoading(pack.rawValue) {
                            return String(localized: "speech.pack_warming", bundle: InterfaceLanguage.bundle)
                        }
                        if isSelected && SpeechModelWarmupState.shared.isFailed(pack.rawValue) {
                            return String(localized: "speech.pack_load_failed", bundle: InterfaceLanguage.bundle)
                        }
                        if isSelected { return String(localized: "speech.pack_active", bundle: InterfaceLanguage.bundle) }
                        if pack.installed { return String(localized: "speech.pack_installed", bundle: InterfaceLanguage.bundle) }
                        if supported && ((OfflineTranslator.deviceRamGB >= 8 && pack == .cohere2B)
                                         || (OfflineTranslator.deviceRamGB < 8 && pack == .cohereNano)) {
                            return String(localized: "speech.pack_recommended", bundle: InterfaceLanguage.bundle)
                        }
                        return String(localized: "speech.pack_download", bundle: InterfaceLanguage.bundle)
                    }()
                    Button { selectCoreMlPack(pack) } label: {
                        TVMenuRowLabel(title: LocalizedStringKey(pack.displayName), subtitle: hint,
                                       value: status, selected: isSelected, showCheckmarkSlot: true)
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: isSelected))
                    .focused($focus, equals: .ane(pack))
                    .disabled(downloadingTier != nil || downloadingGgufPack != nil
                              || (downloadingCoreMlPack != nil && downloadingCoreMlPack != pack))
                }
            }

            if !visibleGguf.isEmpty {
                TVSectionHeader("speech.section_nextgen")
                ForEach(visibleGguf) { pack in
                    let isSelected = !remoteAsrConfig.isReady && selectedCoreMlPack == nil && selectedGgufPack == pack && pack.installed
                    let supported = pack.supportedOnDevice(withLocalNmt: localNmt)
                    let hintKey: String.LocalizationValue = pack.isCustom
                        ? "speech.gguf_hint_custom"
                        : (pack.id == "rumble_2_flash_gguf" ? "speech.gguf_hint_rumble" : "speech.gguf_hint_qwen_q8")
                    let hint = String(localized: hintKey, bundle: InterfaceLanguage.bundle)
                        + " >= \(localNmt ? pack.minRamWithLocalNmtGB : pack.minRamGB) GB"
                    let recommended = supported && ((OfflineTranslator.deviceRamGB >= 8 && pack.id == "qwen3_asr_17b_q8_gguf")
                                                    || (OfflineTranslator.deviceRamGB < 8 && pack.id == "rumble_2_flash_gguf"))
                    let status: String = {
                        if downloadingGgufPack == pack {
                            return (Double(ggufDownloadPercent) / 100).formatted(.percent)
                        }
                        if !GgufAsrModelStore.runtimeAvailable {
                            return String(localized: "speech.gguf_runtime_pending", bundle: InterfaceLanguage.bundle)
                        }
                        if isSelected { return String(localized: "speech.pack_active", bundle: InterfaceLanguage.bundle) }
                        if pack.installed { return String(localized: "speech.pack_installed", bundle: InterfaceLanguage.bundle) }
                        if recommended { return String(localized: "speech.pack_recommended", bundle: InterfaceLanguage.bundle) }
                        return String(localized: "speech.pack_download", bundle: InterfaceLanguage.bundle)
                    }()
                    Button { selectGgufPack(pack) } label: {
                        TVMenuRowLabel(title: LocalizedStringKey(pack.displayName), subtitle: hint,
                                       value: status, selected: isSelected, showCheckmarkSlot: true)
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: isSelected))
                    .focused($focus, equals: .gguf(pack))
                    .disabled((downloadingTier != nil || (downloadingGgufPack != nil && downloadingGgufPack != pack))
                              || !GgufAsrModelStore.runtimeAvailable)
                }
            }

            if !visibleWhisper.isEmpty {
                TVSectionHeader("speech.section_whisper")
                ForEach(visibleWhisper) { tier in
                    let active = !remoteAsrConfig.isReady && selectedCoreMlPack == nil && selectedGgufPack == nil && activeSpeechModel == tier && tier.installed
                    Button { selectSpeechModel(tier) } label: {
                        TVMenuRowLabel(title: LocalizedStringKey(speechModelTitle(tier)), subtitle: speechModelHint(tier),
                                       value: speechModelStatus(tier), selected: active, showCheckmarkSlot: true)
                            .monospacedDigit()
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: active))
                    .focused($focus, equals: .model(tier))
                    .disabled(downloadingTier != nil && downloadingTier != tier)
                }
            }
            if !SemanticModelPack.allCases.isEmpty {
                TVSectionHeader("speech.section_semantic")
                ForEach(SemanticModelPack.allCases) { pack in
                    let isSelected = selectedSemanticPack == pack && pack.installed
                    let hint = String(localized: "speech.semantic_hint", bundle: InterfaceLanguage.bundle)
                        + " >= \(pack.minRamGB) GB"
                    let status: String = {
                        if downloadingSemanticPack == pack {
                            return (Double(semanticDownloadPercent) / 100).formatted(.percent)
                        }
                        if isSelected { return String(localized: "speech.pack_active", bundle: InterfaceLanguage.bundle) }
                        if pack.installed { return String(localized: "speech.pack_installed", bundle: InterfaceLanguage.bundle) }
                        return String(localized: "speech.pack_download", bundle: InterfaceLanguage.bundle)
                    }()
                    Button { selectSemanticPack(pack) } label: {
                        TVMenuRowLabel(title: LocalizedStringKey(pack.displayName), subtitle: hint,
                                       value: status, selected: isSelected, showCheckmarkSlot: true)
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: isSelected))
                    .focused($focus, equals: .semantic(pack))
                    .disabled(downloadingTier != nil || downloadingCoreMlPack != nil || downloadingGgufPack != nil
                              || (downloadingSemanticPack != nil && downloadingSemanticPack != pack))
                }
            }

            Button { section = .manageModels } label: {
                TVMenuRowLabel(title: "speech.manage_models",
                               subtitle: String(localized: "speech.manage_models_subtitle", bundle: InterfaceLanguage.bundle),
                               disclosure: true)
            }
            .buttonStyle(TVMenuRowButtonStyle())
            .focused($focus, equals: .manageModels)
            .disabled(downloadingTier != nil || downloadingCoreMlPack != nil || downloadingGgufPack != nil)

            Button { showMirror = true } label: {
                TVMenuRowLabel(title: "translation.speech_mirror", value: mirrorTier.map(speechModelTitle), disclosure: true)
            }
            .buttonStyle(TVMenuRowButtonStyle())
            .focused($focus, equals: .mirror)
            .disabled(downloadingTier != nil || captions.bridge == nil)

            Text(downloadFailed ? "Speech model download failed. Please try again later." : "speech.priority_note")
                .font(AppTheme.Typography.rowDetail)
                .lineLimit(2, reservesSpace: true)
                .foregroundStyle(AppTheme.secondaryText)
                .padding(.horizontal, 14)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var manageModelsView: some View {
        let _ = visibilityVersion
        let visibleLabel = String(localized: "speech.model_visible", bundle: InterfaceLanguage.bundle)
        let hiddenLabel = String(localized: "speech.model_hidden", bundle: InterfaceLanguage.bundle)
        return Group {
            Button {
                customGgufName = ""
                customGgufModelUrl = ""
                customGgufMmprojUrl = ""
                customGgufInvalid = false
                section = .addCustomGguf
            } label: {
                TVMenuRowLabel(title: "speech.add_custom_gguf", disclosure: true)
            }
            .buttonStyle(TVMenuRowButtonStyle())
            .focused($focus, equals: .addCustomGguf)

            TVSectionHeader("speech.section_ane")
            ForEach(CoreMlAsrPack.allCases) { pack in
                let hidden = SpeechModelVisibility.isHidden(pack.rawValue)
                Button {
                    SpeechModelVisibility.setHidden(pack.rawValue, hidden: !hidden)
                    visibilityVersion += 1
                } label: {
                    TVMenuRowLabel(title: LocalizedStringKey(pack.displayName),
                                   value: hidden ? hiddenLabel : visibleLabel,
                                   selected: !hidden, showCheckmarkSlot: true)
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: !hidden))
                if pack.installed {
                    Button {
                        CoreMlAsrModelStore.remove(pack)
                        selectedCoreMlPack = CoreMlAsrModelStore.selected
                        captions.turnOff()
                        visibilityVersion += 1
                    } label: {
                        TVMenuRowLabel(title: "speech.delete_weights", value: pack.displayName)
                    }
                    .buttonStyle(TVMenuRowButtonStyle())
                }
            }

            TVSectionHeader("speech.section_nextgen")
            ForEach(GgufAsrPack.allCases) { pack in
                let hidden = SpeechModelVisibility.isHidden(pack.id)
                Button {
                    SpeechModelVisibility.setHidden(pack.id, hidden: !hidden)
                    visibilityVersion += 1
                } label: {
                    TVMenuRowLabel(title: LocalizedStringKey(pack.displayName),
                                   value: hidden ? hiddenLabel : visibleLabel,
                                   selected: !hidden, showCheckmarkSlot: true)
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: !hidden))
                if pack.isCustom {
                    Button {
                        GgufAsrModelStore.removeCustom(pack)
                        selectedGgufPack = GgufAsrModelStore.selected
                        captions.turnOff()
                        visibilityVersion += 1
                    } label: {
                        TVMenuRowLabel(title: "speech.remove_custom", value: pack.displayName)
                    }
                    .buttonStyle(TVMenuRowButtonStyle())
                } else if pack.installed {
                    Button {
                        GgufAsrModelStore.remove(pack)
                        selectedGgufPack = GgufAsrModelStore.selected
                        captions.turnOff()
                        visibilityVersion += 1
                    } label: {
                        TVMenuRowLabel(title: "speech.delete_weights", value: pack.displayName)
                    }
                    .buttonStyle(TVMenuRowButtonStyle())
                }
            }

            TVSectionHeader("speech.section_whisper")
            ForEach(SpeechModelTier.allCases) { tier in
                let key = "whisper_" + tier.rawValue
                let hidden = SpeechModelVisibility.isHidden(key)
                Button {
                    SpeechModelVisibility.setHidden(key, hidden: !hidden)
                    visibilityVersion += 1
                } label: {
                    TVMenuRowLabel(title: LocalizedStringKey(speechModelTitle(tier)),
                                   value: hidden ? hiddenLabel : visibleLabel,
                                   selected: !hidden, showCheckmarkSlot: true)
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: !hidden))
            }
        }
    }

    private var addCustomGgufView: some View {
        Group {
            VStack(alignment: .leading, spacing: 6) {
                Text("speech.custom_name")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                    .padding(.horizontal, 12)
                TextField("Qwen3-ASR / Voxtral ...", text: $customGgufName)
                    .autocorrectionDisabled()
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("speech.custom_model_url")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                    .padding(.horizontal, 12)
                TextField("https://.../model.gguf", text: $customGgufModelUrl)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("speech.custom_mmproj_url")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                    .padding(.horizontal, 12)
                TextField("https://.../mmproj.gguf", text: $customGgufMmprojUrl)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
            }
            if customGgufInvalid {
                Text("speech.remote_save_failed").foregroundStyle(.red)
            }
            Button {
                guard GgufAsrModelStore.addCustom(name: customGgufName,
                                                  modelUrl: customGgufModelUrl,
                                                  mmprojUrl: customGgufMmprojUrl) != nil else {
                    customGgufInvalid = true
                    return
                }
                visibilityVersion += 1
                section = .manageModels
            } label: {
                TVMenuRowLabel(title: "speech.remote_save", selected: true)
            }
            .buttonStyle(TVMenuRowButtonStyle(isSelected: true))
            .focused($focus, equals: .addCustomGguf)

            Button { section = .manageModels } label: {
                TVMenuRowLabel(title: "speech.remote_cancel")
            }
            .buttonStyle(TVMenuRowButtonStyle())
        }
    }
}
