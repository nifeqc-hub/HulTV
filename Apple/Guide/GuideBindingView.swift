import SwiftUI

struct GuideBindingView: View {
    let model: LibraryModel
    let channel: Channel
    @Environment(\.tvInterfaceViewport) private var viewport
    @State private var query = ""
    @State private var committed = ""
    @State private var feed: Int?
    @State private var offset = 0
    @State private var preview: ChannelGuide?
    private var channelID: String { channel.canonical_id ?? channel.id }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: "Link Guide", subtitle: channel.displayName, systemImage: "link")
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    if let binding = model.guideBinding {
                        VStack(alignment: .leading, spacing: 8) {
                            Text(binding.title).font(AppTheme.Typography.rowDetail).foregroundStyle(AppTheme.secondaryText)
                            if let station = binding.station {
                                Text(verbatim: station.name + " · " + station.source)
                                    .font(AppTheme.Typography.rowTitleEmphasized)
                                    .foregroundStyle(AppTheme.primaryText)
                            }
                            if binding.kind != .automatic && binding.kind != .unbound {
                                Button("Remove Manual Link") { model.bindGuide(channel: channelID, station: nil) }
                                    .buttonStyle(TVPillButtonStyle(isDestructive: true))
                            }
                        }
                        .padding(14)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    }
                    if let message = model.guideNotice { TVNoticeBanner(message: LocalizedStringKey(message)) }
                    if let preview, let station = preview.station {
                        Text(String(localized: "Preview", bundle: InterfaceLanguage.bundle) + " · " + station.name + " · " + station.source)
                            .font(AppTheme.Typography.rowTitleEmphasized)
                        AdaptiveActions {
                            Button("Confirm Link") {
                                model.bindGuide(channel: channelID, station: station, expected: preview.version)
                                self.preview = nil
                                search()
                            }
                            .buttonStyle(TVPillButtonStyle(isSelected: true))
                            Button("Back to Matches") { self.preview = nil }
                                .buttonStyle(TVPillButtonStyle())
                        }
                        GuideRows(guide: preview)
                    } else {
                        Menu(model.guideFeeds.first { $0.id == feed }?.name ?? String(localized: "All Sources", bundle: InterfaceLanguage.bundle)) {
                            Button("All Sources") { feed = nil; search() }
                            ForEach(model.guideFeeds.filter(\.enabled)) { source in
                                Button(source.name) { feed = source.id; search() }
                            }
                        }
                        HStack(spacing: 12) {
                            TextField("Find Guide Station", text: $query)
                                .font(AppTheme.Typography.rowTitle)
                                .onSubmit(search)
                            Button("Find", action: search).buttonStyle(TVPillButtonStyle(isSelected: true))
                        }
                        AdaptiveActions {
                            Button("Previous") { page(offset - 100) }.buttonStyle(TVPillButtonStyle()).disabled(offset == 0)
                            Text("第 \(offset / 100 + 1) 页")
                                .font(AppTheme.Typography.rowDetail)
                                .foregroundStyle(AppTheme.secondaryText)
                            Button("Next") { page(offset + 100) }.buttonStyle(TVPillButtonStyle()).disabled(model.guideStations.count <= 100)
                        }
                        ForEach(model.guideStations.prefix(100), id: \.key) { station in
                            Button {
                                preview = model.channelGuide(channelID, preview: station)
                            } label: {
                                TVDynamicRowLabel(title: station.name, detail: station.id + " · " + station.source, disclosure: true)
                            }
                            .buttonStyle(TVMenuRowButtonStyle())
                        }
                    }
                }
                .padding(6)
            }
            .scrollIndicators(.hidden)
        }
        .padding(28)
        .frame(width: AppTheme.Layout.modalWidth(900, in: viewport.width), alignment: .topLeading)
        .frame(maxHeight: AppTheme.Layout.settingsHeight(in: viewport.height), alignment: .topLeading)
        .tvFrostedPanel()
        .padding(AppTheme.Layout.screenInsetVertical)
        .focusSection()
        .task {
            model.loadGuideFeeds()
            model.lookupGuideBinding(channel: channelID)
            search()
        }
    }

    private func search() { committed = query; page(0) }

    private func page(_ value: Int) {
        offset = value
        model.searchGuideStations(committed, feed: feed, offset: value)
    }
}

struct ChannelGuideView: View {
    let model: LibraryModel
    let schedule: ChannelGuideDays?

    enum Target: Hashable {
        case day(Date), row(Int64), empty
    }

    let focus: FocusState<PlaybackStatusOverlay.ControlFocus?>.Binding
    let returnToGuide: Int
    @State private var selectedDay: Date?
    @State private var expanded: Int64?
    @State private var pendingRow: Int64?

    private var displayedDay: Date? {
        guard let schedule else { return nil }
        return selectedDay.flatMap { schedule.rows[$0] == nil ? nil : $0 } ?? schedule.today
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let schedule, let day = displayedDay, !schedule.dates.isEmpty {
                dayMenu(schedule, day: day)
                if let rows = schedule.rows[day], !rows.isEmpty {
                    airings(rows, day: day, schedule: schedule)
                } else {
                    empty("No programmes in this period")
                }
            } else if schedule != nil {
                empty("No programmes in this period")
            } else if let message = model.guideNotice {
                empty(LocalizedStringKey(message))
            } else {
                empty("Loading")
            }
        }
        .padding(14)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Programme Details")
        .focusSection()
        .task(id: schedule.map { $0.dates.isEmpty }) {
            await Task.yield()
            guard !Task.isCancelled else { return }
            if let schedule, !schedule.dates.isEmpty {
                if selectedDay == nil {
                    selectDay(schedule.today)
                    focus.wrappedValue = .guide(.day(schedule.today))
                }
            } else if selectedDay == nil {
                focus.wrappedValue = .guide(.empty)
            }
        }
        .onChange(of: schedule?.today) { old, new in
            if let old, let new, selectedDay == old {
                selectDay(new)
                if case .guide(.day) = focus.wrappedValue { focus.wrappedValue = .guide(.day(new)) }
            }
        }
        .onChange(of: focus.wrappedValue) { _, target in
            if case let .guide(.day(date)) = target { selectDay(date) }
        }
        .onChange(of: returnToGuide) {
            guard let schedule, let day = displayedDay, !schedule.dates.isEmpty else {
                focus.wrappedValue = .guide(.empty)
                return
            }
            if schedule.rows[day]?.isEmpty != false { focus.wrappedValue = .guide(.day(day)) }
        }
    }

    private func empty(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .modifier(GuideEmptyStyle())
            .focusable()
            .focusEffectDisabled()
            .focused(focus, equals: .guide(.empty))
            .onMoveCommand { direction in
                if direction == .down { focus.wrappedValue = .guideSummary }
                if direction == .up, let day = displayedDay, schedule?.dates.isEmpty == false {
                    focus.wrappedValue = .guide(.day(day))
                }
            }
    }

    private func dayMenu(_ schedule: ChannelGuideDays, day: Date) -> some View {
        HStack(spacing: 4) {
            ForEach(Array(schedule.dates.enumerated()), id: \.element) { index, date in
                Button {
                    enterDay(date, schedule: schedule)
                } label: {
                    Text(verbatim: schedule.labels[date] ?? "")
                        .font(AppTheme.Typography.statusDetail)
                        .lineLimit(1)
                        .minimumScaleFactor(0.75)
                        .frame(maxWidth: .infinity, minHeight: 44)
                }
                .buttonStyle(TVMenuRowButtonStyle(isSelected: date == day))
                .focused(focus, equals: .guide(.day(date)))
                .accessibilityAddTraits(date == day ? .isSelected : [])
                .accessibilityIdentifier("channelGuide.day.\(index)")
                .onMoveCommand { direction in
                    switch direction {
                    case .left where index > 0: focus.wrappedValue = .guide(.day(schedule.dates[index - 1]))
                    case .right where index + 1 < schedule.dates.count:
                        focus.wrappedValue = .guide(.day(schedule.dates[index + 1]))
                    case .down: enterDay(date, schedule: schedule)
                    default: break
                    }
                }
            }
        }
        .padding(4)
        .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    private func selectDay(_ date: Date) {
        if selectedDay != date {
            expanded = nil
            pendingRow = nil
        }
        selectedDay = date
    }

    private func anchor(in rows: [ChannelGuide.Row], on day: Date, schedule: ChannelGuideDays) -> ChannelGuide.Row? {
        rows.first(where: { $0.id == schedule.guide.current }) ?? rows.first(where: \.live)
            ?? rows.first(where: { $0.id == schedule.guide.next })
            ?? (day < schedule.today ? rows.last : rows.first)
    }

    private func enterDay(_ date: Date, schedule: ChannelGuideDays) {
        selectDay(date)
        if let row = anchor(in: schedule.rows[date] ?? [], on: date, schedule: schedule) {
            pendingRow = row.id
        } else {
            focus.wrappedValue = .guideSummary
        }
    }

    private func airings(_ rows: [ChannelGuide.Row], day: Date, schedule: ChannelGuideDays) -> some View {
        let anchorID = anchor(in: rows, on: day, schedule: schedule)?.id
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 3) {
                    ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
                        airing(row, next: row.id == schedule.guide.next)
                            .id(row.id)
                            .onChange(of: pendingRow, initial: true) {
                                if pendingRow == row.id {
                                    focus.wrappedValue = .guide(.row(row.id))
                                    pendingRow = nil
                                }
                            }
                            .onMoveCommand { direction in
                                switch direction {
                                case .up where index == 0: focus.wrappedValue = .guide(.day(day))
                                case .up: pendingRow = rows[index - 1].id
                                case .down where index == rows.count - 1: focus.wrappedValue = .guideSummary
                                case .down: pendingRow = rows[index + 1].id
                                default: break
                                }
                            }
                    }
                    if schedule.guide.truncated == true && day == schedule.dates.last {
                        TVNoticeBanner(message: "Showing the first 2,000 airings.")
                    }
                }
                .padding(7)
            }
            .scrollIndicators(.hidden)
            .onChange(of: anchorID, initial: true) { _, id in
                if case let .guide(.row(current)) = focus.wrappedValue,
                   rows.contains(where: { $0.id == current }) { return }
                if let id { proxy.scrollTo(id, anchor: .center) }
            }
            .onChange(of: pendingRow) { _, id in
                if let id { proxy.scrollTo(id) }
            }
            .onChange(of: returnToGuide) { pendingRow = rows.last?.id }
        }
    }

    private func airing(_ row: ChannelGuide.Row, next: Bool) -> some View {
        let open = expanded == row.id
        let start = Date(timeIntervalSince1970: Double(row.start))
        return Button {
            expanded = open ? nil : row.id
        } label: {
            VStack(alignment: .leading, spacing: 5) {
                HStack(spacing: 12) {
                    Text(start, style: .time)
                        .font(AppTheme.Typography.rowDetail.monospacedDigit())
                        .opacity(0.8)
                        .frame(width: 108, alignment: .leading)
                    Text(verbatim: row.title)
                        .font(row.live ? AppTheme.Typography.rowTitleEmphasized : AppTheme.Typography.rowTitle)
                        .lineLimit(open ? 2 : 1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if row.live || next {
                        if row.live { Circle().fill(.green).frame(width: 9, height: 9) }
                        Text(LocalizedStringKey(row.live ? "Live now" : "Up Next"))
                            .font(AppTheme.Typography.rowDetail)
                            .lineLimit(1)
                    }
                }
                if open {
                    HStack(spacing: 6) {
                        Text(start, style: .time)
                        Text(verbatim: "–")
                        if let end = row.stop {
                            Text(Date(timeIntervalSince1970: Double(end)), style: .time)
                        } else { Text("End time unknown") }
                        if !row.subtitle.isEmpty { Text(verbatim: row.subtitle).lineLimit(1) }
                    }
                    .font(AppTheme.Typography.rowDetail)
                    Text(verbatim: row.description.isEmpty ? String(localized: "No description", bundle: InterfaceLanguage.bundle) : row.description)
                        .font(AppTheme.Typography.rowDetail)
                        .opacity(0.8)
                        .lineLimit(5)
                }
            }
            .multilineTextAlignment(.leading)
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(TVMenuRowButtonStyle(isSelected: row.live))
        .focused(focus, equals: .guide(.row(row.id)))
        .accessibilityIdentifier("channelGuide.airing.\(row.id)")
    }
}

private struct GuideEmptyStyle: ViewModifier {
    func body(content: Content) -> some View {
        content.font(AppTheme.Typography.rowTitle)
            .foregroundStyle(AppTheme.secondaryText)
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct GuideRows: View {
    let guide: ChannelGuide
    @State private var expanded: Int64?

    var body: some View {
        if guide.rows.isEmpty { TVNoticeBanner(message: "No programmes in this period") }
        ForEach(guide.rows) { row in
            Button {
                expanded = expanded == row.id ? nil : row.id
            } label: {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 8) {
                        if row.live {
                            Circle().fill(Color.green).frame(width: 9, height: 9)
                        }
                        Text(verbatim: row.title)
                            .font(row.live ? AppTheme.Typography.rowTitleEmphasized : AppTheme.Typography.rowTitle)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                    HStack(spacing: 6) {
                        Text(Date(timeIntervalSince1970: Double(row.start)), format: .dateTime.month().day().hour().minute())
                        if let end = row.stop {
                            Text(verbatim: "–")
                            Text(Date(timeIntervalSince1970: Double(end)), format: .dateTime.month().day().hour().minute())
                        } else { Text("End time unknown") }
                    }
                    .font(AppTheme.Typography.rowDetail)
                    .opacity(0.75)
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .buttonStyle(TVMenuRowButtonStyle(isSelected: row.live))
            if expanded == row.id {
                VStack(alignment: .leading, spacing: 6) {
                    if !row.subtitle.isEmpty {
                        Text(verbatim: row.subtitle).font(AppTheme.Typography.rowTitle)
                    }
                    Text(verbatim: row.description.isEmpty ? String(localized: "No description", bundle: InterfaceLanguage.bundle) : row.description)
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(AppTheme.secondaryText)
                }
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
        }
        if guide.truncated == true { TVNoticeBanner(message: "Showing the first 2,000 airings.") }
    }
}
