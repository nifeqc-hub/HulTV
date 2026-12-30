import SwiftUI
import Network

enum LiveAppVersion {
    static var label: String {
        let short = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let build = Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "1"
        if let tve = engineArtifactLabel ?? Bundle.main.infoDictionary?["TVEngineVersion"] as? String, !tve.isEmpty {
            return "TVL \(short) (\(build)) · TVE \(tve)"
        }
        return "TVL \(short) (\(build))"
    }

    private static let engineArtifactLabel: String? = {
        struct Artifact: Decodable { let label: String }
        guard let url = Bundle.main.url(forResource: "TVEngineArtifact", withExtension: "json"),
              let data = try? Data(contentsOf: url) else { return nil }
        return (try? JSONDecoder().decode(Artifact.self, from: data))?.label
    }()
}

struct LiveImportTransferOverlay: View {
    let model: LibraryModel
    @Binding var showingImportPanel: Bool
    @Binding var showingDiagnosticLogExport: Bool
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            if showingImportPanel {
                let nextSlot = (model.sources.map(\.slot).max() ?? 0) + 1
                ZStack {
                    AppTheme.menuScrim(for: colorScheme)
                        .ignoresSafeArea()
                    SourceTransferSheet(model: model, slot: nextSlot) {
                        showingImportPanel = false
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .transition(.opacity.combined(with: .scale(scale: 0.96)))
                .onExitCommand {
                    showingImportPanel = false
                }
            }
            if showingDiagnosticLogExport {
                ZStack {
                    AppTheme.menuScrim(for: colorScheme)
                        .ignoresSafeArea()
                    DiagnosticLogExportSheet(appVersion: LiveAppVersion.label) {
                        showingDiagnosticLogExport = false
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .transition(.opacity.combined(with: .scale(scale: 0.96)))
                .onExitCommand {
                    showingDiagnosticLogExport = false
                }
            }
        }
        .animation(reduceMotion ? .easeOut(duration: 0.14) : AppTheme.Motion.panel, value: showingImportPanel)
        .animation(reduceMotion ? .easeOut(duration: 0.14) : AppTheme.Motion.panel, value: showingDiagnosticLogExport)
    }
}

struct StatusGroupsPanel: View {
    let model: LibraryModel
    let back: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: "My Groups", subtitle: model.selection?.displayName, systemImage: "folder")
            ScrollView {
                VStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                    if let channel = model.selection {
                        let identifier = channel.canonical_id ?? channel.id
                        if model.personal.groups.isEmpty {
                            TVNoticeBanner(message: "Create a group in My Channels.")
                        }
                        ForEach(model.personal.groups) { group in
                            let included = group.channels.contains(identifier)
                            let label = (included ? String(localized: "Remove from", bundle: InterfaceLanguage.bundle) : String(localized: "Add to", bundle: InterfaceLanguage.bundle)) + " " + group.name
                            Button {
                                model.action(["kind": "setMember", "name": group.name, "id": identifier, "enabled": !included])
                            } label: {
                                TVDynamicRowLabel(title: label, active: included, showCheckmarkSlot: true)
                            }
                            .buttonStyle(TVMenuRowButtonStyle(isSelected: included))
                            .accessibilityAddTraits(included ? .isSelected : [])
                        }
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
            }
            .frame(maxHeight: 460)
            Button(action: back) {
                TVMenuRowLabel(title: "Back to Playback Status", systemImage: "arrow.uturn.backward")
            }
            .buttonStyle(TVMenuRowButtonStyle())
        }
        .padding(28)
        .frame(width: 600, alignment: .leading)
        .tvFrostedPanel()
        .focusSection()
        .onExitCommand(perform: back)
    }
}

struct LiveGuideBindingFallback: View {
    let back: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: "Link Guide", systemImage: "link")
            Button(action: back) {
                TVMenuRowLabel(title: "Back", systemImage: "arrow.uturn.backward")
            }
            .buttonStyle(TVMenuRowButtonStyle())
        }
        .padding(28)
        .frame(width: 460, alignment: .leading)
        .tvFrostedPanel()
        .onExitCommand(perform: back)
    }
}

struct LiveSignalBackground: View {
    var body: some View {
        ZStack {
            Image("RetroSignal")
                .resizable()
                .scaledToFill()
            Color.black.opacity(RetroSignalStyle.shadeOpacity)
        }
        .ignoresSafeArea()
        .allowsHitTesting(false)
        .accessibilityHidden(true)
        .transition(.opacity)
    }
}

struct LivePlaybackBadge: View {
    let title: LocalizedStringKey
    var waiting: Bool = false

    var body: some View {
        Group {
            if waiting { TVWaitRow(title: title) }
            else { Text(title) }
        }
        .font(AppTheme.Typography.statusDetail)
        .foregroundStyle(AppTheme.primaryText)
        .padding(.horizontal, 22)
        .padding(.vertical, 14)
        .tvFrostedPanel(cornerRadius: 18)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottom)
        .allowsHitTesting(false)
    }
}

struct SettingsDetailSurfaceModifier: ViewModifier {
    let enabled: Bool

    func body(content: Content) -> some View {
        if enabled {
            content.tvFrostedPanel()
        } else {
            content
        }
    }
}

struct PlaybackHUDSyncModifier: ViewModifier {
    let loading: Bool
    let selectionID: String?
    let activity: PlaybackSession.Activity?
    let engine: String?
    let status: PlaybackSession.Status
    let programmeKey: String?
    let panelOpen: Bool
    let onOffline: (Bool) -> Void
    let onSelectionChange: () -> Void
    let onProgramChange: () -> Void
    let onPanelChange: (Bool) -> Void
    let onSync: () -> Void

    func body(content: Content) -> some View {
        content
            .task {
                onSync()
                let monitor = NWPathMonitor()
                let (updates, continuation) = AsyncStream<Bool>.makeStream(bufferingPolicy: .bufferingNewest(1))
                monitor.pathUpdateHandler = { path in continuation.yield(path.status == .unsatisfied) }
                monitor.start(queue: DispatchQueue.global(qos: .utility))
                defer { monitor.cancel(); continuation.finish() }
                for await disconnected in updates { onOffline(disconnected) }
            }
            .onChange(of: loading) { _, _ in onSync() }
            .onChange(of: selectionID) { _, _ in onSelectionChange() }
            .onChange(of: activity) { _, _ in onSync() }
            .onChange(of: engine) { _, _ in onSync() }
            .onChange(of: status) { _, _ in onSync() }
            .onChange(of: programmeKey) { _, _ in onProgramChange() }
            .onChange(of: panelOpen) { _, open in onPanelChange(open) }
    }
}

struct WelcomeOnboardingCard: View {
    let onScanImport: () -> Void
    let onAddSource: () -> Void
    let onExit: () -> Void

    @FocusState private var welcomeFocus: Int?
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        VStack(spacing: 24) {
            VStack(spacing: 8) {
                Text("Start Watching")
                    .font(.system(size: 40, weight: .bold))
                    .foregroundStyle(AppTheme.primaryText)
                Text("Add a live TV source to start watching channels")
                    .font(.system(size: 24, weight: .regular))
                    .foregroundStyle(AppTheme.secondaryText)
            }

            VStack(spacing: 14) {
                Button(action: onScanImport) {
                    HStack(spacing: 12) {
                        Image(systemName: "qrcode")
                        Text("Scan QR to Import")
                            .font(.system(size: 26, weight: .semibold))
                        Spacer()
                        Text("Recommended")
                            .font(.system(size: 18, weight: .semibold))
                            .foregroundStyle(Color(red: 0.16, green: 0.78, blue: 0.55))
                            .padding(.horizontal, 12)
                            .padding(.vertical, 4)
                            .background(Color(red: 0.16, green: 0.78, blue: 0.55).opacity(0.18), in: Capsule())
                    }
                    .padding(.horizontal, 22)
                    .padding(.vertical, 16)
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(TVMenuRowButtonStyle())
                .focused($welcomeFocus, equals: 0)

                Button(action: onAddSource) {
                    HStack(spacing: 12) {
                        Image(systemName: "link.badge.plus")
                        Text("Add Live Source")
                            .font(.system(size: 26, weight: .medium))
                        Spacer()
                    }
                    .padding(.horizontal, 22)
                    .padding(.vertical, 16)
                    .frame(maxWidth: .infinity)
                }
                .buttonStyle(TVMenuRowButtonStyle())
                .focused($welcomeFocus, equals: 1)
            }

            Text("← Channels  ·  → Programmes  ·  ↑↓ Zap  ·  OK Menu/Settings  ·  Back Exit")
                .font(.system(size: 21, weight: .medium))
                .foregroundStyle(AppTheme.primaryText.opacity(0.9))
                .padding(.horizontal, 20)
                .padding(.vertical, 10)
                .background(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .fill(colorScheme == .dark ? Color.white.opacity(0.10) : Color.black.opacity(0.07))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .strokeBorder(colorScheme == .dark ? Color.white.opacity(0.16) : Color.black.opacity(0.10), lineWidth: 1)
                )
                .padding(.top, 6)
        }
        .padding(.horizontal, 42)
        .padding(.vertical, 36)
        .frame(width: 640)
        .tvFrostedPanel(cornerRadius: 28)
        .task {
            await Task.yield()
            welcomeFocus = 0
        }
        .onExitCommand(perform: onExit)
    }
}

struct LiveHintBanner: View {
    @Binding var isPresented: Bool

    var body: some View {
        VStack {
            Spacer()
            Text("↑↓ Zap  ·  ← Channels  ·  → Programmes  ·  OK Menu/Settings  ·  Back Exit")
                .font(.system(size: 24, weight: .semibold))
                .foregroundStyle(.white.opacity(0.95))
                .padding(.horizontal, 28)
                .padding(.vertical, 13)
                .background(Color.black.opacity(0.76), in: Capsule())
                .overlay(Capsule().strokeBorder(Color.white.opacity(0.22), lineWidth: 1))
        }
        .allowsHitTesting(false)
        .transition(.opacity)
        .task(id: isPresented) {
            try? await Task.sleep(for: .seconds(5))
            if !Task.isCancelled { isPresented = false }
        }
    }
}
