import SwiftUI

enum TVInterfaceSize: String, CaseIterable {
    case automatic = "auto", compact, standard, large, extraLarge, huge

    var next: Self {
        let options = Self.allCases
        return options[((options.firstIndex(of: self) ?? 0) + 1) % options.count]
    }

    var title: String {
        switch self {
        case .automatic: String(localized: "Automatic", bundle: InterfaceLanguage.bundle)
        case .compact: String(localized: "Compact", bundle: InterfaceLanguage.bundle)
        case .standard: String(localized: "Standard", bundle: InterfaceLanguage.bundle)
        case .large: String(localized: "Large", bundle: InterfaceLanguage.bundle)
        case .extraLarge: String(localized: "Extra Large", bundle: InterfaceLanguage.bundle)
        case .huge: String(localized: "Huge", bundle: InterfaceLanguage.bundle)
        }
    }

    // tvOS already maps HD and UHD output to the same logical points.
    var scale: CGFloat {
        resolvedScale(for: .large)
    }

    func resolvedScale(for dynamicTypeSize: DynamicTypeSize) -> CGFloat {
        switch self {
        case .automatic:
            if dynamicTypeSize.isAccessibilitySize || dynamicTypeSize >= .xxxLarge {
                return 1.2
            }
            if dynamicTypeSize >= .xLarge {
                return 1.1
            }
            return 1
        case .compact: return 0.9
        case .standard: return 1
        case .large: return 1.15
        case .extraLarge: return 1.3
        case .huge: return 1.45
        }
    }
}

enum AppTheme {
    enum Motion {
        static let focus = Animation.spring(response: 0.24, dampingFraction: 0.84)
        static let panel = Animation.spring(response: 0.32, dampingFraction: 0.90)
        static let hierarchy = Animation.spring(response: 0.34, dampingFraction: 0.88)
        static let expansion = Animation.spring(response: 0.30, dampingFraction: 0.88)
        static let directoryPage = Animation.spring(response: 0.34, dampingFraction: 0.92)
        static let programmeRail = Animation.spring(response: 0.36, dampingFraction: 0.88)
    }

    enum Typography {
        static let screenTitle = Font.system(size: 40, weight: .bold)
        static let primaryTitle = Font.system(size: 32, weight: .bold)
        static let secondaryTitle = Font.system(size: 26, weight: .semibold)
        static let sectionTitle = Font.system(size: 23, weight: .semibold)
        static let rowTitle = Font.system(size: 25, weight: .regular)
        static let rowTitleEmphasized = Font.system(size: 25, weight: .semibold)
        static let rowDetail = Font.system(size: 20, weight: .regular)
        static let pillTitle = Font.system(size: 22, weight: .semibold)
        static let statusTitle = Font.system(size: 26, weight: .semibold)
        static let statusDetail = Font.system(size: 21, weight: .medium)
    }

    enum Layout {
        static let screenInsetHorizontal: CGFloat = 80
        static let screenInsetVertical: CGFloat = 60
        static let panelPadding: CGFloat = 28
        static let panelCornerRadius: CGFloat = 30
        static let floatingCornerRadius: CGFloat = 24
        static let cardCornerRadius: CGFloat = 20
        static let rowCornerRadius: CGFloat = 16
        static let rowHeight: CGFloat = 62
        static let rowSpacing: CGFloat = 8
        static let sidebarWidth: CGFloat = 380
        static let collapsedSidebarWidth: CGFloat = 104
        static let detailWidth: CGFloat = 1140
        static func detailWidth(in viewportWidth: CGFloat) -> CGFloat {
            let available = viewportWidth - collapsedSidebarWidth - 20
            return min(detailWidth, max(0, available))
        }
        static func modalWidth(_ preferred: CGFloat, in viewportWidth: CGFloat) -> CGFloat {
            min(preferred, max(480, viewportWidth - screenInsetHorizontal * 2))
        }
        static func settingsHeight(in height: CGFloat) -> CGFloat {
            min(840, max(0, height - 48))
        }
    }

    static let primaryText = Color.primary
    static let secondaryText = Color.secondary
    static let focusedForeground = Color(uiColor: UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 0.078, green: 0.094, blue: 0.129, alpha: 1.0)
            : UIColor.white
    })
    static let focusedSecondaryForeground = Color(uiColor: UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 0.078, green: 0.094, blue: 0.129, alpha: 0.68)
            : UIColor(red: 0.961, green: 0.973, blue: 0.988, alpha: 0.86)
    })
    static let focusedFill = Color(uiColor: UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 0.941, green: 0.949, blue: 0.969, alpha: 1.0)
            : UIColor(red: 0.0, green: 0.443, blue: 0.890, alpha: 1.0)
    })
    static let borderStroke = Color.primary.opacity(0.12)
    static let selectedFill = Color.primary.opacity(0.13)
    static let subtleFill = Color.primary.opacity(0.06)

    static func stageBackground(for scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0.051, green: 0.063, blue: 0.090)
            : Color(red: 0.800, green: 0.831, blue: 0.875)
    }

    static func menuScrim(for scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0.039, green: 0.051, blue: 0.078).opacity(0.60)
            : Color(red: 0.776, green: 0.812, blue: 0.863).opacity(0.64)
    }

    static func destructiveColor(for scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 1.0, green: 0.271, blue: 0.227)
            : Color(red: 1.0, green: 0.231, blue: 0.188)
    }

    static func glassTint(for scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color(red: 0.082, green: 0.102, blue: 0.149).opacity(0.66)
            : Color(red: 0.855, green: 0.882, blue: 0.922).opacity(0.84)
    }

    static func panelBorder(for scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color.white.opacity(0.17)
            : Color(red: 0.08, green: 0.10, blue: 0.14).opacity(0.12)
    }

    static func panelShadow(for scheme: ColorScheme) -> Color {
        scheme == .dark ? Color.black.opacity(0.38) : Color.black.opacity(0.14)
    }

    static func focusShadow(for scheme: ColorScheme) -> Color {
        scheme == .dark
            ? Color.black.opacity(0.32)
            : Color(red: 0.0, green: 0.443, blue: 0.890).opacity(0.28)
    }

    static func cardFill(for scheme: ColorScheme, selected: Bool = false) -> Color {
        if scheme == .dark {
            return selected ? Color.white.opacity(0.15) : Color.white.opacity(0.08)
        }
        return selected ? Color.black.opacity(0.09) : Color.black.opacity(0.045)
    }

    static func cardBorder(for scheme: ColorScheme) -> Color {
        .clear
    }
}

private struct TVFrostedPanelModifier: ViewModifier {
    let cornerRadius: CGFloat
    @Environment(\.colorScheme) private var colorScheme

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        content
            .clipShape(shape)
            .background {
                ZStack {
                    shape.fill(.ultraThinMaterial)
                    shape.fill(AppTheme.glassTint(for: colorScheme))
                        .shadow(color: AppTheme.panelShadow(for: colorScheme), radius: 24, y: 10)
                }
            }
            .overlay(
                shape.strokeBorder(AppTheme.panelBorder(for: colorScheme), lineWidth: 1)
            )
    }
}

private struct TVDetailHostedKey: EnvironmentKey {
    static let defaultValue = false
}

extension EnvironmentValues {
    var tvDetailHosted: Bool {
        get { self[TVDetailHostedKey.self] }
        set { self[TVDetailHostedKey.self] = newValue }
    }
}

private struct TVDetailContainerModifier: ViewModifier {
    @Environment(\.tvDetailHosted) private var hosted
    @Environment(\.tvInterfaceViewport) private var viewport

    func body(content: Content) -> some View {
        if hosted {
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .focusSection()
        } else {
            content
                .frame(width: AppTheme.Layout.detailWidth(in: viewport.width - AppTheme.Layout.screenInsetHorizontal * 2),
                       height: AppTheme.Layout.settingsHeight(in: viewport.height), alignment: .topLeading)
                .tvFrostedPanel()
                .focusSection()
        }
    }
}

extension View {
    func tvFrostedPanel(cornerRadius: CGFloat = AppTheme.Layout.panelCornerRadius) -> some View {
        modifier(TVFrostedPanelModifier(cornerRadius: cornerRadius))
    }

    func tvDetailContainer() -> some View {
        modifier(TVDetailContainerModifier())
    }
}

struct TVMenuRowButtonStyle: ButtonStyle {
    @Environment(\.tvDetailHosted) private var inSettings
    var isSelected = false
    var isDestructive = false
    @Environment(\.isFocused) private var isFocused
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: AppTheme.Layout.rowCornerRadius, style: .continuous)
        let showShadow = isFocused && !inSettings
        configuration.label
            .foregroundStyle(foreground)
            .tint(foreground)
            .background {
                if showShadow {
                    shape.fill(background)
                        .shadow(color: AppTheme.focusShadow(for: colorScheme), radius: 14, y: 6)
                } else if background != .clear {
                    shape.fill(background)
                }
            }
            .overlay {
                if isFocused && colorScheme == .light {
                    shape.strokeBorder(Color.black.opacity(0.06), lineWidth: 1)
                }
            }
            .scaleEffect(configuration.isPressed ? 0.985 : (isFocused ? 1.012 : 1.0))
            .opacity(isEnabled ? 1.0 : 0.42)
            .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: isFocused)
            .focusEffectDisabled()
    }

    private var foreground: Color {
        if isFocused {
            if isDestructive { return colorScheme == .light ? .white : AppTheme.destructiveColor(for: .light) }
            return AppTheme.focusedForeground
        }
        if isDestructive { return AppTheme.destructiveColor(for: colorScheme) }
        return AppTheme.primaryText
    }

    private var background: Color {
        if isFocused {
            if isDestructive && colorScheme == .light { return AppTheme.destructiveColor(for: .light) }
            return AppTheme.focusedFill
        }
        if isSelected && !inSettings { return AppTheme.selectedFill }
        return .clear
    }
}

struct TVPillButtonStyle: ButtonStyle {
    var isSelected = false
    var isDestructive = false
    @Environment(\.isFocused) private var isFocused
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let shape = Capsule(style: .continuous)
        configuration.label
            .font(AppTheme.Typography.pillTitle)
            .foregroundStyle(foreground)
            .tint(foreground)
            .padding(.horizontal, 22)
            .padding(.vertical, 12)
            .background {
                if isFocused {
                    shape.fill(background)
                        .shadow(color: AppTheme.focusShadow(for: colorScheme), radius: 12, y: 6)
                } else {
                    shape.fill(background)
                }
            }
            .overlay {
                if isFocused && colorScheme == .light {
                    shape.strokeBorder(Color.black.opacity(0.06), lineWidth: 1)
                }
            }
            .scaleEffect(configuration.isPressed ? 0.97 : (isFocused ? 1.03 : 1.0))
            .opacity(isEnabled ? 1.0 : 0.42)
            .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: isFocused)
            .focusEffectDisabled()
    }

    private var foreground: Color {
        if isFocused {
            if isDestructive { return colorScheme == .light ? .white : AppTheme.destructiveColor(for: .light) }
            return AppTheme.focusedForeground
        }
        if isDestructive { return AppTheme.destructiveColor(for: colorScheme) }
        return AppTheme.primaryText
    }

    private var background: Color {
        if isFocused {
            if isDestructive && colorScheme == .light { return AppTheme.destructiveColor(for: .light) }
            return AppTheme.focusedFill
        }
        if isSelected { return AppTheme.selectedFill }
        return colorScheme == .dark ? Color.white.opacity(0.10) : Color.black.opacity(0.06)
    }
}

struct TVCardButtonStyle: ButtonStyle {
    var isSelected = false
    @Environment(\.isFocused) private var isFocused
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: AppTheme.Layout.cardCornerRadius, style: .continuous)
        configuration.label
            .foregroundStyle(isFocused ? AppTheme.focusedForeground : AppTheme.primaryText)
            .tint(isFocused ? AppTheme.focusedForeground : AppTheme.primaryText)
            .background {
                if isFocused {
                    shape.fill(background)
                        .shadow(color: AppTheme.focusShadow(for: colorScheme), radius: 16, y: 8)
                } else {
                    shape.fill(background)
                }
            }
            .overlay {
                if isFocused {
                    if colorScheme == .light {
                        shape.strokeBorder(Color.black.opacity(0.06), lineWidth: 1)
                    }
                } else {
                    shape.strokeBorder(AppTheme.cardBorder(for: colorScheme), lineWidth: 1)
                }
            }
            .scaleEffect(configuration.isPressed ? 0.98 : (isFocused ? 1.02 : 1.0))
            .opacity(isEnabled ? 1.0 : 0.48)
            .animation(reduceMotion ? nil : AppTheme.Motion.focus, value: isFocused)
            .focusEffectDisabled()
    }

    private var background: Color {
        if isFocused { return AppTheme.focusedFill }
        return AppTheme.cardFill(for: colorScheme, selected: isSelected)
    }
}

struct TVPanelHeader: View {
    let title: LocalizedStringKey
    var subtitle: String? = nil
    var systemImage: String? = nil
    @Environment(\.tvDetailHosted) private var detailHosted
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let headerRow = HStack(spacing: 12) {
            if let systemImage, !detailHosted {
                Image(systemName: systemImage)
                    .font(.system(size: 24, weight: .semibold))
                    .foregroundStyle(AppTheme.primaryText)
                    .frame(width: 32, height: 32)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(AppTheme.Typography.primaryTitle)
                    .foregroundStyle(AppTheme.primaryText)
                if let subtitle, !subtitle.isEmpty {
                    Text(verbatim: subtitle)
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(AppTheme.secondaryText)
                        .lineLimit(1)
                }
            }
            if detailHosted {
                Spacer(minLength: 0)
            }
        }
        if detailHosted {
            headerRow
                .padding(.horizontal, 12)
                .padding(.top, 2)
                .padding(.bottom, 4)
        } else {
            headerRow
        }
    }
}

extension View {
    /// Lightweight GPU alpha-gradient mask at the top/bottom edges of settings ScrollViews
    /// so scrolled rows softly dissolve directly into the panel's translucent background.
    func tvSettingsScrollFade(top: CGFloat = 34, bottom: CGFloat = 12) -> some View {
        mask(
            LinearGradient(
                stops: [
                    .init(color: .clear, location: 0.0),
                    .init(color: .black, location: 0.045),
                    .init(color: .black, location: 0.98),
                    .init(color: .clear, location: 1.0)
                ],
                startPoint: .top,
                endPoint: .bottom
            )
        )
    }
}

struct TVSectionHeader: View {
    let title: LocalizedStringKey

    init(_ title: LocalizedStringKey) {
        self.title = title
    }

    var body: some View {
        Text(title)
            .font(AppTheme.Typography.sectionTitle)
            .foregroundStyle(AppTheme.secondaryText)
            .padding(.horizontal, 12)
            .padding(.top, 6)
    }
}

struct TVMenuRowLabel: View {
    let title: LocalizedStringKey
    var subtitle: String? = nil
    var value: String? = nil
    var systemImage: String? = nil
    var selected = false
    var showCheckmarkSlot = false
    var disclosure = false
    var collapsed = false
    @Environment(\.isFocused) private var isFocused
    @Environment(\.tvDetailHosted) private var detailHosted

    private var primaryColor: Color { isFocused ? AppTheme.focusedForeground : AppTheme.primaryText }
    private var secondaryColor: Color { isFocused ? AppTheme.focusedSecondaryForeground : AppTheme.secondaryText }

    var body: some View {
        HStack(spacing: 12) {
            if let systemImage, !detailHosted {
                Image(systemName: systemImage)
                    .font(.system(size: 20, weight: .semibold))
                    .foregroundStyle(primaryColor)
                    .frame(width: 28, alignment: .center)
            }
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .font(selected ? AppTheme.Typography.rowTitleEmphasized : AppTheme.Typography.rowTitle)
                        .foregroundStyle(primaryColor)
                        .lineLimit(collapsed ? 1 : 2)
                        .fixedSize(horizontal: collapsed, vertical: false)
                        .multilineTextAlignment(.leading)
                    if let subtitle, !subtitle.isEmpty, !collapsed {
                        Text(verbatim: InterfaceLanguage.bundle.localizedString(forKey: subtitle, value: subtitle, table: nil))
                            .font(AppTheme.Typography.rowDetail)
                            .foregroundStyle(secondaryColor)
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                    }
                }
                .layoutPriority(1)
                Spacer(minLength: 12)
                if let value, !value.isEmpty {
                    Text(verbatim: value)
                        .font(AppTheme.Typography.rowTitle)
                        .foregroundStyle(secondaryColor)
                        .multilineTextAlignment(.trailing)
                        .lineLimit(2)
                }
                if showCheckmarkSlot {
                    Image(systemName: "checkmark")
                        .font(.system(size: 18, weight: .semibold))
                        .foregroundStyle(primaryColor)
                        .opacity(selected ? 1 : 0)
                        .accessibilityHidden(true)
                }
                if disclosure {
                    Image(systemName: "chevron.right")
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(secondaryColor)
                        .accessibilityHidden(true)
                }
            }
            .opacity(collapsed ? 0 : 1)
            .accessibilityHidden(collapsed)
        }
        .padding(.leading, collapsed ? 20 : 16)
        .padding(.trailing, collapsed ? 0 : 16)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, minHeight: AppTheme.Layout.rowHeight,
               maxHeight: collapsed ? AppTheme.Layout.rowHeight : nil, alignment: .leading)
        .clipped()
    }
}

struct TVMarqueeText: View {
    let text: String
    let font: Font
    let color: Color
    let active: Bool
    @State private var textWidth: CGFloat = 0
    @State private var offset: CGFloat = 0

    var body: some View {
        // Only the untransformed parent determines width. The child always
        // reports its intrinsic width, even while its contents move.
        GeometryReader { area in
            let overflow = max(0, textWidth - area.size.width)
            Text(verbatim: text)
                .font(font)
                .foregroundStyle(color)
                .lineLimit(1)
                .fixedSize()
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { textWidth = $0 }
                .offset(x: offset)
                .frame(width: area.size.width, height: area.size.height, alignment: .leading)
                .clipped()
                .task(id: active ? overflow : 0) {
                    offset = 0
                    guard active && overflow > 1 else { return }
                    do {
                        try await Task.sleep(for: .seconds(1))
                        let duration = max(1.2, Double(overflow) / 48)
                        withAnimation(.linear(duration: duration)) { offset = -overflow }
                        try await Task.sleep(for: .seconds(duration + 1))
                        withAnimation(.easeOut(duration: 0.5)) { offset = 0 }
                    } catch { return }
                }
        }
        .frame(height: 38)
    }
}

struct TVDynamicRowLabel: View {
    let title: String
    var detail: String? = nil
    var active = false
    var playing = false
    var showCheckmarkSlot = false
    var disclosure = false
    var marqueeOnFocus = false
    @Environment(\.isFocused) private var isFocused

    private var primaryColor: Color { isFocused ? AppTheme.focusedForeground : AppTheme.primaryText }
    private var secondaryColor: Color { isFocused ? AppTheme.focusedSecondaryForeground : AppTheme.secondaryText }

    var body: some View {
        HStack(spacing: 12) {
            if playing {
                Image(systemName: "waveform")
                    .font(.system(size: 18, weight: .semibold))
                    .foregroundStyle(isFocused ? AppTheme.focusedForeground : Color.accentColor)
                    .accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: 3) {
                if marqueeOnFocus {
                    TVMarqueeText(
                        text: title,
                        font: active ? AppTheme.Typography.rowTitleEmphasized : AppTheme.Typography.rowTitle,
                        color: primaryColor,
                        active: isFocused
                    )
                } else {
                    Text(verbatim: title)
                        .font(active ? AppTheme.Typography.rowTitleEmphasized : AppTheme.Typography.rowTitle)
                        .foregroundStyle(primaryColor)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
                if let detail, !detail.isEmpty {
                    Text(verbatim: detail)
                        .font(AppTheme.Typography.rowDetail)
                        .foregroundStyle(secondaryColor)
                        .lineLimit(1)
                        .truncationMode(.tail)
                }
            }
            Spacer(minLength: 8)
            if showCheckmarkSlot {
                Image(systemName: "checkmark")
                    .font(.system(size: 19, weight: .semibold))
                    .foregroundStyle(primaryColor)
                    .opacity(active ? 1 : 0)
                    .accessibilityHidden(true)
            }
            if disclosure {
                Image(systemName: "chevron.right")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(secondaryColor)
                    .accessibilityHidden(true)
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, minHeight: 56, maxHeight: 56, alignment: .leading)
    }
}

struct TVWaitRow: View {
    let title: LocalizedStringKey
    var fraction: Double?
    var complete = false

    var body: some View {
        HStack(spacing: 14) {
            Group {
                if complete {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(.green)
                        .accessibilityLabel("Complete")
                } else if let fraction {
                    let progress = min(1, max(0, fraction))
                    ZStack {
                        Circle().strokeBorder(.primary.opacity(0.25), lineWidth: 3)
                        Circle().trim(from: 0, to: progress)
                            .stroke(.primary, style: StrokeStyle(lineWidth: 3, lineCap: .round))
                            .rotationEffect(.degrees(-90))
                    }
                    .accessibilityValue("\(Int(progress * 100))%")
                } else {
                    ProgressView().tint(.primary)
                }
            }
            .frame(width: 28, height: 28)
            Text(title)
        }
        .font(AppTheme.Typography.rowDetail)
        .accessibilityElement(children: .combine)
    }
}

struct TVNoticeBanner: View {
    let message: LocalizedStringKey
    var systemImage = "info.circle"

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: systemImage)
                .font(.system(size: 18, weight: .medium))
            Text(message)
                .font(AppTheme.Typography.rowDetail)
                .fixedSize(horizontal: false, vertical: true)
        }
        .foregroundStyle(AppTheme.secondaryText)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(AppTheme.subtleFill, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

/// Keep the original control order. Measure complete titles before allowing a row.
struct AdaptiveActions<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 20, content: content)
                .fixedSize(horizontal: true, vertical: false)
            VStack(alignment: .leading, spacing: 16, content: content)
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}
