// Host test: swiftc -parse-as-library Apple/SharedUI/TVScreenLayout.swift Tests/Apple/ScreenLayoutTest.swift -o /tmp/hultv-screen && /tmp/hultv-screen
import SwiftUI

@main
struct ScreenLayoutTest {
    static let scales: [CGFloat] = [0.9, 1, 1.1, 1.15, 1.2, 1.3, 1.45]
    static let screen = CGSize(width: 1920, height: 1080)

    static func close(_ a: CGFloat, _ b: CGFloat) {
        precondition(abs(a - b) < 0.001, "Expected \(b), got \(a)")
    }

    static func verifySafeArea(_ safe: EdgeInsets, edge: CGFloat, scale: CGFloat) {
        let size = CGSize(width: screen.width - safe.leading - safe.trailing,
                          height: screen.height - safe.top - safe.bottom)
        let layout = TVScreenLayout(safeSize: size, safeArea: safe, scale: scale)
        close(layout.insets.leading * scale + safe.leading, edge)
        close(layout.insets.trailing * scale + safe.trailing, edge)
        close(layout.insets.top * scale + safe.top, edge)
        close(layout.insets.bottom * scale + safe.bottom, edge)
        let box = layout.contentSize
        close(box.width * scale + 2 * edge, screen.width)
        close(box.height * scale + 2 * edge, screen.height)
        let tile = TVPlaybackLayout.controlHeight
        let gap = TVPlaybackLayout.spacing
        for count in 0...4 {
            let guide = TVPlaybackLayout.guideSize(in: box, buttonCount: count)
            let controls = count == 0 ? 0 : CGFloat(count) * (tile + gap) - gap
            precondition(controls + tile * 0.03 + guide.width * 1.03 < box.width)
            precondition(guide.height + TVPlaybackLayout.guideSpacing + tile * 2.06 < box.height)
            precondition(guide.height > 0 && guide.width > 0)
        }
        precondition(TVPlaybackLayout.popupHeight(in: box) + 2 * tile * 1.03 < box.height)
    }

    // Rasterize the production modifiers around four simple tiles, without a window or video.
    @MainActor static func render(scale: CGFloat, output: CGFloat, focused: Bool, safe: EdgeInsets) {
        let tile = TVPlaybackLayout.controlHeight
        let zoom: CGFloat = focused ? 1.03 : 1
        let content = ZStack {
            Rectangle().frame(width: 480, height: tile).scaleEffect(zoom, anchor: .topLeading)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            Rectangle().frame(width: 152, height: tile).scaleEffect(zoom, anchor: .topTrailing)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
            Rectangle().frame(width: tile, height: tile).scaleEffect(zoom, anchor: .bottomLeading)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
            Rectangle().frame(width: 600, height: tile).scaleEffect(zoom, anchor: .bottomTrailing)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
        }
        .tvScreenAligned()
        .modifier(TVInterfaceScale(scale: scale))
        .environment(\.displayScale, output)
        .safeAreaInset(edge: .leading, spacing: 0) { Color.clear.frame(width: safe.leading) }
        .safeAreaInset(edge: .trailing, spacing: 0) { Color.clear.frame(width: safe.trailing) }
        .safeAreaInset(edge: .top, spacing: 0) { Color.clear.frame(height: safe.top) }
        .safeAreaInset(edge: .bottom, spacing: 0) { Color.clear.frame(height: safe.bottom) }
        .frame(width: screen.width, height: screen.height)
        let renderer = ImageRenderer(content: content)
        renderer.scale = output
        guard let image = renderer.cgImage else { fatalError("Missing render") }
        let w = image.width, h = image.height
        let mask = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w,
                             space: nil, bitmapInfo: CGBitmapInfo(alpha: .alphaOnly))!
        mask.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        let pixels = mask.data!.assumingMemoryBound(to: UInt8.self)
        let edge = h / 10
        let middle = edge + Int(tile * scale * output / 2)
        for x in [middle, w - 1 - middle] {
            for y in [middle, h - 1 - middle] {
                let side = (0..<middle).first { pixels[y * w + (x < w/2 ? $0 : w - 1 - $0)] > 127 }
                let end = (0..<middle).first { pixels[(y < h/2 ? $0 : h - 1 - $0) * w + x] > 127 }
                precondition(side == edge && end == edge, "Unexpected edges: \(String(describing: side)), \(String(describing: end))")
            }
        }
    }

    @MainActor static func main() {
        let tvSafe = EdgeInsets(top: 60, leading: 80, bottom: 60, trailing: 80)
        for scale in scales {
            verifySafeArea(EdgeInsets(), edge: 108, scale: scale)
            verifySafeArea(tvSafe, edge: 108, scale: scale)
            verifySafeArea(EdgeInsets(top: 10, leading: 92, bottom: 36, trailing: 24), edge: 108, scale: scale)
            verifySafeArea(EdgeInsets(top: 60, leading: 120, bottom: 60, trailing: 80), edge: 120, scale: scale)
            for output: CGFloat in [1, 2] {
                for focused in [false, true] {
                    for safe in [EdgeInsets(), tvSafe] {
                        autoreleasepool { render(scale: scale, output: output, focused: focused, safe: safe) }
                    }
                }
            }
        }
        for diagonal: CGFloat in [45, 55, 65, 75, 85, 100] {
            let heightCM = diagonal * 2.54 * 9 / hypot(16, 9)
            for output: CGFloat in [1, 2] {
                let cmPerPixel = heightCM / (screen.height * output)
                for s in scales {
                    let layout = TVScreenLayout(safeSize: screen, safeArea: EdgeInsets(), scale: s)
                    close(layout.insets.leading * s * output * cmPerPixel, heightCM / 10)
                    close(layout.insets.top * s * output * cmPerPixel, heightCM / 10)
                }
            }
            print(String(format: "%.0f in, FHD/UHD edge %.2f cm, control height at 100/145%% %.2f/%.2f cm",
                         diagonal, heightCM / 10, heightCM * 86 / 1080, heightCM * 86 * 1.45 / 1080))
        }
        print("PASS: 56 SwiftUI renders, 140 safe-area/button layouts and 12 physical display profiles")
    }
}
