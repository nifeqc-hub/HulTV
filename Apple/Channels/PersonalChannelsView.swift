import SwiftUI

struct PersonalChannelsView: View {
    let model: LibraryModel
    let select: (Channel) -> Void
    let close: () -> Void

    @State private var name = ""
    @State private var expanded: String?
    @State private var rename = ""
    @State private var removal: String?
    @State private var managedFavourite: String?
    @State private var editingGroups = false
    @State private var viewingSelected = false

    private struct Folder: Hashable, Sendable {
        let name: String
        let region: String?
        var title: String {
            [region, name.isEmpty ? nil : name].compactMap { $0 }.reduce(into: [String]()) {
                if !$0.contains($1) { $0.append($1) }
            }.joined(separator: " · ")
        }
    }

    private enum Column: Int, Hashable { case category = 0, folder = 1, channel = 2 }
    private enum Focus: Hashable {
        case selectedEntry
        case category(String)
        case folder(Folder)
        case channel(String)
        case groups, newGroup, member(String), favourite(String), selectedChoice(String)
    }

    @State private var activeColumn: Column = .category
    @State private var activeCategory: String?
    @State private var activeFolder: Folder?
    @State private var selectionIndex: SelectionIndex?
    @State private var packTabs: [PackSelectionTab] = []
    @State private var packCategories: [PackChannelCategory] = []
    @State private var activePackId: String = ""
    @State private var packTotalCount = 0
    @State private var packVisibleCount = 0
    @FocusState private var focus: Focus?

    private var isPackMode: Bool { !packTabs.isEmpty && !packCategories.isEmpty }

    private var activePackCategory: PackChannelCategory? {
        if let cat = activeCategory, let hit = packCategories.first(where: { $0.name == cat }) { return hit }
        return packCategories.first
    }

    private var activePackFolders: [PackChannelFolder] {
        activePackCategory?.folders ?? []
    }

    private var activePackFolder: PackChannelFolder? {
        let folders = activePackFolders
        if let f = activeFolder, let hit = folders.first(where: { $0.name == f.name }) { return hit }
        return folders.first
    }

    private var activePackChannels: [PackChannelEntry] {
        activePackFolder?.channels ?? []
    }

    private struct SelectionIndex: Sendable {
        let names: [String]
        let categories: [String: [Channel]]
        let orderedFolders: [String: [(Folder, [Channel])]]

        nonisolated init(_ channels: [Channel]) {
            let groups = Dictionary(grouping: channels) { $0.category ?? "" }
            categories = groups
            orderedFolders = groups.mapValues { rows in
                Dictionary(grouping: rows) { Folder(name: $0.folder ?? "", region: $0.folder_region) }
                    .sorted { lhs, rhs in
                        let order = lhs.key.title.localizedStandardCompare(rhs.key.title)
                        if order == .orderedSame {
                            return (lhs.key.region ?? "", lhs.key.name) < (rhs.key.region ?? "", rhs.key.name)
                        }
                        return order == .orderedAscending
                    }
            }
            names = groups.keys.sorted { lhs, rhs in
                if lhs.isEmpty != rhs.isEmpty { return !lhs.isEmpty }
                return lhs.localizedStandardCompare(rhs) == .orderedAscending
            }
        }
    }

    private var selectedChannels: [Channel] {
        model.personal.favorites.compactMap { model.channelIndex[$0] }
    }

    private var currentFolders: [(Folder, [Channel])] {
        guard let cat = activeCategory ?? selectionIndex?.names.first else { return [] }
        return selectionIndex?.orderedFolders[cat] ?? []
    }

    private var currentChannels: [Channel] {
        let folders = currentFolders
        if let folder = activeFolder, let hit = folders.first(where: { $0.0 == folder }) {
            return hit.1
        }
        return folders.first?.1 ?? []
    }

    private var currentFolderTitle: String {
        if isPackMode {
            let name = activePackFolder?.name ?? ""
            return name.isEmpty ? String(localized: "Uncategorised", bundle: InterfaceLanguage.bundle) : name
        }
        let f = activeFolder ?? currentFolders.first?.0
        guard let f else { return "" }
        return f.title.isEmpty ? String(localized: "Uncategorised", bundle: InterfaceLanguage.bundle) : f.title
    }

    private var currentCategoryTitle: String {
        if isPackMode {
            let name = activePackCategory?.name ?? ""
            return name.isEmpty ? String(localized: "Uncategorised", bundle: InterfaceLanguage.bundle) : name
        }
        guard let cat = activeCategory ?? selectionIndex?.names.first else { return "" }
        return cat.isEmpty ? String(localized: "Uncategorised", bundle: InterfaceLanguage.bundle) : cat
    }

    var body: some View {
        let saved = Set(model.personal.favorites)
        return VStack(alignment: .leading, spacing: 14) {
            header(savedCount: selectedChannels.count)
            if !editingGroups && !viewingSelected && !packTabs.isEmpty {
                ScrollView(.horizontal) {
                    HStack(spacing: 10) {
                        ForEach(packTabs) { tab in
                            let current = tab.id == activePackId
                            Button {
                                loadPackTab(tab.id)
                            } label: {
                                HStack(spacing: 6) {
                                    Text(verbatim: tab.name)
                                        .font(.system(size: 19, weight: current ? .semibold : .regular))
                                    if let hidden = tab.hidden_count, hidden > 0 {
                                        Text("已隐藏 \(hidden)")
                                            .font(.system(size: 15, weight: .medium))
                                            .foregroundStyle(Color(red: 0.96, green: 0.65, blue: 0.14))
                                    }
                                }
                                .padding(.horizontal, 16)
                                .padding(.vertical, 7)
                            }
                            .buttonStyle(TVPillButtonStyle(isSelected: current))
                        }
                    }
                }
                .scrollIndicators(.hidden)
            }
            if editingGroups {
                groupEditor
            } else if viewingSelected {
                selectedList(saved: saved)
            } else if isPackMode {
                packSlidingStage()
            } else if let index = selectionIndex {
                slidingStage(index: index, saved: saved)
            } else {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .task(id: model.channelRevision) {
            let revision = model.channelRevision
            let channels = model.channels
            let prepared = await Task.detached(priority: .utility) { SelectionIndex(channels) }.value
            guard !Task.isCancelled, model.channelRevision == revision else { return }
            selectionIndex = prepared
            if activeCategory == nil || prepared.categories[activeCategory!] == nil {
                activeCategory = prepared.names.first
            }
            syncFolderForCategory()
            if !editingGroups && !viewingSelected && focus == nil {
                await Task.yield()
                focus = activeCategory.map(Focus.category) ?? .selectedEntry
            }
        }
        .onChange(of: focus) { _, next in
            switch next {
            case .selectedEntry:
                activeColumn = .category
            case .category(let cat):
                activeColumn = .category
                if activeCategory != cat {
                    activeCategory = cat
                    syncFolderForCategory()
                }
            case .folder(let folder):
                activeColumn = .folder
                activeFolder = folder
            case .channel:
                activeColumn = .channel
            default:
                break
            }
        }
        .onMoveCommand { direction in
            guard !editingGroups else { return }
            if viewingSelected {
                if direction == .left { exitSelectedView() }
                return
            }
            switch direction {
            case .right:
                stepRight()
            case .left:
                stepLeft(allowExit: false)
            default:
                break
            }
        }
        .task {
            loadPackTab(activePackId.isEmpty ? nil : activePackId)
        }
        .onExitCommand {
            if editingGroups {
                editingGroups = false
                expanded = nil
                managedFavourite = nil
                Task { @MainActor in await Task.yield(); focus = .groups }
            } else if viewingSelected {
                exitSelectedView()
            } else {
                stepLeft(allowExit: true)
            }
        }
        .alert("Delete Group", isPresented: Binding(
            get: { removal != nil }, set: { if !$0 { removal = nil } }
        )) {
            Button("Cancel", role: .cancel) { removal = nil }
            Button("Delete", role: .destructive) {
                if let removal {
                    model.action(["kind": "removeGroup", "name": removal])
                    expanded = nil
                }
                removal = nil
            }
        }
    }

    // MARK: - Header & Breadcrumbs

    private func loadPackTab(_ packId: String?) {
        var fields: [String: Any] = ["kind": "packChannelSelection"]
        if let packId { fields["pack_id"] = packId }
        guard let reply = try? model.request(fields) else { return }
        packTabs = reply.packs ?? []
        activePackId = reply.active_pack ?? packId ?? ""
        packTotalCount = reply.total ?? 0
        packVisibleCount = reply.visible_count ?? 0
        packCategories = reply.categories ?? []
        if isPackMode {
            if activeCategory == nil || !packCategories.contains(where: { $0.name == activeCategory }) {
                activeCategory = packCategories.first?.name
            }
            syncFolderForCategory()
            if !editingGroups && !viewingSelected && focus == nil {
                Task { @MainActor in
                    await Task.yield()
                    focus = activeCategory.map(Focus.category) ?? .selectedEntry
                }
            }
        }
    }

    private func setPackChannelVisibility(keys: [String], visible: Bool) {
        guard !keys.isEmpty else { return }
        model.action([
            "kind": "setPackChannelVisibility",
            "pack_id": activePackId,
            "keys": keys,
            "visible": visible,
        ])
        loadPackTab(activePackId)
    }

    private func header(savedCount: Int) -> some View {
        HStack(alignment: .center, spacing: 14) {
            if editingGroups {
                TVPanelHeader(title: "Edit Groups", systemImage: "folder")
            } else if viewingSelected {
                TVPanelHeader(title: "Selected Channels", systemImage: "checkmark.circle.fill")
            } else {
                HStack(spacing: 10) {
                    Image(systemName: "tv")
                        .font(.system(size: 24, weight: .semibold))
                        .foregroundStyle(Color(red: 0.16, green: 0.78, blue: 0.55))
                    Text("Channel Selection")
                        .font(AppTheme.Typography.primaryTitle)
                        .foregroundStyle(activeColumn == .category ? .primary : .secondary)
                    if !currentCategoryTitle.isEmpty {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(.tertiary)
                        Text(verbatim: currentCategoryTitle)
                            .font(AppTheme.Typography.secondaryTitle)
                            .foregroundStyle(activeColumn == .folder ? .primary : .secondary)
                            .lineLimit(1)
                    }
                    if activeColumn == .channel && !currentFolderTitle.isEmpty {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(.tertiary)
                        Text(verbatim: currentFolderTitle)
                            .font(AppTheme.Typography.secondaryTitle)
                            .foregroundStyle(.primary)
                            .lineLimit(1)
                    }
                }
            }
            Spacer(minLength: 12)
            if !editingGroups {
                HStack(spacing: 6) {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(Color(red: 0.16, green: 0.78, blue: 0.55))
                    Text(isPackMode && !viewingSelected ? "\(packVisibleCount)/\(packTotalCount)" : "\(savedCount)")
                        .monospacedDigit()
                        .fontWeight(.semibold)
                }
                .font(AppTheme.Typography.rowDetail)
                .padding(.horizontal, 14)
                .padding(.vertical, 6)
                .background(Color(red: 0.16, green: 0.78, blue: 0.55).opacity(0.16), in: Capsule())

                Text(verbatim: String(localized: isPackMode ? "personal.stage_hint_pack" : "personal.stage_hint_select", bundle: InterfaceLanguage.bundle))
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(.secondary)
            }
        }
    }

    // MARK: - Per-Pack 2-Column Sliding Stage + Blurred Peek 3rd Column

    private func packSlidingStage() -> some View {
        let folders = activePackFolders
        let channels = activePackChannels

        return GeometryReader { proxy in
            let total = max(1, proxy.size.width)
            let gap: CGFloat = 18
            let show1 = activeColumn != .channel
            let show3 = activeColumn != .category
            let visibleCount = (show1 ? 1 : 0) + 1 + (show3 ? 1 : 0)
            let usable = max(1, total - gap * CGFloat(max(0, visibleCount - 1)))
            let w1: CGFloat = activeColumn == .category ? usable * 0.68 : (activeColumn == .folder ? usable * 0.18 : 0)
            let w2: CGFloat = activeColumn == .category ? usable * 0.32 : (activeColumn == .folder ? usable * 0.64 : usable * 0.26)
            let w3: CGFloat = activeColumn == .channel ? usable * 0.74 : (activeColumn == .folder ? usable * 0.18 : 0)

            HStack(alignment: .top, spacing: gap) {
                if show1 {
                    columnContainer(
                        title: "Level 1 · Regions/Categories",
                        focused: activeColumn == .category,
                        peeking: activeColumn != .category,
                        peekLeadingEdge: false
                    ) {
                        ScrollView {
                            LazyVStack(spacing: 8) {
                                Button {
                                    viewingSelected = true
                                    Task { @MainActor in
                                        await Task.yield()
                                        focus = selectedChannels.first.map { .selectedChoice($0.id) } ?? .groups
                                    }
                                } label: {
                                    SelectionCatalogueLabel(
                                        title: "Selected Channels",
                                        detail: "\(selectedChannels.count)",
                                        icon: "checkmark.circle",
                                        mark: selectedChannels.isEmpty ? .none : .all,
                                        compact: activeColumn != .category
                                    )
                                }
                                .buttonStyle(TVMenuRowButtonStyle())
                                .focused($focus, equals: .selectedEntry)
                                .id(Focus.selectedEntry)

                                ForEach(packCategories) { category in
                                    let allChannels = (category.folders ?? []).flatMap(\.channels)
                                    let visible = allChannels.reduce(0) { $0 + ($1.visible ? 1 : 0) }
                                    let state = mark(visible, total: allChannels.count)
                                    Button {
                                        setPackChannelVisibility(keys: allChannels.map(\.key), visible: state != .all)
                                    } label: {
                                        SelectionCatalogueLabel(
                                            title: LocalizedStringKey(category.name.isEmpty ? "Uncategorised" : category.name),
                                            detail: "\(visible)/\(allChannels.count)",
                                            icon: "folder",
                                            mark: state,
                                            isCurrentPath: activeCategory == category.name,
                                            compact: activeColumn != .category
                                        )
                                    }
                                    .buttonStyle(TVMenuRowButtonStyle())
                                    .focused($focus, equals: .category(category.name))
                                    .id(Focus.category(category.name))
                                }
                            }
                            .padding(8)
                        }
                        .scrollIndicators(.hidden)
                    }
                    .frame(width: w1)
                    .focusSection()
                    .disabled(activeColumn != .category)
                }

                columnContainer(
                    title: "Level 2 · Groups",
                    focused: activeColumn == .folder,
                    peeking: activeColumn != .folder,
                    peekLeadingEdge: activeColumn == .category
                ) {
                    ScrollView {
                        LazyVStack(spacing: 8) {
                            ForEach(folders) { folder in
                                let visible = folder.channels.reduce(0) { $0 + ($1.visible ? 1 : 0) }
                                let state = mark(visible, total: folder.channels.count)
                                let folderKey = Folder(name: folder.name, region: nil)
                                Button {
                                    setPackChannelVisibility(keys: folder.channels.map(\.key), visible: state != .all)
                                } label: {
                                    SelectionCatalogueLabel(
                                        title: LocalizedStringKey(folder.name.isEmpty ? "Uncategorised" : folder.name),
                                        detail: "\(visible)/\(folder.channels.count)",
                                        icon: "square.grid.2x2",
                                        mark: state,
                                        isCurrentPath: activeFolder == folderKey,
                                        compact: activeColumn != .folder
                                    )
                                }
                                .buttonStyle(TVMenuRowButtonStyle())
                                .focused($focus, equals: .folder(folderKey))
                                .id(Focus.folder(folderKey))
                            }
                        }
                        .padding(8)
                    }
                    .scrollIndicators(.hidden)
                    .id(activeCategory ?? "")
                }
                .frame(width: w2)
                .focusSection()
                .disabled(activeColumn != .folder)

                if show3 {
                    columnContainer(
                        title: "Level 3 · Channels",
                        focused: activeColumn == .channel,
                        peeking: activeColumn != .channel,
                        peekLeadingEdge: true
                    ) {
                        ScrollView {
                            LazyVStack(spacing: 8) {
                                ForEach(channels) { entry in
                                    Button {
                                        setPackChannelVisibility(keys: [entry.key], visible: !entry.visible)
                                    } label: {
                                        SelectionCatalogueLabel(
                                            title: LocalizedStringKey(entry.name),
                                            checked: entry.visible,
                                            compact: activeColumn != .channel
                                        )
                                    }
                                    .buttonStyle(TVMenuRowButtonStyle(isSelected: entry.visible))
                                    .accessibilityAddTraits(entry.visible ? .isSelected : [])
                                    .focused($focus, equals: .channel(entry.key))
                                    .id(Focus.channel(entry.key))
                                }
                            }
                            .padding(8)
                        }
                        .scrollIndicators(.hidden)
                        .id(activeFolder)
                    }
                    .frame(width: w3)
                    .focusSection()
                    .disabled(activeColumn != .channel)
                }
            }
            .animation(.spring(response: 0.34, dampingFraction: 0.88), value: activeColumn)
        }
    }

    // MARK: - 2-Column Sliding Stage + Blurred Peek 3rd Column

    private func slidingStage(index: SelectionIndex, saved: Set<String>) -> some View {
        let shifted = activeColumn == .channel
        let selectedByCat = Dictionary(grouping: selectedChannels) { $0.category ?? "" }.mapValues(\.count)
        let folders = currentFolders
        let channels = currentChannels

        return GeometryReader { proxy in
            let total = max(1, proxy.size.width)
            let gap: CGFloat = 18
            let usable = max(1, total - gap * 2)
            let w1 = usable * (shifted ? 0.14 : 0.34)
            let w2 = usable * (shifted ? 0.34 : 0.52)
            let w3 = usable * (shifted ? 0.52 : 0.14)

            HStack(alignment: .top, spacing: gap) {
                // Column 1: Categories (34% active, or 14% blurred left peek when viewing channels)
                columnContainer(
                    title: "Level 1 · Categories",
                    focused: activeColumn == .category,
                    peeking: shifted,
                    peekLeadingEdge: false
                ) {
                    ScrollViewReader { scrollProxy in
                        ScrollView {
                            LazyVStack(spacing: 8) {
                                Button {
                                    viewingSelected = true
                                    Task { @MainActor in
                                        await Task.yield()
                                        focus = selectedChannels.first.map { .selectedChoice($0.id) } ?? .groups
                                    }
                                } label: {
                                    SelectionCatalogueLabel(
                                        title: "Selected Channels",
                                        detail: "\(selectedChannels.count)",
                                        icon: "checkmark.circle",
                                        mark: selectedChannels.isEmpty ? .none : .all,
                                        compact: shifted
                                    )
                                }
                                .buttonStyle(TVMenuRowButtonStyle())
                                .focused($focus, equals: .selectedEntry)
                                .id(Focus.selectedEntry)

                                ForEach(index.names, id: \.self) { category in
                                    let rows = index.categories[category] ?? []
                                    let chosen = selectedByCat[category] ?? 0
                                    let state = mark(chosen, total: rows.count)
                                    Button {
                                        guard !rows.isEmpty else { return }
                                        model.action(["kind": "favoriteBatch", "ids": rows.map(\.id), "enabled": state != .all])
                                    } label: {
                                        SelectionCatalogueLabel(
                                            title: LocalizedStringKey(category.isEmpty ? "Uncategorised" : category),
                                            detail: "\(chosen)/\(rows.count)",
                                            icon: "folder",
                                            mark: state,
                                            isCurrentPath: activeCategory == category,
                                            compact: shifted
                                        )
                                    }
                                    .buttonStyle(TVMenuRowButtonStyle())
                                    .focused($focus, equals: .category(category))
                                    .id(Focus.category(category))
                                }
                            }
                            .padding(8)
                        }
                        .scrollIndicators(.hidden)
                    }
                }
                .frame(width: w1)
                .focusSection()
                .disabled(shifted)

                // Column 2: Folders (52% when in L1/L2, 34% when in L3)
                columnContainer(
                    title: "Level 2 · Groups",
                    focused: activeColumn == .folder,
                    peeking: false,
                    peekLeadingEdge: false
                ) {
                    ScrollViewReader { scrollProxy in
                        ScrollView {
                            LazyVStack(spacing: 8) {
                                ForEach(folders, id: \.0) { folder, rows in
                                    let chosen = rows.reduce(0) { $0 + (saved.contains($1.id) ? 1 : 0) }
                                    let state = mark(chosen, total: rows.count)
                                    Button {
                                        guard !rows.isEmpty else { return }
                                        model.action(["kind": "favoriteBatch", "ids": rows.map(\.id), "enabled": state != .all])
                                    } label: {
                                        SelectionCatalogueLabel(
                                            title: LocalizedStringKey(folder.title.isEmpty ? "Uncategorised" : folder.title),
                                            detail: "\(chosen)/\(rows.count)",
                                            icon: "square.grid.2x2",
                                            mark: state,
                                            isCurrentPath: activeFolder == folder,
                                            compact: false
                                        )
                                    }
                                    .buttonStyle(TVMenuRowButtonStyle())
                                    .focused($focus, equals: .folder(folder))
                                    .id(Focus.folder(folder))
                                }
                            }
                            .padding(8)
                        }
                        .scrollIndicators(.hidden)
                        .id(activeCategory ?? "")
                    }
                }
                .frame(width: w2)
                .focusSection()

                // Column 3: Channels (14% blurred right peek when in L1/L2, 52% active when in L3)
                columnContainer(
                    title: "Level 3 · Channels",
                    focused: activeColumn == .channel,
                    peeking: !shifted,
                    peekLeadingEdge: true
                ) {
                    ScrollViewReader { scrollProxy in
                        ScrollView {
                            LazyVStack(spacing: 8) {
                                ForEach(channels) { channel in
                                    let checked = saved.contains(channel.id)
                                    Button {
                                        model.action(["kind": "favorite", "id": channel.id, "enabled": !checked])
                                    } label: {
                                        SelectionCatalogueLabel(
                                            title: LocalizedStringKey(channel.displayName),
                                            checked: checked,
                                            compact: !shifted
                                        )
                                    }
                                    .buttonStyle(TVMenuRowButtonStyle(isSelected: checked))
                                    .accessibilityAddTraits(checked ? .isSelected : [])
                                    .focused($focus, equals: .channel(channel.id))
                                    .id(Focus.channel(channel.id))
                                }
                            }
                            .padding(8)
                        }
                        .scrollIndicators(.hidden)
                        .id(activeFolder)
                    }
                }
                .frame(width: w3)
                .focusSection()
                .disabled(!shifted)
            }
            .animation(.spring(response: 0.34, dampingFraction: 0.88), value: shifted)
        }
    }

    @ViewBuilder
    private func columnContainer<Content: View>(
        title: String,
        focused: Bool,
        peeking: Bool,
        peekLeadingEdge: Bool,
        @ViewBuilder content: () -> Content
    ) -> some View {
        let base = VStack(alignment: .leading, spacing: 10) {
            if !peeking {
                HStack(spacing: 8) {
                    Circle()
                        .fill(focused ? Color(red: 0.16, green: 0.78, blue: 0.55) : Color.secondary.opacity(0.35))
                        .frame(width: 8, height: 8)
                    Text(verbatim: title)
                        .font(AppTheme.Typography.sectionTitle)
                        .foregroundStyle(focused ? .primary : .secondary)
                        .lineLimit(1)
                }
                .padding(.horizontal, 12)
            } else {
                Text(verbatim: title)
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .padding(.horizontal, 8)
            }
            content()
        }
        .padding(.vertical, 10)
        .background(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .fill(focused ? Color.white.opacity(0.06) : Color.white.opacity(0.025))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .strokeBorder(focused ? Color.white.opacity(0.14) : Color.white.opacity(0.05), lineWidth: 1)
        )

        if peeking {
            base
                .blur(radius: 2.5)
                .mask(
                    LinearGradient(
                        colors: peekLeadingEdge
                            ? [Color.white.opacity(0.62), Color.white.opacity(0.18), Color.clear]
                            : [Color.clear, Color.white.opacity(0.18), Color.white.opacity(0.62)],
                        startPoint: .leading,
                        endPoint: .trailing
                    )
                )
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        } else {
            base.opacity(focused ? 1.0 : 0.78)
        }
    }

    // MARK: - Navigation Helpers

    private func syncFolderForCategory() {
        if isPackMode {
            let folders = activePackFolders
            if let f = activeFolder, folders.contains(where: { $0.name == f.name }) { return }
            activeFolder = folders.first.map { Folder(name: $0.name, region: nil) }
            return
        }
        let folders = currentFolders
        if let f = activeFolder, folders.contains(where: { $0.0 == f }) { return }
        activeFolder = folders.first?.0
    }

    private func stepRight() {
        switch activeColumn {
        case .category:
            if focus == .selectedEntry {
                viewingSelected = true
                Task { @MainActor in
                    await Task.yield()
                    focus = selectedChannels.first.map { .selectedChoice($0.id) } ?? .groups
                }
                return
            }
            syncFolderForCategory()
            let target: Folder? = isPackMode
                ? (activeFolder ?? activePackFolders.first.map { Folder(name: $0.name, region: nil) })
                : (activeFolder ?? currentFolders.first?.0)
            if let target {
                activeColumn = .folder
                Task { @MainActor in
                    await Task.yield()
                    focus = .folder(target)
                }
            }
        case .folder:
            let firstId: String? = isPackMode ? activePackChannels.first?.key : currentChannels.first?.id
            if let firstId {
                activeColumn = .channel
                Task { @MainActor in
                    await Task.yield()
                    focus = .channel(firstId)
                }
            }
        case .channel:
            break
        }
    }

    private func stepLeft(allowExit: Bool) {
        switch activeColumn {
        case .channel:
            activeColumn = .folder
            let target: Folder? = isPackMode
                ? (activeFolder ?? activePackFolders.first.map { Folder(name: $0.name, region: nil) })
                : (activeFolder ?? currentFolders.first?.0)
            Task { @MainActor in
                await Task.yield()
                focus = target.map(Focus.folder) ?? activeCategory.map(Focus.category)
            }
        case .folder:
            activeColumn = .category
            let target = activeCategory ?? (isPackMode ? packCategories.first?.name : selectionIndex?.names.first)
            Task { @MainActor in
                await Task.yield()
                focus = target.map(Focus.category) ?? .selectedEntry
            }
        case .category:
            if allowExit { close() }
        }
    }

    private func exitSelectedView() {
        viewingSelected = false
        activeColumn = .category
        Task { @MainActor in
            await Task.yield()
            focus = .selectedEntry
        }
    }

    private func mark(_ count: Int, total: Int) -> CatalogueMark {
        count == 0 ? .none : count == total ? .all : .partial
    }

    // MARK: - Selected Channels & Custom Groups

    private func selectedList(saved: Set<String>) -> some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                Button {
                    editingGroups = true
                    Task { @MainActor in await Task.yield(); focus = .newGroup }
                } label: {
                    TVMenuRowLabel(title: "Edit Groups", systemImage: "folder", disclosure: true)
                }
                .buttonStyle(TVMenuRowButtonStyle())
                .focused($focus, equals: .groups)

                if selectedChannels.isEmpty {
                    TVNoticeBanner(message: "personal.channels.empty")
                }
                ForEach(selectedChannels) { channel in
                    let checked = saved.contains(channel.id)
                    Button {
                        let list = selectedChannels
                        let idx = list.firstIndex(where: { $0.id == channel.id }) ?? 0
                        let next = list.dropFirst(idx + 1).first ?? list.prefix(idx).last
                        model.action(["kind": "favorite", "id": channel.id, "enabled": !checked])
                        Task { @MainActor in
                            await Task.yield()
                            focus = next.map { .selectedChoice($0.id) } ?? .groups
                        }
                    } label: {
                        SelectionCatalogueLabel(title: LocalizedStringKey(channel.displayName), checked: checked)
                    }
                    .buttonStyle(TVMenuRowButtonStyle(isSelected: checked))
                    .focused($focus, equals: .selectedChoice(channel.id))
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
        }
        .scrollIndicators(.hidden)
    }

    private var groupEditor: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                TextField("New Group Name", text: $name)
                    .font(AppTheme.Typography.rowTitle)
                    .focused($focus, equals: .newGroup)
                Button("Create Group") {
                    model.action(["kind": "createGroup", "name": name])
                    if model.notice == nil { name = "" }
                }
                .buttonStyle(TVPillButtonStyle(isSelected: true))
                .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                if let notice = model.notice { TVNoticeBanner(message: LocalizedStringKey(notice)) }
                if !selectedChannels.isEmpty {
                    TVSectionHeader("Favourites")
                    ForEach(selectedChannels) { channel in
                        Button { managedFavourite = managedFavourite == channel.id ? nil : channel.id } label: {
                            TVDynamicRowLabel(title: channel.displayName, disclosure: managedFavourite != channel.id)
                        }
                        .buttonStyle(TVMenuRowButtonStyle())
                        .focused($focus, equals: .favourite(channel.id))
                        if managedFavourite == channel.id {
                            AdaptiveActions {
                                Button("Watch") { select(channel) }.buttonStyle(TVPillButtonStyle())
                                Button("Move Up") { moveFavourite(channel.id, up: true) }.buttonStyle(TVPillButtonStyle())
                                    .disabled(selectedChannels.first?.id == channel.id)
                                Button("Move Down") { moveFavourite(channel.id, up: false) }.buttonStyle(TVPillButtonStyle())
                                    .disabled(selectedChannels.last?.id == channel.id)
                            }
                        }
                    }
                }
                ForEach(model.personal.groups) { group in
                    VStack(alignment: .leading, spacing: 10) {
                        let isExpanded = expanded == group.name
                        Button {
                            expanded = isExpanded ? nil : group.name
                            rename = group.name
                        } label: {
                            TVDynamicRowLabel(title: group.name, active: isExpanded, disclosure: !isExpanded)
                        }
                        .buttonStyle(TVMenuRowButtonStyle(isSelected: isExpanded))
                        if isExpanded {
                            ForEach(group.channels, id: \.self) { id in
                                if let channel = model.channelIndex[id] {
                                    Button { select(channel) } label: {
                                        TVDynamicRowLabel(title: channel.displayName, playing: model.selection?.id == id)
                                    }
                                    .buttonStyle(TVMenuRowButtonStyle())
                                    .focused($focus, equals: .member(id))
                                }
                            }
                            TextField("Edit Group Name", text: $rename).font(AppTheme.Typography.rowTitle)
                            AdaptiveActions {
                                Button("Save Name") {
                                    model.action(["kind": "renameGroup", "from": group.name, "to": rename])
                                    if model.notice == nil { expanded = rename.trimmingCharacters(in: .whitespacesAndNewlines) }
                                }
                                .buttonStyle(TVPillButtonStyle(isSelected: true))
                                Button("Delete Group") { removal = group.name }
                                    .buttonStyle(TVPillButtonStyle(isDestructive: true))
                            }
                        }
                    }
                    .padding(12)
                    .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
        }
        .scrollIndicators(.hidden)
    }

    private func moveFavourite(_ id: String, up: Bool) {
        model.action(["kind": "moveFavorite", "id": id, "up": up])
        Task { @MainActor in await Task.yield(); focus = .favourite(id) }
    }
}

enum CatalogueMark {
    case none, partial, all
    var icon: String {
        switch self {
        case .none: "square"
        case .partial: "minus.square.fill"
        case .all: "checkmark.square.fill"
        }
    }
    var label: LocalizedStringKey {
        switch self {
        case .none: "Not selected"
        case .partial: "Partially selected"
        case .all: "All selected"
        }
    }
}

struct SelectionCatalogueLabel: View {
    let title: LocalizedStringKey
    var detail: String?
    var icon: String?
    var checked: Bool?
    var mark: CatalogueMark?
    var isCurrentPath = false
    var compact = false
    @Environment(\.isFocused) private var focused
    @Environment(\.colorScheme) private var colorScheme

    private var effectiveMark: CatalogueMark? {
        if let mark { return mark }
        if let checked { return checked ? .all : .none }
        return nil
    }

    private var stateColor: Color {
        switch effectiveMark {
        case .some(.all): Color(red: 0.16, green: 0.78, blue: 0.55)
        case .some(.partial): Color(red: 0.96, green: 0.65, blue: 0.14)
        case .some(.none), .none: .secondary
        }
    }

    private var rowTint: Color {
        if focused { return .clear }
        switch effectiveMark {
        case .some(.all): return Color(red: 0.16, green: 0.78, blue: 0.55).opacity(isCurrentPath ? 0.24 : 0.15)
        case .some(.partial): return Color(red: 0.96, green: 0.65, blue: 0.14).opacity(isCurrentPath ? 0.24 : 0.15)
        case .some(.none), .none: return isCurrentPath ? Color.white.opacity(0.08) : .clear
        }
    }

    private var iconColor: Color {
        if effectiveMark == .all || effectiveMark == .partial { return stateColor }
        return focused ? Color(red: 0.03, green: 0.31, blue: 0.39)
            : (colorScheme == .dark ? Color(red: 0.46, green: 0.74, blue: 0.97) : .blue)
    }

    var body: some View {
        HStack(spacing: compact ? 8 : 12) {
            if effectiveMark == .all || effectiveMark == .partial {
                RoundedRectangle(cornerRadius: 2, style: .continuous)
                    .fill(stateColor)
                    .frame(width: 4, height: 26)
            }
            if let icon, !compact {
                Image(systemName: icon)
                    .frame(width: 24)
                    .foregroundStyle(iconColor)
                    .accessibilityHidden(true)
            }
            Text(title)
                .font(AppTheme.Typography.rowTitle)
                .lineLimit(1)
                .layoutPriority(1)
            if !compact {
                Spacer(minLength: 8)
                if let detail {
                    Text(verbatim: detail)
                        .font(AppTheme.Typography.rowDetail)
                        .monospacedDigit()
                        .foregroundStyle(effectiveMark == .all || effectiveMark == .partial ? stateColor : .secondary)
                }
                if let mark {
                    Image(systemName: mark.icon)
                        .foregroundStyle(mark == .none ? .secondary : stateColor)
                        .accessibilityLabel(Text(mark.label))
                }
                if let checked {
                    Image(systemName: checked ? "checkmark.circle.fill" : "circle")
                        .foregroundStyle(checked ? stateColor : .secondary)
                        .accessibilityHidden(true)
                } else if icon != nil {
                    Image(systemName: "chevron.right")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(effectiveMark == .all || effectiveMark == .partial ? stateColor : .secondary)
                        .accessibilityHidden(true)
                }
            }
        }
        .padding(.horizontal, compact ? 10 : 14)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, minHeight: AppTheme.Layout.rowHeight, alignment: .leading)
        .background(rowTint, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }
}

extension SelectionCatalogueLabel {
    init(title: LocalizedStringKey, count: Int?, icon: String? = nil, mark: CatalogueMark? = nil) {
        self.init(title: title, detail: count.map(String.init), icon: icon, mark: mark)
    }
}
