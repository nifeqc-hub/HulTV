import SwiftUI

struct ProgrammeGuideView: View {
    private enum TimelineFocus: Hashable {
        case timeline
        case candidates
    }

    let model: LibraryModel
    let didSelect: () -> Void
    let close: () -> Void
    @FocusState private var focusedProgramme: String?
    @FocusState private var sportsFocus: Bool
    @FocusState private var timelineFocus: TimelineFocus?
    @State private var showsFullLibrary = false
    @State private var showProgrammeSpinner = false
    @State private var capturedPoster: (target: String, image: UIImage)?
    private static let posterSize = CGSize(width: 500, height: 280)
    private static let selectedRowHeight: CGFloat = 118
    @State private var timelineIndex = 0
    @State private var timelineEndToken: UInt64?
    @State private var showsCandidates = false
    @State private var candidateIndex = 0
    @State private var correction: ProgrammeSummary.Choice?
    @State private var returnID: String?
    @State private var window = 0
    @State private var pattern: (String, ProgrammePattern)?
    @State private var roots: [String] = []
    @State private var branches: [String: [String]] = [:]
    @State private var categoryRoot: String?
    @State private var filter = ProgrammeFilter()
    @AppStorage("guide.sports.enabled") private var savedSports = false
    @AppStorage("guide.sports.teams") private var savedTeams = ""
    @State private var teamDraft = ""
    @State private var editingSports = false
    @State private var fixtureIDs: [String] = []
    @State private var selectedProgramme: String?
    @State private var previewIndex = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.locale) private var locale
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        ZStack(alignment: .trailing) {
            if let message = ruleNotice {
                emptyProgrammeNotice(message)
                    .task { await Task.yield(); timelineFocus = .timeline }
            } else if editingSports {
                sportsEditor
            } else if let correction, let programme = selected, let page = model.guidePage {
                ProgrammeCorrectionView(model: model) { finishCorrection(page, programme, correction) }
                    .onExitCommand { self.correction = nil }
            } else if let selected, let page = model.guidePage {
                choices(selected, page)
                    .transition(.move(edge: .trailing).combined(with: .opacity))
                    .onExitCommand { collapse(selected.id) }
            } else if showsFullLibrary {
                ScrollViewReader { proxy in
                    HStack(spacing: 24) {
                        if let page = model.guidePage, page.programmes.indices.contains(previewIndex) {
                            timelinePosterCard(page.programmes[previewIndex])
                                .accessibilityHidden(true)
                        }
                        listing
                    }
                    .onChange(of: focusedProgramme) { _, id in
                        model.schedule.input()
                        guard let id, let page = model.guidePage else { return }
                        // Only the visible, bounded results page participates in focus changes.
                        if let index = page.programmes.firstIndex(where: { $0.id == id }) { previewIndex = index }
                    }
                    .onChange(of: model.guidePage?.offset) { _, _ in previewIndex = 0 }
                    .task {
                        let page = model.guidePage
                        let id = returnID ?? page?.programmes.first?.id
                        returnID = nil
                        guard let id, page?.programmes.contains(where: { $0.id == id }) == true else { return }
                        proxy.scrollTo(id, anchor: .center)
                        await Task.yield()
                        if !Task.isCancelled { focusedProgramme = id }
                    }
                }
                .transition(.move(edge: .trailing).combined(with: .opacity))
                .onExitCommand(perform: close)
            } else {
                compactTimelineDrawer
                    .transition(.move(edge: .trailing).combined(with: .opacity))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
        .onAppear {
            showsFullLibrary = savedSports && !savedTeams.isEmpty
            showsCandidates = false
            filter = ProgrammeFilter(curated: true, personalPicks: true, fixtureTerms: savedSports ? savedTeams : "")
            if ruleNotice == nil { reload() }
        }
        .task(id: filter.fixtureTerms) {
            fixtureIDs = []
            guard !filter.fixtureTerms.isEmpty else { return }
            let result = try? await model.requestAsync(["kind": "fixtureChannels", "terms": filter.fixtureTerms])
            if !Task.isCancelled { fixtureIDs = result?.fixture_channels ?? [] }
        }
        .onChange(of: showsFullLibrary) { _, open in
            if open { model.prepareProgrammeLibrary() }
        }
        .onChange(of: model.guidePage?.token, initial: true) { _, _ in
            let groups = model.guidePage?.branches ?? [:]
            roots = groups.keys.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
            branches = groups
        }
        .onDisappear { model.closeProgrammes() }
    }

    // MARK: - Quick programme rail

    private var compactTimelineDrawer: some View {
        let page = model.guidePage
        let airings = page?.programmes ?? []
        let safeIndex = airings.isEmpty ? 0 : min(max(timelineIndex, 0), airings.count - 1)
        let activeAiring = airings.isEmpty ? nil : airings[safeIndex]
        let candidates = activeAiring?.candidates ?? []

        return GeometryReader { geometry in
            let drawerHeight = geometry.size.height
            let slotY = min(268, max(220, drawerHeight * 0.28))
            let width = min(Self.posterSize.width, geometry.size.width * 0.27)
            let size = CGSize(width: width, height: width * 0.56)
            let railWidth = min(600, geometry.size.width * 0.32)

            HStack(alignment: .top, spacing: 36) {
                Spacer(minLength: 0)

                if let page, let activeAiring {
                    ZStack(alignment: .topLeading) {
                        if showsCandidates, !candidates.isEmpty {
                            timelineCandidateRail(activeAiring, candidates: candidates, page: page, size: size)
                                .transition(.move(edge: .trailing).combined(with: .opacity))
                        } else {
                            timelinePosterCard(activeAiring, size: size)
                                .transition(.opacity.combined(with: .scale(scale: 0.97)))
                        }
                    }
                    .frame(width: size.width, height: size.height)
                    .clipped()
                    .offset(y: slotY + (Self.selectedRowHeight - size.height) / 2)
                }

                if page == nil {
                    if let error = model.programmeLoadError {
                        VStack(alignment: .leading, spacing: 16) {
                            TVNoticeBanner(message: LocalizedStringKey(error))
                            Button("Retry", action: reload)
                                .buttonStyle(TVPillButtonStyle())
                        }
                        .padding(AppTheme.Layout.panelPadding)
                        .frame(width: 520, alignment: .leading)
                        .tvFrostedPanel()
                        .padding(.top, slotY)
                        .onExitCommand(perform: close)
                    } else {
                        // Keep Back available while reading. A fast first page needs no interim panel.
                        ProgressView().controlSize(.small)
                            .accessibilityIdentifier("programme.loading")
                            .opacity(showProgrammeSpinner ? 1 : 0)
                            .frame(width: 100, height: Self.selectedRowHeight)
                            .padding(.top, slotY)
                            .focusable()
                            .focusEffectDisabled()
                            .onExitCommand(perform: close)
                            .task {
                                showProgrammeSpinner = false
                                try? await Task.sleep(for: .milliseconds(250))
                                if !Task.isCancelled { showProgrammeSpinner = true }
                            }
                    }
                } else if airings.isEmpty {
                    emptyProgrammeNotice(page?.truncated == true
                                         ? "This period has many airings. Only some results are shown."
                                         : "No matching programmes in the next three days")
                        .padding(.top, slotY)
                } else if let page {
                    timelineRail(airings: airings, anchorIndex: safeIndex, page: page, slotY: slotY, width: railWidth)
                        .frame(width: railWidth, height: drawerHeight, alignment: .topLeading)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
        }
        .animation(reduceMotion ? nil : AppTheme.Motion.hierarchy, value: showsCandidates)
        .onChange(of: model.guidePage?.token) { _, _ in
            let matched = model.guidePage?.programmes ?? []
            if let page = model.guidePage, page.token == timelineEndToken {
                timelineEndToken = nil
                timelineIndex = max(0, matched.count - 1)
            } else if let page = model.guidePage, let currentID = page.restored,
               let idx = matched.firstIndex(where: { $0.id == currentID }) {
                timelineIndex = idx
            } else {
                timelineIndex = 0
            }
            showsCandidates = false
            candidateIndex = 0
            Task { @MainActor in
                await Task.yield()
                guard !showsCandidates, !showsFullLibrary else { return }
                timelineFocus = .timeline
            }
        }
        .task {
            await Task.yield()
            if !Task.isCancelled && !showsFullLibrary {
                timelineFocus = .timeline
            }
        }
    }

    private var ruleNotice: LocalizedStringKey? {
        switch model.programmeRulesSettings.state {
        case "missing": "No programme rules"
        case "error": "Programme rule error"
        default: nil
        }
    }

    private func emptyProgrammeNotice(_ message: LocalizedStringKey) -> some View {
        let shape = RoundedRectangle(cornerRadius: AppTheme.Layout.floatingCornerRadius, style: .continuous)
        let accent = Color(red: 0.55, green: 0.86, blue: 1)

        return HStack(spacing: 16) {
            Image(systemName: "calendar.badge.clock")
                .font(.system(size: 25, weight: .medium))
                .foregroundStyle(accent)
                .frame(width: 48, height: 48)
                .background(accent.opacity(0.12), in: Circle())
                .accessibilityHidden(true)
            Text(message)
                .font(AppTheme.Typography.secondaryTitle)
                .foregroundStyle(.white)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: 416, alignment: .leading)
        .fixedSize(horizontal: true, vertical: false)
        .padding(.leading, 18)
        .padding(.trailing, 26)
        .padding(.vertical, 16)
        .background {
            shape.fill(.regularMaterial)
            shape.fill(LinearGradient(
                colors: [Color(red: 0.08, green: 0.16, blue: 0.23), Color(red: 0.05, green: 0.07, blue: 0.12)],
                startPoint: .topLeading, endPoint: .bottomTrailing
            )).opacity(0.88)
        }
        .overlay(shape.strokeBorder(.white.opacity(0.16), lineWidth: 1))
        .shadow(color: .black.opacity(0.25), radius: 16, y: 8)
        .focusable()
        .focusEffectDisabled()
        .focused($timelineFocus, equals: .timeline)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("programme.empty")
        .onExitCommand(perform: close)
    }

    private func timelineRail(
        airings: [ProgrammeSummary],
        anchorIndex: Int,
        page: GuidePage,
        slotY: CGFloat,
        width: CGFloat
    ) -> some View {
        let lower = max(0, anchorIndex - 2)
        let upper = min(airings.count - 1, anchorIndex + 4)
        let indices = lower..<(upper + 1)

        return ZStack(alignment: .topLeading) {
            ForEach(indices, id: \.self) { idx in
                let item = airings[idx]
                let delta = idx - anchorIndex
                let distance = abs(delta)
                let isSelected = delta == 0
                let isFocused = isSelected && timelineFocus == .timeline
                let isLive = item.live
                let arcX = pow(CGFloat(distance), 1.45) * 14
                let cardY: CGFloat = switch delta {
                case -2: slotY - 208
                case -1: slotY - 112
                case 0: slotY
                default: slotY + CGFloat(delta) * 120 + 6
                }
                let cardScale: CGFloat = switch delta {
                case -2: 0.86
                case -1: 0.94
                case 0: 1.0
                default: max(0.84, 1.0 - CGFloat(distance) * 0.035)
                }
                let cardOpacity: Double = switch delta {
                case -2: 0.38
                case -1: 0.72
                case 0: 1.0
                default: max(0.76, 1.0 - Double(distance) * 0.06)
                }
                let topBlur: CGFloat = delta == -2 ? 2.2 : (delta == -1 ? 0.6 : 0)

                timelineCard(item, page: page, isLive: isLive, isCurrent: item.id == page.current,
                             isSelected: isSelected, isFocused: isFocused, width: width * 0.87)
                    .scaleEffect(cardScale, anchor: .leading)
                    .opacity(cardOpacity)
                    .blur(radius: topBlur)
                    .offset(x: arcX, y: cardY)
                    .transition(reduceMotion ? .identity : .opacity)
                    .zIndex(Double(10 - distance))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .contentShape(Rectangle())
        .focusable(!showsCandidates)
        .focusEffectDisabled()
        .focused($timelineFocus, equals: .timeline)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(airings[anchorIndex].title)
        .accessibilityIdentifier("programme.timeline")
        .onTapGesture {
            activateTimelineItem(airings[anchorIndex], page: page)
        }
        .onMoveCommand { direction in
            switch direction {
            case .up:
                stepTimeline(to: anchorIndex - 1, count: airings.count)
            case .down:
                stepTimeline(to: anchorIndex + 1, count: airings.count)
            case .left:
                openTimelineCandidates(airings[anchorIndex], page: page)
            case .right:
                break
            @unknown default:
                break
            }
        }
        .onExitCommand(perform: close)
    }

    private func stepTimeline(to next: Int, count: Int) {
        model.schedule.input()
        if let page = model.guidePage, next < 0 || next >= count {
            let offset = page.offset + (next < 0 ? -page.size : page.size)
            guard offset >= 0, offset < page.total else {
                let target = window + (next < 0 ? -1 : 1)
                if (0..<page.window_count).contains(target) {
                    loadTimelineWindow(target, reference: page.reference, backward: next < 0)
                }
                return
            }
            model.showProgrammePage(offset: offset) { newPage in
                timelineIndex = next < 0 ? max(0, newPage.programmes.count - 1) : 0
            }
            return
        }
        let clamped = min(max(next, 0), count - 1)
        guard clamped != timelineIndex else { return }
        if reduceMotion {
            timelineIndex = clamped
        } else {
            withAnimation(AppTheme.Motion.programmeRail) {
                timelineIndex = clamped
            }
        }
        showsCandidates = false
        candidateIndex = 0
    }

    private func activateTimelineItem(_ item: ProgrammeSummary, page: GuidePage) {
        if item.can_play_default == true, let preferred = item.default_choice {
            if model.selectProgramme(token: page.token, programme: item.id, choice: preferred, reuseCurrent: true) {
                didSelect()
            }
        } else if !item.channels.isEmpty {
            openTimelineCandidates(item, page: page)
        }
    }

    private func openTimelineCandidates(_ item: ProgrammeSummary, page: GuidePage) {
        guard !item.channels.isEmpty else { return }
        let activate: () -> Void = {
            candidateIndex = 0
            showsCandidates = true
            Task { @MainActor in
                await Task.yield()
                guard showsCandidates else { return }
                timelineFocus = .candidates
            }
        }
        if item.offset > 0, item.step > 0 {
            model.moveChoices(item, token: page.token, by: -(item.offset / item.step)) {
                activate()
            }
        } else {
            activate()
        }
    }

    private func isWatching(_ choice: ProgrammeSummary.Choice) -> Bool {
        (model.selection?.canonical_id ?? model.selection?.id) == choice.id && model.status == .playing
    }

    private func timelineCard(
        _ item: ProgrammeSummary,
        page: GuidePage,
        isLive: Bool,
        isCurrent: Bool,
        isSelected: Bool,
        isFocused: Bool,
        width: CGFloat
    ) -> some View {
        let shape = RoundedRectangle(cornerRadius: 22, style: .continuous)
        let primaryChannel = item.default_choice?.name ?? ""
        let startDate = Date(timeIntervalSince1970: TimeInterval(item.start))
        let remainingMinutes: Int? = {
            guard isLive, let stop = item.stop else { return nil }
            let left = Int((stop - page.reference) / 60)
            return left > 0 ? left : nil
        }()
        let subtitleLine: String = {
            item.recognition?.target.categoryWithLanguage ?? ""
        }()
        let channelCount = item.channel_count ?? item.choice_total ?? item.channels.count
        return HStack(spacing: 16) {
            // Left time + live/day column
            VStack(alignment: .center, spacing: 4) {
                Text(startDate, format: .dateTime.hour(.twoDigits(amPM: .omitted)).minute())
                    .font(.system(size: 26, weight: .bold))
                    .monospacedDigit()
                if isLive {
                    Text("Live now")
                        .font(.system(size: 16, weight: .semibold))
                        .opacity(0.84)
                        .lineLimit(1)
                } else {
                    Text(startDate, format: .dateTime.month().day())
                        .font(.system(size: 16, weight: .medium))
                        .opacity(0.76)
                        .lineLimit(1)
                }
            }
            .frame(width: 96)

            // Center title + category + live dot & channel
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: item.title)
                    .font(.system(size: 24, weight: .bold))
                    .lineLimit(1)

                if !subtitleLine.isEmpty {
                    Text(verbatim: subtitleLine)
                        .font(.system(size: 19, weight: .regular))
                        .foregroundStyle(isFocused ? AppTheme.focusedSecondaryForeground : AppTheme.secondaryText)
                        .lineLimit(1)
                }

                HStack(spacing: 6) {
                    if isLive {
                        Circle()
                            .fill(Color.green)
                            .frame(width: 9, height: 9)
                    }
                    if isCurrent {
                        Text("Current Channel")
                            .font(.system(size: 19, weight: .semibold))
                        Text(verbatim: "·")
                    }
                    if let remainingMinutes {
                        Text(verbatim: "\(remainingMinutes) min")
                    } else {
                        Text(isLive ? LocalizedStringKey("Live now") : LocalizedStringKey("Upcoming"))
                    }
                    if !primaryChannel.isEmpty {
                        Text(verbatim: "· " + primaryChannel)
                    }
                    if channelCount > 1 {
                        Text("\(channelCount) 个频道")
                            .layoutPriority(1)
                    }
                }
                .font(.system(size: 19, weight: .regular))
                .foregroundStyle(isFocused ? AppTheme.focusedSecondaryForeground : AppTheme.secondaryText)
                .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            Image(systemName: isLive ? "play.fill" : "clock")
                .font(.system(size: 18, weight: .semibold))
                .foregroundStyle(isFocused ? AppTheme.focusedSecondaryForeground : AppTheme.secondaryText)
        }
        .foregroundStyle(isFocused ? AppTheme.focusedForeground : AppTheme.primaryText)
        .padding(.horizontal, 20)
        .frame(width: width, height: isSelected ? Self.selectedRowHeight : 110, alignment: .leading)
        .background {
            if isFocused {
                shape.fill(AppTheme.focusedFill)
            } else {
                ZStack {
                    shape.fill(.thickMaterial)
                    shape.fill(AppTheme.glassTint(for: colorScheme))
                }
            }
        }
        .overlay(
            shape.strokeBorder(
                isFocused
                    ? (colorScheme == .light ? Color.black.opacity(0.06) : .clear)
                    : AppTheme.panelBorder(for: colorScheme),
                lineWidth: 1
            )
        )
        .shadow(
            color: isFocused ? AppTheme.focusShadow(for: colorScheme) : AppTheme.panelShadow(for: colorScheme),
            radius: isFocused ? 20 : 12,
            y: isFocused ? 10 : 6
        )
    }

    private func timelinePosterCard(_ item: ProgrammeSummary, size: CGSize = ProgrammeGuideView.posterSize) -> some View {
        let scale = size.width / Self.posterSize.width
        let title = item.poster?.title ?? (item.subtitle.isEmpty ? item.title : item.subtitle)
        let intro = item.poster?.summary ?? (item.description.isEmpty ? item.editorial_description ?? "" : item.description)
        let baseCategory = item.poster?.category ?? item.recognition?.target.category ?? ""
        let category: String = {
            guard let lang = item.recognition?.target.localizedLanguage else { return baseCategory }
            return baseCategory.isEmpty ? lang : "\(baseCategory) · \(lang)"
        }()
        return ZStack(alignment: .bottomTrailing) {
            if let image = posterImage(for: item) {
                Image(uiImage: image)
                    .resizable()
                    .scaledToFill()
                    .frame(width: size.width, height: size.height)
                    .clipped()
            } else {
                LinearGradient(colors: [Color.indigo, Color.teal.opacity(0.75), Color.black],
                               startPoint: .topLeading, endPoint: .bottomTrailing)
            }
            LinearGradient(stops: [.init(color: .clear, location: 0.4),
                                   .init(color: .black.opacity(0.9), location: 1)],
                           startPoint: .topTrailing, endPoint: .bottomTrailing)
            ViewThatFits(in: .vertical) {
                posterCopy(title, intro: intro, category: category, lines: 2, scale: scale)
                posterCopy(title, intro: intro, category: category, lines: 1, scale: scale)
                posterCopy(title, intro: "", category: category, lines: 0, scale: scale)
                posterCopy(title, intro: "", category: "", lines: 0, scale: scale)
            }
            .multilineTextAlignment(.trailing)
            .foregroundStyle(.white)
            .frame(width: size.width * 0.8, height: size.height * 0.47, alignment: .bottomTrailing)
            .padding(.trailing, 24 * scale)
            .padding(.bottom, 22 * scale)
        }
        .frame(width: size.width, height: size.height)
        .clipShape(RoundedRectangle(cornerRadius: 24 * scale, style: .continuous))
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("programme.poster")
        .allowsHitTesting(false)
        .task(id: "\(item.recognition?.target.id ?? "")|\(model.posterRevision)") {
            guard let id = item.recognition?.target.id else { return }
            let image = await ProgrammePosters.shared.image(for: id)
            guard !Task.isCancelled else { return }
            capturedPoster = image.map { (id, UIImage(cgImage: $0)) }
        }
    }

    private func posterCopy(_ title: String, intro: String, category: String, lines: Int, scale: CGFloat) -> some View {
        let japanese = locale.language.languageCode?.identifier == "ja"
        return VStack(alignment: .trailing, spacing: 6 * scale) {
            if !category.isEmpty {
                Text(verbatim: category)
                    .font(.system(size: 16 * scale, weight: .semibold))
                    .lineLimit(1)
            }
            Text(verbatim: title)
                .font(.system(size: 28 * scale, weight: .bold))
                .monospacedDigit()
                .lineLimit(2)
                .truncationMode(.tail)
            if !intro.isEmpty {
                Text(verbatim: intro)
                    .font(.system(size: 19 * scale))
                    .monospacedDigit()
                    .tracking(japanese ? 0.19 * scale : 0)
                    .lineSpacing((japanese ? 5.5 : 4) * scale)
                    .lineLimit(lines)
                    .truncationMode(.tail)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
    }

    private func posterImage(for item: ProgrammeSummary) -> UIImage? {
        if let capturedPoster, capturedPoster.target == item.recognition?.target.id {
            return capturedPoster.image
        }
        // Artwork references are content hashes, never URLs. Prefer the full-size local copy.
        for artwork in item.artwork ?? [] {
            for digest in [artwork.full, artwork.preview] {
                guard digest.utf8.count == 64, digest.allSatisfy({ $0.isHexDigit }) else { continue }
                if let image = UIImage(named: "ProgrammeArt/\(digest).jpg") { return image }
            }
        }
        return nil
    }

    private func timelineCandidateRail(
        _ item: ProgrammeSummary,
        candidates: [ProgrammeSummary.Choice],
        page: GuidePage,
        size: CGSize
    ) -> some View {
        let scale = size.width / Self.posterSize.width
        let clamped = min(max(candidateIndex, 0), candidates.count - 1)
        let rowCount = min(3, candidates.count)
        let start = min(max(0, clamped - 1), max(0, candidates.count - rowCount))
        return VStack(alignment: .leading, spacing: 6 * scale) {
            Text("Channels")
                .font(.system(size: 22 * scale, weight: .semibold))
                .lineLimit(1)
                .padding(.bottom, 2 * scale)
            ForEach(start..<min(start + rowCount, candidates.count), id: \.self) { idx in
                let choice = candidates[idx]
                let active = idx == clamped
                HStack(spacing: 10 * scale) {
                    VStack(alignment: .leading, spacing: 3 * scale) {
                        Text(verbatim: choice.name)
                            .font(.system(size: 20 * scale, weight: .medium))
                            .lineLimit(1)
                            .truncationMode(.tail)
                        if choice.distinguish_source == true && !choice.source_name.isEmpty {
                            Text(verbatim: choice.source_name)
                                .font(.system(size: 15 * scale))
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .opacity(0.75)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    Group {
                        if choice.live && isWatching(choice) { Text("Playing") }
                        else if choice.live { Text("Live now") }
                        else { Text(Date(timeIntervalSince1970: TimeInterval(choice.start)), style: .time) }
                    }
                    .font(.system(size: 15 * scale))
                    .monospacedDigit()
                    .lineLimit(1)
                    .minimumScaleFactor(0.78)
                    .frame(width: 124 * scale, alignment: .trailing)
                    .opacity(0.82)
                }
                .foregroundStyle(active ? AppTheme.focusedForeground : AppTheme.primaryText)
                .padding(.horizontal, 12 * scale)
                .frame(height: 64 * scale)
                .background(RoundedRectangle(cornerRadius: 12 * scale)
                    .fill(active ? AppTheme.focusedFill : AppTheme.subtleFill))
                .mask {
                    let moreAbove = idx == start && (start > 0 || item.offset > 0)
                    let moreBelow = idx == start + rowCount - 1 && (idx + 1 < candidates.count || item.hasNext)
                    LinearGradient(stops: [
                        .init(color: moreAbove && !active ? .clear : .black, location: 0),
                        .init(color: .black, location: 0.14),
                        .init(color: .black, location: 0.86),
                        .init(color: moreBelow && !active ? .clear : .black, location: 1),
                    ], startPoint: .top, endPoint: .bottom)
                }
            }
        }
        .padding(.horizontal, 30 * scale)
        .padding(.vertical, 16 * scale)
        .frame(width: size.width, height: size.height, alignment: .topLeading)
        .tvFrostedPanel(cornerRadius: 24 * scale)
        .clipShape(RoundedRectangle(cornerRadius: 24 * scale))
        .contentShape(Rectangle())
        .focusable(showsCandidates)
        .focusEffectDisabled()
        .focused($timelineFocus, equals: .candidates)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([candidates[clamped].name,
                             candidates[clamped].distinguish_source == true ? candidates[clamped].source_name : ""]
            .filter { !$0.isEmpty }.joined(separator: ", "))
        .accessibilityIdentifier("programme.candidates")
        .onTapGesture {
            let chosen = candidates[clamped]
            if chosen.live,
               model.selectProgramme(token: page.token, programme: item.id, choice: chosen, reuseCurrent: true) {
                didSelect()
            }
        }
        .onMoveCommand { direction in
            switch direction {
            case .up:
                if clamped == 0 {
                    model.moveChoices(item, token: page.token, by: -1) { candidateIndex = item.step - 1 }
                } else { candidateIndex = clamped - 1 }
            case .down:
                if clamped + 1 == candidates.count {
                    model.moveChoices(item, token: page.token, by: 1) { candidateIndex = 0 }
                } else { candidateIndex = clamped + 1 }
            case .right:
                closeTimelineCandidates(item, page: page)
            default:
                break
            }
        }
        .onExitCommand { closeTimelineCandidates(item, page: page) }
    }

    private func closeTimelineCandidates(_ item: ProgrammeSummary, page: GuidePage) {
        showsCandidates = false
        Task { @MainActor in
            await Task.yield()
            guard !showsCandidates else { return }
            timelineFocus = .timeline
        }
        if item.offset > 0, item.step > 0 {
            model.moveChoices(item, token: page.token, by: -(item.offset / item.step))
        }
    }

    // MARK: - Full Programme Library (2nd Right Press)

    private var selected: ProgrammeSummary? {
        guard let selectedProgramme else { return nil }
        return model.guidePage?.programmes.first { $0.id == selectedProgramme }
    }

    private func collapse(_ id: String) {
        selectedProgramme = nil
        pattern = nil
        returnID = id
    }

    private func finishCorrection(_ page: GuidePage, _ item: ProgrammeSummary, _ choice: ProgrammeSummary.Choice) {
        correction = nil
        guard model.programmeCorrection == nil else { return }
        selectedProgramme = nil
        pattern = nil
        var anchor: [String: Any] = ["title": item.title, "channel": choice.id, "source": choice.source_slot,
                                     "start": choice.start]
        anchor["stop"] = choice.stop
        model.openProgrammes(filter, window: window, reference: page.reference, anchor: anchor) { restored in
            selectedProgramme = restored.restored
            if restored.restored == nil { model.guideNotice = "No unique match. Select the airing again." }
        }
    }

    private func choices(_ item: ProgrammeSummary, _ page: GuidePage) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            VStack(alignment: .leading, spacing: 6) {
                Text(verbatim: item.title)
                    .font(AppTheme.Typography.primaryTitle)
                    .foregroundStyle(AppTheme.primaryText)
                if !item.subtitle.isEmpty {
                    Text(verbatim: item.subtitle)
                        .font(AppTheme.Typography.rowTitle)
                        .foregroundStyle(AppTheme.primaryText)
                }
                if !item.displayDescription.isEmpty {
                    Text(verbatim: item.displayDescription)
                        .font(AppTheme.Typography.rowDetail)
                        .lineLimit(4)
                        .foregroundStyle(AppTheme.secondaryText)
                }
            }
            if let notice = model.guideNotice { TVNoticeBanner(message: LocalizedStringKey(notice)) }
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    ChoicePages(model: model, item: item, token: page.token)
                    ForEach(item.candidates, id: \.key) { choice in
                        VStack(alignment: .leading, spacing: 8) {
                            HStack(spacing: 12) {
                                Button {
                                    if model.selectProgramme(token: page.token, programme: item.id, choice: choice) { didSelect() }
                                } label: {
                                    HStack {
                                        Text(verbatim: choice.name)
                                            .font(AppTheme.Typography.rowTitleEmphasized)
                                            .lineLimit(2)
                                        Spacer()
                                        Text(Date(timeIntervalSince1970: TimeInterval(choice.start)), style: .time)
                                            .font(AppTheme.Typography.rowDetail)
                                            .opacity(0.75)
                                    }
                                    .padding(.horizontal, 16)
                                    .padding(.vertical, 12)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                }
                                .buttonStyle(TVCardButtonStyle())
                                .accessibilityLabel(choice.name)
                                .disabled(!choice.live)

                                Button("Correct Show") {
                                    model.airingCorrection(token: page.token, programme: item.id, choice: choice)
                                    if model.programmeCorrection != nil { correction = choice }
                                    else { model.guideNotice = model.programmeNotice }
                                }
                                .buttonStyle(TVPillButtonStyle())
                                .accessibilityLabel(String(localized: "Correct Show", bundle: InterfaceLanguage.bundle) + " · " + choice.name)

                                if item.recognition != nil {
                                    Button("Frequency") {
                                        if let result = model.pattern(token: page.token, programme: item.id,
                                                                      choice: choice, now: page.reference) {
                                            pattern = (choice.key, result)
                                        }
                                    }
                                    .buttonStyle(TVPillButtonStyle())
                                }
                            }
                            if let pattern, pattern.0 == choice.key {
                                Text(verbatim: pattern.1.summary)
                                    .font(AppTheme.Typography.rowDetail)
                                    .foregroundStyle(AppTheme.secondaryText)
                                    .padding(.horizontal, 12)
                            }
                        }
                    }
                }
                .padding(6)
            }
            .scrollIndicators(.hidden)
            Button { collapse(item.id) } label: {
                TVMenuRowLabel(title: "Back to Show", systemImage: "arrow.uturn.backward")
            }
            .buttonStyle(TVMenuRowButtonStyle())
        }
        .padding(28)
        .frame(width: 920, alignment: .topLeading)
        .frame(maxHeight: 860, alignment: .topLeading)
        .tvFrostedPanel()
        .padding(.trailing, 42)
        .padding(.vertical, 42)
        .focusSection()
    }

    private var sportsTitle: LocalizedStringKey {
        filter.fixtureTerms.isEmpty ? "Match filters" : "My matches"
    }

    private var sportsEditor: some View {
        VStack(alignment: .leading, spacing: 22) {
            TVPanelHeader(title: "Match filters", systemImage: "sportscourt")
            Text("Enter teams or competitions separated by commas. Any one match is enough.")
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(AppTheme.secondaryText)
                .fixedSize(horizontal: false, vertical: true)
            TextField("Team or competition", text: $teamDraft)
                .autocorrectionDisabled()
                .accessibilityIdentifier("sports.teams")
            Button("Save and apply") { saveSports(true) }
                .buttonStyle(TVPillButtonStyle())
                .accessibilityIdentifier("sports.apply")
            AdaptiveActions {
                Button("Turn off filters") { saveSports(false) }
                    .buttonStyle(TVPillButtonStyle())
                    .accessibilityIdentifier("sports.off")
                Button("Cancel") { editingSports = false }
                    .buttonStyle(TVPillButtonStyle())
            }
        }
        .padding(AppTheme.Layout.panelPadding)
        .frame(width: 790, alignment: .leading)
        .tvFrostedPanel()
        .padding(.trailing, 42)
        .onExitCommand { editingSports = false }
    }

    private func saveSports(_ applyList: Bool) {
        if applyList {
            savedTeams = teamDraft.components(separatedBy: CharacterSet(charactersIn: ",，、;；\n"))
                .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }.joined(separator: "、")
        }
        savedSports = applyList && !savedTeams.isEmpty
        filter = ProgrammeFilter(curated: true, personalPicks: true, fixtureTerms: savedSports ? savedTeams : "")
        editingSports = false
        categoryRoot = nil
        fixtureIDs = []
        previewIndex = 0
        window = 0
        reload()
    }

    @ViewBuilder private var directFixtures: some View {
        if !filter.fixtureTerms.isEmpty && window == 0 && !fixtureIDs.isEmpty {
            Text("Matches in subscriptions")
                .font(AppTheme.Typography.rowTitleEmphasized)
                .accessibilityIdentifier("sports.listings")
            ForEach(fixtureIDs, id: \.self) { id in
                if let channel = model.channelIndex[id] {
                    Button {
                        guard let current = model.channelIndex[id] else { return }
                        model.select(current)
                        didSelect()
                    } label: {
                        Text(verbatim: channel.displayName)
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                            .font(AppTheme.Typography.rowTitle)
                            .padding(16)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(TVCardButtonStyle(isSelected: false))
                    .accessibilityIdentifier("sports.channel." + id)
                }
            }
        }
    }

    private var listing: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 12) {
                TVPanelHeader(title: "Programme", systemImage: "sparkles.tv")
                    .fixedSize(horizontal: true, vertical: false)
                Button {
                    teamDraft = savedTeams
                    editingSports = true
                } label: { Text(sportsTitle).lineLimit(1) }
                .buttonStyle(TVPillButtonStyle(isSelected: !filter.fixtureTerms.isEmpty))
                .focused($sportsFocus)
                .accessibilityIdentifier("sports.filter")
                Spacer()
                Button("Refresh (2)", action: reload).buttonStyle(TVPillButtonStyle())
                Button("Reset") {
                    categoryRoot = nil
                    savedSports = false
                    filter = ProgrammeFilter(curated: true, personalPicks: true)
                    window = 0
                    reload()
                }
                .buttonStyle(TVPillButtonStyle())
            }
            .focusSection()
            .task(id: model.guidePage?.token) {
                guard let page = model.guidePage, page.programmes.isEmpty else { return }
                await Task.yield()
                if !Task.isCancelled { sportsFocus = true }
            }
            if let page = model.guidePage {
                categoryRibbon
                filters(page)
            }
            if let message = model.guideNotice { TVNoticeBanner(message: LocalizedStringKey(message)) }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    if let page = model.guidePage {
                        HStack(spacing: 16) {
                            Button("Previous 6 Hours") { shift(-1, page) }.buttonStyle(TVPillButtonStyle()).fixedSize().disabled(window == 0)
                            let from = page.date
                            let interval = from..<Date(timeIntervalSince1970: TimeInterval(page.until))
                            Text(interval.formatted(.interval.month(.defaultDigits).day().hour().minute().locale(InterfaceLanguage.presentationLocale)))
                                .font(AppTheme.Typography.rowTitle)
                                .foregroundStyle(AppTheme.primaryText)
                                .lineLimit(2).multilineTextAlignment(.center)
                                .frame(maxWidth: .infinity)
                            Button("Next 6 Hours") { shift(1, page) }.buttonStyle(TVPillButtonStyle()).fixedSize().disabled(window + 1 >= page.window_count)
                        }
                        if page.total > page.size { pagination(page) }
                        if page.programmes.isEmpty && (window != 0 || fixtureIDs.isEmpty) {
                            TVNoticeBanner(message: "No matches in this period")
                        }
                        ForEach(page.programmes) { programme in
                            let isLive = programme.live
                            let isCurrent = programme.id == page.current
                            Button {
                                pattern = nil
                                selectedProgramme = programme.id
                            } label: {
                                VStack(alignment: .leading, spacing: 6) {
                                    HStack(spacing: 10) {
                                        if isCurrent {
                                            Text("Current Channel")
                                                .font(.system(size: 15, weight: .semibold))
                                                .padding(.horizontal, 8)
                                                .padding(.vertical, 3)
                                                .background(Color.accentColor.opacity(0.28), in: Capsule())
                                        }
                                        Text(isLive ? LocalizedStringKey("Live now") : LocalizedStringKey("Upcoming"))
                                            .font(AppTheme.Typography.rowDetail)
                                            .opacity(0.78)
                                        Text(Date(timeIntervalSince1970: TimeInterval(programme.start)), style: .time)
                                            .font(AppTheme.Typography.rowDetail)
                                            .opacity(0.78)
                                        Spacer()
                                        Image(systemName: "chevron.right")
                                            .font(.system(size: 14, weight: .semibold))
                                            .opacity(0.45)
                                    }
                                    Text(verbatim: programme.title)
                                        .font(AppTheme.Typography.rowTitleEmphasized)
                                        .lineLimit(2)
                                        .multilineTextAlignment(.leading)
                                    if let rule = programme.recognition {
                                        Text(verbatim: rule.target.name + " · " + rule.target.category)
                                            .font(AppTheme.Typography.rowDetail)
                                            .opacity(0.72)
                                            .lineLimit(1)
                                    }
                                }
                                .padding(.horizontal, 18)
                                .padding(.vertical, 14)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            }
                            .buttonStyle(TVCardButtonStyle(isSelected: isCurrent))
                            .focused($focusedProgramme, equals: programme.id)
                            .accessibilityIdentifier("airing." + programme.id)
                            .id(programme.id)
                        }
                        if page.total > page.size { pagination(page) }
                        directFixtures
                        if page.truncated {
                            TVNoticeBanner(message: "This period has many airings. Only some results are shown.")
                        }
                    }
                }
                .padding(6)
            }
            .scrollIndicators(.hidden)
        }
        .padding(28)
        .frame(width: 944, alignment: .topLeading)
        .frame(maxHeight: 880, alignment: .topLeading)
        .tvFrostedPanel()
        .padding(.trailing, 42)
        .padding(.vertical, 42)
        .focusSection()
    }

    private var categoryRibbon: some View {
        VStack(alignment: .leading, spacing: 6) {
            if !roots.isEmpty {
                ScrollView(.horizontal) {
                    HStack(spacing: 10) {
                        Button("All Categories") { categoryRoot = nil; setCategory(nil) }
                            .buttonStyle(TVPillButtonStyle(isSelected: categoryRoot == nil))
                        ForEach(roots, id: \.self) { root in
                            Button(root) { categoryRoot = root; setCategory(nil) }
                                .buttonStyle(TVPillButtonStyle(isSelected: categoryRoot == root))
                        }
                    }.padding(5)
                }.scrollIndicators(.hidden).focusSection()
            }
            if let root = categoryRoot, let paths = branches[root], paths.count > 1 || paths.first != root {
                ScrollView(.horizontal) {
                    HStack(spacing: 10) {
                        Button("All Categories") { setCategory(nil) }
                            .buttonStyle(TVPillButtonStyle(isSelected: filter.category == nil))
                        ForEach(paths, id: \.self) { path in
                            Button(path == root ? root : String(path.dropFirst(root.count + 3))) { setCategory(path) }
                                .buttonStyle(TVPillButtonStyle(isSelected: filter.category == path))
                        }
                    }.padding(5)
                }.scrollIndicators(.hidden).focusSection()
            }
        }
    }

    private func filters(_ page: GuidePage) -> some View {
        AdaptiveActions {
            Menu {
                Button("All Times") { setScope(.all) }
                Button("Live now") { setScope(.live) }
                Button("Upcoming") { setScope(.upcoming) }
            } label: {
                switch filter.scope {
                case .all: Text("All Times")
                case .live: Text("Live now")
                case .upcoming: Text("Upcoming")
                }
            }
            Menu(filter.group ?? (filter.followed || filter.featured ? String(localized: "Filters Active", bundle: InterfaceLanguage.bundle) : String(localized: "My Filters", bundle: InterfaceLanguage.bundle))) {
                Button(LocalizedStringKey(filter.featured ? "Clear Featured Filter" : "Featured Only")) {
                    filter.featured.toggle()
                    apply(filter)
                }
                Button(LocalizedStringKey(filter.followed ? "Clear Following Filter" : "Following Only")) {
                    filter.followed.toggle()
                    apply(filter)
                }
                if let groups = model.programmeLibrary?.groups, !groups.isEmpty {
                    Button("All Groups") { filter.group = nil; apply(filter) }
                    ForEach(groups, id: \.self) { name in
                        Button(name) { filter.group = name; apply(filter) }
                    }
                }
            }
        }
    }

    private func pagination(_ page: GuidePage) -> some View {
        AdaptiveActions {
            Button("Previous") { turn(page.offset - page.size) }
                .buttonStyle(TVPillButtonStyle())
                .disabled(page.offset == 0)
            Text("第 \(page.offset / page.size + 1) 页，共 \(page.total) 条")
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(AppTheme.secondaryText)
            Button("Next") { turn(page.offset + page.size) }
                .buttonStyle(TVPillButtonStyle())
                .disabled(page.offset + page.size >= page.total)
        }
    }

    private func shift(_ delta: Int, _ page: GuidePage) {
        window += delta
        if window != 0 && filter.scope == .live { filter.scope = .all }
        selectedProgramme = nil
        model.openProgrammes(filter, window: window, reference: page.reference)
    }

    private func turn(_ offset: Int) {
        selectedProgramme = nil
        model.showProgrammePage(offset: offset)
    }

    private func setScope(_ scope: ProgrammeFilter.Scope) {
        filter.scope = scope
        apply(filter)
    }

    private func setCategory(_ category: String?) {
        filter.categoryRoot = category == nil ? categoryRoot : nil
        filter.category = category
        apply(filter)
    }

    private func apply(_ value: ProgrammeFilter) {
        selectedProgramme = nil
        filter = value
        previewIndex = 0
        model.filterProgrammes(value)
    }

    private func reload() {
        selectedProgramme = nil
        if showsFullLibrary {
            model.openProgrammes(filter, window: window)
        } else {
            loadTimelineWindow(0)
        }
    }

    private func loadTimelineWindow(_ target: Int, reference: Int64? = nil, backward: Bool = false) {
        guard model.pendingWindow == nil else { return }
        var request = filter
        request.progressiveSchedule = true
        request.previousScheduleWindow = backward
        model.openProgrammes(request, window: target, reference: reference) { page in
            let nextWindow = page.schedule_window ?? target
            let changedWindow = nextWindow != window
            window = nextWindow
            if !changedWindow, target != nextWindow {
                timelineIndex = backward ? 0 : max(0, page.programmes.count - 1)
                return
            }
            guard backward else { return }
            let lastOffset = max(0, (page.total - 1) / page.size * page.size)
            if lastOffset > 0 {
                Task { @MainActor in
                    await Task.yield()
                    guard model.guidePage?.token == page.token else { return }
                    model.showProgrammePage(offset: lastOffset) { lastPage in
                        timelineIndex = max(0, lastPage.programmes.count - 1)
                    }
                }
            } else {
                timelineEndToken = page.token
            }
        }
    }
}

struct ChoicePages: View {
    let model: LibraryModel
    let item: ProgrammeSummary
    let token: UInt64

    var body: some View {
        if let total = item.choice_total {
            AdaptiveActions {
                Button("Previous") { model.moveChoices(item, token: token, by: -1) }
                    .buttonStyle(TVPillButtonStyle()).disabled(item.offset == 0)
                Text("第 \(item.offset / max(1, item.step) + 1) 页，共 \(total) 条")
                    .font(AppTheme.Typography.rowDetail)
                Button("Next") { model.moveChoices(item, token: token, by: 1) }
                    .buttonStyle(TVPillButtonStyle()).disabled(!item.hasNext)
            }
        }
    }
}
