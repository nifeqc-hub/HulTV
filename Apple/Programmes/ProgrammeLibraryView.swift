import SwiftUI

struct ProgrammeSelectionView: View {
    let model: LibraryModel
    var openManagement: (() -> Void)? = nil
    let close: () -> Void

    private enum Directory: Hashable { case selected, category(String) }
    private enum Focus: Hashable { case directory(Directory), row(String), previous, next, retry }
    @State private var activeDirectory: Directory = .selected
    @State private var packTabs: [PackSelectionTab] = []
    @State private var packCategories: [PackChannelCategory] = []
    @State private var packTotalCount = 0
    @State private var packVisibleCount = 0
    @State private var activePackId: String = ""
    @State private var catalogue: ProgrammeLibrary?
    @State private var page: ProgrammeLibrary?
    @State private var offset = 0
    @State private var task: Task<Void, Never>?
    @State private var modifying = false
    @State private var error: String?
    @FocusState private var focus: Focus?

    private var isPackMode: Bool { !packTabs.isEmpty }

    private var activePackCategory: PackChannelCategory? {
        if case .category(let name) = activeDirectory,
           let hit = packCategories.first(where: { $0.name == name }) {
            return hit
        }
        return packCategories.first
    }

    private var activePackItems: [PackProgrammeItem] {
        activePackCategory?.items ?? []
    }

    private func mark(_ visible: Int, total: Int) -> CatalogueMark {
        visible == 0 ? .none : visible == total ? .all : .partial
    }

    private var sortedCategories: [ProgrammeLibrary.Category] {
        (catalogue?.categories ?? []).sorted {
            if $0.name.isEmpty != $1.name.isEmpty { return !$0.name.isEmpty }
            return $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
    }

    private var activeCategoryTitle: String {
        switch activeDirectory {
        case .selected: return "Selected Programmes"
        case .category(let name): return name.isEmpty ? "Uncategorised" : name
        }
    }

    private var inProgrammeColumn: Bool {
        switch focus {
        case .row, .previous, .next: return true
        default: return false
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 8) {
                        Image(systemName: "star.square")
                            .foregroundStyle(Color(red: 0.16, green: 0.78, blue: 0.55))
                        Text("Programme Selection")
                            .font(AppTheme.Typography.primaryTitle)
                        Text("›")
                            .foregroundStyle(.secondary)
                        Text(verbatim: activeCategoryTitle)
                            .font(AppTheme.Typography.rowTitle)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Text(verbatim: "Showing matched programmes · Check to include in the right-key schedule")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 12)
                if isPackMode, packTotalCount > 0 {
                    Text("\(packVisibleCount)/\(packTotalCount)")
                        .font(.system(size: 19, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(Color(red: 0.16, green: 0.78, blue: 0.55))
                        .padding(.horizontal, 14)
                        .padding(.vertical, 5)
                        .background(Color(red: 0.16, green: 0.78, blue: 0.55).opacity(0.16), in: Capsule())
                } else if let total = page?.total, total > 0 {
                    Text("\(total) 项")
                        .font(.system(size: 19, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(Color(red: 0.16, green: 0.78, blue: 0.55))
                        .padding(.horizontal, 14)
                        .padding(.vertical, 5)
                        .background(Color(red: 0.16, green: 0.78, blue: 0.55).opacity(0.16), in: Capsule())
                }
                Text("OK Show/Hide · → Open · ← Back")
                    .font(.system(size: 18, weight: .regular))
                    .foregroundStyle(.secondary)
                if let openManagement {
                    Button { openManagement() } label: {
                        Label("Groups & Sports", systemImage: "slider.horizontal.3")
                    }
                    .buttonStyle(TVPillButtonStyle())
                }
            }

            if !packTabs.isEmpty {
                ScrollView(.horizontal) {
                    HStack(spacing: 10) {
                        ForEach(packTabs) { tab in
                            let isCurrent = tab.id == activePackId
                            Button {
                                activePackId = tab.id
                                loadPackTab(tab.id)
                            } label: {
                                HStack(spacing: 6) {
                                    Text(verbatim: tab.name)
                                        .font(.system(size: 19, weight: isCurrent ? .semibold : .regular))
                                    if let hidden = tab.hidden_count, hidden > 0 {
                                        Text("已隐藏 \(hidden)")
                                            .font(.system(size: 15, weight: .medium))
                                            .foregroundStyle(Color(red: 0.96, green: 0.65, blue: 0.14))
                                    }
                                }
                                .padding(.horizontal, 16)
                                .padding(.vertical, 7)
                            }
                            .buttonStyle(TVPillButtonStyle(isSelected: isCurrent))
                        }
                    }
                }
                .scrollIndicators(.hidden)
            }

            if let error {
                TVNoticeBanner(message: LocalizedStringKey(error))
                if page == nil && catalogue == nil {
                    Button("Reload") { loadCategories() }
                        .buttonStyle(TVPillButtonStyle())
                        .focused($focus, equals: .retry)
                }
            }

            if packCategories.isEmpty {
                TVNoticeBanner(message: "No matched programmes in the current guide. Update Guide Sources or enable Programme Rules.")
                Spacer(minLength: 0)
            } else {
                GeometryReader { geo in
                    let gap: CGFloat = 16
                    let usable = max(400, geo.size.width - gap)
                    HStack(spacing: gap) {
                        categoryColumn
                            .frame(width: usable * 0.34)
                        programmeColumn
                            .frame(width: usable * 0.66)
                    }
                }
            }
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .onAppear { loadPackTab(activePackId.isEmpty ? nil : activePackId) }
        .onDisappear { task?.cancel() }
        .onChange(of: focus) { _, next in
            if case .directory(let dir) = next, dir != activeDirectory {
                activeDirectory = dir
                if !isPackMode {
                    loadProgrammes(for: dir, start: 0)
                }
            }
        }
        .onMoveCommand { direction in
            switch direction {
            case .right:
                if case .directory = focus {
                    if isPackMode {
                        if let first = activePackItems.first {
                            focus = .row(first.id)
                        }
                    } else if let first = page?.rows.first {
                        focus = .row(first.id)
                    }
                }
            case .left:
                if inProgrammeColumn {
                    focus = .directory(activeDirectory)
                } else {
                    close()
                }
            default: break
            }
        }
        .onExitCommand {
            if inProgrammeColumn {
                focus = .directory(activeDirectory)
            } else {
                close()
            }
        }
    }

    private var categoryColumn: some View {
        let focusedCol = !inProgrammeColumn
        return VStack(alignment: .leading, spacing: 8) {
            Text(LocalizedStringKey(isPackMode ? "Rule Pack Categories" : "Programme Category"))
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(focusedCol ? .primary : .secondary)
                .padding(.horizontal, 10)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                    if isPackMode {
                        ForEach(packCategories) { category in
                            let items = category.items ?? []
                            let visible = items.reduce(0) { $0 + ($1.visible ? 1 : 0) }
                            let state = mark(visible, total: items.count)
                            let target = Directory.category(category.name)
                            Button {
                                setPackProgrammeVisibility(ruleIds: items.map(\.id), visible: state != .all)
                            } label: {
                                SelectionCatalogueLabel(
                                    title: LocalizedStringKey(category.name.isEmpty ? "Uncategorised" : category.name),
                                    detail: "\(visible)/\(items.count)",
                                    icon: "folder",
                                    mark: state,
                                    isCurrentPath: activeDirectory == target
                                )
                            }
                            .buttonStyle(TVMenuRowButtonStyle())
                            .focused($focus, equals: .directory(target))
                            .id(Focus.directory(target))
                        }
                    } else {
                        directoryRow(.selected, title: "Selected Programmes", icon: "checkmark.circle")
                        if catalogue != nil {
                            ForEach(sortedCategories) { category in
                                directoryRow(.category(category.name),
                                             title: LocalizedStringKey(category.name.isEmpty ? "Uncategorised" : category.name),
                                             count: category.count, icon: "folder")
                            }
                        } else if error == nil {
                            TVWaitRow(title: "Loading")
                        }
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
            }
            .scrollIndicators(.hidden)
        }
        .padding(.vertical, 10)
        .background(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .fill(focusedCol ? Color.white.opacity(0.06) : Color.white.opacity(0.025))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .strokeBorder(focusedCol ? Color.white.opacity(0.14) : Color.white.opacity(0.05), lineWidth: 1)
        )
        .opacity(focusedCol ? 1.0 : 0.78)
    }

    private var programmeColumn: some View {
        let focusedCol = inProgrammeColumn
        return VStack(alignment: .leading, spacing: 8) {
            Text(verbatim: "\(activeCategoryTitle) · \(String(localized: isPackMode ? "OK Show/Hide" : "OK Follow/Unfollow", bundle: InterfaceLanguage.bundle))")
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(focusedCol ? .primary : .secondary)
                .padding(.horizontal, 10)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: AppTheme.Layout.rowSpacing) {
                    if isPackMode {
                        if activePackItems.isEmpty {
                            TVNoticeBanner(message: "No rule entries in this category")
                        }
                        ForEach(activePackItems) { item in
                            Button {
                                setPackProgrammeVisibility(ruleIds: [item.id], visible: !item.visible)
                            } label: {
                                SelectionCatalogueLabel(title: LocalizedStringKey(item.name), checked: item.visible)
                            }
                            .buttonStyle(TVMenuRowButtonStyle(isSelected: item.visible))
                            .accessibilityAddTraits(item.visible ? .isSelected : [])
                            .focused($focus, equals: .row(item.id))
                            .id(Focus.row(item.id))
                        }
                    } else if let page {
                        if page.rows.isEmpty {
                            TVNoticeBanner(message: activeDirectory == .selected ? "No selected programmes yet" : "No matched programmes in this category")
                        }
                        ForEach(page.rows) { row in
                            let selected = row.preference?.followed == true
                            Button { toggle(row, version: page.version) } label: {
                                SelectionCatalogueLabel(title: LocalizedStringKey(row.target.name), checked: selected)
                            }
                            .buttonStyle(TVMenuRowButtonStyle(isSelected: selected))
                            .accessibilityAddTraits(selected ? .isSelected : [])
                            .focused($focus, equals: .row(row.id))
                            .id(Focus.row(row.id))
                        }
                        if page.total > 50 {
                            AdaptiveActions {
                                Button("Previous") { loadProgrammes(for: activeDirectory, start: max(0, offset - 50)) }
                                    .buttonStyle(TVPillButtonStyle()).disabled(offset == 0)
                                    .focused($focus, equals: .previous)
                                Button("Next") { loadProgrammes(for: activeDirectory, start: offset + 50) }
                                    .buttonStyle(TVPillButtonStyle()).disabled(offset + 50 >= page.total)
                                    .focused($focus, equals: .next)
                            }
                        }
                    } else if error == nil {
                        TVWaitRow(title: "Loading")
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
            }
            .scrollIndicators(.hidden)
        }
        .padding(.vertical, 10)
        .background(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .fill(focusedCol ? Color.white.opacity(0.06) : Color.white.opacity(0.025))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 20, style: .continuous)
                .strokeBorder(focusedCol ? Color.white.opacity(0.14) : Color.white.opacity(0.05), lineWidth: 1)
        )
        .opacity(focusedCol ? 1.0 : 0.82)
    }

    private func directoryRow(_ target: Directory, title: LocalizedStringKey, count: Int? = nil, icon: String) -> some View {
        Button {
            if activeDirectory != target {
                activeDirectory = target
                loadProgrammes(for: target, start: 0)
            } else if let first = page?.rows.first {
                focus = .row(first.id)
            }
        } label: {
            SelectionCatalogueLabel(
                title: title,
                detail: count.map(String.init),
                icon: icon,
                isCurrentPath: activeDirectory == target
            )
        }
        .buttonStyle(TVMenuRowButtonStyle())
        .focused($focus, equals: .directory(target))
        .id(Focus.directory(target))
    }

    private func loadPackTab(_ packId: String?) {
        task?.cancel()
        error = nil
        task = Task {
            var fields: [String: Any] = ["kind": "packProgrammeSelection"]
            if let packId { fields["pack_id"] = packId }
            if let packReply = try? await model.requestAsync(fields) {
                guard !Task.isCancelled else { return }
                packTabs = packReply.packs ?? []
                activePackId = packReply.active_pack ?? packId ?? ""
                packTotalCount = packReply.total ?? 0
                packVisibleCount = packReply.visible_count ?? 0
                packCategories = packReply.categories ?? []
                let validDir: Directory
                if case .category(let name) = activeDirectory,
                   packCategories.contains(where: { $0.name == name }) {
                    validDir = activeDirectory
                } else if let first = packCategories.first {
                    validDir = .category(first.name)
                } else {
                    validDir = .selected
                }
                activeDirectory = validDir
                if focus == nil, !packCategories.isEmpty { focus = .directory(validDir) }
                return
            }
            error = "Unable to load matched programmes right now."
        }
    }

    private func setPackProgrammeVisibility(ruleIds: [String], visible: Bool) {
        guard !ruleIds.isEmpty else { return }
        task?.cancel()
        task = Task {
            _ = try? await model.requestAsync([
                "kind": "setPackProgrammeVisibility",
                "pack_id": activePackId,
                "rule_ids": ruleIds,
                "visible": visible,
            ])
            model.schedule.changed(.resumed)
            loadPackTab(activePackId)
        }
    }

    private func selectionFields(for target: Directory?, offset: Int) -> [String: Any] {
        var fields: [String: Any] = ["kind": "programmeSelection", "offset": offset, "followed_only": target == .selected]
        if case .category(let name) = target { fields["category"] = name }
        return fields
    }

    private func loadCategories() {
        task?.cancel()
        error = nil
        task = Task {
            do {
                if let packReply = try? await model.requestAsync(["kind": "packProgrammeSelection"]),
                   let tabs = packReply.packs, !tabs.isEmpty {
                    packTabs = tabs
                    if activePackId.isEmpty { activePackId = packReply.active_pack ?? tabs[0].id }
                }
                let reply = try await model.requestAsync(selectionFields(for: nil, offset: 0))
                guard !Task.isCancelled, let result = reply.programme_library else { return }
                catalogue = result
                let initial: Directory = sortedCategories.first.map { .category($0.name) } ?? .selected
                activeDirectory = initial
                focus = .directory(initial)
                loadProgrammes(for: initial, start: 0)
            } catch {
                if !Task.isCancelled { self.error = (error as? IPTVError)?.message ?? "Failed to load." }
            }
        }
    }

    private func loadProgrammes(for target: Directory, start: Int, keeping preferredID: String? = nil, edit: [String: Any]? = nil, version: UInt64? = nil) {
        task?.cancel()
        error = nil
        task = Task {
            defer { if !Task.isCancelled { modifying = false } }
            do {
                if let edit, let version {
                    _ = try await model.requestAsync(["kind": "editLibrary", "version": version, "edit": edit])
                    model.schedule.changed(.resumed)
                }
                guard !Task.isCancelled else { return }
                var start = start
                var reply = try await model.requestAsync(selectionFields(for: target, offset: start))
                if start > 0, reply.programme_library?.rows.isEmpty == true {
                    start = max(0, start - 50)
                    reply = try await model.requestAsync(selectionFields(for: target, offset: start))
                }
                guard !Task.isCancelled, activeDirectory == target, let result = reply.programme_library else { return }
                page = result
                offset = start
                if let preferredID {
                    await Task.yield()
                    guard !Task.isCancelled else { return }
                    let row = result.rows.first { $0.id == preferredID } ?? result.rows.first
                    focus = row.map { .row($0.id) } ?? .directory(target)
                }
            } catch {
                guard !Task.isCancelled, activeDirectory == target else { return }
                if case IPTVError.core("staleProgramme") = error {
                    modifying = false
                    loadProgrammes(for: target, start: start, keeping: preferredID)
                } else {
                    self.error = (error as? IPTVError)?.message ?? "Action unavailable."
                    if page == nil { focus = .retry }
                }
            }
        }
    }

    private func toggle(_ row: ProgrammeLibrary.Row, version: UInt64) {
        guard !modifying else { return }
        modifying = true
        let next = row.preference?.followed != true
        let rows = page?.rows ?? []
        let adjacent = rows.firstIndex { $0.id == row.id }.flatMap { index in
            rows.dropFirst(index + 1).first?.id ?? rows.prefix(index).last?.id
        }
        loadProgrammes(for: activeDirectory, start: offset,
                       keeping: activeDirectory == .selected ? adjacent : row.id,
                       edit: ["operation": "follow", "id": row.id, "enabled": next], version: version)
    }
}

struct ProgrammeLibraryView: View {
    let model: LibraryModel
    @State private var group = ""
    @State private var rename: String?
    @State private var pendingDeletion: String?
    @State private var selected: String?
    @State private var offset = 0
    @State private var query = ""
    @State private var scheduleID: String?
    @AppStorage("guide.sports.enabled") private var sportsEnabled = false
    @AppStorage("guide.sports.teams") private var sportsTerms = ""
    @State private var editingSports = false
    @State private var sportsDraft = ""
    @FocusState private var initialFocus: Bool
    @FocusState private var followedFocus: String?

    private var library: ProgrammeLibrary? { model.programmeLibrary }
    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: "Personal Groups & Sports Keywords", systemImage: "slider.horizontal.3")
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    if model.programmeRulesSettings.enabled {
                        Button {
                            sportsDraft = sportsEnabled ? sportsTerms : ""
                            editingSports = true
                        } label: {
                            TVMenuRowLabel(
                                title: "Sports Watch Keywords",
                                subtitle: "Enter team or league names to highlight matching live games",
                                value: sportsEnabled && !sportsTerms.isEmpty ? sportsTerms : "Not set",
                                systemImage: "sportscourt"
                            )
                        }
                        .buttonStyle(TVMenuRowButtonStyle())
                        .focused($followedFocus, equals: "sports")
                        if editingSports {
                            TextField("Team or competition", text: $sportsDraft)
                                .focused($followedFocus, equals: "sportsDraft")
                            Text("Enter teams or competitions separated by commas. Any one match is enough.")
                                .font(AppTheme.Typography.rowDetail)
                                .foregroundStyle(AppTheme.secondaryText)
                            AdaptiveActions {
                                Button("Cancel") { finishSportsEdit() }.buttonStyle(TVPillButtonStyle())
                                Button("Save") {
                                    sportsTerms = sportsDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                                    sportsEnabled = !sportsTerms.isEmpty
                                    finishSportsEdit()
                                }
                                .buttonStyle(TVPillButtonStyle(isSelected: true))
                            }
                        }
                    }
                    TextField("Search recognised and featured shows", text: $query)
                        .focused($initialFocus)
                        .onChange(of: query) { load(0) }
                    if let message = model.programmeNotice { TVNoticeBanner(message: LocalizedStringKey(message)) }
                    if let library {
                        groupEditor(library)
                        if library.total > 50 {
                            AdaptiveActions {
                                Button("Previous") { load(offset - 50) }
                                    .buttonStyle(TVPillButtonStyle())
                                    .disabled(offset == 0)
                                Text("共 \(library.total) 个节目")
                                    .font(AppTheme.Typography.rowDetail)
                                    .foregroundStyle(AppTheme.secondaryText)
                                Button("Next") { load(offset + 50) }
                                    .buttonStyle(TVPillButtonStyle())
                                    .disabled(offset + 50 >= library.total)
                            }
                        }
                        if library.total == 0 {
                            TVNoticeBanner(message: "Install rules or add a featured show first")
                        }
                        ForEach(library.rows) { row in
                            let isSelected = selected == row.id
                            VStack(alignment: .leading, spacing: 10) {
                                Button {
                                    selected = isSelected ? nil : row.id
                                    scheduleID = nil
                                } label: {
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text(verbatim: row.target.name)
                                            .font(isSelected ? AppTheme.Typography.rowTitleEmphasized : AppTheme.Typography.rowTitle)
                                        HStack(spacing: 10) {
                                            Text(verbatim: row.target.category)
                                            if row.preference?.followed == true { Text("Followed") }
                                            if row.preference?.schedule != nil { Text("Custom Schedule") }
                                        }
                                        .font(AppTheme.Typography.rowDetail)
                                        .opacity(0.72)
                                    }
                                    .padding(.horizontal, 14)
                                    .padding(.vertical, 10)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                }
                                .buttonStyle(TVMenuRowButtonStyle(isSelected: isSelected))
                                .focused($followedFocus, equals: row.id)
                                if isSelected {
                                    controls(row, library)
                                }
                            }
                            .padding(8)
                            .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                        }
                    } else {
                        Button("Reload") { load(0) }
                            .buttonStyle(TVPillButtonStyle())
                            .padding(.top, 8)
                    }
                }
                .padding(6)
            }
            .scrollIndicators(.hidden)
        }
        .padding(28)
        .tvDetailContainer()
        .onAppear { load(0) }
        .task {
            await Task.yield()
            if !Task.isCancelled { initialFocus = true }
        }
        .task(id: editingSports) {
            guard editingSports else { return }
            await Task.yield()
            if !Task.isCancelled { followedFocus = "sportsDraft" }
        }
        .alert("Delete programme group?", item: $pendingDeletion) { name in
            Button("Cancel", role: .cancel) {}
            Button("Delete", role: .destructive) {
                save(["operation": "delete", "name": name])
                if rename == name { rename = nil; group = "" }
            }
        } message: { name in Text("删除「\(name)」分组，保留节目和其他分组。") }
    }

    private func finishSportsEdit() {
        editingSports = false
        followedFocus = "sports"
    }

    @ViewBuilder private func groupEditor(_ library: ProgrammeLibrary) -> some View {
        TextField("Programme Group Name", text: $group)
        AdaptiveActions {
            Button(LocalizedStringKey(rename == nil ? "New Group" : "Save")) {
                let name = group.trimmingCharacters(in: .whitespacesAndNewlines)
                if let rename { save(["operation": "rename", "name": rename, "value": name]) }
                else { save(["operation": "create", "name": name]) }
                if model.programmeNotice == nil { rename = nil; group = "" }
            }
            .buttonStyle(TVPillButtonStyle())
            .disabled(group.isEmpty)
            if rename != nil { Button("Cancel") { rename = nil; group = "" }.buttonStyle(TVPillButtonStyle()) }
        }
        if !library.groups.isEmpty {
            Menu("Manage Programme Groups") {
                ForEach(library.groups, id: \.self) { name in
                    Button(String(localized: "Rename", bundle: InterfaceLanguage.bundle) + " · " + name) { rename = name; group = name }
                    Button(String(localized: "Delete", bundle: InterfaceLanguage.bundle) + " · " + name) { pendingDeletion = name }
                }
            }
        }
    }

    @ViewBuilder private func controls(_ row: ProgrammeLibrary.Row, _ library: ProgrammeLibrary) -> some View {
        let followed = row.preference?.followed == true
        AdaptiveActions {
            Button(LocalizedStringKey(followed ? "Unfollow Programme" : "Following")) {
                save(["operation": "follow", "id": row.id, "enabled": !followed])
            }
            .buttonStyle(TVPillButtonStyle(isSelected: followed))
            if !library.groups.isEmpty {
                Menu("Edit Group Membership") {
                    ForEach(library.groups, id: \.self) { name in
                        let member = row.preference?.groups.contains(name) == true
                        Button((member ? String(localized: "Remove from", bundle: InterfaceLanguage.bundle) : String(localized: "Add to", bundle: InterfaceLanguage.bundle)) + " · " + name) {
                            save(["operation": "assign", "id": row.id, "name": name, "enabled": !member])
                        }
                    }
                }
            }
            Button("Schedule") { scheduleID = scheduleID == nil ? row.id : nil }
                .buttonStyle(TVPillButtonStyle(isSelected: scheduleID == row.id))
        }
        if scheduleID == row.id {
            ScheduleEditor(model: model, initial: row.preference?.schedule) { value in
                var edit: [String: Any] = ["operation": "schedule", "id": row.id]
                edit["value"] = value
                save(edit)
                if model.programmeNotice == nil { scheduleID = nil }
            }
        }
    }

    private func load(_ start: Int) {
        offset = start
        selected = nil
        scheduleID = nil
        model.prepareProgrammeLibrary(text: query, offset: start)
    }

    private func save(_ edit: [String: Any]) {
        model.editLibrary(edit, text: query, offset: offset)
    }
}

private struct ScheduleEditor: View {
    let model: LibraryModel
    @State private var page: ChannelPage?
    let save: ([String: Any]?) -> Void
    @State private var draft: ProgrammeLibrary.Schedule
    @State private var start: String
    @State private var duration: String
    @State private var channelQuery = ""
    private let frequencies: [String: LocalizedStringKey] = ["daily": "Every Day", "weekdays": "Weekdays", "weekly": "Weekly", "seasonal": "Seasonal", "irregular": "Irregular"]

    init(model: LibraryModel, initial: ProgrammeLibrary.Schedule?, save: @escaping ([String: Any]?) -> Void) {
        self.model = model
        self.save = save
        _draft = State(initialValue: initial ?? ProgrammeLibrary.Schedule())
        _start = State(initialValue: initial?.minute.map { String(format: "%02d:%02d", $0 / 60, $0 % 60) } ?? "")
        _duration = State(initialValue: initial?.duration.map(String.init) ?? "")
    }

    @Environment(\.locale) private var locale
    private var calendar: Calendar {
        var value = Calendar.current
        value.locale = locale
        return value
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Actual airings only. Start and duration ±10 min.").font(.caption)
            TextField("Time zone, e.g. Asia/Shanghai", text: $draft.zone).autocorrectionDisabled()
            TextField("Start time HH:mm", text: $start)
            TextField("Duration (min)", text: $duration)
            AdaptiveActions {
                Menu(frequencies[draft.frequency] ?? "Frequency (2)") {
                    ForEach(frequencies.keys.sorted(), id: \.self) { key in
                        Button(frequencies[key] ?? "Frequency (2)") {
                            draft.frequency = key
                            if key == "daily" { draft.weekdays = Set(1...7) }
                            if key == "weekdays" { draft.weekdays = Set(2...6) }
                        }
                    }
                }
                Menu(String(localized: "Days", bundle: InterfaceLanguage.bundle) + " · " + (draft.weekdays.isEmpty ? String(localized: "Any", bundle: InterfaceLanguage.bundle) : draft.weekdays.sorted().map { calendar.shortWeekdaySymbols[$0 - 1] }.joined(separator: " "))) {
                    Button("Any") { draft.weekdays = []; draft.frequency = "irregular" }
                    ForEach(1...7, id: \.self) { day in
                        Button((draft.weekdays.contains(day) ? "✓ " : "") + calendar.weekdaySymbols[day - 1]) {
                            draft.frequency = "weekly"
                            if !draft.weekdays.insert(day).inserted { draft.weekdays.remove(day) }
                        }
                    }
                }
            }
            TextField("Find Channel", text: $channelQuery)
                .onChange(of: channelQuery, initial: true) { page = model.channelPage(channelQuery, offset: 0, schedule: true) }
            Menu(draft.channels.isEmpty ? String(localized: "All Channels", bundle: InterfaceLanguage.bundle) : String(localized: "已选 \(draft.channels.count) 个频道", bundle: InterfaceLanguage.bundle)) {
                Button("All Channels") { draft.channels = [] }
                if let current = page, current.offset > 0 {
                    Button("Previous") { page = model.channelPage(channelQuery, offset: current.offset - current.size, schedule: true) }
                }
                ForEach((page?.ids ?? []).compactMap { model.channelIndex[$0] }) { channel in
                    Button((draft.channels.contains(channel.id) ? "✓ " : "") + channel.displayName) {
                        if !draft.channels.insert(channel.id).inserted { draft.channels.remove(channel.id) }
                    }
                }
                if let current = page, current.offset + current.size < current.total {
                    Button("Next") { page = model.channelPage(channelQuery, offset: current.offset + current.size, schedule: true) }
                }
            }
            AdaptiveActions {
                Button("Save Schedule") {
                    var value: [String: Any] = ["zone": draft.zone, "frequency": draft.frequency,
                                               "weekdays": Array(draft.weekdays), "channels": Array(draft.channels)]
                    if !start.isEmpty { value["minute"] = minute ?? -1 }
                    if !duration.isEmpty { value["duration"] = Int(duration) ?? -1 }
                    save(value)
                }
                Button("Reset Schedule") { save(nil) }
            }
        }
    }

    private var minute: Int? {
        let parts = start.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count == 2, let hour = Int(parts[0]), let minute = Int(parts[1]),
              (0..<24).contains(hour), (0..<60).contains(minute) else { return nil }
        return hour * 60 + minute
    }
}
