import SwiftUI

// Shared by anchored overlays. Centered dialogs and the video plane keep their own bounds.
struct TVScreenLayout {
    let viewport: CGSize
    let contentSize: CGSize
    let insets: EdgeInsets

    init(safeSize: CGSize, safeArea: EdgeInsets, scale: CGFloat) {
        let width = safeSize.width + safeArea.leading + safeArea.trailing
        let height = safeSize.height + safeArea.top + safeArea.bottom
        let edge = max(min(width, height) * 0.10,
                       safeArea.leading, safeArea.trailing, safeArea.top, safeArea.bottom)
        viewport = CGSize(width: safeSize.width / scale, height: safeSize.height / scale)
        contentSize = CGSize(width: max(0, width - 2 * edge) / scale,
                             height: max(0, height - 2 * edge) / scale)
        // Only add the part of the outer margin that the system has not already reserved.
        insets = EdgeInsets(top: (edge - safeArea.top) / scale,
                            leading: (edge - safeArea.leading) / scale,
                            bottom: (edge - safeArea.bottom) / scale,
                            trailing: (edge - safeArea.trailing) / scale)
    }
}

enum TVPlaybackLayout {
    static let controlHeight: CGFloat = 86
    static let spacing: CGFloat = 32
    static let popupOffset = controlHeight + 18
    static let guideSpacing: CGFloat = 12

    static func guideSize(in viewport: CGSize, buttonCount: Int) -> CGSize {
        // Include a gap after the last button. Focused tiles grow towards the center.
        let remaining = viewport.width - CGFloat(buttonCount) * (controlHeight + spacing)
        let betweenRows = viewport.height - 2 * controlHeight - guideSpacing - spacing
        return CGSize(width: min(600, max(0, remaining)),
                      height: min(viewport.height * 0.65, max(0, betweenRows)))
    }

    static func popupHeight(in viewport: CGSize) -> CGFloat {
        max(0, viewport.height - 2 * popupOffset)
    }
}

extension EnvironmentValues {
    @Entry var tvInterfaceViewport = CGSize(width: 1920, height: 1080)
    @Entry var tvScreenLayout: TVScreenLayout?
}

struct TVInterfaceScale: ViewModifier {
    let scale: CGFloat
    @Environment(\.displayScale) private var displayScale

    func body(content: Content) -> some View {
        GeometryReader { proxy in
            let layout = TVScreenLayout(safeSize: proxy.size, safeArea: proxy.safeAreaInsets, scale: scale)
            // Round once on the output grid. Centering a fractional viewport
            // otherwise adds a second rounding step when the scale changes.
            content
                .environment(\.displayScale, displayScale * scale)
                .environment(\.tvInterfaceViewport, layout.viewport)
                .environment(\.tvScreenLayout, layout)
                .frame(width: layout.viewport.width, height: layout.viewport.height, alignment: .leading)
                .scaleEffect(scale, anchor: .topLeading)
                .frame(width: proxy.size.width, height: proxy.size.height, alignment: .topLeading)
        }
    }
}

private struct TVScreenAligned: ViewModifier {
    @Environment(\.tvScreenLayout) private var layout

    func body(content: Content) -> some View {
        if let layout {
            content
                .environment(\.tvInterfaceViewport, layout.contentSize)
                .environment(\.tvScreenLayout, nil)
                .frame(width: layout.contentSize.width, height: layout.contentSize.height, alignment: .leading)
                .padding(layout.insets)
        } else {
            content
        }
    }
}

extension View {
    func tvScreenAligned() -> some View {
        modifier(TVScreenAligned())
    }
}
