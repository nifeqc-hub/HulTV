import SwiftUI

private struct Allowance: Decodable {
    let provider: String
    let auto: Bool
    let priority, used, remaining: Int
    var name: String { TranslationBackend(rawValue:provider)?.name ?? provider }
}

private func profile(_ vault: String, _ backend: TranslationBackend) -> [String:Any] {
    let data = try? JSONSerialization.jsonObject(with:Data(vault.utf8)) as? [String:[String:Any]]
    return data?[backend.id] ?? [:]
}

func translationConfiguration(_ backend: TranslationBackend, target: String) throws
    -> (vault: String, origin: String, model: String) {
    if target == "zh-Hant" && [TranslationBackend.libre, .aliyun].contains(backend) {
        throw URLError(.unsupportedURL)
    }
    let vault = backend == .offline ? "{}" : try TranslationVault.read()
    let config = profile(vault, backend)
    return (vault, config["origin"] as? String ?? "", config["model"] as? String ?? "")
}

extension SourceCaptions {
    var preferredTranslationBackend: TranslationBackend {
        TranslationBackend(rawValue: UserDefaults.standard.string(forKey: "translation.lastChoice") ?? "") ?? .offline
    }

    func authorizePreferredTranslation(localOnly: Bool = false) throws {
        let backend = localOnly ? TranslationBackend.offline : preferredTranslationBackend
        guard translationFeatureEnabled, let bridge else { throw URLError(.resourceUnavailable) }
        let config = try translationConfiguration(backend, target: effectiveTarget)
        try translation.authorize(core: bridge, origin: config.origin, model: config.model, target: effectiveTarget,
                                  layout: translationLayout, backend: backend, vault: config.vault)
    }
}

struct TranslationSettings: View {
    let captions: SourceCaptions
    let close: () -> Void
    @State private var page: Page?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var phase
    @AppStorage("translation.snapshotPlay") private var snapshotPlay = false
    @AppStorage("translation.lastChoice") private var lastChoice = "offline"
    @AppStorage(SourceCaptions.translationCacheKey) private var cacheMiB = 500
    @State private var backend = TranslationBackend.offline
    @State private var invalid = false
    @State private var initialized = false
    @State private var editing: TranslationBackend?
    @State private var configured = Set<String>()
    @State private var rows = [Allowance]()
    @State private var sticky = ""
    @State private var installed = OfflineTranslator.ready
    @State private var activeOfflineTier = OfflineTranslator.activeTier
    @State private var activeCustomModel = OfflineTranslator.activeCustomModel
    @State private var customModels = CustomTranslationModelStore.catalog
    @State private var downloadingOfflineTier: OfflineModelTier?
    @State private var downloadingCustomModelID: String?
    @State private var addingCustomModel = false
    @State private var customModelName = ""
    @State private var customModelURL = ""
    @State private var customModelError = false
    @State private var download: Task<Void,Never>?
    @State private var downloadID: UUID?
    @State private var downloadPercent = 0
    @State private var testTask: Task<Void, Never>?
    @State private var testOutput: String?
    @State private var testIssue: LocalizedStringKey?

    private var service: CaptionTranslation { captions.translation }
    private var available: Bool {
        if backend == .offline { return installed }
        if backend == .free { return rows.contains { $0.auto && $0.remaining > 0 } }
        return configured.contains(backend.id)
    }
    private enum Page: String {
        case method = "Translation mode"
        case service = "Current service"
        case providers = "Service"
        case freeProviders = "Manage translation services"
        case advanced = "Advanced"
        case cache = "Delay buffer limit"
    }

    private enum FocusTarget: Hashable {
        case feature
        case snapshot
        case advanced
        case cache
        case capacity(Int)
        case method
        case service
        case chooseProvider
        case configure
        case test
        case group(Int)
        case backend(TranslationBackend)
    }

    @FocusState private var focus: FocusTarget?
    @State private var lastRootFocus: FocusTarget = .feature
    @State private var lastServiceFocus: FocusTarget = .test
    @State private var removalRequested = false
    @State private var lastSetupFocus: FocusTarget = .configure
    private let groups = ["Free", "Local", "API", "AI"]
    private let methodHints: [String.LocalizationValue] = [
        "Switch between authorized services in priority order. Providers set the free limits.",
        "Download a model to translate offline on the TV, or connect to your own server.",
        "Choose one translation service and set it up with the provider. Fees may apply.",
        "Use a cloud or self-hosted language model. Speed and cost vary by service."
    ]

    private var bufferLimit: Int { SourceCaptions.translationCacheOptions.contains(cacheMiB) ? cacheMiB : 500 }

    private func capacityName(_ value: Int) -> String {
        value < 1024 ? "\(value) MB" : "\(value / 1024) GB"
    }

    private var entries: [TranslationBackend] {
        TranslationBackend.allCases.filter { $0.group == backend.group }
    }

    private func serviceTitle(_ value: TranslationBackend) -> String {
        switch value {
        case .offline: String(localized: "Offline on TV", bundle: InterfaceLanguage.bundle)
        case .free: String(localized: "Auto-switch free services", bundle: InterfaceLanguage.bundle)
        case .hunyuan: String(localized: "Tencent HY-MT (self-hosted)", bundle: InterfaceLanguage.bundle)
        default: value.name
        }
    }

    private var serviceStatus: String {
        if service.active && service.connection?.backend == backend {
            return String(localized: "Active", bundle: InterfaceLanguage.bundle)
        }
        return String(localized: available ? "Configured" : "Not configured", bundle: InterfaceLanguage.bundle)
    }

    private func row(_ title: LocalizedStringKey, subtitle: String? = nil, value: String? = nil, disclosure: Bool = false,
                     selected: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            TVMenuRowLabel(title: title, subtitle: subtitle, value: value, selected: selected,
                           showCheckmarkSlot: selected, disclosure: disclosure)
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func note(_ text: LocalizedStringKey) -> some View {
        Text(text)
            .font(AppTheme.Typography.rowDetail)
            .foregroundStyle(AppTheme.secondaryText)
            .padding(.horizontal, 14)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func offlineTierStatus(_ tier: OfflineModelTier) -> String {
        if downloadingOfflineTier == tier {
            return downloadPercent == 100
                ? String(localized: "Verifying", bundle: InterfaceLanguage.bundle)
                : (Double(downloadPercent) / 100).formatted(.percent)
        }
        if activeOfflineTier == tier && (tier != .nmt || NmtTranslator.starterReady) {
            return String(localized: "Active", bundle: InterfaceLanguage.bundle)
        }
        if tier.installed { return String(localized: "Downloaded", bundle: InterfaceLanguage.bundle) }
        if !tier.supportedOnDevice {
            return "\(tier.minRamGB)GB+ / " + String(localized: "Download & install", bundle: InterfaceLanguage.bundle)
        }
        if tier == OfflineTranslator.recommendedTier {
            return String(localized: "Recommended", bundle: InterfaceLanguage.bundle)
        }
        return String(localized: "Download & install", bundle: InterfaceLanguage.bundle)
    }

    private func selectOfflineTier(_ tier: OfflineModelTier) {
        if downloadingOfflineTier == tier {
            download?.cancel()
            return
        }
        guard downloadingOfflineTier == nil else { return }
        if activeOfflineTier == tier && (tier != .nmt || NmtTranslator.starterReady) { return }
        invalid = false
        let id = UUID()
        downloadID = id
        downloadingOfflineTier = tier
        downloadPercent = 0
        self.download = Task {
            defer {
                self.download = nil
                downloadID = nil
                downloadingOfflineTier = nil
            }
            do {
                try await OfflineTranslator.install(tier) { percent in
                    Task { @MainActor in
                        if downloadID == id { downloadPercent = max(downloadPercent, percent) }
                    }
                }
                if service.connection?.backend == .offline { captions.turnOff() }
                activeOfflineTier = OfflineTranslator.activeTier
                activeCustomModel = OfflineTranslator.activeCustomModel
                installed = OfflineTranslator.ready
            } catch {
                invalid = !Task.isCancelled
            }
        }
    }

    private func customModelStatus(_ model: CustomTranslationModel) -> String {
        if downloadingCustomModelID == model.id {
            return downloadPercent == 100
                ? String(localized: "Verifying", bundle: InterfaceLanguage.bundle)
                : (Double(downloadPercent) / 100).formatted(.percent)
        }
        if activeCustomModel?.id == model.id {
            return String(localized: "Active", bundle: InterfaceLanguage.bundle)
        }
        if model.installed { return String(localized: "Downloaded", bundle: InterfaceLanguage.bundle) }
        return String(localized: "Download & install", bundle: InterfaceLanguage.bundle)
    }

    private func selectCustomModel(_ model: CustomTranslationModel) {
        if downloadingCustomModelID == model.id {
            download?.cancel()
            return
        }
        guard downloadingOfflineTier == nil, downloadingCustomModelID == nil else { return }
        if activeCustomModel?.id == model.id { return }
        invalid = false
        let id = UUID()
        downloadID = id
        downloadingCustomModelID = model.id
        downloadPercent = 0
        self.download = Task {
            defer {
                self.download = nil
                downloadID = nil
                downloadingCustomModelID = nil
            }
            do {
                try await OfflineTranslator.installCustom(model) { percent in
                    Task { @MainActor in
                        if downloadID == id { downloadPercent = max(downloadPercent, percent) }
                    }
                }
                if service.connection?.backend == .offline { captions.turnOff() }
                activeOfflineTier = OfflineTranslator.activeTier
                activeCustomModel = OfflineTranslator.activeCustomModel
                customModels = CustomTranslationModelStore.catalog
                installed = OfflineTranslator.ready
            } catch {
                invalid = !Task.isCancelled
            }
        }
    }

    @ViewBuilder private var details: some View {
        if backend == .offline {
            ForEach(OfflineModelTier.allCases) { tier in
                row(LocalizedStringKey(tier.title),
                    value: offlineTierStatus(tier),
                    selected: activeOfflineTier == tier) {
                    selectOfflineTier(tier)
                }
                .disabled((downloadingOfflineTier != nil && downloadingOfflineTier != tier) || downloadingCustomModelID != nil)
            }
            ForEach(customModels) { model in
                row(LocalizedStringKey(model.displayName),
                    value: customModelStatus(model),
                    selected: activeCustomModel?.id == model.id) {
                    selectCustomModel(model)
                }
                .disabled(downloadingOfflineTier != nil || (downloadingCustomModelID != nil && downloadingCustomModelID != model.id))
            }
            if addingCustomModel {
                TextField("Model name (e.g. HY-MT / Qwen GGUF)", text: $customModelName)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                TextField("https://... or http://192.168.x.x/.../model.gguf", text: $customModelURL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                if customModelError {
                    Text("Invalid model name or URL (HTTPS or LAN HTTP required)")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(.red)
                        .padding(.horizontal, 14)
                }
                row("Save & Download") {
                    if let added = CustomTranslationModelStore.add(name: customModelName, urlString: customModelURL) {
                        customModelError = false
                        addingCustomModel = false
                        customModelName = ""
                        customModelURL = ""
                        customModels = CustomTranslationModelStore.catalog
                        selectCustomModel(added)
                    } else {
                        customModelError = true
                    }
                }
                row("Cancel") {
                    customModelError = false
                    addingCustomModel = false
                }
            } else {
                row("Add custom GGUF model", disclosure: true) {
                    customModelError = false
                    addingCustomModel = true
                }
                .disabled(downloadingOfflineTier != nil || downloadingCustomModelID != nil)
            }
            note("Installing a new model automatically deletes the previously downloaded one.")
        } else {
            if backend == .free {
                note("Switches by priority among approved services only.")
            }
            ForEach(rows.filter { backend == .free ? $0.auto : $0.provider == backend.id }, id: \.provider) { item in
                HStack {
                    Text(verbatim: (item.provider == sticky && backend == .free ? "● " : "") + item.name)
                    Spacer()
                    Text("Estimated left on TV")
                    Text(verbatim: item.remaining.formatted()).monospacedDigit()
                }
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(AppTheme.secondaryText)
                .padding(.horizontal, 14)
            }
            if backend == .free {
                row("Manage translation services", disclosure: true) { lastServiceFocus = .configure; page = .freeProviders }
                    .focused($focus, equals: .configure)
                    .id(FocusTarget.configure)
            } else {
                row("Configure service", value: serviceStatus, disclosure: true) {
                    lastServiceFocus = .configure
                    lastSetupFocus = .configure
                    editing = backend
                }
                .focused($focus, equals: .configure)
                .id(FocusTarget.configure)
                note("Only subtitle text and languages go to this server. Stays on across channels until the app enters the background.")
            }
        }
    }

    @ViewBuilder private var content: some View {
        switch page {
        case .method:
            ForEach(groups.indices, id: \.self) { index in
                row(LocalizedStringKey(groups[index]),
                    subtitle: String(localized: methodHints[index], bundle: InterfaceLanguage.bundle),
                    selected: backend.group == index) {
                    if backend.group != index {
                        backend = TranslationBackend.allCases.first { $0.group == index } ?? .offline
                    }
                    page = nil
                }
                .accessibilityIdentifier(groups[index])
                .focused($focus, equals: .group(index))
                .id(FocusTarget.group(index))
            }
        case .advanced:
            row("Delay buffer limit", value: capacityName(bufferLimit), disclosure: true) {
                page = .cache
            }
            .accessibilityIdentifier("translation.delay.cache")
            .focused($focus, equals: .cache)
            .id(FocusTarget.cache)
        case .cache:
            ForEach(SourceCaptions.translationCacheOptions, id: \.self) { capacity in
                row(LocalizedStringKey(capacityName(capacity)), selected: bufferLimit == capacity) {
                    cacheMiB = capacity
                    page = .advanced
                }
                .accessibilityIdentifier("translation.cache.\(capacity)")
                .focused($focus, equals: .capacity(capacity))
                .id(FocusTarget.capacity(capacity))
            }
        case .service:
            serviceContent
        case .providers:
            ForEach(entries) { value in
                row(LocalizedStringKey(serviceTitle(value)), selected: value == backend) {
                    backend = value
                    page = .service
                }
                .focused($focus, equals: .backend(value))
                .id(FocusTarget.backend(value))
            }
        case .freeProviders:
            ForEach(TranslationBackend.allCases.filter { $0.group == 2 && $0.cloud }) { value in
                row(LocalizedStringKey(serviceTitle(value)),
                    value: String(localized: configured.contains(value.id) ? "Configured" : "Not configured",
                                  bundle: InterfaceLanguage.bundle), disclosure: true) {
                    lastSetupFocus = .backend(value)
                    editing = value
                }
                .focused($focus, equals: .backend(value))
                .id(FocusTarget.backend(value))
            }
        case nil:
            row("Translation mode", value: String(localized: String.LocalizationValue(groups[backend.group]),
                                        bundle: InterfaceLanguage.bundle), disclosure: true) { lastRootFocus = .method; page = .method }
                .focused($focus, equals: .method)
                .id(FocusTarget.method)
                .accessibilityIdentifier("translation.method")
            row("Current service", value: serviceTitle(backend), disclosure: true) {
                lastRootFocus = .service
                lastServiceFocus = .test
                page = .service
            }
            .focused($focus, equals: .service)
            .id(FocusTarget.service)
            .accessibilityIdentifier("translation.service")
            row("Advanced", disclosure: true) {
                lastRootFocus = .advanced
                page = .advanced
            }
            .focused($focus, equals: .advanced)
            .id(FocusTarget.advanced)
            .accessibilityIdentifier("translation.advanced")
            row("Play/Pause to translate screen", value: String(localized: snapshotPlay ? "On" : "Off",
                                           bundle: InterfaceLanguage.bundle), selected: snapshotPlay) {
                lastRootFocus = .snapshot
                snapshotPlay.toggle()
                if !snapshotPlay { captions.dismissSnapshotBubbles() }
            }
            .focused($focus, equals: .snapshot)
            .id(FocusTarget.snapshot)
            .accessibilityIdentifier("translation.snapshotPlay")
        }
    }

    @ViewBuilder private var serviceContent: some View {
        Text(verbatim: serviceTitle(backend) + "  ·  " + serviceStatus)
            .font(AppTheme.Typography.sectionTitle)
            .padding(.horizontal, 16)
        if entries.count > 1 {
            row("Service", value: serviceTitle(backend), disclosure: true) {
                lastServiceFocus = .chooseProvider
                page = .providers
            }
            .focused($focus, equals: .chooseProvider)
            .id(FocusTarget.chooseProvider)
        }
        details
        row(testTask == nil ? "Test connection" : "Testing connection…", action: testTranslation)
            .focused($focus, equals: .test)
            .id(FocusTarget.test)
            .accessibilityIdentifier("translation.test")
        // Reserve the same space on initial load, retries, failures and success.
        Group {
            if let testOutput {
                Text("Test passed") + Text(verbatim: "\n" + testOutput)
            } else if let testIssue {
                Text(testIssue)
            } else if invalid {
                Text("Translation unavailable")
            } else {
                Text(verbatim: " ").accessibilityHidden(true)
            }
        }
        .lineLimit(3, reservesSpace: true)
        .font(AppTheme.Typography.rowDetail)
        .foregroundStyle(AppTheme.secondaryText)
        .padding(.horizontal, 14)
        if backend.id != lastChoice {
            row("Save translation method", action: apply).disabled(!available)
        }
        if backend == .offline && installed {
            row("Delete offline model") { removalRequested = true }
                .disabled(downloadingOfflineTier != nil)
        }
    }

    private var desiredFocus: FocusTarget {
        switch page {
        case .method: return .group(backend.group)
        case .advanced: return .cache
        case .cache: return .capacity(bufferLimit)
        case .service: return lastServiceFocus
        case .providers: return .backend(backend)
        case .freeProviders: return .backend(.azure)
        case nil:
            if !captions.translationFeatureEnabled { return .feature }
            return lastRootFocus
        }
    }

    private func goBack() {
        switch page {
        case .providers, .freeProviders: page = .service
        case .method, .service, .advanced: page = nil
        case .cache: page = .advanced
        case nil: close()
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: LocalizedStringKey(page?.rawValue ?? "Translation"),
                          systemImage: "character.bubble")
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        if page == nil {
                            Button {
                                lastRootFocus = .feature
                                let enabled = !captions.translationFeatureEnabled
                                captions.setFeatureEnabled(enabled, translating: true)
                                if !enabled { download?.cancel(); resetTest() }
                            } label: {
                                TVMenuRowLabel(title: "Translation (2)",
                                               value: captions.translationFeatureEnabled
                                                   ? String(localized: "On", bundle: InterfaceLanguage.bundle)
                                                   : String(localized: "Off", bundle: InterfaceLanguage.bundle),
                                               systemImage: "character.bubble", selected: captions.translationFeatureEnabled)
                            }
                            .buttonStyle(TVMenuRowButtonStyle(isSelected: captions.translationFeatureEnabled))
                            .accessibilityIdentifier("settings.translationFeature")
                            .focused($focus, equals: .feature)
                            .id(FocusTarget.feature)
                        }
                        if captions.translationFeatureEnabled { content }
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 12)
                }
                .scrollIndicators(.hidden)
                .defaultFocus($focus, desiredFocus)
                .task(id: page) {
                    let target = desiredFocus
                    proxy.scrollTo(target, anchor: .center)
                    for _ in 0..<5 {
                        await Task.yield()
                        guard !Task.isCancelled else { return }
                        focus = target
                        if focus == target { return }
                        try? await Task.sleep(for: .milliseconds(25))
                    }
                }
            }
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .onExitCommand(perform: goBack)
        .confirmationDialog("Delete offline model", isPresented: $removalRequested) {
            Button("Delete offline model", role: .destructive) {
                do {
                    if service.connection?.backend == .offline { captions.turnOff() }
                    try OfflineTranslator.removeAll()
                    activeOfflineTier = nil
                    installed = false
                } catch { invalid = true }
                focus = .test
            }
        }
        .sheet(item: $editing, onDismiss: {
            refresh()
            let target = lastSetupFocus
            Task { @MainActor in
                await Task.yield()
                guard editing == nil else { return }
                focus = target
            }
        }) { choice in
            if let core = captions.bridge {
                TranslationSetup(core: core, backend: choice) {
                    if service.connection?.backend == choice ||
                        (service.connection?.backend == .free && choice.cloud) { captions.turnOff() }
                }
            }
        }
        .onAppear {
            guard !initialized else { return }
            initialized = true
            backend = service.connection?.backend ?? TranslationBackend(rawValue: lastChoice) ?? .offline
            refresh()
        }
        .onChange(of: backend) { _, choice in
            if choice != .offline { download?.cancel() }
            resetTest()
            invalid = false
            persistIfAvailable()
        }
        .onChange(of: installed) { _, _ in
            persistIfAvailable()
        }
        .onChange(of: phase) { _, next in
            if next == .background { editing = nil; download?.cancel(); resetTest() }
        }
        .onDisappear { download?.cancel(); resetTest() }
    }

    private func refresh() {
        resetTest()
        guard let core = captions.bridge else { return }
        do {
            let vault = try TranslationVault.read()
            configured = Set(TranslationBackend.allCases.filter { !profile(vault,$0).isEmpty }.map(\.id))
            let reply = try TranslationVault.call(core,"info","",["vault":vault,"meter":TranslationVault.meter])
            sticky = reply.service_provider ?? ""
            rows = try JSONDecoder().decode([Allowance].self,from:Data((reply.service_text ?? "[]").utf8))
                .sorted { $0.priority < $1.priority }
            invalid = false
            persistIfAvailable()
        } catch { invalid = true }
    }

    private func persistIfAvailable() {
        guard initialized, available, backend.id != lastChoice else { return }
        if service.active && service.connection?.backend != backend { captions.turnOff() }
        lastChoice = backend.id
        captions.setupSaved()
    }

    private func resetTest() {
        testTask?.cancel()
        testTask = nil
        testOutput = nil
        testIssue = nil
    }

    private func testTranslation() {
        guard testTask == nil, let core = captions.bridge else { return }
        testOutput = nil
        testIssue = nil
        let backend = self.backend
        let target = captions.effectiveTarget
        let japanese = backend == .offline && OfflineTranslator.activeTier?.family != nil && (target.hasPrefix("zh") || target.hasPrefix("en"))
        let english = !target.hasPrefix("en")
        let sample = japanese ? "電車は正午に到着します。" :
            (english ? "The train arrives at noon." : "El tren llega al mediodía.")
        let source = japanese ? "ja" : (english ? "en" : "es")
        testTask = Task {
            defer { if !Task.isCancelled { testTask = nil } }
            do {
                let config = try translationConfiguration(backend, target: target)
                let service = try TranslationService(core: core, origin: config.origin, model: config.model,
                                                     backend: backend, vault: config.vault)
                let output = try await service.translate(sample, source, target)
                try Task.checkCancellation()
                if output.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { testIssue = "The test failed. This translation method is currently unavailable." }
                else { testOutput = output }
            } catch TranslationService.ServiceError.authenticationRejected {
                if !Task.isCancelled { testIssue = "The service rejected authentication. Check the key and account permissions." }
            } catch {
                if !Task.isCancelled { testIssue = "The test failed. This translation method is currently unavailable." }
            }
        }
    }
    private func apply() {
        guard phase == .active, available else { return }
        if service.active && service.connection?.backend != backend { captions.turnOff() }
        lastChoice = backend.id
        captions.setupSaved()
        focus = .test
    }
}

struct TranslationSetup: View {
    let core: CoreBridge
    let backend: TranslationBackend
    let saved: () -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    @State private var origin = ""
    @State private var model = ""
    @State private var identifier = ""
    @State private var textField = ""
    @State private var sourceField = ""
    @State private var targetField = ""
    @State private var resultPath = ""
    @State private var authHeader = ""
    @State private var secret = ""
    @State private var region = ""
    @State private var limit = ""
    @State private var priority = ""
    @State private var enabled = false
    @State private var configured = false
    @State private var issue: LocalizedStringKey?
    @State private var manual = false
    @State private var removing = false
    private enum SetupFocus: Hashable { case scan, manual, confirm, cancel }
    @FocusState private var focus: SetupFocus?
    @State private var advanced = false
    @State private var scanning = false
    @State private var code: UIImage?
    @State private var proposal: String?
    @State private var loaded = false

    private var title: LocalizedStringKey {
        if proposal != nil { return "Review configuration" }
        if scanning { return "Set up by phone" }
        if manual { return "Enter manually" }
        return "Configure service"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: title, subtitle: backend.name,
                          systemImage: scanning ? "qrcode" : "person.badge.key")
            ScrollView {
                VStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                    if let proposal {
                        let configuration = profile(proposal, backend)
                        Text("Save the settings sent from your phone?")
                        if backend.cloud {
                            LabeledContent("Monthly characters", value: String(configuration["limit"] as? Int ?? 0))
                            LabeledContent("Priority (1 first)", value: String(configuration["priority"] as? Int ?? 0))
                            if configuration["auto"] as? Bool == true { Text("Include in free auto-switch") }
                        } else if backend == .lingdong {
                            reviewField("translation.confirm_endpoint", "ldfy.cc")
                            reviewField("translation.lingdong_engine", lingdongEngineName(configuration["model"] as? String))
                            Text("translation.lingdong_note")
                        } else {
                            reviewField("translation.confirm_endpoint", reviewAddress(configuration))
                            if let model = configuration["model"] as? String, !model.isEmpty {
                                reviewField("Model name", backend == .speechMirror ? mirrorModelName(model) : model)
                            }
                            if backend == .generic {
                                let header = configuration["auth_header"] as? String ?? ""
                                let key = configuration["key"] as? String ?? ""
                                reviewField("translation.confirm_auth", key.isEmpty ? String(localized: "translation.confirm_no_auth")
                                            : (header.isEmpty ? "Bearer" : header))
                                let path = configuration["result_path"] as? String ?? ""
                                reviewField("translation.confirm_result", path.isEmpty ? "translation" : path)
                            }
                        }
                        setupRow("Save", action: { commit(proposal) })
                            .focused($focus, equals: .confirm)
                        setupRow("Cancel", action: goBack).focused($focus, equals: .cancel)
                    } else if scanning {
                        if let code {
                            Image(uiImage: code).interpolation(.none).resizable()
                                .frame(width: 268, height: 268)
                                .padding(20)
                                .background(.white, in: RoundedRectangle(cornerRadius: 14))
                                .frame(maxWidth: .infinity)
                            Text("Waiting for your phone").frame(maxWidth: .infinity)
                            Text("Scan only on a trusted home network. Expires in 2 minutes.")
                        } else {
                            TVWaitRow(title: "Preparing QR code")
                        }
                        setupRow("Cancel", action: goBack).focused($focus, equals: .cancel)
                    } else if manual {
                        fields
                        setupRow("Save") { update(false) }
                        if configured {
                            setupRow("Unlink service", destructive: true) { removing = true }
                        }
                        setupRow("Cancel", action: goBack)
                    } else {
                        Text(configured ? "Configured" : "Not configured")
                            .foregroundStyle(AppTheme.secondaryText)
                        setupRow("Set up by phone") { issue = nil; scanning = true; focus = .cancel }
                            .focused($focus, equals: .scan)
                        setupRow("Enter manually") { issue = nil; manual = true; focus = nil }
                            .focused($focus, equals: .manual)
                        setupRow("Cancel", action: goBack)
                    }
                    if let issue { TVNoticeBanner(message: issue, systemImage: "exclamationmark.circle") }
                }
                .font(AppTheme.Typography.rowDetail)
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
            }
            .scrollIndicators(.hidden)
        }
        .padding(AppTheme.Layout.panelPadding)
        .defaultFocus($focus, .scan)
        .onExitCommand(perform: goBack)
        .alert("Unlink service", isPresented: $removing) {
            Button("Cancel", role: .cancel) {}
            Button("Unlink service", role: .destructive) { update(true) }
        }
        .onAppear { load() }
        .task(id: scanning) { if scanning { await scan() } }
        .onChange(of: phase) { _, next in
            if next == .background { secret = ""; proposal = nil; scanning = false; dismiss() }
        }
    }

    private func reviewField(_ title: LocalizedStringKey, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(AppTheme.Typography.rowDetail).foregroundStyle(.secondary)
            Text(verbatim: value).font(AppTheme.Typography.rowTitle)
                .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
    }

    private func reviewAddress(_ configuration: [String: Any]) -> String {
        let address = configuration["origin"] as? String ?? ""
        guard var parts = URLComponents(string: address), let host = parts.host else { return "" }
        guard backend == .generic || backend == .speechMirror else { return host }
        parts.user = nil
        parts.password = nil
        parts.query = nil
        parts.fragment = nil
        let key = configuration["key"] as? String ?? ""
        if !key.isEmpty && parts.path.contains(key) { parts.path = "/…" }
        return parts.string ?? host
    }

    private func mirrorModelName(_ model: String) -> String {
        model == "turbo" ? "Large-v3-Turbo" : model.capitalized
    }

    private func lingdongEngineName(_ model: String?) -> String {
        model == "youdao" ? String(localized: "translation.lingdong_youdao", bundle: InterfaceLanguage.bundle) : "Google"
    }

    private func setupRow(_ title: LocalizedStringKey, destructive: Bool = false,
                          action: @escaping () -> Void) -> some View {
        Button(action: action) { TVMenuRowLabel(title: title) }
            .buttonStyle(TVMenuRowButtonStyle(isDestructive: destructive))
    }

    private func goBack() {
        if proposal != nil || scanning || manual {
            secret = ""
            proposal = nil
            scanning = false
            code = nil
            manual = false
            issue = nil
            Task { @MainActor in
                await Task.yield()
                focus = .scan
            }
        } else {
            dismiss()
        }
    }

    @ViewBuilder private var fields: some View {
        if backend.aiCloud {
            SecureField(configured ? LocalizedStringKey("Key (leave blank to keep)") : LocalizedStringKey("API key"), text: $secret)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
            TextField("Model name", text: $model)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
            TextField("Server address (HTTPS)", text: $origin)
                .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
        } else if backend == .lingdong {
            Text("translation.lingdong_engine")
            ForEach(["youdao", "google"], id: \.self) { engine in
                let selected = engine == model
                Button { model = engine } label: {
                    TVMenuRowLabel(title: LocalizedStringKey(lingdongEngineName(engine)),
                                   selected: selected, showCheckmarkSlot: true)
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
            }
            SecureField(configured ? LocalizedStringKey("Key (leave blank to keep)") : LocalizedStringKey("API key"), text: $secret)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
            Text("translation.lingdong_note")
        } else if backend.meteredCloud {
            if backend == .aliyun || backend == .baidu {
                TextField(backend == .aliyun ? "AccessKey ID" : "APP ID",text:$identifier)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
            }
            SecureField(configured ? LocalizedStringKey("Key (leave blank to keep)") : LocalizedStringKey("API key"),text:$secret)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
            if backend == .azure {
                TextField("Resource region (leave blank for global)",text:$region).textInputAutocapitalization(.never).autocorrectionDisabled()
                Text("F0 includes 2 million free characters per month. Other tiers may incur charges.")
            } else if backend == .google { Text("The first 500,000 characters per month are free. Set a cloud quota first to limit charges.") }
            else if backend == .deepl { Text("Existing DeepL API Free keys only") }
            else if backend == .baidu { Text("50,000 characters by default. Adjust after verification.") }
            else { Text("Use a RAM user limited to TranslateGeneral.") }
            Toggle("Include in free auto-switch",isOn:$enabled)
            Button { advanced.toggle() } label: {
                TVMenuRowLabel(title: "Allowance and priority", disclosure: true)
            }
            .buttonStyle(TVMenuRowButtonStyle())
            if advanced {
                HStack { Text("Monthly characters"); TextField("",text:$limit).keyboardType(.numberPad) }
                HStack { Text("Priority (1 first)"); TextField("",text:$priority).keyboardType(.numberPad) }
            }
            Text("This TV reserves 10%. Usage elsewhere can incur charges.")
        } else {
            TextField("Server address (HTTPS)",text:$origin).keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
            if backend.needsModel {
                TextField("Model name",text:$model).textInputAutocapitalization(.never).autocorrectionDisabled()
            }
            if backend == .speechMirror {
                ForEach(SpeechModelTier.allCases) { tier in
                    let selected = tier.rawValue == model
                    Button { model = tier.rawValue } label: {
                        TVMenuRowLabel(title: LocalizedStringKey(mirrorModelName(tier.rawValue)),
                                       selected: selected, showCheckmarkSlot: true)
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
                }
                Text("translation.mirror_note")
            }
            if backend == .generic {
                SecureField(configured ? LocalizedStringKey("Key (leave blank to keep)") :
                            LocalizedStringKey("translation.optional_key"), text: $secret)
                    .textInputAutocapitalization(.never)
                Button { advanced.toggle() } label: {
                    TVMenuRowLabel(title: "translation.mapping", disclosure: true)
                }
                .buttonStyle(TVMenuRowButtonStyle())
                if advanced {
                    TextField("translation.auth_header", text: $authHeader).textInputAutocapitalization(.never)
                    TextField("translation.text_field", text: $textField).textInputAutocapitalization(.never)
                    TextField("translation.source_field", text: $sourceField).textInputAutocapitalization(.never)
                    TextField("translation.target_field", text: $targetField).textInputAutocapitalization(.never)
                    TextField("translation.result_path", text: $resultPath).textInputAutocapitalization(.never)
                }
                Text("translation.generic_note")
            }
            if backend == .hunyuan { Text("Enter the HTTPS address and model name for HY-MT running on your home computer.") }
        }
    }
    private func load() {
        guard !loaded else { return }
        loaded = true
        do {
            let data = profile(try TranslationVault.read(),backend)
            configured = !data.isEmpty
            origin = data["origin"] as? String ?? ""
            model = data["model"] as? String ?? backend.defaultModel
            if backend == .lingdong, model.isEmpty {
                model = configured ? "google" : "youdao"
            }
            textField = data["text_field"] as? String ?? "text"
            sourceField = data["source_field"] as? String ?? "source"
            targetField = data["target_field"] as? String ?? "target"
            resultPath = data["result_path"] as? String ?? "translation"
            authHeader = data["auth_header"] as? String ?? ""
            identifier = data["id"] as? String ?? ""
            region = data["region"] as? String ?? ""
            enabled = data["auto"] as? Bool ?? false
            let caps: [TranslationBackend:Int] = [.azure:2000000,.google:500000,.aliyun:1000000,.baidu:50000,.deepl:500000]
            limit = String(data["limit"] as? Int ?? caps[backend] ?? 0)
            priority = String(data["priority"] as? Int ?? (TranslationBackend.allCases.filter{$0.group == 2}.firstIndex(of:backend) ?? 0) + 1)
        } catch { issue = "Invalid or expired settings" }
    }
    private func commit(_ vault: String) {
        guard phase == .active else { return }
        do {
            try TranslationVault.write(vault)
            secret = ""; proposal = nil
            saved()
            _ = try? TranslationVault.call(core,"updated",backend.id)
            dismiss()
        }
        catch { issue = "Could not save the configuration. Try again." }
    }
    private func update(_ remove: Bool) {
        let metered = backend.meteredCloud
        var data: [String: Any] = [
            "key": secret,
            "region": metered ? region : "",
            "id": metered ? identifier : "",
            "model": model,
            "origin": origin,
            "auto": metered ? enabled : false,
            "limit": metered ? (Int(limit) ?? 0) : 0,
            "priority": metered ? (Int(priority) ?? 0) : 0,
        ]
        if backend == .generic {
            data["text_field"] = textField
            data["source_field"] = sourceField
            data["target_field"] = targetField
            data["result_path"] = resultPath
            data["auth_header"] = authHeader
        }
        do {
            let response = try TranslationVault.call(core,remove ? "remove":"save",backend.id,
                ["vault":try TranslationVault.read(),"profile":remove ? [:] : data])
            guard let vault = response.service_vault else { throw URLError(.badURL) }
            commit(vault)
        } catch { issue = "Check the required fields and their format." }
    }
    private func scan() async {
        var deadline: ContinuousClock.Instant?
        do {
            let session = try TranslationVault.call(core,"pair",backend.id)
            guard let id = session.service_session else { throw URLError(.badURL) }
            deadline = .now + .seconds(120)
            defer { _ = try? TranslationVault.call(core,"unpair",backend.id,["session":id]) }
            guard let url = session.service_url, let qr = SourceTransferSheet.makeQRCode(from:url)
            else { throw URLError(.badURL) }
            code = qr
            let vault = try TranslationVault.read()
            while !Task.isCancelled {
                try await Task.sleep(for:.milliseconds(800))
                if let deadline, ContinuousClock.now >= deadline {
                    throw URLError(.timedOut)
                }
                let response = try TranslationVault.call(core,"receive",backend.id,["session":id,"vault":vault])
                if let value = response.service_vault {
                    proposal = value
                    scanning = false
                    code = nil
                    await Task.yield()
                    focus = .confirm
                    return
                }
            }
        } catch {
            guard !Task.isCancelled else { return }
            if let deadline {
                issue = ContinuousClock.now + .milliseconds(800) >= deadline
                    ? "The QR code expired. Scan a new code."
                    : "Could not read the configuration from your phone. Scan a new code."
            } else {
                issue = "Could not create a QR code. Try again."
            }
            scanning = false
            code = nil
            await Task.yield()
            focus = .scan
        }
    }
}
