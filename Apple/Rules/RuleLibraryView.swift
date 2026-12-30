import SwiftUI

struct RuleLibraryView: View {
    enum Domain { case channel, programme }

    private enum Focus: Hashable {
        case feature, libraryManagement, add, exportNames, pack(String), togglePack, manage, edit, moveUp, moveDown, group(String), back
    }

    let model: LibraryModel
    var domain: Domain = .channel
    var openManagement: (() -> Void)?
    var returningFromManagement = false
    let close: () -> Void
    @FocusState private var focus: Focus?
    @State private var pendingFocus: Focus?
    @State private var selectedID: String?
    @State private var managing = false
    @State private var editing = false
    @State private var exportingNames = false
    @State private var editID: String?
    @State private var removal: RuleSummary?
    @State private var usage: [String: RuleUsage]?
    @State private var categories: [String: [String]] = [:]
    @State private var usageFailed = false
    @State private var revision = 0
    @State private var refreshTask: Task<Void, Never>?
    @State private var openedGroup: RuleUsage.Group?
    @State private var wall: Int64 = 0

    private var isProgramme: Bool { domain == .programme }
    private var rulesAvailable: Bool { !isProgramme || model.programmeRulesSettings.enabled }

    private var programmeRulesStatus: String {
        let status: String.LocalizationValue = switch model.programmeRulesSettings.state {
        case "missing": "No programme rules"
        case "error": "Programme rule error"
        default: model.programmeRulesSettings.enabled ? "On" : "Off"
        }
        return String(localized: status, bundle: InterfaceLanguage.bundle)
    }

    private var packs: [RuleSummary] { isProgramme ? model.programmePacks : model.packs }
    private static let supplementalID = "builtin.channels.2"

    private func isBuiltIn(_ id: String) -> Bool {
        id.isEmpty || (!isProgramme && id == Self.supplementalID)
    }

    private var scopes: [RuleSummary] {
        let title = String(localized: "Built-in Rules", bundle: InterfaceLanguage.bundle)
        // Installed packs stay manageable even while disabled or unmatched.
        let builtIns = isProgramme ? [""] : ["", Self.supplementalID]
        return packs + builtIns.map { id in
            let ordinary = id.isEmpty
            let enabled = isProgramme ? model.programmeRulesSettings.ordinary_enabled
                : ordinary ? model.builtinChannelRules.ordinary : model.builtinChannelRules.supplemental
            let name = ordinary ? String(localized: "Regular Channel Rules", bundle: InterfaceLanguage.bundle) : title + " 2"
            return RuleSummary(id: id, name: name, enabled: enabled, count: 0, content_version: nil)
        }
    }
    private var selected: RuleSummary? {
        let items = scopes
        return items.first { $0.id == selectedID } ?? items.first
    }
    private var packFocus: Focus { selected.map { .pack($0.id) } ?? .add }

    private func feed(_ id: String) -> RuleFeed? {
        model.ruleFeeds.first { $0.programme == isProgramme && $0.id == id }
    }

    private var groups: [RuleUsage.Group] {
        guard let key = selected?.id else { return [] }
        let matched = usage?[key]?.groups ?? []
        let present = Set(matched.map(\.name))
        let remaining = (categories[key] ?? []).filter { !present.contains($0) }
        return matched.sorted { $0.channels == $1.channels ? $0.name < $1.name : $0.channels > $1.channels }
            + remaining.map { RuleUsage.Group(name: $0, channels: 0) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            if editing {
                RuleEditor(model: model, programme: isProgramme, packID: editID, feed: editID.flatMap(feed)) { id in
                    editing = false
                    if let id { selectedID = id; revision += 1 }
                    let target: Focus = managing ? .togglePack : (id ?? editID).map(Focus.pack) ?? .add
                    Task { @MainActor in
                        await Task.yield()
                        guard !editing else { return }
                        focus = target
                    }
                }
            } else if let openedGroup, let selected {
                members(openedGroup, packID: selected.id)
            } else if managing, let selected, !isBuiltIn(selected.id) {
                management(selected)
            } else {
                library
            }
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .task {
            model.notice = nil
            if isProgramme {
                model.readProgrammeRulesSettings()
                if rulesAvailable { model.programmeRuleAction(["kind": "programmePacks"]) }
            }
            if rulesAvailable {
                do { try model.readRuleFeeds() } catch { model.showError(error) }
            }
            selectedID = selected?.id
            await Task.yield()
            guard !Task.isCancelled else { return }
            if returningFromManagement { focus = .libraryManagement }
            else if !rulesAvailable { focus = .feature }
            else { focus = packs.isEmpty ? .add : packFocus }
        }
        .task(id: rulesAvailable ? revision : -1) {
            usageFailed = false
            guard rulesAvailable else {
                usage = nil
                categories = [:]
                return
            }
            let now = Int64(Date.now.timeIntervalSince1970)
            do {
                let response = try await model.requestAsync(["kind": "ruleUsage", "programme": isProgramme, "curated": isProgramme, "wall": now])
                guard !Task.isCancelled else { return }
                wall = now
                usage = response.rule_usage
                usageFailed = usage == nil
                categories = response.rule_categories ?? [:]
            } catch {
                if !Task.isCancelled { usageFailed = true; usage = nil; categories = [:] }
            }
        }
        .onChange(of: scopes.map(\.id)) { _, ids in
            guard !isProgramme, let selectedID, !ids.contains(selectedID) else { return }
            self.selectedID = ids.first
            openedGroup = nil
            if !editing && !managing { focus = packFocus }
        }
        .onChange(of: groups.map(\.id)) { _, ids in
            guard !isProgramme else { return }
            if let openedGroup, !ids.contains(openedGroup.id) {
                self.openedGroup = nil
                Task { @MainActor in
                    await Task.yield()
                    if self.openedGroup == nil { focus = packFocus }
                }
            } else if case .group(let id) = focus, !ids.contains(id) {
                focus = packFocus
            }
        }
        .onChange(of: focus) { _, next in
            if case .pack(let id) = next { selectedID = id }
        }
        .onDisappear { refreshTask?.cancel() }
        .alert("Delete Rule Pack", isPresented: Binding(
            get: { removal != nil }, set: { if !$0 { removal = nil } }
        ), presenting: removal) { pack in
            Button("Cancel", role: .cancel) {}
            Button("Remove", role: .destructive) {
                do {
                    try model.saveRulePack(["kind": isProgramme ? "removeProgrammePack" : "removeRules",
                                            "id": pack.id], address: nil, hours: 0)
                    revision += 1
                    managing = false
                    selectedID = packs.first?.id ?? ""
                    Task { @MainActor in
                        await Task.yield()
                        if !managing { focus = packFocus }
                    }
                } catch { model.showError(error) }
            }
        } message: { pack in Text(verbatim: pack.name) }
        .sheet(isPresented: $exportingNames, onDismiss: { focus = .exportNames }) {
            ChannelNamesExportSheet(model: model) { exportingNames = false }
        }
    }

    private var library: some View {
        let items = groups
        return VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 14) {
                TVPanelHeader(title: isProgramme ? "Programme Rules" : "Channel Rules",
                              systemImage: isProgramme ? "rectangle.stack.badge.play" : "tv.badge.wifi")
                Text("OK Enable/Disable · → View · ← Back")
                    .font(.system(size: 18, weight: .regular))
                    .foregroundStyle(.secondary)
                Spacer()
                if rulesAvailable, let selected, !isBuiltIn(selected.id) {
                    Button { manage() } label: { Label("Manage", systemImage: "slider.horizontal.3") }
                        .buttonStyle(TVPillButtonStyle())
                        .focused($focus, equals: .manage)
                        .accessibilityIdentifier("rules.manage")
                }
                if rulesAvailable && !isProgramme {
                    Button { exportingNames = true } label: { Label("rules.export_channel_names", systemImage: "square.and.arrow.up") }
                        .buttonStyle(TVPillButtonStyle())
                        .focused($focus, equals: .exportNames)
                        .accessibilityIdentifier("rules.exportNames")
                }
                if rulesAvailable {
                    Button { openEditor(nil) } label: { Label("Add Rule Pack", systemImage: "plus") }
                    .buttonStyle(TVPillButtonStyle())
                    .focused($focus, equals: .add)
                    .accessibilityIdentifier("rules.add")
                }
            }
            if isProgramme {
                Button {
                    model.readProgrammeRulesSettings(enabled: !model.programmeRulesSettings.enabled)
                    if rulesAvailable {
                        model.programmeRuleAction(["kind": "programmePacks"])
                        do { try model.readRuleFeeds() } catch { model.showError(error) }
                    }
                    revision += 1
                } label: {
                    TVMenuRowLabel(
                        title: "Enable Programme Rules",
                        subtitle: "Automatically recognize and categorize live programmes by rules",
                        value: programmeRulesStatus,
                        systemImage: "list.bullet.rectangle"
                    )
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: rulesAvailable))
                .focused($focus, equals: .feature)
                .accessibilityIdentifier("rules.feature")
            }
            notices
            if rulesAvailable {
                if isProgramme { programmeBrowser(items) }
                else if scopes.isEmpty { placeholder }
                else { channelBrowser(items) }
            }
        }
        .onMoveCommand { direction in
            if direction == .left {
                if case .group = focus { focus = packFocus }
                else if case .pack = focus { close() }
            } else if direction == .right {
                if case .pack(let id) = focus {
                    selectedID = id
                    if let first = groups.first { focus = .group(first.name) }
                    else if !isBuiltIn(id) { manage() }
                } else if case .group(let name) = focus, let grp = groups.first(where: { $0.name == name }) {
                    show(grp)
                }
            }
        }
        .onExitCommand {
            if case .group = focus { focus = packFocus }
            else { close() }
        }
    }

    private func togglePack(_ pack: RuleSummary) {
        selectedID = pack.id
        if isProgramme {
            if pack.id.isEmpty {
                model.readProgrammeRulesSettings(ordinary: !model.programmeRulesSettings.ordinary_enabled)
            } else {
                model.programmeRuleAction(["kind": "enableProgrammePack", "id": pack.id, "enabled": !pack.enabled])
            }
        } else {
            model.action(["kind": "setRulesEnabled", "id": pack.id, "enabled": !pack.enabled])
        }
        revision += 1
    }

    private func choose(_ pack: RuleSummary) {
        togglePack(pack)
    }

    private func manage() {
        managing = true
        Task { @MainActor in
            await Task.yield()
            if managing && !editing { focus = .togglePack }
        }
    }

    private func channelBrowser(_ items: [RuleUsage.Group]) -> some View {
        HStack(alignment: .top, spacing: 22) {
            VStack(alignment: .leading, spacing: 12) {
                Text("Rule Packs").font(AppTheme.Typography.sectionTitle)
                    .foregroundStyle(.secondary).padding(.leading, 18)
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(spacing: 10) {
                            ForEach(scopes) { pack in
                                Button { choose(pack) } label: {
                                    HStack(spacing: 14) {
                                        Image(systemName: isBuiltIn(pack.id) ? "square.stack.3d.up.fill" :
                                                (feed(pack.id) == nil ? "doc.text" : "arrow.triangle.2.circlepath"))
                                            .font(.system(size: 24, weight: .medium)).frame(width: 32)
                                        VStack(alignment: .leading, spacing: 6) {
                                            Text(verbatim: pack.name).font(AppTheme.Typography.rowTitleEmphasized)
                                                .lineLimit(2).truncationMode(.middle)
                                            HStack(spacing: 8) {
                                                Label(pack.enabled ? "On" : "Disabled",
                                                      systemImage: pack.enabled ? "checkmark.circle.fill" : "circle")
                                                    .foregroundStyle(pack.enabled ? Color(red: 0.16, green: 0.78, blue: 0.55) : .secondary)
                                                if pack.enabled, let usage {
                                                    Text("\(usage[pack.id]?.channels ?? 0) 个频道")
                                                }
                                            }
                                            .font(AppTheme.Typography.rowDetail)
                                            .opacity(0.95)
                                        }
                                        Spacer(minLength: 0)
                                        if pack.id == selected?.id {
                                            Image(systemName: "chevron.right")
                                                .font(.system(size: 16, weight: .semibold))
                                                .accessibilityHidden(true)
                                        }
                                    }
                                    .padding(.horizontal, 16)
                                    .frame(maxWidth: .infinity, minHeight: 92, alignment: .leading)
                                    .background(
                                        (pack.enabled ? Color(red: 0.16, green: 0.78, blue: 0.55).opacity(0.14) : Color.clear),
                                        in: RoundedRectangle(cornerRadius: 16, style: .continuous)
                                    )
                                }
                                .buttonStyle(TVCardButtonStyle(isSelected: pack.id == selected?.id))
                                .accessibilityIdentifier("rules.pack.\(pack.id)")
                                .focused($focus, equals: .pack(pack.id))
                                .id(Focus.pack(pack.id))
                            }
                        }.padding(10)
                    }
                    .scrollIndicators(.hidden)
                    .task(id: pendingFocus) {
                        guard case .pack = pendingFocus, let target = pendingFocus else { return }
                        proxy.scrollTo(target, anchor: .center)
                        await Task.yield()
                        guard !Task.isCancelled, pendingFocus == target else { return }
                        focus = target
                        pendingFocus = nil
                    }
                }
                if packs.count > 1 {
                    Text("Exact matches take priority over normalized names. Ties go to the pack higher on the list.")
                        .font(AppTheme.Typography.rowDetail).foregroundStyle(.secondary).padding(.horizontal, 12)
                }
            }
            .frame(width: 334)
            .focusSection()
            Divider()
            VStack(alignment: .leading, spacing: 16) {
                HStack {
                    if selected?.id == Self.supplementalID {
                        Text("Specialty and local channels").font(AppTheme.Typography.secondaryTitle)
                    } else {
                        Text("Channel Groups").font(AppTheme.Typography.secondaryTitle)
                    }
                    Spacer()
                    summary(items)
                }
                .padding(.horizontal, 12)
                if showContent(items) {
                    let maximum = max(1, items.first?.channels ?? 1)
                    ScrollViewReader { proxy in
                        ScrollView {
                            LazyVStack(spacing: 8) {
                                ForEach(items) { group in
                                    Button { show(group) } label: {
                                        ChannelDistribution(group: group, maximum: maximum)
                                    }
                                    .buttonStyle(TVMenuRowButtonStyle())
                                    .focused($focus, equals: .group(group.name))
                                    .accessibilityIdentifier("rules.group.\(group.name)")
                                    .id(Focus.group(group.name))
                                }
                            }.padding(12)
                        }
                        .id(selected?.id)
                        .scrollIndicators(.hidden)
                        .task(id: pendingFocus) {
                            guard case .group = pendingFocus, let target = pendingFocus else { return }
                            proxy.scrollTo(target, anchor: .center)
                            await Task.yield()
                            guard !Task.isCancelled, pendingFocus == target else { return }
                            focus = target
                            pendingFocus = nil
                        }
                    }
                } else { placeholder }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .focusSection()

            if showContent(items) {
                VStack(alignment: .leading, spacing: 10) {
                    Text("Member Channels")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .padding(.horizontal, 8)
                    VStack(alignment: .leading, spacing: 10) {
                        ForEach(items.prefix(6)) { group in
                            RoundedRectangle(cornerRadius: 12, style: .continuous)
                                .fill(Color.white.opacity(0.08))
                                .frame(height: 52)
                                .overlay(alignment: .leading) {
                                    HStack(spacing: 8) {
                                        Circle()
                                            .fill(Color(red: 0.16, green: 0.78, blue: 0.55).opacity(0.7))
                                            .frame(width: 8, height: 8)
                                        Text(verbatim: group.name)
                                            .font(AppTheme.Typography.rowDetail)
                                            .lineLimit(1)
                                    }
                                    .padding(.horizontal, 12)
                                }
                        }
                    }
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 10)
                .frame(width: 150)
                .background(RoundedRectangle(cornerRadius: 20, style: .continuous).fill(Color.white.opacity(0.03)))
                .blur(radius: 2.5)
                .mask(
                    LinearGradient(
                        colors: [Color.white.opacity(0.58), Color.white.opacity(0.16), Color.clear],
                        startPoint: .leading,
                        endPoint: .trailing
                    )
                )
                .allowsHitTesting(false)
                .accessibilityHidden(true)
            }
        }
        .padding(.top, 12)
        .frame(maxHeight: .infinity, alignment: .top)
    }

    private func programmeBrowser(_ items: [RuleUsage.Group]) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Rule Packs (OK Enable/Disable)")
                .font(AppTheme.Typography.sectionTitle)
                .foregroundStyle(.secondary)
                .padding(.horizontal, 12)
            ScrollViewReader { proxy in
                ScrollView(.horizontal) {
                    HStack(spacing: 14) {
                        ForEach(scopes) { pack in
                            Button { choose(pack) } label: {
                                HStack(spacing: 12) {
                                    Image(systemName: isBuiltIn(pack.id) ? "square.stack.3d.up.fill" :
                                            (feed(pack.id) == nil ? "doc.text" : "arrow.triangle.2.circlepath"))
                                        .font(.system(size: 22, weight: .medium))
                                        .frame(width: 28)
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text(verbatim: pack.name)
                                            .font(AppTheme.Typography.rowTitleEmphasized)
                                            .lineLimit(1)
                                            .truncationMode(.middle)
                                        Label(pack.enabled ? "On" : "Disabled",
                                              systemImage: pack.enabled ? "checkmark.circle.fill" : "circle")
                                            .font(AppTheme.Typography.rowDetail)
                                            .foregroundStyle(pack.enabled ? Color(red: 0.16, green: 0.78, blue: 0.55) : .secondary)
                                    }
                                }
                                .padding(.horizontal, 18)
                                .padding(.vertical, 12)
                                .frame(minWidth: 230, maxWidth: 380, alignment: .leading)
                                .background(
                                    (pack.enabled ? Color(red: 0.16, green: 0.78, blue: 0.55).opacity(0.14) : Color.clear),
                                    in: RoundedRectangle(cornerRadius: 16, style: .continuous)
                                )
                            }
                            .buttonStyle(TVCardButtonStyle(isSelected: selected?.id == pack.id))
                            .focused($focus, equals: .pack(pack.id))
                            .accessibilityIdentifier("rules.pack.\(pack.id)")
                            .id(Focus.pack(pack.id))
                        }
                    }.padding(10)
                }
                .scrollIndicators(.hidden)
                .focusSection()
                .task(id: pendingFocus) {
                    guard case .pack = pendingFocus, let target = pendingFocus else { return }
                    proxy.scrollTo(target, anchor: .center)
                    await Task.yield()
                    guard !Task.isCancelled, pendingFocus == target else { return }
                    focus = target
                    pendingFocus = nil
                }
            }
            HStack {
                Text("Programme Category").font(AppTheme.Typography.secondaryTitle)
                Spacer()
                summary(items)
            }.padding(.horizontal, 12)
            if showContent(items) {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 18), count: 3), spacing: 18) {
                            ForEach(items) { group in
                                Button { show(group) } label: { CategoryTile(group: group) }
                                    .buttonStyle(TVCardButtonStyle())
                                    .focused($focus, equals: .group(group.name))
                                    .accessibilityIdentifier("rules.group.\(group.name)")
                                    .id(Focus.group(group.name))
                            }
                        }.padding(12)
                    }
                    .id(selected?.id)
                    .scrollIndicators(.hidden)
                    .focusSection()
                    .task(id: pendingFocus) {
                        guard case .group = pendingFocus, let target = pendingFocus else { return }
                        proxy.scrollTo(target, anchor: .center)
                        await Task.yield()
                        guard !Task.isCancelled, pendingFocus == target else { return }
                        focus = target
                        pendingFocus = nil
                    }
                }
            } else { placeholder }
            Text("Now and the next 6 hours. Channels in multiple categories count once in the total.")
                .font(AppTheme.Typography.rowDetail).foregroundStyle(.secondary).padding(.horizontal, 12)
        }
    }

    @ViewBuilder private func summary(_ items: [RuleUsage.Group]) -> some View {
        if let selected, selected.enabled, let usage {
            HStack(spacing: 16) {
                Text("\(usage[selected.id]?.channels ?? 0) 个频道")
                if isProgramme { Text("\(items.count) 个分类") }
                else { Text("\(items.count) 个分组") }
            }
            .font(AppTheme.Typography.rowDetail).monospacedDigit().foregroundStyle(.secondary)
        } else if selected?.enabled == false { Text("Disabled").font(AppTheme.Typography.rowDetail) }
    }

    private func showContent(_ items: [RuleUsage.Group]) -> Bool {
        selected?.enabled == true && !items.isEmpty
    }

    private var placeholder: some View {
        VStack(spacing: 16) {
            if usage == nil && !usageFailed { ProgressView().controlSize(.small) }
            else if !usageFailed {
                let enabled = selected?.enabled ?? true
                Image(systemName: enabled ? "rectangle.stack" : "pause.circle").font(.system(size: 42))
                Text(LocalizedStringKey(enabled ? "No matching channels" : "Disabled"))
                    .font(AppTheme.Typography.sectionTitle)
                if packs.isEmpty { Text("Send a JSON file from your phone or subscribe to an online rule pack.").font(AppTheme.Typography.rowDetail) }
            }
        }
        .multilineTextAlignment(.center).foregroundStyle(.secondary)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ViewBuilder private var notices: some View {
        if let notice = (isProgramme ? model.programmeNotice : nil) ?? model.notice {
            TVNoticeBanner(message: LocalizedStringKey(notice))
        }
        if usageFailed { TVNoticeBanner(message: "Channel counts are temporarily unavailable.") }
    }

    private func show(_ group: RuleUsage.Group) {
        openedGroup = group
        Task { @MainActor in
            await Task.yield()
            if openedGroup?.id == group.id { focus = .back }
        }
    }

    private func members(_ group: RuleUsage.Group, packID: String) -> some View {
        let goBack = {
            let target: Focus = groups.contains(where: { $0.id == group.id }) ? .group(group.id) : packFocus
            pendingFocus = target
            openedGroup = nil
        }
        return VStack(alignment: .leading, spacing: 20) {
            HStack(spacing: 18) {
                Button("Back", action: goBack).buttonStyle(TVPillButtonStyle())
                    .accessibilityIdentifier("rules.back").focused($focus, equals: .back)
                Text(verbatim: group.name).font(AppTheme.Typography.primaryTitle).lineLimit(2)
                Spacer()
                Text("\(group.channels) 个频道").font(AppTheme.Typography.rowDetail).monospacedDigit().fixedSize()
            }
            RuleMembers(model: model, programme: isProgramme, packID: packID, group: group, wall: wall)
        }
        .onMoveCommand { if $0 == .left { goBack() } }
        .onExitCommand(perform: goBack)
    }

    private func management(_ pack: RuleSummary) -> some View {
        let subscription = feed(pack.id)
        let busy = subscription.map { model.refreshingRules.contains($0.credential) } ?? false
        return VStack(alignment: .leading, spacing: 20) {
            TVPanelHeader(title: "Rule Pack Details", subtitle: pack.name, systemImage: "slider.horizontal.3")
            HStack(spacing: 20) {
                Text(LocalizedStringKey(subscription == nil ? "Local pack" : "Rule Subscription"))
                Text("\(pack.count) 条规则")
                if let version = pack.content_version { Text(verbatim: version).lineLimit(1) }
                Spacer()
                if let subscription {
                    Text(Date(timeIntervalSince1970: Double(subscription.checked)), format: .dateTime.month().day().hour().minute())
                }
            }
            .font(AppTheme.Typography.rowDetail).foregroundStyle(.secondary)
            if packs.count > 1 {
                TVNoticeBanner(message: isProgramme ?
                    "Manual corrections come first, then the first unambiguous match from the top." :
                    "Exact matches take priority over normalized names. Ties go to the pack higher on the list.")
            }
            notices
            ScrollView {
                VStack(spacing: 10) {
                    if let subscription {
                        Button {
                            if busy {
                                refreshTask?.cancel()
                            } else {
                                refreshTask = Task { await model.refreshRuleFeed(subscription); revision += 1 }
                            }
                        } label: { actionLabel(busy ? "Refreshing…" : "Refresh Source", "arrow.clockwise") }
                    }
                    Button {
                        action(isProgramme ? "enableProgrammePack" : "setRulesEnabled",
                               ["id": pack.id, "enabled": !pack.enabled])
                    } label: { actionLabel(pack.enabled ? "Disable" : "Enable", pack.enabled ? "pause.circle" : "play.circle") }
                    .focused($focus, equals: .togglePack)
                    .disabled(busy)
                    .accessibilityIdentifier("rules.toggle")
                    if packs.count > 1 {
                        Button { move(pack.id, up: true) } label: { actionLabel("Move Up", "arrow.up") }
                            .focused($focus, equals: .moveUp)
                            .disabled(busy || packs.first?.id == pack.id)
                        Button { move(pack.id, up: false) } label: { actionLabel("Move Down", "arrow.down") }
                            .focused($focus, equals: .moveDown)
                            .disabled(busy || packs.last?.id == pack.id)
                    }
                }
                .buttonStyle(TVCardButtonStyle()).padding(14)
            }
        }
        .onExitCommand {
            pendingFocus = .pack(pack.id)
            managing = false
        }
    }

    private func actionLabel(_ title: LocalizedStringKey, _ icon: String) -> some View {
        Label(title, systemImage: icon).font(AppTheme.Typography.rowTitle)
            .padding(.horizontal, 24).frame(maxWidth: .infinity, minHeight: 72, alignment: .leading)
    }
    private func openEditor(_ id: String?) {
        editID = id
        editing = true
    }

    private func action(_ kind: String, _ fields: [String: Any]) {
        var request = fields
        request["kind"] = kind
        if isProgramme { model.programmeRuleAction(request) }
        else { model.action(request) }
        revision += 1
    }

    private func move(_ id: String, up: Bool) {
        action(isProgramme ? "moveProgrammePack" : "moveRules", ["id": id, "up": up])
        if (up ? packs.first : packs.last)?.id == id {
            focus = up ? .moveDown : .moveUp
        }
    }
}


private struct ChannelDistribution: View {
    let group: RuleUsage.Group
    let maximum: Int
    @Environment(\.isFocused) private var focused
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        VStack(spacing: 12) {
            HStack(spacing: 16) {
                Text(verbatim: group.name).font(AppTheme.Typography.rowTitleEmphasized).lineLimit(2)
                Spacer()
                Text("\(group.channels) 个频道").monospacedDigit().fixedSize().opacity(0.78)
                Image(systemName: "chevron.right").font(.system(size: 16, weight: .semibold)).opacity(0.55)
            }.font(AppTheme.Typography.rowDetail)
            GeometryReader { proxy in
                Capsule().fill(.primary.opacity(0.11)).overlay(alignment: .leading) {
                    Capsule().fill(focused || scheme == .light ? Color(red: 0.12, green: 0.46, blue: 0.68) : .cyan)
                        .frame(width: max(5, proxy.size.width * CGFloat(group.channels) / CGFloat(maximum)))
                }
            }
            .frame(height: 6).accessibilityHidden(true)
        }
        .padding(.horizontal, 18).padding(.vertical, 14)
    }
}

private struct CategoryTile: View {
    let group: RuleUsage.Group
    @Environment(\.isFocused) private var focused
    @Environment(\.colorScheme) private var scheme

    private var motif: (String, Color) {
        let text = group.name.lowercased()
        func has(_ keys: String...) -> Bool { keys.contains { text.contains($0) } }
        if has("篮球", "籃球", "basketball") { return ("basketball.fill", .orange) }
        if has("网球", "網球", "tennis") { return ("tennisball.fill", .green) }
        if has("体育", "體育", "运动", "運動", "足球", "sport", "soccer", "football") { return ("sportscourt.fill", .mint) }
        if has("新闻", "新聞", "news") { return ("newspaper.fill", .blue) }
        if has("纪录", "紀錄", "记录", "document") { return ("globe.asia.australia.fill", .teal) }
        if has("电影", "電影", "movie", "film", "cinema") { return ("film.fill", .indigo) }
        if has("财经", "財經", "商業", "finance", "econom") { return ("chart.line.uptrend.xyaxis", .green) }
        if has("音乐", "音樂", "music") { return ("music.note", .pink) }
        if has("综艺", "綜藝", "娱乐", "娛樂", "variety", "entertain") { return ("sparkles", .purple) }
        if has("动画", "動畫", "少儿", "兒童", "kids", "animat") { return ("balloon.2.fill", .orange) }
        if has("剧", "劇", "drama", "series") { return ("theatermasks.fill", .pink) }
        if has("科", "教育", "science", "education") { return ("atom", .cyan) }
        if has("文化", "历史", "歷史", "culture", "history") { return ("building.columns.fill", .orange) }
        if has("社会", "社會", "social") { return ("person.2.fill", .indigo) }
        return ("rectangle.stack.fill", .teal)
    }

    var body: some View {
        let (symbol, tint) = motif
        let dark = scheme == .dark && !focused
        let accent = tint.mix(with: dark ? .white : .black, by: dark ? 0.32 : 0.38)
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Image(systemName: symbol)
                    .font(.system(size: 32, weight: .medium))
                    .foregroundStyle(accent)
                Spacer()
                Image(systemName: "chevron.right").font(.system(size: 17, weight: .semibold)).opacity(0.54)
            }
            Spacer(minLength: 2)
            Text(verbatim: group.name)
                .font(AppTheme.Typography.secondaryTitle).lineLimit(2).minimumScaleFactor(0.80)
            Text("\(group.channels) 个频道").font(AppTheme.Typography.rowDetail).monospacedDigit().opacity(0.78)
        }
        .padding(.horizontal, 22).padding(.vertical, 18)
        .frame(maxWidth: .infinity, minHeight: 176, maxHeight: 176, alignment: .leading)
        .background {
            let shape = RoundedRectangle(cornerRadius: AppTheme.Layout.cardCornerRadius, style: .continuous)
            shape.fill(LinearGradient(colors: [tint.opacity(focused ? 0.10 : 0.23), tint.opacity(0.045)],
                                      startPoint: .topLeading, endPoint: .bottomTrailing))
        }
    }
}

private struct RuleMembers: View {
    let model: LibraryModel
    let programme: Bool
    let packID: String
    let group: RuleUsage.Group
    let wall: Int64
    @State private var rows: [RuleMember]?
    @State private var failed = false

    var body: some View {
        Group {
            if failed { TVNoticeBanner(message: "Channel counts are temporarily unavailable.") }
            else if let rows {
                if rows.isEmpty {
                    TVNoticeBanner(message: programme ? "No programmes in this period" : "No matching channels")
                } else {
                    ScrollView {
                        LazyVStack(spacing: 10) {
                            ForEach(rows.indices, id: \.self) { index in
                                RuleMemberLine(item: rows[index], programme: programme)
                                    .accessibilityElement(children: .combine)
                                    .focusable().focusEffectDisabled()
                            }
                        }.padding(12)
                    }
                    .scrollIndicators(.hidden)
                }
            } else { ProgressView().controlSize(.small).frame(maxWidth: .infinity, maxHeight: .infinity) }
        }
        .task(id: wall) {
            failed = false
            guard group.channels > 0 else { rows = []; return }
            do {
                let response = try await model.requestAsync(["kind": "ruleMembers", "programme": programme, "curated": programme,
                                                             "id": packID, "group": group.name, "wall": wall])
                if !Task.isCancelled { rows = response.rule_members; failed = rows == nil }
            } catch { if !Task.isCancelled { failed = true } }
        }
    }
}

private struct RuleMemberLine: View {
    let item: RuleMember
    let programme: Bool
    @Environment(\.isFocused) private var focused

    var body: some View {
        HStack(spacing: 18) {
            Image(systemName: programme ? "play.rectangle" : "tv").opacity(0.65)
            Text(verbatim: item.title).font(AppTheme.Typography.rowTitle).lineLimit(2)
            Spacer()
            if programme {
                Text(verbatim: item.channel).font(AppTheme.Typography.rowDetail)
                    .opacity(0.76).lineLimit(2).frame(maxWidth: 350, alignment: .trailing)
            }
        }
        .padding(.horizontal, 22).frame(maxWidth: .infinity, minHeight: 76)
        .foregroundStyle(focused ? AppTheme.focusedForeground : AppTheme.primaryText)
        .background(focused ? AppTheme.focusedFill : AppTheme.subtleFill,
                    in: RoundedRectangle(cornerRadius: AppTheme.Layout.cardCornerRadius))
    }
}

private struct RuleEditor: View {
    private struct Preview {
        let token: UInt64
        let id: String
        let name: String
        let detail: LocalizedStringKey
        let replacing: Bool
        let url: String?
    }

    let model: LibraryModel
    let programme: Bool
    let packID: String?
    let feed: RuleFeed?
    let close: (String?) -> Void
    @State private var address = ""
    @State private var interval = 24
    @State private var subscribe = true
    @State private var preview: Preview?
    @State private var failure: String?
    @State private var download: Task<Void, Never>?
    @State private var detach = false
    private var busy: Bool { feed.map { model.refreshingRules.contains($0.credential) } ?? false }
    private var input: String { address.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        TVPanelHeader(title: packID == nil ? "Add Rule Pack" : "Edit Rule Pack",
                      subtitle: packID, systemImage: packID == nil ? "plus.circle" : "pencil")
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                if let preview {
                    confirmation(preview)
                } else {
                    if let feed {
                        HStack(spacing: 18) {
                            Text("Rule Subscription").font(AppTheme.Typography.sectionTitle)
                            Spacer()
                            intervalButton(feed.hours) { model.changeRuleFeed(feed, hours: $0) }
                            Button("Unsubscribe") { detach = true }
                                .buttonStyle(TVPillButtonStyle(isDestructive: true))
                        }
                        .disabled(busy)
                    }
                    VStack(alignment: .leading, spacing: 12) {
                        Label("JSON File", systemImage: "doc")
                            .font(AppTheme.Typography.sectionTitle)
                        LocalUpload(model: model) { text in
                            do {
                                try read(try model.request(["kind": programme ? "previewProgrammePack" : "previewRules",
                                                            "text": text]), url: nil)
                            } catch { show(error) }
                        }
                        .disabled(download != nil || busy)
                    }
                    .padding(20).frame(maxWidth: .infinity, alignment: .leading)
                    .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 20))
                    VStack(alignment: .leading, spacing: 14) {
                        Label(LocalizedStringKey(programme ? "Programme Rule URL" : "Channel Rule URL"), systemImage: "link")
                            .font(AppTheme.Typography.sectionTitle)
                        SourceTextField(placeholder: programme ? "Programme Rule URL" : "Channel Rule URL",
                                        text: $address, isURL: true)
                            .disabled(download != nil)
                        Button(LocalizedStringKey(download == nil ? "Preview Rules" : "Cancel Loading")) {
                            if download != nil {
                                download?.cancel()
                                download = nil
                            } else {
                                fetch()
                            }
                        }
                            .buttonStyle(TVPillButtonStyle(isDestructive: download != nil))
                            .disabled(download == nil && (input.isEmpty || busy))
                    }
                    .padding(20).frame(maxWidth: .infinity, alignment: .leading)
                    .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 20))
                }
                if let message = failure ?? model.notice {
                    TVNoticeBanner(message: LocalizedStringKey(message))
                }
            }.padding(12)
        }
        .scrollIndicators(.hidden)
        .onAppear {
            model.notice = nil
            if let feed {
                address = (try? SourceKeychain.read(feed.credential).address) ?? ""
                interval = feed.hours
            }
        }
        .onChange(of: feed?.hours) { _, hours in if let hours { interval = hours } }
        .onExitCommand {
            if preview != nil { clearPreview() }
            else { close(nil) }
        }
        .onDisappear { download?.cancel(); clearPreview() }
        .alert("Unsubscribe", isPresented: $detach) {
            Button("Cancel", role: .cancel) {}
            Button("Unsubscribe", role: .destructive) {
                if let feed {
                    model.changeRuleFeed(feed, hours: nil)
                    if !model.ruleFeeds.contains(where: { $0.credential == feed.credential }) {
                        address = ""
                        interval = 24
                    }
                }
            }
        } message: { Text("Installed rules will remain after you unsubscribe.") }
    }

    private func confirmation(_ item: Preview) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            Text(verbatim: item.name).font(AppTheme.Typography.secondaryTitle)
            Text(verbatim: item.id).font(AppTheme.Typography.rowDetail).foregroundStyle(AppTheme.secondaryText)
            Text(item.detail).font(AppTheme.Typography.rowTitle)
            if item.url != nil {
                HStack(spacing: 16) {
                    Toggle("Rule Subscription", isOn: $subscribe).font(AppTheme.Typography.rowTitle)
                    if subscribe { intervalButton(interval) { interval = $0 } }
                }
            }
            if item.replacing {
                TVNoticeBanner(message: "The pack with this ID will keep its position and enabled state.")
                if (item.url == nil || !subscribe) &&
                    model.ruleFeeds.contains(where: { $0.programme == programme && $0.id == item.id }) {
                    TVNoticeBanner(message: "A one-time import cancels the existing subscription.", systemImage: "exclamationmark.triangle")
                }
            }
            AdaptiveActions {
                Button(LocalizedStringKey(item.replacing ? "Update Rule Pack" : "Install Rule Pack")) {
                    do {
                        try model.saveRulePack(["kind": programme ? "installProgrammePack" : "installRules",
                                                "token": item.token], address: subscribe ? item.url : nil, hours: interval)
                        preview = nil
                        close(item.id)
                    } catch { show(error) }
                }
                .buttonStyle(TVPillButtonStyle(isSelected: true))
                .disabled(busy)
                Button("Cancel Preview", action: clearPreview).buttonStyle(TVPillButtonStyle())
            }
        }
        .padding(20).frame(maxWidth: .infinity, alignment: .leading)
        .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 20))
    }

    private func fetch() {
        let url = input
        failure = nil
        download = Task {
            defer { download = nil }
            do {
                let endpoint = try SourceCredential(address: url, username: "", password: "").base
                let data = try await SourceDownload.fetch(endpoint, restrictedOrigin: true)
                try Task.checkCancellation()
                guard let text = data.text else { throw IPTVError.importDownload }
                let result = try await model.requestAsync(["kind": programme ? "previewProgrammePack" : "previewRules",
                                                           "text": text])
                try read(result, url: url)
                if Task.isCancelled { clearPreview() }
            } catch { if !Task.isCancelled { show(error) } }
        }
    }

    private func read(_ result: CoreReply, url: String?) throws {
        failure = nil
        if programme, let item = result.programme_preview {
            preview = Preview(token: item.token, id: item.id, name: item.name,
                              detail: "\(item.count) 条规则 · \(item.content_version)",
                              replacing: item.replacing, url: url)
        } else if !programme, let item = result.preview {
            preview = Preview(token: item.token, id: item.id, name: item.name,
                              detail: "\(item.rules) 条规则，频道数 \(item.before) → \(item.after)，规则频道 \(item.mapped)",
                              replacing: item.replacing, url: url)
        } else { throw IPTVError.importDownload }
        if let packID, preview?.id != packID {
            clearPreview()
            failure = "Different pack ID. Use Add Rule Pack to import it."
        }
    }

    private func show(_ error: Error) {
        failure = (error as? IPTVError)?.message ?? "Action unavailable."
    }

    private func clearPreview() {
        if let token = preview?.token {
            _ = try? model.request(["kind": "releaseContext", programme ? "programme" : "channel": token])
        }
        preview = nil
        failure = nil
        subscribe = true
    }

    private func intervalButton(_ hours: Int, set: @escaping (Int) -> Void) -> some View {
        Button {
            let intervals = model.ruleIntervals
            if let index = intervals.firstIndex(of: hours) { set(intervals[(index + 1) % intervals.count]) }
        } label: {
            if hours == 0 { Text("Manual Only") }
            else { Text(verbatim: formattedInterval(hours)) }
        }
        .buttonStyle(TVPillButtonStyle())
    }

    private func formattedInterval(_ hours: Int) -> String {
        let formatter = DateComponentsFormatter()
        formatter.unitsStyle = .short
        formatter.maximumUnitCount = 1
        var calendar = Calendar.current
        calendar.locale = InterfaceLanguage.presentationLocale
        formatter.calendar = calendar
        var components = DateComponents()
        if hours == 168 {
            formatter.allowedUnits = [.day]
            components.day = 7
        } else {
            formatter.allowedUnits = [.hour]
            components.hour = hours
        }
        return formatter.string(from: components) ?? "\(hours) h"
    }
}

private struct ChannelNamesExportSheet: View {
    let model: LibraryModel
    let close: () -> Void
    @Environment(\.scenePhase) private var phase
    @State private var url: String?
    @State private var count = 0
    @State private var code: UIImage?
    @State private var failed = false

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            TVPanelHeader(title: "rules.export_channel_names", systemImage: "square.and.arrow.up")
            if let url, count > 0 {
                HStack(alignment: .center, spacing: 28) {
                    if let code {
                        Image(uiImage: code)
                            .interpolation(.none)
                            .resizable()
                            .scaledToFit()
                            .frame(width: 240, height: 240)
                            .padding(14)
                            .background(.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    }
                    VStack(alignment: .leading, spacing: 14) {
                        Text(String(format: String(localized: "rules.export_channel_names_count", bundle: InterfaceLanguage.bundle), count))
                            .font(AppTheme.Typography.sectionTitle)
                            .foregroundStyle(AppTheme.primaryText)
                        Text("rules.export_channel_names_hint")
                            .font(AppTheme.Typography.rowDetail)
                            .foregroundStyle(AppTheme.secondaryText)
                            .fixedSize(horizontal: false, vertical: true)
                        Text(verbatim: url)
                            .font(.system(size: 20, design: .monospaced))
                            .foregroundStyle(AppTheme.primaryText)
                            .lineLimit(2)
                    }
                    Spacer(minLength: 0)
                }
                .padding(24)
                .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
            } else {
                Text(failed ? "speech.remote_save_failed" : "rules.export_channel_names_empty")
                    .font(AppTheme.Typography.rowTitle)
                    .foregroundStyle(AppTheme.secondaryText)
                    .padding(24)
            }
            Button("speech.remote_cancel") {
                stop()
                close()
            }
            .buttonStyle(TVPillButtonStyle())
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .onAppear(perform: start)
        .onDisappear(perform: stop)
        .onChange(of: phase) { _, next in
            if next != .active { stop() }
        }
        .onExitCommand {
            stop()
            close()
        }
    }

    private func start() {
        failed = false
        do {
            let reply = try model.request([
                "kind": "startUpload",
                "mode": "channelNames",
                "language": InterfaceLanguage.presentationLocale.identifier,
            ])
            count = reply.count ?? 0
            if count > 0, let address = reply.upload_url, !address.isEmpty {
                url = address
                code = SourceTransferSheet.makeQRCode(from: address)
            } else {
                stop()
            }
        } catch {
            failed = true
        }
    }

    private func stop() {
        guard url != nil else { return }
        _ = try? model.request(["kind": "stopUpload"])
        url = nil
        code = nil
    }
}
