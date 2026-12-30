import CoreImage.CIFilterBuiltins
import SwiftUI
import UIKit

struct SourceEditor: View {
    let model: LibraryModel
    let slot: Int
    let close: () -> Void
    @State private var tested: TestedSource?
    @State private var name = ""
    @State private var namespace = ""
    @State private var address = ""
    @State private var username = ""
    @State private var password = ""
    @State private var userAgent = ""
    @State private var input: LiveSourceInput = .m3u
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.colorScheme) private var colorScheme
    @State private var importTask: Task<Void, Never>?

    private var busy: Bool { model.refreshing.contains(slot) }
    private var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var trimmedAddress: String { address.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var trimmedNamespace: String { namespace.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var cleanedUserAgent: String? { SourceCredential.sanitizeUserAgent(userAgent) }
    private var effectiveName: String {
        if !trimmedName.isEmpty { return trimmedName }
        if input == .boxCast { return input.title }
        if input == .hdHomeRun, let host = (try? LiveInputDownload.tunerAddress(trimmedAddress))?.host() {
            return host
        }
        if let host = URL(string: trimmedAddress)?.host(), !host.isEmpty { return host }
        return trimmedNamespace
    }
    private var canTest: Bool {
        !busy && !trimmedAddress.isEmpty
            && (!input.needsLogin || (!username.isEmpty && !password.isEmpty))
            && (!input.needsToken || !password.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }
    private var canSave: Bool {
        canTest && !effectiveName.isEmpty
    }
    private var accentGreen: Color {
        colorScheme == .dark
            ? Color(red: 0.22, green: 0.80, blue: 0.48)
            : Color(red: 0.16, green: 0.68, blue: 0.38)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 22) {
            HStack(alignment: .center, spacing: 16) {
                TVPanelHeader(title: "Add or Edit Source", systemImage: "square.and.pencil")
                Spacer(minLength: 12)
                statusPill
            }

            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    fieldBlock("Source Type") {
                        VStack(spacing: 12) {
                            HStack(spacing: 14) {
                                ForEach(LiveSourceCategory.allCases) { category in
                                    let selected = input.category == category
                                    Button {
                                        guard input.category != category, let first = category.inputs.first else { return }
                                        if input.needsLogin || first.needsLogin || input.needsToken || first.needsToken {
                                            username = ""
                                            password = ""
                                        }
                                        input = first
                                        if first == .hdHomeRun && address.isEmpty { address = "http://hdhomerun.local" }
                                    } label: {
                                        Text(LocalizedStringKey(category.title))
                                            .lineLimit(1)
                                            .minimumScaleFactor(0.75)
                                            .font(selected ? AppTheme.Typography.rowTitleEmphasized : AppTheme.Typography.rowTitle)
                                            .frame(maxWidth: .infinity, minHeight: 54, maxHeight: 54)
                                    }
                                    .buttonStyle(SourceSegmentButtonStyle(isSelected: selected))
                                }
                            }

                            let items = input.category.inputs
                            let columnCount = items.count > 4 ? 3 : items.count
                            LazyVGrid(
                                columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: max(1, columnCount)),
                                spacing: 12
                            ) {
                                ForEach(items) { item in
                                    let selected = input == item
                                    Button {
                                        if input != item && (input.needsLogin || item.needsLogin || input.needsToken || item.needsToken) {
                                            username = ""
                                            password = ""
                                        }
                                        input = item
                                        if item == .hdHomeRun && address.isEmpty { address = "http://hdhomerun.local" }
                                        else if item == .fritzBox && address.isEmpty { address = "http://fritz.box" }
                                    } label: {
                                        Text(LocalizedStringKey(item.title))
                                            .lineLimit(1)
                                            .minimumScaleFactor(0.75)
                                            .font(selected ? AppTheme.Typography.rowTitleEmphasized : AppTheme.Typography.rowTitle)
                                            .frame(maxWidth: .infinity, minHeight: 58, maxHeight: 58)
                                    }
                                    .buttonStyle(SourceSegmentButtonStyle(isSelected: selected))
                                }
                            }
                        }
                    }

                    fieldBlock(LocalizedStringKey(input.addressLabel)) {
                        SourceTextField(
                            placeholder: input.addressLabel,
                            text: $address,
                            isURL: input != .boxCast
                        )
                    }

                    if input == .boxCast {
                        TVNoticeBanner(message: "source.boxCastAuthorization", systemImage: "info.circle")
                    }

                    if input.needsLogin {
                        HStack(alignment: .top, spacing: 16) {
                            fieldBlock("source.username") {
                                SourceTextField(placeholder: "source.username", text: $username)
                            }
                            fieldBlock("source.password") {
                                SourceTextField(placeholder: "source.password", text: $password, isSecure: true)
                            }
                        }
                    } else if input.needsToken {
                        fieldBlock(LocalizedStringKey(input.tokenLabel)) {
                            SourceTextField(placeholder: input.tokenLabel, text: $password, isSecure: true)
                        }
                    }

                    fieldBlock("Source Name") {
                        SourceTextField(placeholder: "Source Name", text: $name)
                    }

                    HStack(alignment: .top, spacing: 16) {
                        fieldBlock("User-Agent") {
                            SourceTextField(placeholder: "User-Agent", text: $userAgent)
                                .onChange(of: userAgent) { _, value in
                                    let clean = String(value.unicodeScalars.filter { (32...126).contains($0.value) }.prefix(256))
                                    if userAgent != clean { userAgent = clean }
                                }
                        }

                        fieldBlock("Shared Channel ID Namespace") {
                            SourceTextField(placeholder: "Shared Channel ID Namespace", text: $namespace)
                        }
                    }

                    if let tested {
                        resultBanner(count: tested.count)
                    } else if let error = model.sourceErrors[slot] {
                        TVNoticeBanner(message: LocalizedStringKey(error), systemImage: "info.circle")
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
            }
            .scrollIndicators(.hidden)
            .disabled(importTask != nil)

            HStack(spacing: 16) {
                Button {
                    if busy {
                        importTask?.cancel()
                    } else if importTask == nil {
                        tested = nil
                        let credential = currentCredential()
                        let kind = input.subscriptionKind
                        importTask = Task {
                            defer { importTask = nil }
                            tested = await model.testSource(slot: slot, kind: kind, credential: credential)
                        }
                    }
                } label: {
                    HStack(spacing: 10) {
                        Image(systemName: busy ? "xmark" : "arrow.clockwise")
                            .font(.system(size: 20, weight: .semibold))
                        Text(LocalizedStringKey(busy ? "Cancel" : "Refresh Source"))
                            .font(AppTheme.Typography.rowTitleEmphasized)
                    }
                    .frame(maxWidth: .infinity, minHeight: 60, maxHeight: 60)
                }
                .buttonStyle(SourceFooterButtonStyle(tone: busy ? .delete : .refresh))
                .disabled(!busy && !canTest)

                Button {
                    guard importTask == nil, canSave else { return }
                    let credential = currentCredential()
                    let cached = tested
                    let kind = input.subscriptionKind
                    let name = effectiveName
                    let namespace = trimmedNamespace
                    importTask = Task {
                        defer { importTask = nil }
                        if await model.saveSource(slot: slot, name: name, namespace: namespace,
                                                  kind: kind, credential: credential, preloaded: cached) {
                            close()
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
                .buttonStyle(SourceFooterButtonStyle(tone: tested != nil ? .confirm : .neutral))
                .disabled(!canSave || importTask != nil)
            }
            .padding(.horizontal, 8)
        }
        .padding(AppTheme.Layout.panelPadding)
        .tvDetailContainer()
        .onChange(of: address) { _, _ in tested = nil }
        .onChange(of: input) { _, _ in tested = nil }
        .onChange(of: username) { _, _ in tested = nil }
        .onChange(of: password) { _, _ in tested = nil }
        .onChange(of: userAgent) { _, _ in tested = nil }
        .task {
            if let previous = model.sources.first(where: { $0.slot == slot }) {
                name = previous.name
                namespace = previous.namespace
                input = previous.kind == .xtream ? .xtream : .m3u
                if let stored = model.sourceCredential(slot: slot) {
                    input = stored.liveInput ?? input
                    address = stored.address
                    username = stored.username
                    password = stored.password
                    userAgent = stored.playbackUserAgent ?? ""
                }
            }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .background { importTask?.cancel() }
        }
        .onDisappear { importTask?.cancel() }
    }

    private func currentCredential() -> SourceCredential {
        SourceCredential(
            address: trimmedAddress,
            username: input.needsLogin ? username : "",
            password: (input.needsLogin || input.needsToken) ? password : "",
            playbackUserAgent: cleanedUserAgent,
            liveInput: input == .m3u || input == .xtream ? nil : input,
            liveChannelName: input == .direct || input == .boxCast ? effectiveName : nil
        )
    }

    @ViewBuilder
    private var statusPill: some View {
        if busy {
            Text("Refreshing")
                .font(AppTheme.Typography.rowDetail)
                .foregroundStyle(AppTheme.secondaryText)
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
                .background(AppTheme.subtleFill, in: Capsule())
        } else if let count = tested?.count {
            HStack(spacing: 8) {
                Circle().fill(accentGreen).frame(width: 9, height: 9)
                Text("\(count) 个频道")
                    .font(AppTheme.Typography.rowDetail)
                    .monospacedDigit()
                    .foregroundStyle(accentGreen)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(accentGreen.opacity(0.16), in: Capsule())
        }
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

    private func resultBanner(count: Int) -> some View {
        HStack(spacing: 12) {
            Circle().fill(accentGreen).frame(width: 10, height: 10)
            Text("\(count) 个频道")
                .font(AppTheme.Typography.rowTitleEmphasized)
                .monospacedDigit()
                .foregroundStyle(accentGreen)
            Spacer()
        }
        .padding(.horizontal, 20)
        .frame(maxWidth: .infinity, minHeight: 60, maxHeight: 60, alignment: .leading)
        .background(
            LinearGradient(
                stops: [
                    .init(color: AppTheme.subtleFill, location: 0.0),
                    .init(color: accentGreen.opacity(0.20), location: 1.0)
                ],
                startPoint: .leading,
                endPoint: .trailing
            ),
            in: RoundedRectangle(cornerRadius: AppTheme.Layout.rowCornerRadius, style: .continuous)
        )
    }
}

struct SourceTextField: UIViewRepresentable {
    let placeholder: String
    @Binding var text: String
    var isSecure = false
    var isURL = false
    @Environment(\.colorScheme) private var colorScheme

    func makeCoordinator() -> Coordinator {
        Coordinator(text: $text)
    }

    func makeUIView(context: Context) -> StyledTextField {
        let field = StyledTextField()
        field.borderStyle = .none
        field.font = UIFont.systemFont(ofSize: 25, weight: .regular)
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.spellCheckingType = .no
        field.isSecureTextEntry = isSecure
        field.keyboardType = isURL ? .URL : .default
        field.textContentType = isURL ? .URL : nil
        field.layer.cornerRadius = AppTheme.Layout.rowCornerRadius
        field.layer.cornerCurve = .continuous
        field.leftView = UIView(frame: CGRect(x: 0, y: 0, width: 20, height: 1))
        field.leftViewMode = .always
        field.rightView = UIView(frame: CGRect(x: 0, y: 0, width: 20, height: 1))
        field.rightViewMode = .always
        field.addTarget(context.coordinator, action: #selector(Coordinator.changed(_:)), for: .editingChanged)
        field.addTarget(context.coordinator, action: #selector(Coordinator.changed(_:)), for: .editingDidEnd)
        field.addTarget(context.coordinator, action: #selector(Coordinator.changed(_:)), for: .editingDidEndOnExit)
        return field
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: StyledTextField, context: Context) -> CGSize? {
        CGSize(width: proposal.width ?? 400, height: 60)
    }

    func updateUIView(_ field: StyledTextField, context: Context) {
        context.coordinator.text = $text
        if field.text != text {
            field.text = text
        }
        field.isSecureTextEntry = isSecure
        field.keyboardType = isURL ? .URL : .default
        field.textContentType = isURL ? .URL : nil
        field.placeholderText = resolvedPlaceholder()
        field.isDark = colorScheme == .dark
        field.applyAppearance(focused: field.isFocused)
    }

    private func resolvedPlaceholder() -> String {
        NSLocalizedString(placeholder, bundle: InterfaceLanguage.bundle, comment: "")
    }

    final class Coordinator: NSObject {
        var text: Binding<String>
        init(text: Binding<String>) { self.text = text }
        @objc func changed(_ sender: UITextField) {
            let value = sender.text ?? ""
            if text.wrappedValue != value { text.wrappedValue = value }
        }
    }

    final class StyledTextField: UITextField {
        var placeholderText = ""
        var isDark = true

        override var intrinsicContentSize: CGSize {
            CGSize(width: UIView.noIntrinsicMetric, height: 60)
        }

        override func didUpdateFocus(in context: UIFocusUpdateContext, with coordinator: UIFocusAnimationCoordinator) {
            super.didUpdateFocus(in: context, with: coordinator)
            let focused = context.nextFocusedView === self
            coordinator.addCoordinatedAnimations {
                self.applyAppearance(focused: focused)
                self.transform = focused ? CGAffineTransform(scaleX: 1.015, y: 1.015) : .identity
            }
        }

        func applyAppearance(focused: Bool) {
            if focused {
                backgroundColor = .white
                textColor = UIColor(white: 0.08, alpha: 1)
                attributedPlaceholder = NSAttributedString(
                    string: placeholderText,
                    attributes: [.foregroundColor: UIColor(white: 0.08, alpha: 0.45)]
                )
                layer.shadowColor = UIColor.black.cgColor
                layer.shadowOpacity = isDark ? 0.36 : 0.16
                layer.shadowRadius = 14
                layer.shadowOffset = CGSize(width: 0, height: 7)
            } else {
                backgroundColor = isDark
                    ? UIColor.white.withAlphaComponent(0.14)
                    : UIColor.white.withAlphaComponent(0.76)
                textColor = isDark ? .white : UIColor(white: 0.08, alpha: 1)
                attributedPlaceholder = NSAttributedString(
                    string: placeholderText,
                    attributes: [.foregroundColor: isDark ? UIColor.white.withAlphaComponent(0.50) : UIColor(white: 0.08, alpha: 0.45)]
                )
                layer.shadowOpacity = 0
            }
        }
    }
}

struct SourceSegmentButtonStyle: ButtonStyle {
    let isSelected: Bool
    @Environment(\.isFocused) private var isFocused
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: AppTheme.Layout.rowCornerRadius, style: .continuous)
        configuration.label
            .foregroundStyle(isFocused ? AppTheme.focusedForeground : AppTheme.primaryText)
            .background(
                shape.fill(background)
                    .shadow(
                        color: isFocused ? AppTheme.focusShadow(for: colorScheme) : .clear,
                        radius: isFocused ? 14 : 0,
                        y: isFocused ? 7 : 0
                    )
            )
            .scaleEffect(configuration.isPressed ? 0.98 : (isFocused ? 1.02 : 1.0))
            .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: isFocused)
            .focusEffectDisabled()
    }

    private var background: Color {
        if isFocused { return AppTheme.focusedFill }
        if isSelected { return colorScheme == .dark ? Color.white.opacity(0.24) : Color.black.opacity(0.14) }
        return colorScheme == .dark ? Color.white.opacity(0.09) : Color.black.opacity(0.05)
    }
}

struct SourceFooterButtonStyle: ButtonStyle {
    enum Tone { case refresh, confirm, neutral, delete }
    let tone: Tone
    @Environment(\.isFocused) private var isFocused
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: AppTheme.Layout.rowCornerRadius, style: .continuous)
        configuration.label
            .foregroundStyle(foreground)
            .tint(foreground)
            .background(
                shape.fill(background)
                    .shadow(
                        color: isFocused ? AppTheme.focusShadow(for: colorScheme) : .clear,
                        radius: isFocused ? 14 : 0,
                        y: isFocused ? 7 : 0
                    )
            )
            .scaleEffect(configuration.isPressed ? 0.98 : (isFocused ? 1.02 : 1.0))
            .opacity(isEnabled ? 1.0 : 0.36)
            .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: isFocused)
            .focusEffectDisabled()
    }

    private var tint: Color {
        switch tone {
        case .refresh:
            return colorScheme == .dark
                ? Color(red: 0.22, green: 0.56, blue: 0.98)
                : Color(red: 0.04, green: 0.48, blue: 0.96)
        case .confirm:
            return colorScheme == .dark
                ? Color(red: 0.20, green: 0.76, blue: 0.45)
                : Color(red: 0.14, green: 0.64, blue: 0.36)
        case .delete:
            return AppTheme.destructiveColor(for: colorScheme)
        case .neutral:
            return AppTheme.primaryText
        }
    }

    private var foreground: Color {
        if isFocused {
            return tone == .neutral ? AppTheme.focusedForeground : tint
        }
        return colorScheme == .dark ? Color.white.opacity(0.95) : AppTheme.primaryText
    }

    private var background: Color {
        if isFocused { return AppTheme.focusedFill }
        switch tone {
        case .neutral:
            return colorScheme == .dark ? Color.white.opacity(0.16) : Color.black.opacity(0.08)
        default:
            return tint.opacity(colorScheme == .dark ? 0.32 : 0.20)
        }
    }
}

struct LocalUpload: View {
    @FocusState private var importFocused: Bool
    let model: LibraryModel
    let accept: (String) throws -> Void
    @Environment(\.scenePhase) private var phase
    @State private var url: String?
    @State private var failed = false
    @State private var code: UIImage?

    var body: some View {
        if let url {
            HStack(spacing: 16) {
                if let code {
                    Image(uiImage: code).interpolation(.none).resizable()
                        .frame(width: 168, height: 168).padding(12).background(.white, in: RoundedRectangle(cornerRadius: 12))
                }
                VStack(alignment: .leading, spacing: 4) {
                    Text("Trusted networks only. Open on your phone within 2 min.")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(AppTheme.secondaryText)
                    Text(verbatim: url)
                        .font(.system(size: 20, design: .monospaced))
                        .foregroundStyle(AppTheme.primaryText)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 12)
                Button("Cancel") { stop() }
                    .buttonStyle(TVPillButtonStyle())
                    .task(id: url) {
                        do {
                            while !Task.isCancelled {
                                try await Task.sleep(for: .milliseconds(500))
                                guard phase == .active, self.url == url else { return }
                                if let text = try model.request(["kind": "pollUpload"]).upload {
                                    stop()
                                    try accept(text)
                                    return
                                }
                            }
                        } catch {
                            if !Task.isCancelled { stop(); failed = true }
                        }
                    }
                    .onDisappear { if self.url == url { stop() } }
                    .onChange(of: phase) { _, next in if next != .active { stop() } }
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)
            .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        } else {
            HStack(spacing: 14) {
                Button("Local Network Import") {
                    failed = false
                    url = try? model.request(["kind": "startUpload"]).upload_url
                    failed = url == nil
                    code = url.flatMap { SourceTransferSheet.makeQRCode(from: $0) }
                }
                .buttonStyle(TVPillButtonStyle())
                .focused($importFocused)
                .task {
                    // Give the remote a target when the only library button disappears.
                    await Task.yield()
                    if !Task.isCancelled { importFocused = true }
                }
                if failed {
                    Text("Action unavailable.")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(AppTheme.secondaryText)
                }
            }
        }
    }

    private func stop() {
        guard url != nil else { return }
        _ = try? model.request(["kind": "stopUpload"])
        url = nil
        code = nil
    }
}

struct AddSourceCardLabel: View {
    @Environment(\.isFocused) private var isFocused

    private var primaryColor: Color { isFocused ? AppTheme.focusedForeground : AppTheme.primaryText }
    private var secondaryColor: Color { isFocused ? AppTheme.focusedSecondaryForeground : AppTheme.secondaryText }

    var body: some View {
        HStack(spacing: 14) {
            Image(systemName: "plus.circle.fill")
                .font(.system(size: 26, weight: .semibold))
                .foregroundStyle(primaryColor)
            Text("Add Subscription")
                .font(AppTheme.Typography.secondaryTitle)
                .foregroundStyle(primaryColor)
            Spacer(minLength: 12)
            Image(systemName: "chevron.right")
                .font(.system(size: 17, weight: .semibold))
                .foregroundStyle(secondaryColor)
                .accessibilityHidden(true)
        }
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity, minHeight: 72, maxHeight: 72, alignment: .leading)
    }
}

struct SourceTransferSheet: View {
    let model: LibraryModel
    let slot: Int
    let close: () -> Void
    @Environment(\.scenePhase) private var phase
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var url: String?
    @State private var qrImage: UIImage?
    @State private var serverFailed = false
    @State private var name = ""
    @State private var pending: (text: String, count: Int)?
    @State private var error: String?
    private enum SheetFocus: Hashable { case waiting, retry, confirm }
    @FocusState private var sheetFocus: SheetFocus?

    private var accentGreen: Color {
        colorScheme == .dark
            ? Color(red: 0.22, green: 0.80, blue: 0.48)
            : Color(red: 0.16, green: 0.68, blue: 0.38)
    }
    private var exportableCount: Int {
        model.sources.filter { $0.kind != .xtream && ($0.channel_count ?? 0) > 0 }.count
    }
    private var effectiveName: String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "M3U \(slot)" : trimmed
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 24) {
            HStack(alignment: .center, spacing: 16) {
                TVPanelHeader(title: "Import & Export Subscriptions", systemImage: "qrcode")
                Spacer(minLength: 12)
                statusPill
            }

            HStack(alignment: .center, spacing: 36) {
                qrColumn
                    .frame(width: 256)

                VStack(alignment: .leading, spacing: 18) {
                    addressSection

                    if let pending {
                        receivedSection(count: pending.count)
                    } else {
                        waitingSummaryCard
                    }

                    if let error {
                        TVNoticeBanner(message: LocalizedStringKey(error), systemImage: "info.circle")
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(36)
        .frame(width: 1080, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
        .tvFrostedPanel(cornerRadius: 32)
        .focusable(pending == nil && !serverFailed)
        .focused($sheetFocus, equals: .waiting)
        .focusEffectDisabled()
        .task {
            startServer()
            await Task.yield()
            guard !Task.isCancelled, pending == nil, !serverFailed else { return }
            sheetFocus = .waiting
        }
        .onChange(of: serverFailed) { _, failed in
            if failed {
                Task { @MainActor in
                    await Task.yield()
                    sheetFocus = .retry
                }
            }
        }
        .onChange(of: pending != nil) { _, hasPending in
            if hasPending {
                Task { @MainActor in
                    await Task.yield()
                    guard pending != nil else { return }
                    sheetFocus = .confirm
                }
            }
        }
        .onChange(of: pending == nil && !serverFailed) { _, waiting in
            if waiting {
                Task { @MainActor in
                    await Task.yield()
                    sheetFocus = .waiting
                }
            }
        }
        .task(id: url) {
            guard let activeURL = url else { return }
            do {
                while !Task.isCancelled {
                    try await Task.sleep(for: .milliseconds(500))
                    guard phase == .active, self.url == activeURL else { return }
                    let reply = try model.request(["kind": "pollUpload"])
                    if let text = reply.upload {
                        do {
                            try LiveInputDownload.channelList(text)
                            if let count = try model.request(["kind": "inspectPlaylist", "text": text]).entries {
                                error = nil
                                if let uploadedName = reply.upload_name?.trimmingCharacters(in: .whitespacesAndNewlines),
                                   !uploadedName.isEmpty {
                                    name = uploadedName
                                }
                                pending = (text, count)
                            }
                        } catch {
                            self.error = (error as? IPTVError)?.message ?? "Invalid playlist format."
                        }
                    }
                }
            } catch {
                if !Task.isCancelled {
                    self.url = nil
                    self.qrImage = nil
                    self.serverFailed = true
                }
            }
        }
        .onChange(of: phase) { _, next in
            if next != .active { stopServer() }
        }
        .onDisappear { stopServer() }
    }

    @ViewBuilder
    private var statusPill: some View {
        if pending != nil {
            HStack(spacing: 8) {
                Circle().fill(accentGreen).frame(width: 9, height: 9)
                Text("Subscription file received")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(accentGreen)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(accentGreen.opacity(0.16), in: Capsule())
        } else if url != nil {
            HStack(spacing: 8) {
                SourcePulseDot(color: accentGreen, reduceMotion: reduceMotion)
                Text("Waiting for phone connection")
                    .font(AppTheme.Typography.rowDetail)
                    .foregroundStyle(accentGreen)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(accentGreen.opacity(0.14), in: Capsule())
        }
    }

    private var qrColumn: some View {
        VStack(spacing: 12) {
            ZStack {
                RoundedRectangle(cornerRadius: 24, style: .continuous)
                    .fill(Color.white)
                    .frame(width: 248, height: 248)
                    .shadow(color: Color.black.opacity(colorScheme == .dark ? 0.24 : 0.10), radius: 14, y: 6)

                if let qrImage {
                    Image(uiImage: qrImage)
                        .interpolation(.none)
                        .resizable()
                        .scaledToFit()
                        .frame(width: 212, height: 212)
                } else if serverFailed {
                    VStack(spacing: 10) {
                        Image(systemName: "wifi.exclamationmark")
                            .font(.system(size: 36, weight: .medium))
                            .foregroundStyle(Color(white: 0.35))
                        Text("LAN service unavailable")
                            .font(.system(size: 19, weight: .medium))
                            .foregroundStyle(Color(white: 0.35))
                    }
                } else {
                    ProgressView()
                        .tint(.gray)
                }
            }

            Text("Scan with phone")
                .font(.system(size: 21, weight: .semibold))
                .foregroundStyle(AppTheme.primaryText.opacity(0.86))
        }
    }

    private var addressSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("LAN Address")
                .font(.system(size: 21, weight: .semibold))
                .foregroundStyle(AppTheme.primaryText.opacity(0.86))

            HStack(spacing: 10) {
                Image(systemName: "link")
                    .font(.system(size: 18, weight: .semibold))
                    .foregroundStyle(AppTheme.secondaryText)
                Text(verbatim: url ?? (serverFailed ? "Unable to get LAN address" : "Starting LAN service…"))
                    .font(.system(size: 20, weight: .medium, design: .monospaced))
                    .foregroundStyle(url != nil ? AppTheme.primaryText : AppTheme.secondaryText)
                    .lineLimit(1)
                    .minimumScaleFactor(0.75)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 18)
            .frame(maxWidth: .infinity, minHeight: 56, maxHeight: 56, alignment: .leading)
            .background(
                colorScheme == .dark ? Color.white.opacity(0.11) : Color.white.opacity(0.72),
                in: RoundedRectangle(cornerRadius: AppTheme.Layout.rowCornerRadius, style: .continuous)
            )

            Text("Connect your phone to the same Wi-Fi and scan or open the address above to import or export subscriptions.")
                .font(.system(size: 19, weight: .regular))
                .foregroundStyle(AppTheme.secondaryText)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var waitingSummaryCard: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Image(systemName: "arrow.up.arrow.down.circle.fill")
                    .font(.system(size: 21, weight: .semibold))
                    .foregroundStyle(accentGreen)
                Text("Single import · Single or batch export")
                    .font(AppTheme.Typography.rowTitleEmphasized)
                    .foregroundStyle(AppTheme.primaryText)
            }

            Text(verbatim: exportableCount > 0
                 ? String(format: String(localized: "transfer.exportable_hint", bundle: InterfaceLanguage.bundle), exportableCount)
                 : String(localized: "Open on your phone to select a local .m3u / .m3u8 file, send it to the TV, and confirm import here.", bundle: InterfaceLanguage.bundle))
                .font(.system(size: 19, weight: .regular))
                .foregroundStyle(AppTheme.secondaryText)
                .fixedSize(horizontal: false, vertical: true)

            if serverFailed {
                Button("Retry Connection") {
                    startServer()
                }
                .buttonStyle(SourceFooterButtonStyle(tone: .refresh))
                .focused($sheetFocus, equals: .retry)
                .frame(width: 220, height: 56)
                .padding(.top, 6)
            }
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            AppTheme.subtleFill,
            in: RoundedRectangle(cornerRadius: AppTheme.Layout.cardCornerRadius, style: .continuous)
        )
    }

    private func receivedSection(count: Int) -> some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 10) {
                Circle().fill(accentGreen).frame(width: 10, height: 10)
                Text("已收到订阅 · \(count) 个频道")
                    .font(AppTheme.Typography.rowTitleEmphasized)
                    .monospacedDigit()
                    .foregroundStyle(accentGreen)
                Spacer()
            }
            .padding(.horizontal, 18)
            .frame(maxWidth: .infinity, minHeight: 54, maxHeight: 54, alignment: .leading)
            .background(
                LinearGradient(
                    stops: [
                        .init(color: AppTheme.subtleFill, location: 0.0),
                        .init(color: accentGreen.opacity(0.22), location: 1.0)
                    ],
                    startPoint: .leading,
                    endPoint: .trailing
                ),
                in: RoundedRectangle(cornerRadius: AppTheme.Layout.rowCornerRadius, style: .continuous)
            )

            VStack(alignment: .leading, spacing: 8) {
                Text("Subscription Name")
                    .font(.system(size: 22, weight: .semibold))
                    .foregroundStyle(AppTheme.primaryText.opacity(0.86))
                SourceTextField(placeholder: "Source Name", text: $name)
            }

            HStack(spacing: 16) {
                Button {
                    pending = nil
                    error = nil
                } label: {
                    Text("Ignore")
                        .font(AppTheme.Typography.rowTitleEmphasized)
                        .frame(maxWidth: .infinity, minHeight: 60, maxHeight: 60)
                }
                .buttonStyle(SourceFooterButtonStyle(tone: .neutral))

                Button {
                    guard let payload = pending else { return }
                    do {
                        model.apply(try model.request([
                            "kind": "import",
                            "slot": slot,
                            "name": effectiveName,
                            "namespace": "",
                            "text": payload.text
                        ]))
                        stopServer()
                        close()
                    } catch {
                        self.error = (error as? IPTVError)?.message ?? "Action unavailable."
                    }
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: "checkmark")
                            .font(.system(size: 20, weight: .semibold))
                        Text("Confirm Import")
                            .font(AppTheme.Typography.rowTitleEmphasized)
                    }
                    .frame(maxWidth: .infinity, minHeight: 60, maxHeight: 60)
                }
                .buttonStyle(SourceFooterButtonStyle(tone: .confirm))
                .focused($sheetFocus, equals: .confirm)
            }
        }
    }

    private func startServer() {
        serverFailed = false
        error = nil
        if let created = try? model.request([
            "kind": "startUpload",
            "mode": "subscription",
            "language": InterfaceLanguage.presentationLocale.identifier,
        ]).upload_url {
            url = created
            qrImage = Self.makeQRCode(from: created)
        } else {
            url = nil
            qrImage = nil
            serverFailed = true
        }
    }

    private func stopServer() {
        guard url != nil else { return }
        _ = try? model.request(["kind": "stopUpload"])
        url = nil
    }

    static func makeQRCode(from string: String) -> UIImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(string.utf8)
        filter.correctionLevel = "M"
        guard let output = filter.outputImage else { return nil }
        let scaled = output.transformed(by: CGAffineTransform(scaleX: 10, y: 10))
        let context = CIContext()
        guard let cgImage = context.createCGImage(scaled, from: scaled.extent) else { return nil }
        return UIImage(cgImage: cgImage)
    }
}

struct SourceCardLabel: View {
    let source: LiveSource
    let refreshing: Bool
    let error: String?
    @Environment(\.isFocused) private var isFocused
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var count: Int { source.channel_count ?? 0 }
    private var isHealthy: Bool { source.isEnabled && !source.needsCredentials && error == nil && count > 0 }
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
            VStack(alignment: .leading, spacing: 5) {
                Text(verbatim: source.name)
                    .font(AppTheme.Typography.secondaryTitle)
                    .foregroundStyle(primaryColor)
                    .lineLimit(1)
                    .truncationMode(.tail)

                if refreshing {
                    Text("Refreshing")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(isFocused ? accentGreen : accentGreen.opacity(0.92))
                        .lineLimit(1)
                } else if !source.isEnabled {
                    Text("Disabled")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(secondaryColor)
                } else if source.needsCredentials {
                    Text("Enter the URL or account again")
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(secondaryColor)
                        .lineLimit(1)
                } else if !source.namespace.isEmpty {
                    Text(verbatim: source.namespace)
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(secondaryColor)
                        .lineLimit(1)
                        .truncationMode(.tail)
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
                Text("\(count) 个频道")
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

struct SourceRefreshingWave: View {
    let color: Color
    let focused: Bool
    let reduceMotion: Bool
    @State private var phase: CGFloat = -1

    var body: some View {
        GeometryReader { proxy in
            let width = max(proxy.size.width, 1)
            let bandWidth = width * 0.58
            ZStack(alignment: .leading) {
                color.opacity(focused ? 0.06 : 0.10)
                if !reduceMotion {
                    LinearGradient(
                        stops: [
                            .init(color: .clear, location: 0.0),
                            .init(color: color.opacity(focused ? 0.18 : 0.34), location: 0.5),
                            .init(color: .clear, location: 1.0)
                        ],
                        startPoint: .leading,
                        endPoint: .trailing
                    )
                    .frame(width: bandWidth)
                    .offset(x: phase * (width + bandWidth) - bandWidth)
                }
            }
            .onAppear {
                guard !reduceMotion else { return }
                phase = 0
                withAnimation(.easeInOut(duration: 1.35).repeatForever(autoreverses: false)) {
                    phase = 1
                }
            }
        }
        .allowsHitTesting(false)
    }
}

struct SourcePulseDot: View {
    let color: Color
    let reduceMotion: Bool
    @State private var pulsing = false

    var body: some View {
        ZStack {
            if !reduceMotion {
                Circle()
                    .fill(color.opacity(pulsing ? 0.0 : 0.45))
                    .frame(width: 18, height: 18)
                    .scaleEffect(pulsing ? 1.55 : 0.65)
            }
            Circle()
                .fill(color)
                .frame(width: 9, height: 9)
        }
        .frame(width: 18, height: 18)
        .onAppear {
            guard !reduceMotion else { return }
            withAnimation(.easeOut(duration: 1.1).repeatForever(autoreverses: false)) {
                pulsing = true
            }
        }
    }
}

enum SourceActionTone {
    case refresh
    case edit
    case delete
}

protocol SourceCardFocus: Hashable {
    var owningCard: Self? { get }
}

func restoreSourceCardFocus<Target: SourceCardFocus>(_ focus: FocusState<Target?>.Binding) -> Bool {
    guard let target = focus.wrappedValue, let card = target.owningCard, target != card else { return false }
    focus.wrappedValue = card
    return true
}

struct SourceActionTileLabel: View {
    let title: LocalizedStringKey
    let systemImage: String

    var body: some View {
        VStack(spacing: 5) {
            Image(systemName: systemImage)
                .font(.system(size: 21, weight: .semibold))
            Text(title)
                .font(.system(size: 18, weight: .semibold))
                .lineLimit(1)
        }
        .frame(width: 100, height: 72)
    }
}

struct SourceActionTileButtonStyle: ButtonStyle {
    var tone: SourceActionTone = .edit
    @Environment(\.isFocused) private var isFocused
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: AppTheme.Layout.cardCornerRadius, style: .continuous)
        configuration.label
            .foregroundStyle(foreground)
            .tint(foreground)
            .background(
                shape.fill(background)
                    .shadow(
                        color: isFocused ? AppTheme.focusShadow(for: colorScheme) : .clear,
                        radius: isFocused ? 14 : 0,
                        y: isFocused ? 7 : 0
                    )
            )
            .scaleEffect(configuration.isPressed ? 0.96 : (isFocused ? 1.025 : 1.0))
            .opacity(isEnabled ? 1.0 : 0.34)
            .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: isFocused)
            .focusEffectDisabled()
    }

    private var accentColor: Color {
        switch tone {
        case .refresh:
            return colorScheme == .dark
                ? Color(red: 0.25, green: 0.62, blue: 1.0)
                : Color(red: 0.04, green: 0.48, blue: 0.96)
        case .edit:
            return colorScheme == .dark
                ? Color(red: 0.96, green: 0.72, blue: 0.28)
                : Color(red: 0.86, green: 0.56, blue: 0.08)
        case .delete:
            return AppTheme.destructiveColor(for: colorScheme)
        }
    }

    private var foreground: Color {
        if isFocused {
            switch tone {
            case .delete: return AppTheme.destructiveColor(for: .light)
            case .edit: return Color(red: 0.72, green: 0.42, blue: 0.02)
            case .refresh: return Color(red: 0.04, green: 0.44, blue: 0.92)
            }
        }
        return accentColor.opacity(colorScheme == .dark ? 0.96 : 0.92)
    }

    private var background: Color {
        if isFocused { return AppTheme.focusedFill }
        return accentColor.opacity(colorScheme == .dark ? 0.22 : 0.14)
    }
}
