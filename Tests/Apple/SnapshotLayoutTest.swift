// Host test: swiftc -parse-as-library Apple/Playback/SnapshotTranslationOverlay.swift Tests/Apple/SnapshotLayoutTest.swift -o /tmp/check-snapshot && /tmp/check-snapshot
import SwiftUI

@main
struct SnapshotLayoutTest {
    static func box(_ id: Int, _ text: String, _ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat) -> ScreenTextBox {
        ScreenTextBox(id: id, text: text, rect: CGRect(x: x - w / 2, y: y - h / 2, width: w, height: h),
                      displaySize: CGSize(width: 1920, height: 1080))
    }

    static let login = [
        box(0, "R 頻道", 0.50, 0.10, 0.25, 0.07),
        box(1, "网页和应用程序", 0.337, 0.303, 0.21, 0.048),
        box(2, "电视机", 0.676, 0.303, 0.13, 0.048),
        box(3, "右上角的图标", 0.337, 0.68, 0.22, 0.042),
        box(4, "查看登录方式", 0.676, 0.68, 0.20, 0.042),
        box(5, "登录", 0.337, 0.735, 0.08, 0.043)
    ]

    @MainActor static func main() {
        let original = box(0, "Sign in", 0.5, 0.5, 0.15, 0.05)
        precondition(original.translated("  SIGN\n in ") == nil && original.translated(" ") == nil)
        let translated = original.translated("  How\nto sign in ")!
        precondition(translated.text == "How to sign in")
        precondition(translated.duplicates(box(1, translated.text, 0.51, 0.5, 0.15, 0.05)))
        precondition(!translated.duplicates(box(2, translated.text, 0.8, 0.5, 0.15, 0.05)))
        let narrow = ScreenTextBox(id: 0, text: "Left", rect: CGRect(x: 0, y: 0.5, width: 0.1, height: 0.1),
                                  displaySize: CGSize(width: 640, height: 480))
        let fitted = SnapshotLabelLayout(boxes: [narrow], size: original.displaySize)
        precondition(fitted.items[0].anchor.minX == 240)

        for height in [720, 1080, 2160] {
            let width = height * 16 / 9
            let size = CGSize(width: width, height: height)
            let dense = (0..<10).map { box($0, "Label \($0)", 0.95, 0.97, 0.08, 0.04) }
            let layout = SnapshotLabelLayout(boxes: dense, size: size)
            var frames: [CGRect] = []
            for item in layout.items {
                let measure = CGSize(width: 330 * layout.scale, height: 78 * layout.scale)
                let frame = layout.position(item, measured: measure, avoiding: frames)!
                precondition(item.column.contains(frame) && !frames.contains(where: { $0.intersects(frame) }))
                frames.append(frame)
            }
            precondition(layout.position(layout.items[0], measured: size, avoiding: []) == nil)
            let tall = box(0, "Example", 0.5, 0.5, 0.2, 0.92)
            let tallPlan = SnapshotLabelLayout(boxes: [tall], size: size)
            precondition(tallPlan.items[0].cover.height <= 87 * tallPlan.scale)

            let long = [
                box(0, "To continue on your television, select the sign-in option on your other device.",
                    0.25, 0.32, 0.31, 0.05),
                box(1, "افتح التطبيق على هاتفك ثم اختر تسجيل الدخول على شاشة التلفزيون",
                    0.75, 0.32, 0.31, 0.05)
            ]

            // Rasterize the real labels, including their backgrounds. A full-height
            // accent, an oversized card or a mirrored column would cover the clear zones.
            for direction in [LayoutDirection.leftToRight, .rightToLeft] {
                func render(_ labels: [ScreenTextBox]) -> CGImage {
                    let view = SnapshotTranslationOverlay(boxes: labels)
                    .frame(width: size.width, height: size.height)
                    .environment(\.layoutDirection, direction)
                    return ImageRenderer(content: view).cgImage!
                }
                let mask = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8,
                                     bytesPerRow: width, space: nil, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.alphaOnly.rawValue))!
                mask.draw(render(login), in: CGRect(origin: .zero, size: size))
                let pixels = mask.data!.assumingMemoryBound(to: UInt8.self)
                func covered(_ x: CGFloat, _ y: CGFloat) -> Bool {
                    pixels[Int(y * size.height) * width + Int(x * size.width)] > 128
                }
                for label in login {
                    for x in [label.rect.minX, label.rect.midX, label.rect.maxX] {
                        precondition(covered(x, label.rect.midY), "Source glyphs exposed on label \(label.id)")
                    }
                }
                for y in 40...59 {
                    for x in 58...77 { precondition(!covered(CGFloat(x) / 100, CGFloat(y) / 100)) }
                }
                var coveredCount = 0
                for idx in 0..<(width * height) where pixels[idx] > 128 { coveredCount += 1 }
                precondition(coveredCount < width * height / 10)
                mask.clear(CGRect(origin: .zero, size: size))
                mask.draw(render(long), in: CGRect(origin: .zero, size: size))
                for label in long {
                    precondition(covered(label.rect.midX, label.rect.midY))
                    precondition(!covered(label.rect.midX, label.rect.midY + 0.075))
                }
                precondition(!covered(0.5, 0.32), "Adjacent columns overlapped")
                print("PASS \(width)x\(height) \(direction) labels=\(login.count) coverage=\(coveredCount * 1000 / (width * height))‰")
            }
        }
    }
}
