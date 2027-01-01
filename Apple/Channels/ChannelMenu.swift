import SwiftUI

struct ChannelDirectory {
    enum Mode: String, Decodable {
        case regular = "TV", streams = "STREAM", source = "RAW"
        var title: String {
            switch self {
            case .regular: "TV Channels"
            case .streams: "Other Streams"
            case .source: "Live Playlist"
            }
        }
    }
    struct Section: Decodable {
        struct Provider: Decodable {
            let name: String
            let indices: [Int]
        }
        let mode: Mode
        let name: String
        let slot: Int?
        let providers: [Provider]
    }
    private(set) var modes: [Mode] = []
    struct Region: Hashable {
        let mode: Mode
        let name: String?
        let slot: Int?
        var personal = false
    }
    struct Path: Hashable {
        let region: Region
        let provider: String
    }
    var regions: [Mode: [Region]] = [:]
    var providers: [Region: [Path]] = [:]
    var rows: [Path: [Int]] = [:]
    var channels: [Channel]
    let raw: [Channel]
    var locations: [String: Path] = [:]
    private var providerOrder: [Mode: [Path]] = [:]
    private var providerPosition: [Path: Int] = [:]

    init(_ sections: [Section] = [], channels: [Channel] = [], raw: [Channel] = []) {
        self.channels = channels
        self.raw = raw
        locations.reserveCapacity(channels.count + raw.count)
        for section in sections {
            let mode = section.mode
            let list = mode == .source ? raw : channels
            let region = Region(mode: mode, name: section.name.isEmpty ? nil : section.name, slot: section.slot)
            if modes.last != mode { modes.append(mode) }
            regions[mode, default: []].append(region)
            for group in section.providers {
                let path = Path(region: region, provider: group.name)
                providers[region, default: []].append(path)
                providerPosition[path] = providerOrder[mode]?.count ?? 0
                providerOrder[mode, default: []].append(path)
                rows[path] = group.indices
                for index in group.indices { locations[list[index].id] = path }
            }
        }
    }

    mutating func prependPersonal(frequent: [String]?, favorites: [String]?) {
        guard frequent != nil || favorites != nil, modes.contains(.regular) || modes.contains(.streams) else { return }
        let mode: Mode = modes.contains(.regular) ? .regular : .streams
        let region = Region(mode: mode, name: nil, slot: nil, personal: true)
        let wanted = Set((frequent ?? []) + (favorites ?? []))
        var indices = [String: Int]()
        for (index, channel) in channels.enumerated() where wanted.contains(channel.id) && locations[channel.id] != nil {
            indices[channel.id] = index
        }
        var paths = [Path]()
        for (key, ids) in [("nav.frequent", frequent), ("nav.favorites", favorites)] {
            guard let ids else { continue }
            let path = Path(region: region, provider: key)
            paths.append(path)
            let visible = ids.compactMap { indices[$0] }
            rows[path] = key == "nav.frequent" ? Array(visible.prefix(30)) : visible
        }
        regions[mode, default: []].insert(region, at: 0)
        providers[region] = paths
        providerOrder[mode, default: []].insert(contentsOf: paths.filter { rows[$0]?.isEmpty == false }, at: 0)
        for (index, path) in (providerOrder[mode] ?? []).enumerated() { providerPosition[path] = index }
    }

    func first(_ mode: Mode) -> Path? {
        providerOrder[mode]?.first
    }

    func adjacent(to path: Path, forward: Bool) -> Path? {
        guard let order = providerOrder[path.region.mode], let index = providerPosition[path] else { return nil }
        let next = index + (forward ? 1 : -1)
        return order.indices.contains(next) ? order[next] : nil
    }
}

#if DEBUG && targetEnvironment(simulator)
@MainActor
enum DirectoryTiming {
    static var target: String?
    static var start: UInt64 = 0
    static var marks: [String: Int] = [:]

    static func mark(_ name: String) {
        guard target != nil, marks[name] == nil else { return }
        marks[name] = Int((DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)
    }
}
#endif

struct ChannelMenu: View {
    typealias Mode = ChannelDirectory.Mode
    typealias Region = ChannelDirectory.Region
    typealias Path = ChannelDirectory.Path
    private enum Focus: Hashable {
        case region(Region), provider(Path), channel(String), emptyPanel

        var level: Int? {
            switch self {
            case .region: 0
            case .provider: 1
            case .channel: 2
            case .emptyPanel: nil
            }
        }
    }

    let directory: ChannelDirectory
    let selected: String?
    var sourceOnly = false
    var embedded = false
    @Binding var remembered: [Mode: String]
    let input: () -> Void
    let select: (Channel) -> Void
    let close: () -> Void
    var onMoveChannel: ((String, String, String, String, [String]) -> Void)? = nil
    var onMoveProvider: ((String, String, String, String, [String]) -> Void)? = nil
    private enum MovingItem: Equatable {
        case channel(id: String, name: String, origin: Path)
        case provider(name: String, originRegion: Region, originPath: Path)
        var label: String {
            switch self {
            case .channel(_, let name, _): name
            case .provider(let name, _, _): name.isEmpty ? "Uncategorised" : name
            }
        }
    }
    @State private var moving: MovingItem?
    @State private var justPickedUpAt: TimeInterval = 0
    @AppStorage("compactChannels") private var compact = true
    @AppStorage("channelMenuColumns") private var channelMenuColumns = "auto"
    @AppStorage("showSourceTab") private var showSourceTab = true
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.scenePhase) private var scenePhase
    @State private var expanded = false
    @State private var activeLevel = 2
    @State private var position: Path?
    @State private var turningPage = false
    @State private var browseForward = true
    @State private var pendingFocus: Focus?
    @State private var restoredInitialFocus = false
    @State private var browsedChannels: [Path: String] = [:]
    private var playing: Path? { selected.flatMap { directory.locations[$0] } }
    @FocusState private var focus: Focus?

    private var modes: [Mode] {
        let available = [Mode.source, .streams, .regular].filter { directory.modes.contains($0) && (!sourceOnly || $0 == .source) }
        if !sourceOnly && !showSourceTab && playing?.region.mode != .source {
            let withoutSource = available.filter { $0 != .source }
            if !withoutSource.isEmpty { return withoutSource }
        }
        return available
    }

    private func preferred(_ mode: Mode) -> Path? {
        for id in [selected, remembered[mode]].compactMap({ $0 }) {
            if let path = directory.locations[id], path.region.mode == mode { return path }
        }
        return directory.first(mode)
    }

    private var path: Path? {
        if let position, directory.rows[position] != nil { return position }
        return initialPath
    }

    private var initialPath: Path? {
        if let playing, modes.contains(playing.region.mode) { return playing }
        return (modes.contains(.regular) ? .regular : modes.first).flatMap(preferred)
    }

    private var initialFocus: Focus? {
        initialPath.flatMap { preferredChannel(in: $0).map(Focus.channel) }
    }

    private func preferredChannel(in path: Path) -> String? {
        let list = path.region.mode == .source ? directory.raw : directory.channels
        return [browsedChannels[path], selected, remembered[path.region.mode]].compactMap { $0 }
            .first { id in
                if path.region.personal { return directory.rows[path]?.contains { list[$0].id == id } == true }
                return directory.locations[id] == path
            } ?? directory.rows[path]?.first.map { list[$0].id }
    }

    private let tabHeight: CGFloat = 56
    private let panelSpacing: CGFloat = 12

    private var isSingleColumn: Bool { channelMenuColumns == "1" }
    private var isTwoColumnMode: Bool { channelMenuColumns == "2" }
    private var isThreeColumnMode: Bool { channelMenuColumns == "3" }

    private var hasMultipleRegions: Bool {
        guard let path else { return false }
        return (directory.regions[path.region.mode]?.count ?? 0) > 1
    }

    private var full: Bool {
        if isSingleColumn || isTwoColumnMode { return false }
        if isThreeColumnMode { return true }
        return hasMultipleRegions && (expanded || !compact)
    }

    private func nextMode(after current: Mode) -> Mode? {
        guard modes.count > 1, let idx = modes.firstIndex(of: current) else { return nil }
        return modes[(idx + 1) % modes.count]
    }

    private func headerModes(current: Mode) -> [Mode] {
        let modes = self.modes
        guard let currentIndex = modes.firstIndex(of: current) else { return modes }
        return (0..<modes.count).reversed().map { modes[(currentIndex + $0) % modes.count] }
    }

    var body: some View {
        GeometryReader { geometry in
            #if DEBUG && targetEnvironment(simulator)
            let _ = DirectoryTiming.mark("layout")
            #endif
            let maxHalf = max(460, geometry.size.width / 2)
            let width = embedded ? geometry.size.width : min(maxHalf, isSingleColumn ? 480 : (full ? 930 : 680))
            menu(width: width, height: geometry.size.height)
                .frame(maxHeight: .infinity, alignment: .center)
        }
    }

    private func menu(width: CGFloat, height: CGFloat) -> some View {
        let innerPadding: CGFloat = 20
        let spacing: CGFloat = 14
        let content = width - 2 * innerPadding
        let showsLeftEdge = path != nil && ((!isSingleColumn && !isTwoColumnMode && hasMultipleRegions && !full) || modes.count > 1)
        let gutter: CGFloat = showsLeftEdge ? 12 : 0
        let available = content - gutter - (isSingleColumn ? 0 : (full ? 2 : 1)) * spacing
        let region: CGFloat = full ? floor(available * 0.26) : 0
        let provider: CGFloat = isSingleColumn ? 0 : floor(available * (full ? 0.30 : 0.37))
        let channels = available - region - provider
        let viewport = CGSize(width: content, height: max(0, height - 2 * innerPadding - tabHeight - panelSpacing - 12))
        return VStack(alignment: .leading, spacing: panelSpacing) {
            if let path {
                headerBar(for: path)
                ZStack {
                    HStack(alignment: .top, spacing: spacing) {
                        if full {
                            VStack(spacing: 6) {
                                heading(path.region.mode == .source ? "Source" : "Region", region)
                                regionColumn(path, width: region)
                            }
                        }
                        ZStack {
                            HStack(alignment: .top, spacing: spacing) {
                                if !isSingleColumn {
                                    VStack(spacing: 6) {
                                        heading(path.region.mode == .source ? "Groups" : "Category", provider)
                                        providerColumn(path, width: provider)
                                    }
                                }
                                ZStack {
                                    VStack(spacing: 6) {
                                        heading("Channels", channels)
                                        channelColumn(path, width: channels)
                                    }
                                    .id(isSingleColumn ? Path(region: Region(mode: path.region.mode, name: nil, slot: nil), provider: "") : path)
                                    .transition(browseTransition)
                                }
                                .clipped()
                            }
                            .id(isTwoColumnMode || isSingleColumn ? Region(mode: path.region.mode, name: nil, slot: nil) : path.region)
                            .transition(browseTransition)
                        }
                        .clipped()
                    }
                    .padding(.leading, gutter)
                    .overlay(alignment: .leading) {
                        if showsLeftEdge {
                            LinearGradient(colors: [AppTheme.primaryText.opacity(0.16), .clear],
                                           startPoint: .leading, endPoint: .trailing)
                                .frame(width: 8)
                                .padding(.vertical, 36)
                                .allowsHitTesting(false)
                                .accessibilityHidden(true)
                        }
                    }
                    .id(path.region.mode)
                    .transition(pageTransition)
                }
                .frame(width: viewport.width, height: viewport.height)
                .clipped()
            } else {
                Color.clear
                    .frame(width: content, height: max(0, height - 2 * innerPadding))
                    .focusable()
                    .focusEffectDisabled()
                    .focused($focus, equals: .emptyPanel)
                    .task {
                        await Task.yield()
                        if !Task.isCancelled { focus = .emptyPanel }
                    }
            }
        }
        .padding(innerPadding)
        .frame(width: width, alignment: .leading)
        .tvFrostedPanel(cornerRadius: 32)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("channel.menu")
        .defaultFocus($focus, restoredInitialFocus ? nil : initialFocus)
        .onChange(of: focus) { _, value in
            input()
            guard !turningPage else { return }
            if let pending = pendingFocus {
                guard value == pending else { return }
                pendingFocus = nil
            }
            if !restoredInitialFocus, let initialFocus, value != initialFocus { return }
            switch value {
            case .region(let region): chooseRegion(region)
            case .provider(let target): chooseProvider(target)
            case .channel(let id):
                #if DEBUG && targetEnvironment(simulator)
                if id == DirectoryTiming.target { DirectoryTiming.mark("focus") }
                #endif
                if let item = isSingleColumn ? directory.locations[id] : path {
                    browsedChannels[item] = id
                    remembered[item.region.mode] = id
                }
            default: break
            }
        }
        .onChange(of: scenePhase) { _, next in
            if next != .active, moving != nil { moving = nil }
        }
        .onDisappear {
            if moving != nil { moving = nil }
        }
        .onExitCommand {
            if let carried = moving {
                moving = nil
                switch carried {
                case .channel(let id, _, let origin):
                    position = origin
                    moveFocus(to: .channel(id))
                case .provider(_, _, let originPath):
                    position = originPath
                    moveFocus(to: .provider(originPath))
                }
            } else if compact, expanded, let path {
                withAnimation(reduceMotion ? nil : AppTheme.Motion.expansion) { expanded = false }
                moveFocus(to: .provider(path))
            } else {
                close()
            }
        }
    }

    private var pageTransition: AnyTransition {
        guard !reduceMotion else { return .opacity }
        return .asymmetric(
            insertion: .modifier(active: DirectoryPageFace(phase: -1), identity: DirectoryPageFace(phase: 0)),
            removal: .modifier(active: DirectoryPageFace(phase: 1), identity: DirectoryPageFace(phase: 0))
        )
    }

    private var browseTransition: AnyTransition {
        guard !reduceMotion else { return .opacity }
        let distance: CGFloat = browseForward ? 32 : -32
        return .asymmetric(insertion: .offset(y: distance).combined(with: .opacity),
                           removal: .offset(y: -distance).combined(with: .opacity))
    }

    private func headerBar(for path: Path) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            GeometryReader { geometry in
                headerTabs(for: path, width: geometry.size.width)
                    .frame(maxWidth: .infinity, alignment: .trailing)
            }
            .frame(height: tabHeight)
            if let carried = moving {
                HStack(spacing: 10) {
                    Image(systemName: "arrow.up.arrow.down.circle.fill")
                        .foregroundStyle(Color(red: 0.96, green: 0.65, blue: 0.14))
                    Text(String(format: String(localized: "channel.moving %@", bundle: InterfaceLanguage.bundle), carried.label))
                        .font(.system(size: 20, weight: .semibold))
                        .foregroundStyle(.white)
                        .lineLimit(1)
                    Spacer(minLength: 8)
                    Text(String(localized: "channel.move_controls", bundle: InterfaceLanguage.bundle))
                        .font(.system(size: 17, weight: .regular))
                        .foregroundStyle(.white.opacity(0.72))
                        .lineLimit(1)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(Color(red: 0.96, green: 0.65, blue: 0.14).opacity(0.18), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .strokeBorder(Color(red: 0.96, green: 0.65, blue: 0.14).opacity(0.55), lineWidth: 1)
                )
            }
        }
    }

    private func headerTabs(for path: Path, width: CGFloat) -> some View {
        let order = headerModes(current: path.region.mode)
        let count = CGFloat(max(1, order.count))
        let title = InterfaceLanguage.bundle.localizedString(forKey: path.region.mode.title, value: nil, table: nil)
        let font = UIFont.systemFont(ofSize: 28, weight: .semibold)
        let ideal = ceil((title as NSString).size(withAttributes: [.font: font]).width) + 32
        // Keep the selected pill right-aligned and take extra space from previews first.
        // When only one mode is visible, keep a compact pill instead of stretching 100% wide.
        let activeWidth = order.count == 1
            ? min(width, ideal + 28)
            : min(width - (count - 1) * 88, max(width / count, ideal))
        let previewWidth = (width - activeWidth) / max(1, count - 1)
        return HStack(spacing: 0) {
            ForEach(order, id: \.self) { mode in
                let distance = order.count - 1 - (order.firstIndex(of: mode) ?? 0)
                let current = distance == 0
                let tabWidth = current ? activeWidth : previewWidth
                Text(LocalizedStringKey(mode.title))
                    .font(.system(size: 28, weight: current ? .semibold : .medium))
                    .lineLimit(current ? 1 : 2)
                    .multilineTextAlignment(.center)
                    .minimumScaleFactor(current ? 0.55 : 0.7)
                    .allowsTightening(true)
                    .truncationMode(.tail)
                    .opacity(1 - Double(distance) * 0.22)
                    .blur(radius: Double(distance) * 0.9)
                    .padding(.horizontal, current ? 12 : 4)
                    .frame(width: max(0, tabWidth - 6), height: tabHeight)
                    .background(current ? AppTheme.selectedFill : .clear, in: Capsule())
                    .padding(.horizontal, 3)
                    .accessibilityAddTraits(current ? .isSelected : [])
                    .accessibilityIdentifier("channel.mode.\(mode.rawValue)")
            }
        }
    }

    private func heading(_ title: LocalizedStringKey, _ width: CGFloat) -> some View {
        Text(title)
            .font(.system(size: 22, weight: .semibold))
            .lineLimit(1)
            .minimumScaleFactor(0.85)
            .foregroundStyle(AppTheme.secondaryText)
            .padding(.horizontal, 14)
            .frame(width: width, height: 30, alignment: .leading)
    }

    private func flipToNextMode(from current: Path) {
        guard !turningPage, let mode = nextMode(after: current.region.mode),
              let regions = directory.regions[mode], !regions.isEmpty else { return }
        let index = directory.regions[current.region.mode]?.firstIndex(of: current.region) ?? 0
        let region = regions[min(index, regions.count - 1)]
        guard let providers = directory.providers[region], !providers.isEmpty else { return }
        let next = preferred(mode).flatMap { $0.region == region ? $0 : nil } ?? providers[0]
        let targetHasMultiple = regions.count > 1 && !isSingleColumn && !isTwoColumnMode
        turningPage = true
        if isSingleColumn, let ch = preferredChannel(in: next) {
            moveFocus(to: .channel(ch))
        } else {
            moveFocus(to: (targetHasMultiple || isThreeColumnMode) ? .region(region) : .provider(next))
        }
        withAnimation(reduceMotion ? .easeOut(duration: 0.12) : AppTheme.Motion.directoryPage,
                      completionCriteria: .removed) {
            position = next
            expanded = targetHasMultiple && !isThreeColumnMode && compact
        } completion: {
            turningPage = false
        }
    }

    private func chooseRegion(_ region: Region) {
        guard let current = path, region != current.region, region.mode == current.region.mode,
              let regions = directory.regions[region.mode], let previous = regions.firstIndex(of: current.region),
              let next = regions.firstIndex(of: region), let paths = directory.providers[region],
              let destination = paths.first(where: { $0.provider == current.provider }) ?? paths.first else { return }
        browse(to: destination, forward: next > previous)
    }

    private func chooseProvider(_ provider: Path) {
        guard let current = path, provider != current, provider.region.mode == current.region.mode,
              isTwoColumnMode || provider.region == current.region else { return }
        let items = visibleProviders(for: current)
        guard let previous = items.firstIndex(of: current),
              let next = items.firstIndex(of: provider) else { return }
        browse(to: provider, forward: next > previous)
    }

    private func browse(to next: Path, forward: Bool) {
        browseForward = forward
        withAnimation(reduceMotion ? .easeOut(duration: 0.12) : AppTheme.Motion.panel) {
            position = next
        }
    }

    private func moveFocus(to target: Focus) {
        if let level = target.level { activeLevel = level }
        pendingFocus = focus == target ? nil : target
    }

    private func continueAcrossDirectory(from current: Path, channel id: String, forward: Bool) {
        let rows = current.region.mode == .source ? directory.raw : directory.channels
        guard let indices = directory.rows[current],
              let boundary = forward ? indices.last : indices.first,
              rows[boundary].id == id else { return }
        guard let next = directory.adjacent(to: current, forward: forward),
              let candidates = directory.rows[next],
              let target = forward ? candidates.first : candidates.last else { return }
        input()
        restoredInitialFocus = true
        browsedChannels[current] = id
        browse(to: next, forward: forward)
        moveFocus(to: .channel(rows[target].id))
    }

    private func move(_ direction: MoveCommandDirection, from origin: Focus) {
        guard !turningPage, let path, pendingFocus == nil || pendingFocus == origin else { return }
        if moving == nil, !isSingleColumn, case .channel(let id) = origin, direction == .down || direction == .up {
            continueAcrossDirectory(from: path, channel: id, forward: direction == .down)
            return
        }
        guard direction == .left || direction == .right else { return }
        input()
        restoredInitialFocus = true
        switch (direction, origin) {
        case (.left, .channel(let id)):
            let parent = isSingleColumn ? (directory.locations[id] ?? path) : path
            browsedChannels[parent] = id
            if isSingleColumn {
                if moving == nil { flipToNextMode(from: path) }
            } else {
                moveFocus(to: .provider(parent))
            }
        case (.left, .provider(let parent)):
            if !isTwoColumnMode && (hasMultipleRegions || isThreeColumnMode) {
                if !full {
                    withAnimation(reduceMotion ? nil : AppTheme.Motion.expansion) { expanded = true }
                }
                moveFocus(to: .region(parent.region))
            } else if moving == nil {
                flipToNextMode(from: path)
            }
        case (.left, .region):
            if moving != nil { break }
            flipToNextMode(from: path)
        case (.right, .region):
            moveFocus(to: .provider(path))
        case (.right, .provider(let parent)):
            if case .provider = moving { break }
            if let id = preferredChannel(in: parent) { moveFocus(to: .channel(id)) }
        default: break
        }
    }

    private func column<Rows: View>(_ width: CGFloat, level columnLevel: Int,
                                    activeTarget: Focus? = nil,
                                    initialChannel: String? = nil, firstChannel: String? = nil,
                                    @ViewBuilder rows: @escaping () -> Rows) -> some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 4) { rows() }
                    .padding(4)
            }
            .scrollIndicators(.hidden)
            .modifier(DirectoryScrollFade())
            .frame(width: width)
            .focusSection()
            .task(id: activeTarget) {
                guard let activeTarget, !turningPage, pendingFocus == nil,
                      focus?.level != columnLevel else { return }
                await Task.yield()
                guard !Task.isCancelled, pendingFocus == nil else { return }
                proxy.scrollTo(activeTarget, anchor: .center)
                do { try await Task.sleep(for: .milliseconds(45)) } catch { return }
                guard !Task.isCancelled, pendingFocus == nil, focus?.level != columnLevel else { return }
                proxy.scrollTo(activeTarget, anchor: .center)
            }
            .task(id: turningPage ? nil : pendingFocus) {
                guard !turningPage, let target = pendingFocus, target.level == columnLevel else { return }
                await Task.yield()
                guard !Task.isCancelled, pendingFocus == target else { return }
                proxy.scrollTo(target, anchor: .center)
                await Task.yield()
                guard !Task.isCancelled, pendingFocus == target else { return }
                for attempt in 0..<6 {
                    if attempt > 0 { proxy.scrollTo(target, anchor: .center) }
                    focus = target
                    do { try await Task.sleep(for: .milliseconds(30)) } catch { return }
                    guard pendingFocus == target else { return }
                    if focus == target { break }
                }
                if pendingFocus == target { pendingFocus = nil }
            }
            .task {
                guard let initialChannel, !restoredInitialFocus, pendingFocus == nil else { return }
                #if DEBUG && targetEnvironment(simulator)
                DirectoryTiming.mark("mounted")
                #endif
                let target = Focus.channel(initialChannel)
                // The first row is already mounted. Only off-screen restoration
                // needs a scroll before the focus request.
                if initialChannel != firstChannel {
                    await Task.yield()
                    guard !Task.isCancelled, pendingFocus == nil else { return }
                    proxy.scrollTo(target, anchor: .center)
                    await Task.yield()
                }
                guard !Task.isCancelled, pendingFocus == nil else { return }
                #if DEBUG && targetEnvironment(simulator)
                DirectoryTiming.mark("request")
                #endif
                for _ in 0..<6 {
                    guard !restoredInitialFocus, pendingFocus == nil else { return }
                    focus = target
                    do { try await Task.sleep(for: .milliseconds(40)) } catch { return }
                    if focus == target {
                        restoredInitialFocus = true
                        return
                    }
                }
                restoredInitialFocus = true
            }
        }
    }

    private var dropGapBar: some View {
        HStack(spacing: 6) {
            Circle()
                .fill(Color(red: 0.96, green: 0.65, blue: 0.14))
                .frame(width: 8, height: 8)
            RoundedRectangle(cornerRadius: 2, style: .continuous)
                .fill(Color(red: 0.96, green: 0.65, blue: 0.14))
                .frame(height: 3)
        }
        .shadow(color: Color(red: 0.96, green: 0.65, blue: 0.14).opacity(0.75), radius: 6)
        .padding(.horizontal, 8)
        .padding(.vertical, 2)
    }

    @ViewBuilder
    private func row(_ title: String, target: Focus, active: Bool, onAir: Bool, interactive: Bool,
                     isCarried: Bool = false, showDropGap: Bool = false,
                     onLongPress: (() -> Void)? = nil,
                     action: @escaping () -> Void) -> some View {
        VStack(spacing: 2) {
            if showDropGap { dropGapBar }
            Button {
                if Date().timeIntervalSinceReferenceDate - justPickedUpAt < 0.6 { return }
                action()
            } label: {
                DirectoryLabel(title: title, active: active || isCarried, onAir: onAir, isCarried: isCarried,
                               focused: interactive && focus == target)
                    .opacity(isCarried ? 0.58 : 1.0)
            }
            .buttonStyle(DirectoryButtonStyle())
            .focusEffectDisabled()
            .disabled(!interactive)
            .accessibilityLabel(title)
            .accessibilityAddTraits(active ? .isSelected : [])
            .focused($focus, equals: target)
            .onMoveCommand { move($0, from: target) }
            .simultaneousGesture(
                LongPressGesture(minimumDuration: 0.45)
                    .onEnded { _ in
                        guard let onLongPress else { return }
                        justPickedUpAt = Date().timeIntervalSinceReferenceDate
                        onLongPress()
                    }
            )
        }
        .id(target)
    }

    private func regionColumn(_ path: Path, width: CGFloat) -> some View {
        let interactive = activeLevel == 0
        return column(width, level: 0, activeTarget: .region(path.region)) {
            ForEach(directory.regions[path.region.mode] ?? [], id: \.self) { region in
                let label = region.personal ? LiveSettingsLabels.text("nav.mine") : region.name ?? String(localized: "No Region", bundle: InterfaceLanguage.bundle)
                row(label, target: .region(region), active: region == path.region, onAir: playing?.region == region, interactive: interactive) {
                    chooseRegion(region)
                    if let current = self.path {
                        moveFocus(to: .provider(current))
                    }
                }
            }
        }
    }

    private func visibleProviders(for path: Path) -> [Path] {
        isTwoColumnMode
            ? (directory.regions[path.region.mode] ?? []).flatMap { directory.providers[$0] ?? [] }
            : (directory.providers[path.region] ?? [])
    }

    private func providerColumn(_ path: Path, width: CGFloat) -> some View {
        let interactive = activeLevel == 1
        let items = visibleProviders(for: path)
        return column(width, level: 1, activeTarget: .provider(path)) {
            ForEach(Array(items.enumerated()), id: \.element) { idx, item in
                let title = item.region.personal
                    ? InterfaceLanguage.bundle.localizedString(forKey: item.provider, value: nil, table: nil)
                    : item.provider.isEmpty ? String(localized: "Uncategorised", bundle: InterfaceLanguage.bundle) : item.provider
                let isCarried: Bool = {
                    if case .provider(let name, let origReg, _) = moving {
                        return name == item.provider && origReg == item.region
                    }
                    return false
                }()
                let showGap: Bool = {
                    if case .provider = moving {
                        return !item.region.personal && interactive && focus == .provider(item)
                    }
                    return false
                }()
                let canPickUp = moving == nil && !isTwoColumnMode && interactive && item.region.mode != .source && !item.region.personal && onMoveProvider != nil
                row(title, target: .provider(item), active: item == path, onAir: playing == item, interactive: interactive,
                    isCarried: isCarried, showDropGap: showGap,
                    onLongPress: canPickUp ? {
                        moving = .provider(name: item.provider, originRegion: item.region, originPath: item)
                    } : nil) {
                    if case .provider(let carriedName, let origReg, _) = moving {
                        guard !item.region.personal else { return }
                        let oldIdx = items.firstIndex { $0.provider == carriedName }
                        var order = items.map(\.provider).filter { $0 != carriedName }
                        let adjusted = (oldIdx != nil && oldIdx! < idx) ? idx - 1 : idx
                        let insertAt = max(0, min(adjusted, order.count))
                        order.insert(carriedName, at: insertAt)
                        moving = nil
                        onMoveProvider?(item.region.mode.rawValue, origReg.name ?? "", carriedName, item.region.name ?? "", order)
                        let dropped = Path(region: item.region, provider: carriedName)
                        position = dropped
                        moveFocus(to: .provider(dropped))
                        return
                    }
                    chooseProvider(item)
                    if let id = preferredChannel(in: item) {
                        moveFocus(to: .channel(id))
                    }
                }
            }
            if case .provider(let carriedName, let origReg, _) = moving, path.region.mode != .source && !path.region.personal {
                let endPath = Path(region: path.region, provider: "__drop_end__")
                row("Move to end", target: .provider(endPath), active: false, onAir: false, interactive: interactive,
                    showDropGap: interactive && focus == .provider(endPath)) {
                    var order = items.map(\.provider).filter { $0 != carriedName }
                    order.append(carriedName)
                    moving = nil
                    onMoveProvider?(path.region.mode.rawValue, origReg.name ?? "", carriedName, path.region.name ?? "", order)
                    let dropped = Path(region: path.region, provider: carriedName)
                    position = dropped
                    moveFocus(to: .provider(dropped))
                }
            }
        }
    }

    private func channelColumn(_ path: Path, width: CGFloat) -> some View {
        let list = path.region.mode == .source ? directory.raw : directory.channels
        let indices: [Int] = {
            if !isSingleColumn { return directory.rows[path] ?? [] }
            var seen = Set<Int>()
            var all: [Int] = []
            for reg in directory.regions[path.region.mode] ?? [] {
                for prov in directory.providers[reg] ?? [] {
                    for idx in directory.rows[prov] ?? [] where seen.insert(idx).inserted {
                        all.append(idx)
                    }
                }
            }
            return all
        }()
        let first = indices.first.map { list[$0].id }
        let target = preferredChannel(in: path)
        let interactive = activeLevel == 2
        return column(width, level: 2, activeTarget: target.map(Focus.channel), initialChannel: target, firstChannel: first) {
            if indices.isEmpty && path.region.personal {
                Text(path.provider == "nav.frequent" ? LocalizedStringKey("nav.emptyFrequent") : LocalizedStringKey("nav.emptyFavorites"))
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                    .padding(14)
            }
            ForEach(Array(indices.enumerated()), id: \.element) { pos, index in
                let channel = list[index]
                let active = channel.id == selected
                let isCarried: Bool = {
                    if case .channel(let cid, _, _) = moving { return cid == channel.id }
                    return false
                }()
                let showGap: Bool = {
                    if case .channel = moving {
                        return !path.region.personal && interactive && focus == .channel(channel.id)
                    }
                    return false
                }()
                let canPickUp = moving == nil && !isSingleColumn && interactive && path.region.mode != .source && !path.region.personal && onMoveChannel != nil
                row(channel.displayName, target: .channel(channel.id), active: active, onAir: active, interactive: interactive,
                    isCarried: isCarried, showDropGap: showGap,
                    onLongPress: canPickUp ? {
                        moving = .channel(id: channel.id, name: channel.displayName, origin: path)
                    } : nil) {
                    if case .channel(let carriedId, _, _) = moving {
                        guard !path.region.personal else { return }
                        let ids = indices.map { list[$0].id }
                        let oldPos = ids.firstIndex(of: carriedId)
                        var order = ids.filter { $0 != carriedId }
                        let adjusted = (oldPos != nil && oldPos! < pos) ? pos - 1 : pos
                        let insertAt = max(0, min(adjusted, order.count))
                        order.insert(carriedId, at: insertAt)
                        moving = nil
                        onMoveChannel?(path.region.mode.rawValue, carriedId, path.region.name ?? "", path.provider, order)
                        moveFocus(to: .channel(carriedId))
                        return
                    }
                    select(channel)
                }
            }
            if case .channel(let carriedId, _, _) = moving, path.region.mode != .source && !path.region.personal {
                row("Move to end", target: .channel("__drop_end__"), active: false, onAir: false, interactive: interactive,
                    showDropGap: interactive && focus == .channel("__drop_end__")) {
                    var order = indices.map { list[$0].id }.filter { $0 != carriedId }
                    order.append(carriedId)
                    moving = nil
                    onMoveChannel?(path.region.mode.rawValue, carriedId, path.region.name ?? "", path.provider, order)
                    moveFocus(to: .channel(carriedId))
                }
            }
        }
    }
}

private struct DirectoryButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(.primary)
            .opacity(configuration.isPressed ? 0.75 : 1)
            .focusEffectDisabled()
    }
}

private struct DirectoryPageFace: ViewModifier, Animatable {
    nonisolated var phase: Double
    nonisolated var animatableData: Double {
        get { phase }
        set { phase = newValue }
    }

    func body(content: Content) -> some View {
        // The outgoing face reaches edge-on at the midpoint, when the incoming face takes over.
        let turn = min(1, abs(phase) * 2)
        let eased = turn * turn * (3 - 2 * turn)
        return content
            .rotation3DEffect(.degrees((phase < 0 ? -89 : 89) * eased), axis: (x: 0, y: 1, z: 0),
                              perspective: 0.35)
            .opacity(1 - eased)
    }
}

private struct DirectoryScrollFade: ViewModifier {
    private let fadeHeight: CGFloat = 52

    private struct Overflow: Equatable {
        var above = false
        var below = false
    }
    @State private var overflow = Overflow()

    func body(content: Content) -> some View {
        content
            .onScrollGeometryChange(for: Overflow.self) { geometry in
                Overflow(
                    above: geometry.contentOffset.y + geometry.contentInsets.top > 1,
                    below: geometry.contentSize.height + geometry.contentInsets.bottom
                        - geometry.contentOffset.y - geometry.containerSize.height > 1
                )
            } action: { _, value in
                overflow = value
            }
            .mask {
                VStack(spacing: 0) {
                    LinearGradient(colors: [overflow.above ? .clear : .black, .black],
                                   startPoint: .top, endPoint: .bottom)
                        .frame(height: fadeHeight)
                    Rectangle()
                    LinearGradient(colors: [.black, overflow.below ? .clear : .black],
                                   startPoint: .top, endPoint: .bottom)
                        .frame(height: fadeHeight)
                }
            }
    }
}

private struct DirectoryLabel: View {
    let title: String
    let active: Bool
    let onAir: Bool
    let isCarried: Bool
    let focused: Bool
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let font = Font.system(size: 26, weight: focused || active ? .semibold : .regular)
        let textColor: Color = focused ? AppTheme.focusedForeground : AppTheme.primaryText
        HStack(spacing: 8) {
            if isCarried {
                Image(systemName: "arrow.up.arrow.down")
                    .font(.system(size: 12, weight: .bold))
                    .foregroundStyle(textColor)
                    .accessibilityHidden(true)
            } else if onAir {
                Path { path in
                    path.addLines([
                        CGPoint(x: 0, y: 4), CGPoint(x: 14, y: 4), CGPoint(x: 14, y: 0),
                        CGPoint(x: 24, y: 7), CGPoint(x: 14, y: 14), CGPoint(x: 14, y: 10),
                        CGPoint(x: 0, y: 10)
                    ])
                    path.closeSubpath()
                }
                .fill(textColor)
                .frame(width: 24, height: 14)
                .accessibilityHidden(true)
            }
            if focused && !reduceMotion {
                TVMarqueeText(text: title, font: font, color: textColor, active: true)
            } else {
                Text(verbatim: title)
                    .font(font)
                    .foregroundStyle(textColor)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
        }
        .padding(.horizontal, 14)
        .frame(maxWidth: .infinity, minHeight: 50, maxHeight: 50, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .fill(focused ? AppTheme.focusedFill : (active ? AppTheme.selectedFill : Color.clear))
                .shadow(
                    color: focused ? AppTheme.focusShadow(for: colorScheme) : .clear,
                    radius: focused ? 8 : 0,
                    y: focused ? 3 : 0
                )
        )
        .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: focused)
        .contentShape(Rectangle())
    }
}
