import SwiftUI

struct GuideSourcesView: View {
    let model: LibraryModel
    let close: () -> Void
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private enum CategoryTab: Hashable {
        case independent, attached
    }

    private enum RowFocus: SourceCardFocus {
        case refreshAll
        case tab(CategoryTab)
        case add
        case card(Int)
        case subscription(Int)
        case refresh(Int)
        case edit(Int)
        case delete(Int)
        case toggle(Int)
        case moveUp(Int)
        case moveDown(Int)
        case editSubscription(Int)
        case refreshSubscription(Int)

        var owningCard: RowFocus? {
            switch self {
            case .refreshAll, .tab, .add: nil
            case .subscription(let slot), .editSubscription(let slot), .refreshSubscription(let slot): .subscription(slot)
            case .card(let id), .refresh(let id), .edit(let id), .delete(let id), .toggle(let id),
                 .moveUp(let id), .moveDown(let id): .card(id)
            }
        }
    }

    @FocusState private var rowFocus: RowFocus?
    @State private var pendingFocus: RowFocus?
    @State private var category: CategoryTab = .independent
    @State private var displayedGroups: GuideSourceGroups?
    @State private var coverage: GuideCoverageSnapshot?
    private var groups: GuideSourceGroups { displayedGroups ?? model.guideGroups }
    private var enabledFeeds: [GuideFeed] {
        (groups.independent + groups.subscriptions.flatMap(\.feeds)).filter(\.enabled)
    }
    @State private var expandedCard: RowFocus?
    @State private var editing: GuideFeed?
    @State private var editingSubscription: LiveSource?
    @State private var preview: GuideReport?
    @State private var addsSource = false
    @State private var name = ""
    @State private var namespace = ""
    @State private var address = ""
    @State private var correction = 0
    @State private var originalAddress = ""
    @State private var update: Task<Void, Never>?
    @State private var refreshingID: Int?
    @State private var refreshingSubscription: Int?
    @State private var refreshingAll = false
    @State private var refreshCount = 0
    @State private var refreshTotal = 0
    @State private var confirmingDeleteID: Int?
    @State private var confirmChange = false
    @State private var changedSettingsInEditor = false

    private var accentGreen: Color {
        colorScheme == .dark
            ? Color(red: 0.22, green: 0.80, blue: 0.48)
            : Color(red: 0.16, green: 0.68, blue: 0.38)
    }

    private var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var trimmedAddress: String { address.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var trimmedNamespace: String { namespace.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var effectiveName: String {
        if !trimmedName.isEmpty { return trimmedName }
        if let host = URL(string: trimmedAddress)?.host(), !host.isEmpty { return host }
        return trimmedNamespace
    }

    var body: some View {
        ZStack {
            listView
                .opacity(addsSource ? 0 : 1)
                .offset(x: addsSource && !reduceMotion ? -44 : 0)
                .disabled(addsSource)
                .accessibilityHidden(addsSource)
                .onExitCommand(perform: listExitAction)
            if addsSource {
                editorView
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(x: 72)))
                    .onExitCommand {
                        if changedSettingsInEditor {
                            update = Task {
                                await updateDisplayedGroups()
                                if !Task.isCancelled { reset() }
                            }
                        } else { reset() }
                    }
            }
        }
        .animation(reduceMotion ? .easeOut(duration: 0.14) : AppTheme.Motion.hierarchy, value: addsSource)
        .onDisappear { update?.cancel() }
        .task {
            await model.loadGuideSourceListAsync()
            guard !Task.isCancelled else { return }
            coverage = model.guideCoverageSnapshot
            await updateDisplayedGroups()
        }
    }

    private var listExitAction: (() -> Void)? {
        if addsSource { return nil }
        return { closeList() }
    }

    private func closeList() {
        if !restoreSourceCardFocus($rowFocus) { close() }
    }

    private func updateDisplayedGroups() async {
        await model.prepareGuideGroups(model.guideGroupInput)
        if !Task.isCancelled { displayedGroups = model.guideGroups }
    }

    private var listView: some View {
        VStack(alignment: .leading, spacing: 20) {
            HStack(alignment: .center, spacing: 14) {
                TVPanelHeader(title: "Programme Sources", systemImage: "calendar.badge.clock")
                Spacer(minLength: 12)

                if let report = coverage {
                    HStack(spacing: 8) {
                        Circle()
                            .fill(report.live > 0 ? accentGreen : AppTheme.secondaryText.opacity(0.6))
                            .frame(width: 8, height: 8)
                        Text("已覆盖 \(report.live) / \(report.total)")
                            .font(AppTheme.Typography.rowDetail)
                            .monospacedDigit()
                            .foregroundStyle(report.live > 0 ? accentGreen : AppTheme.secondaryText)
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(
                        (report.live > 0 ? accentGreen.opacity(0.14) : AppTheme.subtleFill),
                        in: Capsule()
                    )
                }

                Button {
                    if refreshingAll {
                        update?.cancel()
                    } else {
                        startRefreshAll()
                    }
                } label: {
                    HStack(spacing: 10) {
                        Text(LocalizedStringKey(refreshingAll ? "Cancel" : "Refresh All"))
                        if refreshingAll {
                            Text(verbatim: "\(refreshCount)/\(refreshTotal)")
                                .monospacedDigit()
                                .foregroundStyle(.secondary)
                        }
                    }
                }
                .buttonStyle(TVPillButtonStyle(isSelected: false, isDestructive: refreshingAll))
                .focused($rowFocus, equals: .refreshAll)
                .disabled(!refreshingAll && (enabledFeeds.isEmpty || model.manualGuideBusy))
            }

            HStack(spacing: 14) {
                let attachedCount = groups.subscriptions.reduce(0) { $0 + max(1, $1.feeds.count) }
                Button {
                    category = .independent
                } label: {
                    HStack(spacing: 8) {
                        Text("Independent programme guides")
                        Text(verbatim: "\(groups.independent.count)")
                            .monospacedDigit()
                            .opacity(0.75)
                    }
                }
                .buttonStyle(TVPillButtonStyle(isSelected: category == .independent))
                .focused($rowFocus, equals: .tab(.independent))
                .accessibilityIdentifier("guide.tab.independent")

                Button {
                    category = .attached
                } label: {
                    HStack(spacing: 8) {
                        Text("From Subscriptions")
                        Text(verbatim: "\(attachedCount)")
                            .monospacedDigit()
                            .opacity(0.75)
                    }
                }
                .buttonStyle(TVPillButtonStyle(isSelected: category == .attached))
                .focused($rowFocus, equals: .tab(.attached))
                .accessibilityIdentifier("guide.tab.attached")

                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12)
            .focusSection()

            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 12) {
                        if let message = model.guideNotice {
                            TVNoticeBanner(message: LocalizedStringKey(message), systemImage: "info.circle")
                        }

                        if category == .independent {
                            Button {
                                model.interruptAutomaticGuideWork()
                                confirmingDeleteID = nil
                                editing = nil
                                editingSubscription = nil
                                preview = nil
                                name = ""
                                namespace = ""
                                address = ""
                                originalAddress = ""
                                addsSource = true
                            } label: {
                                GuideAddCardLabel()
                            }
                            .buttonStyle(TVCardButtonStyle())
                            .focused($rowFocus, equals: .add)
                            .id(RowFocus.add)
                            .disabled(model.manualGuideBusy)

                            ForEach(groups.independent) { feed in
                                guideSwipeRow(feed)
                                    .id(RowFocus.card(feed.id))
                            }
                        } else {
                            if groups.subscriptions.isEmpty {
                                Text("No subscriptions")
                                    .font(AppTheme.Typography.rowDetail)
                                    .foregroundStyle(AppTheme.secondaryText)
                                    .padding(.horizontal, 18)
                                    .padding(.top, 12)
                            }
                            ForEach(groups.subscriptions) { group in
                                if group.feeds.isEmpty {
                                    subscriptionRow(group)
                                        .id(RowFocus.subscription(group.id))
                                } else {
                                    ForEach(group.feeds) { feed in
                                        guideSwipeRow(feed, attached: true)
                                            .id(RowFocus.card(feed.id))
                                    }
                                }
                            }
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                }
                .scrollIndicators(.hidden)
                .task(id: addsSource) {
                    guard !addsSource else { return }
                    let defaultTarget: RowFocus = if category == .independent {
                        groups.independent.first.map { .card($0.id) } ?? .add
                    } else if let first = groups.subscriptions.first {
                        first.feeds.first.map { .card($0.id) } ?? .subscription(first.id)
                    } else {
                        .tab(.attached)
                    }
                    let restore = pendingFocus
                    let target = restore ?? defaultTarget
                    pendingFocus = nil
                    if restore != nil || rowFocus == nil { proxy.scrollTo(target, anchor: .center) }
                    await Task.yield()
                    if !Task.isCancelled && (restore != nil || rowFocus == nil) {
                        rowFocus = target
                    }
                }
                .onChange(of: groups.subscriptions.map { $0.feeds.first?.id }) {
                    guard let owner = rowFocus?.owningCard, case let .subscription(slot) = owner,
                          let feed = groups.subscriptions.first(where: { $0.id == slot })?.feeds.first else { return }
                    let target = RowFocus.card(feed.id)
                    proxy.scrollTo(target)
                    rowFocus = target
                }
            }
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .animation(reduceMotion ? nil : .spring(response: 0.28, dampingFraction: 0.86), value: expandedCard)
        .onChange(of: rowFocus) { _, next in
            if let next { expandedCard = next.owningCard }
            if let deleting = confirmingDeleteID, next != .delete(deleting) {
                confirmingDeleteID = nil
            }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { update?.cancel() }
        }
    }

    private func sectionTitle(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .font(AppTheme.Typography.secondaryTitle)
            .foregroundStyle(AppTheme.primaryText)
            .padding(.horizontal, 18)
            .accessibilityAddTraits(.isHeader)
    }

    private func sourceRow<Label: View, Actions: View>(
        card: RowFocus, edit: RowFocus, identifier: String,
        @ViewBuilder label: () -> Label, @ViewBuilder actions: () -> Actions
    ) -> some View {
        let expanded = expandedCard == card
        return HStack(spacing: expanded ? 12 : 0) {
            Button {
                if !model.manualGuideBusy { rowFocus = edit }
            } label: {
                label()
            }
            .buttonStyle(TVCardButtonStyle())
            .focused($rowFocus, equals: card)
            .accessibilityIdentifier(identifier)

            HStack(spacing: 10) {
                actions()
            }
            .fixedSize(horizontal: true, vertical: false)
            .padding(.horizontal, expanded ? 8 : 0)
            .padding(.vertical, 6)
            .frame(width: expanded ? nil : 0, alignment: .trailing)
            .opacity(expanded ? 1 : 0)
            .clipped()
            .disabled(!expanded)
            .allowsHitTesting(expanded)
            .accessibilityHidden(!expanded)
        }
        .focusSection()
    }

    private func editButton(_ focus: RowFocus, identifier: String, action: @escaping () -> Void) -> some View {
        Button {
            confirmingDeleteID = nil
            action()
        } label: {
            SourceActionTileLabel(title: "Edit", systemImage: "pencil")
        }
        .buttonStyle(SourceActionTileButtonStyle(tone: .edit))
        .focused($rowFocus, equals: focus)
        .accessibilityIdentifier(identifier)
        .disabled(model.manualGuideBusy)
    }

    private func subscriptionRow(_ group: GuideSubscriptionGroup) -> some View {
        let card = RowFocus.subscription(group.id)
        let edit = RowFocus.editSubscription(group.id)
        return sourceRow(card: card, edit: edit, identifier: "guide.subscription.\(group.id)") {
            GuideSubscriptionCardLabel(name: group.source.name, status: group.status)
        } actions: {
            if group.source.kind == .m3u, group.source.isEnabled, !group.source.needsCredentials {
                let running = refreshingSubscription == group.id
                Button {
                    if running {
                        update?.cancel()
                    } else {
                        refreshingSubscription = group.id
                        update = Task {
                            defer { refreshingSubscription = nil }
                            await model.refresh(group.source, recheckGuideHints: true)
                            guard !Task.isCancelled else { return }
                            await model.syncSourceGuides()
                            await updateDisplayedGroups()
                            guard !Task.isCancelled else { return }
                            let feed = groups.subscriptions.first { $0.id == group.id }?.feeds.first
                            rowFocus = feed.map { .card($0.id) } ?? card
                        }
                    }
                } label: {
                    SourceActionTileLabel(title: running ? "Cancel" : "Refresh",
                                          systemImage: running ? "xmark" : "arrow.clockwise")
                }
                .buttonStyle(SourceActionTileButtonStyle(tone: running ? .delete : .refresh))
                .focused($rowFocus, equals: .refreshSubscription(group.id))
                .accessibilityIdentifier("guide.subscription.refresh.\(group.id)")
                .disabled(!running && (model.manualGuideBusy || refreshingSubscription != nil))
            }
            editButton(edit, identifier: "guide.subscription.edit.\(group.id)") {
                openEditor(for: group)
            }
        }
    }

    private func guideSwipeRow(_ feed: GuideFeed, attached: Bool = false) -> some View {
        let isRefreshing = refreshingID == feed.id
        let isConfirmingDelete = confirmingDeleteID == feed.id
        let card = RowFocus.card(feed.id)
        let edit = RowFocus.edit(feed.id)

        return sourceRow(card: card, edit: edit, identifier: "guide.feed.\(feed.id)") {
            GuideFeedCardLabel(feed: feed, refreshing: isRefreshing)
        } actions: {
            Button {
                if isRefreshing {
                    update?.cancel()
                } else {
                    refreshingID = feed.id
                    update = Task {
                        _ = await model.refreshGuide(id: feed.id)
                        model.loadGuideFeeds()
                        await updateDisplayedGroups()
                        refreshingID = nil
                    }
                }
            } label: {
                SourceActionTileLabel(
                    title: isRefreshing ? "Cancel" : "Refresh",
                    systemImage: isRefreshing ? "xmark" : "arrow.clockwise"
                )
            }
            .buttonStyle(SourceActionTileButtonStyle(tone: isRefreshing ? .delete : .refresh))
            .focused($rowFocus, equals: .refresh(feed.id))
            .accessibilityIdentifier("guide.refresh.\(feed.id)")
            .disabled(!isRefreshing && model.manualGuideBusy)

            editButton(edit, identifier: "guide.edit.\(feed.id)") {
                openEditor(for: feed)
            }

            if attached {
                Button {
                    update = Task {
                        guard await model.prepareManualGuideAction() else { return }
                        model.loadGuideFeeds()
                        guard let report = model.guideReport,
                              let current = model.guideFeeds.first(where: { $0.id == feed.id }) else { return }
                        model.manageGuide(current, report: report,
                                          edit: ["operation": "enable", "enabled": !current.enabled])
                        await updateDisplayedGroups()
                    }
                } label: {
                    SourceActionTileLabel(
                        title: feed.enabled ? "Disable" : "Enable",
                        systemImage: feed.enabled ? "pause.circle" : "play.circle"
                    )
                }
                .buttonStyle(SourceActionTileButtonStyle(tone: .edit))
                .focused($rowFocus, equals: .toggle(feed.id))
                .accessibilityIdentifier("guide.toggle.\(feed.id)")
                .disabled(model.manualGuideBusy)
            } else {
                Button(role: .destructive) {
                    if isConfirmingDelete {
                        confirmingDeleteID = nil
                        update = Task {
                            guard await model.prepareManualGuideAction() else { return }
                            model.loadGuideFeeds()
                            guard let report = model.guideReport else { return }
                            model.manageGuide(feed, report: report, edit: ["operation": "delete"])
                            await updateDisplayedGroups()
                            guard !Task.isCancelled else { return }
                            rowFocus = groups.independent.first { $0.id != feed.id }.map { .card($0.id) } ?? .add
                        }
                    } else {
                        confirmingDeleteID = feed.id
                    }
                } label: {
                    SourceActionTileLabel(
                        title: isConfirmingDelete ? "Confirm Delete" : "Delete",
                        systemImage: isConfirmingDelete ? "checkmark.circle.fill" : "trash"
                    )
                }
                .buttonStyle(SourceActionTileButtonStyle(tone: .delete))
                .focused($rowFocus, equals: .delete(feed.id))
                .disabled(model.manualGuideBusy)
            }
        }
    }

    private var clockEditor: some View {
        fieldBlock("Time correction") {
            HStack(spacing: 12) {
                Text(verbatim: String(format: "%@%02d:%02d", correction < 0 ? "−" : "+",
                                      abs(correction) / 60, abs(correction) % 60))
                    .monospacedDigit().frame(width: 150)
                ForEach([-60, -15, 15, 60], id: \.self) { step in
                    Button {
                        correction += step
                    } label: {
                        Text(verbatim: (step < 0 ? "−" : "+") + (abs(step) == 60 ? "1:00" : "0:15"))
                            .monospacedDigit().frame(maxWidth: .infinity, minHeight: 60)
                    }
                    .buttonStyle(SourceSegmentButtonStyle(isSelected: false))
                    .disabled(abs(correction + step) > 1440)
                }
                Button { correction = 0 } label: {
                    Text("Reset").frame(maxWidth: .infinity, minHeight: 60)
                }
                .buttonStyle(SourceSegmentButtonStyle(isSelected: false))
            }
            .font(AppTheme.Typography.rowTitleEmphasized)
            .disabled(model.importingGuide)
        }
    }

    private var editorView: some View {
        let currentFeed = editing.flatMap { edit in model.guideFeeds.first(where: { $0.id == edit.id }) } ?? editing
        let addressChanged = editing == nil || trimmedAddress != originalAddress

        return VStack(alignment: .leading, spacing: 22) {
            TVPanelHeader(
                title: editing == nil && editingSubscription == nil ? "Add Guide" : "Edit Guide",
                systemImage: "calendar.badge.clock"
            )

            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    fieldBlock("XMLTV or gzip URL") {
                        SourceTextField(placeholder: "XMLTV or gzip URL", text: $address, isURL: true)
                    }

                    fieldBlock("Source Name") {
                        SourceTextField(placeholder: "Source Name", text: $name)
                    }

                    fieldBlock("Shared Channel ID Namespace") {
                        SourceTextField(placeholder: "Shared Channel ID Namespace", text: $namespace)
                    }

                    if let feed = currentFeed, let report = model.guideReport {
                        if !addressChanged { clockEditor }
                        VStack(alignment: .leading, spacing: 10) {
                            Text("Source Settings")
                                .font(.system(size: 24, weight: .semibold))
                                .foregroundStyle(AppTheme.primaryText.opacity(0.86))
                                .padding(.horizontal, 6)

                            HStack(spacing: 14) {
                                Button {
                                    model.manageGuide(feed, report: report, edit: ["operation": "enable", "enabled": !feed.enabled])
                                    preview = model.guideReport
                                    changedSettingsInEditor = true
                                } label: {
                                    Text(LocalizedStringKey(feed.enabled ? "Status: Enabled" : "Status: Disabled"))
                                        .font(AppTheme.Typography.rowTitleEmphasized)
                                        .frame(maxWidth: .infinity, minHeight: 60, maxHeight: 60)
                                }
                                .buttonStyle(SourceSegmentButtonStyle(isSelected: feed.enabled))
                                .disabled(model.importingGuide)

                                Button {
                                    model.setGuideAutomatic(feed, enabled: !feed.automatic)
                                    preview = model.guideReport
                                    changedSettingsInEditor = true
                                } label: {
                                    Text(LocalizedStringKey(feed.automatic ? "Auto Refresh: On" : "Auto Refresh: Off"))
                                        .font(AppTheme.Typography.rowTitleEmphasized)
                                        .frame(maxWidth: .infinity, minHeight: 60, maxHeight: 60)
                                }
                                .buttonStyle(SourceSegmentButtonStyle(isSelected: feed.automatic))
                                .disabled(model.importingGuide)

                                Button {
                                    model.manageGuide(feed, report: report, edit: ["operation": "move", "up": true])
                                    preview = model.guideReport
                                    changedSettingsInEditor = true
                                    if model.guideFeeds.first?.id == feed.id { rowFocus = .moveDown(feed.id) }
                                } label: {
                                    Image(systemName: "arrow.up")
                                        .font(.system(size: 22, weight: .semibold))
                                        .frame(width: 72, height: 60)
                                }
                                .buttonStyle(SourceSegmentButtonStyle(isSelected: false))
                                .focused($rowFocus, equals: .moveUp(feed.id))
                                .disabled(model.importingGuide || feed.id == model.guideFeeds.first?.id)

                                Button {
                                    model.manageGuide(feed, report: report, edit: ["operation": "move", "up": false])
                                    preview = model.guideReport
                                    changedSettingsInEditor = true
                                    if model.guideFeeds.last?.id == feed.id { rowFocus = .moveUp(feed.id) }
                                } label: {
                                    Image(systemName: "arrow.down")
                                        .font(.system(size: 22, weight: .semibold))
                                        .frame(width: 72, height: 60)
                                }
                                .buttonStyle(SourceSegmentButtonStyle(isSelected: false))
                                .focused($rowFocus, equals: .moveDown(feed.id))
                                .disabled(model.importingGuide || feed.id == model.guideFeeds.last?.id)
                            }
                        }
                    }

                    if let message = model.guideNotice {
                        TVNoticeBanner(message: LocalizedStringKey(message), systemImage: "info.circle")
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
            }
            .scrollIndicators(.hidden)

            HStack(spacing: 16) {
                if let feed = currentFeed, let report = model.guideReport, !addressChanged {
                    Button {
                        update = Task {
                            if await model.saveGuideSettings(feed, report: report, name: effectiveName, minutes: correction) {
                                await updateDisplayedGroups()
                                if !Task.isCancelled { reset() }
                            }
                        }
                    } label: {
                        HStack(spacing: 10) {
                            Image(systemName: "checkmark")
                                .font(.system(size: 20, weight: .semibold))
                            Text("Save")
                                .font(AppTheme.Typography.rowTitleEmphasized)
                        }
                        .frame(maxWidth: .infinity, minHeight: 60, maxHeight: 60)
                    }
                    .buttonStyle(SourceFooterButtonStyle(tone: .confirm))
                    .disabled(effectiveName.isEmpty || model.importingGuide)
                } else {
                    Button {
                        if editing != nil {
                            confirmChange = true
                        } else {
                            save()
                        }
                    } label: {
                        HStack(spacing: 10) {
                            Image(systemName: "checkmark")
                                .font(.system(size: 20, weight: .semibold))
                            Text(LocalizedStringKey(model.importingGuide ? "Importing…" : "Save and Import"))
                                .font(AppTheme.Typography.rowTitleEmphasized)
                        }
                        .frame(maxWidth: .infinity, minHeight: 60, maxHeight: 60)
                    }
                    .buttonStyle(SourceFooterButtonStyle(tone: .confirm))
                    .disabled(model.importingGuide || effectiveName.isEmpty || trimmedAddress.isEmpty)
                    .alert("Change guide URL?", isPresented: $confirmChange) {
                        Button("Cancel", role: .cancel) {}
                        Button("Confirm Change") { save() }
                    }
                }
            }
            .padding(.horizontal, 8)
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
    }

    private func fieldBlock<Content: View>(
        _ title: LocalizedStringKey,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title)
                .font(.system(size: 24, weight: .semibold))
                .foregroundStyle(AppTheme.primaryText.opacity(0.86))
                .padding(.horizontal, 6)
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func openEditor(for feed: GuideFeed) {
        model.interruptAutomaticGuideWork()
        editingSubscription = nil
        editing = feed
        correction = feed.offset_minutes
        preview = model.guideReport
        name = feed.name
        namespace = feed.namespace
        let stored = model.guideAddress(id: feed.id) ?? ""
        address = stored
        originalAddress = stored
        addsSource = true
    }

    private func openEditor(for group: GuideSubscriptionGroup) {
        model.interruptAutomaticGuideWork()
        editing = nil
        editingSubscription = group.source
        preview = nil
        name = group.source.name
        namespace = group.source.namespace
        address = group.suggestedAddress?.absoluteString ?? ""
        originalAddress = address
        addsSource = true
    }

    private func startRefreshAll() {
        let targets = enabledFeeds
        guard !targets.isEmpty else { return }
        refreshCount = 0
        refreshTotal = targets.count
        refreshingAll = true
        update = Task {
            for feed in targets {
                guard !Task.isCancelled else { break }
                refreshingID = feed.id
                _ = await model.refreshGuide(id: feed.id)
                model.loadGuideFeeds()
                refreshCount += 1
            }
            await updateDisplayedGroups()
            refreshingID = nil
            refreshingAll = false
        }
    }

    private func save() {
        let targetName = effectiveName
        let targetAddress = trimmedAddress
        let targetNamespace = trimmedNamespace
        let currentEditing = editing
        let currentPreview = model.guideReport ?? preview
        let subscriptionID = editingSubscription?.instance
        update = Task {
            if await model.addGuide(name: targetName, namespace: targetNamespace, address: targetAddress,
                                    replacing: currentEditing, preview: currentPreview, subscriptionID: subscriptionID) {
                await updateDisplayedGroups()
                if !Task.isCancelled { reset() }
            }
        }
    }

    private func reset() {
        let focusID = editing?.id
        let subscriptionSlot = editingSubscription?.slot
        addsSource = false
        changedSettingsInEditor = false
        editing = nil
        editingSubscription = nil
        preview = nil
        name = ""
        address = ""
        originalAddress = ""
        namespace = ""
        let target: RowFocus
        if let focusID {
            target = .card(focusID)
        } else if let subscriptionSlot {
            let feed = groups.subscriptions.first { $0.id == subscriptionSlot }?.feeds.first
            target = feed.map { .card($0.id) } ?? .subscription(subscriptionSlot)
        } else {
            target = .add
        }
        pendingFocus = target
    }
}

private struct GuideSubscriptionCardLabel: View {
    let name: String
    let status: String
    @Environment(\.isFocused) private var isFocused

    var body: some View {
        HStack(spacing: 14) {
            Text(verbatim: name)
                .font(AppTheme.Typography.secondaryTitle)
                .foregroundStyle(isFocused ? AppTheme.focusedForeground : AppTheme.primaryText)
                .lineLimit(1)
            Spacer(minLength: 8)
            Text(LocalizedStringKey(status))
                .font(AppTheme.Typography.rowDetail)
        }
        .foregroundStyle(isFocused ? AppTheme.focusedSecondaryForeground : AppTheme.secondaryText)
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity, minHeight: 72, alignment: .leading)
        .accessibilityElement(children: .combine)
    }
}

private struct GuideAddCardLabel: View {
    @Environment(\.isFocused) private var isFocused

    private var primaryColor: Color { isFocused ? AppTheme.focusedForeground : AppTheme.primaryText }
    private var secondaryColor: Color { isFocused ? AppTheme.focusedSecondaryForeground : AppTheme.secondaryText }

    var body: some View {
        HStack(spacing: 14) {
            Image(systemName: "plus.circle.fill")
                .font(.system(size: 24, weight: .semibold))
                .foregroundStyle(primaryColor)
            Text("Add Guide")
                .font(AppTheme.Typography.secondaryTitle)
                .foregroundStyle(primaryColor)
            Spacer(minLength: 12)
            Image(systemName: "chevron.right")
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(secondaryColor)
                .accessibilityHidden(true)
        }
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity, minHeight: 72, maxHeight: 72, alignment: .leading)
    }
}

private struct GuideFeedCardLabel: View {
    let feed: GuideFeed
    let refreshing: Bool
    @Environment(\.isFocused) private var isFocused
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var isHealthy: Bool { feed.enabled && !feed.failed && feed.airings > 0 }
    private var primaryColor: Color {
        if isFocused { return AppTheme.focusedForeground }
        return (isHealthy || refreshing) ? AppTheme.primaryText : AppTheme.secondaryText
    }
    private var secondaryColor: Color {
        if isFocused { return AppTheme.focusedSecondaryForeground }
        return AppTheme.secondaryText.opacity((isHealthy || refreshing) ? 0.88 : 0.72)
    }
    private var accentGreen: Color {
        colorScheme == .dark
            ? Color(red: 0.22, green: 0.80, blue: 0.48)
            : Color(red: 0.16, green: 0.68, blue: 0.38)
    }

    var body: some View {
        HStack(spacing: 16) {
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: feed.name)
                    .font(AppTheme.Typography.secondaryTitle)
                    .foregroundStyle(primaryColor)
                    .lineLimit(1)
                    .truncationMode(.tail)

                if refreshing {
                    Text("Refreshing")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(isFocused ? accentGreen : accentGreen.opacity(0.92))
                        .lineLimit(1)
                } else if !feed.enabled {
                    Text("Disabled")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(secondaryColor)
                        .lineLimit(1)
                }
            }
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)

            HStack(spacing: 8) {
                if refreshing {
                    SourcePulseDot(color: accentGreen, reduceMotion: reduceMotion)
                } else if isHealthy {
                    Circle()
                        .fill(isFocused ? accentGreen : accentGreen.opacity(0.92))
                        .frame(width: 9, height: 9)
                }
                Text("\(feed.airings) 条节目")
                    .font(AppTheme.Typography.rowTitleEmphasized)
                    .monospacedDigit()
                    .foregroundStyle((isHealthy || refreshing) && !isFocused ? accentGreen.opacity(0.95) : secondaryColor)
                    .lineLimit(1)
            }
        }
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity, minHeight: 72, maxHeight: 72, alignment: .leading)
        .background {
            let shape = RoundedRectangle(cornerRadius: AppTheme.Layout.cardCornerRadius, style: .continuous)
            if refreshing {
                SourceRefreshingWave(color: accentGreen, focused: isFocused, reduceMotion: reduceMotion)
                    .clipShape(shape)
            } else if isHealthy {
                LinearGradient(
                    stops: [
                        .init(color: .clear, location: 0.0),
                        .init(color: accentGreen.opacity(isFocused ? 0.04 : 0.06), location: 0.52),
                        .init(color: accentGreen.opacity(isFocused ? 0.14 : 0.24), location: 1.0)
                    ],
                    startPoint: .leading,
                    endPoint: .trailing
                )
                .clipShape(shape)
            }
        }
    }
}
