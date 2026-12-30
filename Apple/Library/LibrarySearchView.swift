import SwiftUI

struct LibrarySearchView: View {
    private enum Scope { case channels, programmes }
    let model: LibraryModel
    let select: (Channel) -> Void
    let didPlay: () -> Void
    @Environment(\.tvInterfaceViewport) private var viewport
    @State private var scope: Scope = .channels
    @State private var query = ""
    @State private var channelPage: ChannelPage?
    @State private var submitted: String?
    @State private var previousToken: UInt64?
    @State private var foundChannels: [Channel] = []
    @State private var channelNotice: String?
    @FocusState private var focusedChoice: String?

    private var term: String { query.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            TVPanelHeader(title: "Search Channels or Shows", systemImage: "magnifyingglass")
            Picker("Search in", selection: $scope) {
                Text("Channels").tag(Scope.channels)
                Text("Programme").tag(Scope.programmes)
            }
            .pickerStyle(.segmented)
            HStack(spacing: 12) {
                TextField(LocalizedStringKey(scope == .channels ? "Channel or category" : "Title or channel"), text: $query)
                    .font(AppTheme.Typography.rowTitle)
                    .onSubmit(search)
                Button("Search", action: search)
                    .buttonStyle(TVPillButtonStyle(isSelected: true))
                    .disabled(term.isEmpty)
            }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 10) {
                    if submitted != nil {
                        switch scope {
                        case .channels:
                            if let notice = channelNotice {
                                TVNoticeBanner(message: LocalizedStringKey(notice))
                            } else if channelPage?.ids.isEmpty != false {
                                TVNoticeBanner(message: "No matching channels")
                            } else if let page = channelPage {
                                pagination(offset: page.offset, size: page.size, total: page.total) {
                                    readChannelPage(offset: $0)
                                }
                                ForEach(foundChannels) { channel in
                                    Button { select(channel) } label: {
                                        TVDynamicRowLabel(title: channel.displayName, playing: model.selection?.id == channel.id)
                                    }
                                    .buttonStyle(TVMenuRowButtonStyle())
                                }
                            }
                        case .programmes:
                            programmeResults
                        }
                    }
                }
                .padding(6)
            }
            .scrollIndicators(.hidden)
        }
        .padding(28)
        .frame(width: AppTheme.Layout.modalWidth(820, in: viewport.width), alignment: .topLeading)
        .frame(maxHeight: AppTheme.Layout.settingsHeight(in: viewport.height), alignment: .topLeading)
        .tvFrostedPanel()
        .padding(AppTheme.Layout.screenInsetVertical)
        .focusSection()
        .onChange(of: scope) { clear() }
        .onChange(of: query) {
            // The TV keyboard can commit the final edit and submit in one update.
            if term != submitted {
                if scope == .programmes, model.programmeRead == nil, model.guidePage != nil {
                    // Hide the old results while the user edits. The core checks
                    // catalogue, schedule and clock boundaries on the next submit.
                    submitted = nil
                } else { clear() }
            }
        }
        .onDisappear { model.closeProgrammes() }
    }

    @ViewBuilder private var programmeResults: some View {
        if let notice = model.guideNotice { TVNoticeBanner(message: LocalizedStringKey(notice)) }
        if let page = model.guidePage, page.token != previousToken {
            Text("未来六小时内共 \(page.total) 条，含正在播出")
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(AppTheme.secondaryText)
            if page.truncated { TVNoticeBanner(message: "Only some airings in this period were searched.") }
            pagination(offset: page.offset, size: page.size, total: page.total) { model.showProgrammePage(offset: $0) }
            ForEach(page.programmes) { item in
                VStack(alignment: .leading, spacing: 8) {
                    Text(verbatim: item.title)
                        .font(AppTheme.Typography.rowTitleEmphasized)
                        .foregroundStyle(AppTheme.primaryText)
                        .padding(.horizontal, 6)
                    ChoicePages(model: model, item: item, token: page.token)
                    ForEach(item.channels, id: \.key) { choice in
                        Button {
                            if model.selectProgramme(token: page.token, programme: item.id, choice: choice) { didPlay() }
                        } label: {
                            HStack {
                                Text(verbatim: choice.name).font(AppTheme.Typography.rowTitle)
                                Spacer()
                                Text(Date(timeIntervalSince1970: TimeInterval(choice.start)), style: .time)
                                    .font(AppTheme.Typography.rowDetail)
                                    .opacity(0.72)
                            }
                            .padding(.horizontal, 14)
                            .padding(.vertical, 10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(TVCardButtonStyle())
                        .focused($focusedChoice, equals: choice.key)
                        .disabled(!choice.live)
                    }
                }
                .padding(10)
                .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
            }
        }
    }

    @ViewBuilder private func pagination(offset: Int, size: Int, total: Int, move: @escaping (Int) -> Void) -> some View {
        if total > size {
            AdaptiveActions {
                Button("Previous") { move(offset - size) }
                    .buttonStyle(TVPillButtonStyle())
                    .disabled(offset == 0)
                Text("第 \(offset / size + 1) 页，共 \(total) 条")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(AppTheme.secondaryText)
                Button("Next") { move(offset + size) }
                    .buttonStyle(TVPillButtonStyle())
                    .disabled(offset + size >= total)
            }
        }
    }

    private func clear() {
        submitted = nil
        previousToken = nil
        channelPage = nil
        foundChannels = []
        channelNotice = nil
        model.closeProgrammes()
    }

    private func readChannelPage(offset: Int) {
        let page = model.channelPage(term, offset: offset)
        channelPage = page
        channelNotice = page == nil ? model.notice : nil
        foundChannels = page?.ids.compactMap { model.channelIndex[$0] } ?? []
    }

    private func search() {
        guard !term.isEmpty else { return }
        switch scope {
        case .channels:
            readChannelPage(offset: 0)
        case .programmes:
            previousToken = model.guidePage?.token
            model.openProgrammes(ProgrammeFilter(text: term, compact: true))
        }
        submitted = term
    }
}
