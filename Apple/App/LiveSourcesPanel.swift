import SwiftUI

struct LiveSourcesPanel: View {
    let model: LibraryModel
    let panel: LivePanel?
    let returningFrom: LivePanel?
    @Binding var showingImportPanel: Bool
    let onOpenRaw: () -> Void
    let onEditSource: (Int) -> Void
    let onBack: () -> Void

    private enum SourceRowFocus: SourceCardFocus {
        case refreshAll
        case importFile
        case original
        case add
        case card(Int)
        case refresh(Int)
        case edit(Int)
        case toggle(Int)
        case delete(Int)

        var slot: Int? {
            switch self {
            case .refreshAll, .importFile, .original, .add: nil
            case .card(let slot), .refresh(let slot), .edit(let slot), .toggle(let slot), .delete(let slot): slot
            }
        }

        var owningCard: Self? { slot.map(Self.card) }
    }

    private struct FocusTrigger: Equatable {
        let panel: LivePanel?
        let active: Bool
    }

    @FocusState private var sourceFocus: SourceRowFocus?
    @State private var sourceOrigin = 0
    @State private var sourceRefresh: Task<Void, Never>?
    @State private var manualRefreshSlot: Int?
    @State private var refreshingAll = false
    @State private var sourceRefreshCount = 0
    @State private var sourceRefreshTotal = 0
    @State private var confirmingDeleteSlot: Int?
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var sourceReturnTarget: SourceRowFocus {
        model.sources.contains { $0.slot == sourceOrigin } ? .card(sourceOrigin) : .add
    }

    var body: some View {
        let expandedSlot = sourceFocus?.slot
        let refreshableSources = model.sources.filter { $0.isEnabled && $0.kind != nil && !$0.needsCredentials }
        let nextSlot = (model.sources.map(\.slot).max() ?? 0) + 1
        return VStack(alignment: .leading, spacing: 20) {
            HStack(alignment: .center, spacing: 14) {
                TVPanelHeader(title: "Channel Sources", systemImage: "rectangle.stack.fill")
                Spacer(minLength: 12)
                Button {
                    if refreshingAll {
                        sourceRefresh?.cancel()
                    } else {
                        startRefreshAll()
                    }
                } label: {
                    HStack(spacing: 10) {
                        Text(LocalizedStringKey(refreshingAll ? "Cancel" : "Refresh All"))
                        if refreshingAll {
                            Text(verbatim: "\(sourceRefreshCount)/\(sourceRefreshTotal)")
                                .monospacedDigit()
                                .foregroundStyle(.secondary)
                        }
                    }
                }
                .buttonStyle(TVPillButtonStyle(isSelected: false, isDestructive: refreshingAll))
                .focused($sourceFocus, equals: .refreshAll)
                .disabled(!refreshingAll && (refreshableSources.isEmpty || manualRefreshSlot != nil))

                Button("Import & Export Subscriptions") {
                    showingImportPanel = true
                }
                .buttonStyle(TVPillButtonStyle(isSelected: showingImportPanel))
                .focused($sourceFocus, equals: .importFile)
                .disabled(refreshingAll)
            }
            Button("Original Sources", action: onOpenRaw)
                .buttonStyle(TVPillButtonStyle())
                .focused($sourceFocus, equals: .original)
                .disabled(model.rawChannels.isEmpty)
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 14) {
                        Button {
                            confirmingDeleteSlot = nil
                            showingImportPanel = false
                            sourceOrigin = 0
                            onEditSource(nextSlot)
                        } label: {
                            AddSourceCardLabel()
                        }
                        .buttonStyle(TVCardButtonStyle())
                        .focused($sourceFocus, equals: .add)
                        .accessibilityIdentifier("sources.add")
                        .id(SourceRowFocus.add)

                        ForEach(model.sources, id: \.slot) { source in
                            sourceSwipeRow(source, expanded: expandedSlot == source.slot, proxy: proxy)
                                .id(SourceRowFocus.card(source.slot))
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                }
                .scrollIndicators(.hidden)
                .task(id: FocusTrigger(panel: panel, active: scenePhase == .active)) {
                    guard panel == .sources, scenePhase == .active, !showingImportPanel else { return }
                    let target: SourceRowFocus = switch returningFrom {
                    case .raw: .original
                    default: sourceReturnTarget
                    }
                    proxy.scrollTo(target, anchor: .center)
                    for _ in 0..<6 {
                        await Task.yield()
                        guard !Task.isCancelled, panel == .sources else { return }
                        sourceFocus = target
                        do { try await Task.sleep(for: .milliseconds(30)) } catch { return }
                        if sourceFocus == target { return }
                    }
                }
            }
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .animation(reduceMotion ? nil : .spring(response: 0.28, dampingFraction: 0.86), value: expandedSlot)
        .onChange(of: sourceFocus) { _, next in
            if let deleting = confirmingDeleteSlot, next != .delete(deleting) {
                confirmingDeleteSlot = nil
            }
        }
        .onChange(of: showingImportPanel) { wasShowing, isShowing in
            if wasShowing && !isShowing && panel == .sources {
                Task { @MainActor in
                    await Task.yield()
                    guard panel == .sources, !showingImportPanel else { return }
                    sourceFocus = .importFile
                }
            }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .background { sourceRefresh?.cancel() }
        }
        .onDisappear {
            sourceRefresh?.cancel()
        }
        .onExitCommand {
            guard panel == .sources else { return }
            if showingImportPanel {
                showingImportPanel = false
            } else if restoreSourceCardFocus($sourceFocus) {
                confirmingDeleteSlot = nil
            } else {
                onBack()
            }
        }
    }

    private func startRefreshAll() {
        let targets = model.sources.filter { $0.isEnabled && $0.kind != nil && !$0.needsCredentials }
        guard !targets.isEmpty else { return }
        showingImportPanel = false
        sourceRefreshCount = 0
        sourceRefreshTotal = targets.count
        refreshingAll = true
        sourceRefresh = Task {
            for source in targets {
                guard !Task.isCancelled else { break }
                manualRefreshSlot = source.slot
                await model.refresh(source)
                sourceRefreshCount += 1
            }
            if !Task.isCancelled {
                manualRefreshSlot = nil
                refreshingAll = false
            }
        }
    }

    private func sourceSwipeRow(_ source: LiveSource, expanded: Bool, proxy: ScrollViewProxy) -> some View {
        let isRefreshing = model.refreshing.contains(source.slot)
        let canRefresh = source.kind != nil && !source.needsCredentials
        let isManualRefreshing = manualRefreshSlot == source.slot
        let isConfirmingDelete = confirmingDeleteSlot == source.slot

        return HStack(spacing: expanded ? 12 : 0) {
            Button {
                sourceOrigin = source.slot
                onEditSource(source.slot)
            } label: {
                SourceCardLabel(
                    source: source,
                    refreshing: isRefreshing,
                    error: model.sourceErrors[source.slot]
                )
            }
            .buttonStyle(TVCardButtonStyle())
            .focused($sourceFocus, equals: .card(source.slot))
            .accessibilityIdentifier("sources.card.\(source.slot)")

            HStack(spacing: 10) {
                Button {
                    if isManualRefreshing {
                        sourceRefresh?.cancel()
                        manualRefreshSlot = nil
                    } else if canRefresh {
                        sourceRefresh?.cancel()
                        let slot = source.slot
                        manualRefreshSlot = slot
                        sourceRefresh = Task {
                            await model.refresh(source)
                            if manualRefreshSlot == slot { manualRefreshSlot = nil }
                        }
                    }
                } label: {
                    SourceActionTileLabel(
                        title: isManualRefreshing ? "Cancel" : "Refresh",
                        systemImage: isManualRefreshing ? "xmark" : "arrow.clockwise"
                    )
                }
                .buttonStyle(SourceActionTileButtonStyle(tone: isManualRefreshing ? .delete : .refresh))
                .focused($sourceFocus, equals: .refresh(source.slot))
                .disabled(!expanded || (!isManualRefreshing && (!canRefresh || manualRefreshSlot != nil || isRefreshing)))

                Button {
                    confirmingDeleteSlot = nil
                    sourceOrigin = source.slot
                    onEditSource(source.slot)
                } label: {
                    SourceActionTileLabel(title: "Edit", systemImage: "pencil")
                }
                .buttonStyle(SourceActionTileButtonStyle(tone: .edit))
                .focused($sourceFocus, equals: .edit(source.slot))
                .disabled(!expanded || isRefreshing)

                Button {
                    model.setSourceEnabled(source)
                } label: {
                    SourceActionTileLabel(
                        title: source.isEnabled ? "Disable" : "Enable",
                        systemImage: source.isEnabled ? "pause.circle" : "play.circle"
                    )
                }
                .buttonStyle(SourceActionTileButtonStyle(tone: .edit))
                .focused($sourceFocus, equals: .toggle(source.slot))
                .disabled(!expanded || isRefreshing || refreshingAll)

                Button(role: .destructive) {
                    if isConfirmingDelete {
                        let deletedIndex = model.sources.firstIndex { $0.slot == source.slot } ?? 0
                        confirmingDeleteSlot = nil
                        if model.removeSource(slot: source.slot) {
                            let target: SourceRowFocus = if model.sources.isEmpty {
                                .add
                            } else {
                                .card(model.sources[min(deletedIndex, model.sources.count - 1)].slot)
                            }
                            Task { @MainActor in
                                proxy.scrollTo(target, anchor: .center)
                                await Task.yield()
                                sourceFocus = target
                            }
                        }
                    } else {
                        confirmingDeleteSlot = source.slot
                    }
                } label: {
                    SourceActionTileLabel(
                        title: isConfirmingDelete ? "Confirm Delete" : "Delete",
                        systemImage: isConfirmingDelete ? "checkmark.circle.fill" : "trash"
                    )
                }
                .buttonStyle(SourceActionTileButtonStyle(tone: .delete))
                .focused($sourceFocus, equals: .delete(source.slot))
                .disabled(!expanded || isRefreshing)
            }
            .padding(.horizontal, expanded ? 8 : 0)
            .padding(.vertical, 6)
            .frame(width: expanded ? 446 : 0, alignment: .trailing)
            .opacity(expanded ? 1 : 0)
            .clipped()
            .allowsHitTesting(expanded)
            .accessibilityHidden(!expanded)
        }
    }
}
