import SwiftUI

struct ScreenTextBox: Identifiable, Equatable, Sendable {
    let id: Int
    let text: String
    /// Normalized source coordinates, measured from the top left of the video.
    let rect: CGRect
    let displaySize: CGSize

    func translated(_ result: String) -> Self? {
        let label = result.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        let original = text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        guard !label.isEmpty, label.caseInsensitiveCompare(original) != .orderedSame else { return nil }
        return Self(id: id, text: label, rect: rect, displaySize: displaySize)
    }

    func duplicates(_ other: Self) -> Bool {
        guard text.caseInsensitiveCompare(other.text) == .orderedSame else { return false }
        let overlap = rect.intersection(other.rect)
        return !overlap.isNull && overlap.width * overlap.height >=
            0.6 * min(rect.width * rect.height, other.rect.width * other.rect.height)
    }
}

struct SnapshotTranslationOverlay: View {
    let boxes: [ScreenTextBox]
    @Environment(\.layoutDirection) private var direction

    var body: some View {
        GeometryReader { proxy in
            let layout = SnapshotLabelLayout(boxes: boxes, size: proxy.size)
            layout {
                ForEach(layout.items) { item in
                    Text(verbatim: item.box.text)
                        .font(.system(size: item.fontSize, weight: .semibold))
                        .foregroundStyle(.white)
                        .multilineTextAlignment(.center)
                        .lineLimit(2)
                        .minimumScaleFactor(0.86)
                        .padding(.horizontal, 14 * layout.scale)
                        .padding(.vertical, 7 * layout.scale)
                        // Cover the source glyphs even when a translation is shorter.
                        .frame(minWidth: item.cover.width, minHeight: item.cover.height)
                        .background(Color(red: 24 / 255, green: 25 / 255, blue: 28 / 255),
                                    in: RoundedRectangle(cornerRadius: 10 * layout.scale, style: .continuous))
                        .environment(\.layoutDirection, direction)
                }
            }
            // Reading direction belongs to the text. OCR positions are physical screen coordinates.
            .environment(\.layoutDirection, .leftToRight)
            .clipped()
        }
    }
}

/// Measure the exact padded text with the same width proposal used for display.
struct SnapshotLabelLayout: Layout {
    struct Item: Identifiable {
        let box: ScreenTextBox
        let anchor: CGRect
        let column: CGRect
        let fontSize: CGFloat
        let maxWidth: CGFloat
        let cover: CGSize
        var id: Int { box.id }
    }

    let size: CGSize
    let scale: CGFloat
    let items: [Item]

    init(boxes: [ScreenTextBox], size: CGSize) {
        self.size = size
        let scale = min(size.width / 1920, size.height / 1080)
        self.scale = scale
        guard scale > 0, let source = boxes.first?.displaySize else { items = []; return }
        var video = CGRect(origin: .zero, size: size)
        if source.width > 0, source.height > 0 {
            let fit = min(size.width / source.width, size.height / source.height)
            video = video.insetBy(dx: (size.width - source.width * fit) / 2, dy: (size.height - source.height * fit) / 2)
        }
        let safe = CGRect(origin: .zero, size: size).insetBy(dx: 48 * scale, dy: 32 * scale)
        let anchors = boxes.map { box in
            CGRect(x: video.minX + box.rect.minX * video.width, y: video.minY + box.rect.minY * video.height,
                   width: box.rect.width * video.width, height: box.rect.height * video.height)
        }
        items = zip(boxes, anchors).map { box, anchor in
            var left = safe.minX
            var right = safe.maxX
            // Split a row in the whitespace between source boxes, before translation changes their widths.
            for other in anchors where abs(other.midY - anchor.midY) <= max(other.height, anchor.height) * 0.6 {
                if other.maxX <= anchor.minX { left = max(left, (other.maxX + anchor.minX) / 2 + 5 * scale) }
                if other.minX >= anchor.maxX { right = min(right, (anchor.maxX + other.minX) / 2 - 5 * scale) }
            }
            let width = max(160 * scale, right - left)
            let preferredX = right - left < width ? anchor.midX - width / 2 : left
            let x = min(max(safe.minX, preferredX), safe.maxX - width)
            let column = CGRect(x: x, y: safe.minY, width: width, height: safe.height)
            let fontSize = min(max(anchor.height * 0.78, 32 * scale), 44 * scale)
            let limit = min(width, size.width * 0.75)
            let extra = min(56 * scale, max(28 * scale, anchor.width * 0.12))
            let cover = CGSize(width: min(limit, anchor.width + extra), height: min(anchor.height, 76 * scale) + 10 * scale)
            return Item(box: box, anchor: anchor, column: column, fontSize: fontSize, maxWidth: limit, cover: cover)
        }.sorted {
            if $0.anchor.midY != $1.anchor.midY { return $0.anchor.midY < $1.anchor.midY }
            if $0.anchor.midX != $1.anchor.midX { return $0.anchor.midX < $1.anchor.midX }
            return $0.id < $1.id
        }
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize { size }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var placed: [CGRect] = []
        for (item, child) in zip(items, subviews) {
            let proposal = ProposedViewSize(width: item.maxWidth, height: nil)
            let measured = child.sizeThatFits(proposal)
            guard let frame = position(item, measured: measured, avoiding: placed) else {
                // An unplaced SwiftUI subview defaults to the center. Keep overflow outside the clip.
                child.place(at: bounds.origin, anchor: .bottomTrailing, proposal: proposal)
                continue
            }
            placed.append(frame)
            child.place(at: CGPoint(x: bounds.minX + frame.midX, y: bounds.minY + frame.midY),
                        anchor: .center, proposal: proposal)
        }
    }

    func position(_ item: Item, measured: CGSize, avoiding placed: [CGRect]) -> CGRect? {
        let area = item.column
        guard measured.width > 0, measured.height > 0,
              measured.width <= area.width, measured.height <= area.height else { return nil }
        let gap = 10 * scale
        let x = min(max(item.anchor.midX - measured.width / 2, area.minX), area.maxX - measured.width)
        let y = min(max(item.anchor.midY - measured.height / 2, area.minY), area.maxY - measured.height)
        func nearest(_ values: [CGFloat], to origin: CGFloat) -> [CGFloat] {
            ([origin] + values).sorted { abs($0 - origin) < abs($1 - origin) }
        }
        let xs = nearest(placed.flatMap { [$0.minX - gap - measured.width, $0.maxX + gap] }, to: x)
        let ys = nearest(placed.flatMap { [$0.minY - gap - measured.height, $0.maxY + gap] }, to: y)
        for left in xs {
            for top in ys {
                let frame = CGRect(origin: CGPoint(x: left, y: top), size: measured)
                guard area.contains(frame) else { continue }
                if !placed.contains(where: {
                    frame.minX < $0.maxX + gap && frame.maxX + gap > $0.minX &&
                    frame.minY < $0.maxY + gap && frame.maxY + gap > $0.minY
                }) { return frame }
            }
        }
        return nil
    }
}
