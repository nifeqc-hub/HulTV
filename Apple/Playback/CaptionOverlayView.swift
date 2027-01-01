import MediaAccessibility
import SwiftUI
import UIKit

struct CaptionLine: Decodable, Equatable, Sendable {
    let body: String
    let utf16: [Int]
    let sentences_utf16: [Int]?

    // Prefer the shared core's phrase boundaries. Measure complete shaped runs.
    func wrap(width: CGFloat, font: UIFont, kern: CGFloat = 0, limit: Int = 3) -> [String]? {
        guard width > 0, limit > 0, !body.isEmpty else { return nil }
        let source = body as NSString
        let cuts = utf16 + [source.length]
        let sentenceCuts = sentences_utf16 ?? []
        let attrs: [NSAttributedString.Key: Any] = [.font: font, .kern: kern]

        func greedyBest(from start: Int, boundaries: [Int], suffix: String = "") -> (Int, String)? {
            var low = boundaries.firstIndex { $0 > start } ?? boundaries.count
            var high = boundaries.count
            var best: (Int, String)?
            while low < high {
                let mid = (low + high) / 2
                let end = boundaries[mid]
                guard end > start, end <= source.length else { return nil }
                let value = source.substring(with: NSRange(location: start, length: end - start))
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                let shaped = value + suffix
                if ceil((shaped as NSString).size(withAttributes: attrs).width) <= width {
                    if !value.isEmpty { best = (end, shaped) }
                    low = mid + 1
                } else {
                    high = mid
                }
            }
            return best
        }

        // Build emergency cuts only when one token cannot fit, or the final
        // line must be shortened. Character iteration keeps emoji and marks intact.
        lazy var clusters: [Int] = {
            var offset = 0
            return body.map { glyph in
                offset += String(glyph).utf16.count
                return offset
            }
        }()

        func fitsGreedy(from initial: Int, maxLines: Int) -> Bool {
            var pos = initial
            var count = 0
            while pos < source.length {
                guard count < maxLines, let (end, _) = greedyBest(from: pos, boundaries: cuts) else {
                    return false
                }
                pos = end
                count += 1
            }
            return true
        }

        var start = 0
        var lines: [String] = []
        while start < source.length && lines.count < limit {
            guard var (end, text) = greedyBest(from: start, boundaries: cuts)
                    ?? greedyBest(from: start, boundaries: clusters) else { break }
            if lines.count == limit - 1, end < source.length {
                let shortened = greedyBest(from: start, boundaries: cuts, suffix: "\u{2026}")
                    ?? greedyBest(from: start, boundaries: clusters, suffix: "\u{2026}")
                lines.append(shortened?.1 ?? text)
                break
            }
            // Keep complete sentences together on their own line when possible instead
            // of filling the rest of the line with the start of the next sentence.
            if end < source.length && !sentenceCuts.contains(end) {
                let remainingLines = limit - 1 - lines.count
                if remainingLines > 0 {
                    for candidate in sentenceCuts.reversed() where candidate > start && candidate < end {
                        let candidateText = source.substring(with: NSRange(location: start, length: candidate - start))
                            .trimmingCharacters(in: .whitespacesAndNewlines)
                        if !candidateText.isEmpty && fitsGreedy(from: candidate, maxLines: remainingLines) {
                            end = candidate
                            text = candidateText
                            break
                        }
                    }
                }
            }
            lines.append(text)
            start = end
        }
        return lines.isEmpty ? nil : lines
    }
}

// Sample the first display refresh after the updated overlay has been committed.
// The link stops as soon as the refresh has occurred.
@MainActor final class CaptionDisplayProbe: NSObject {
    private var link: CADisplayLink?
    private var armedAt: CFTimeInterval = 0
    private var sample: ((CFTimeInterval) -> Void)?

    func measure(_ sample: @escaping (CFTimeInterval) -> Void) {
        cancel()
        self.sample = sample
        armedAt = CACurrentMediaTime()
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        self.link = link
        link.add(to: .main, forMode: .common)
    }

    func cancel() {
        link?.invalidate()
        link = nil
        sample = nil
    }

    @objc private func tick(_ link: CADisplayLink) {
        guard link.timestamp >= armedAt else { return }
        let sample = self.sample
        cancel()
        sample?(link.timestamp)
    }
}

@MainActor private final class CaptionLineLayout {
    private var width: CGFloat?
    private var font: UIFont?
    private var kern: CGFloat?
    private var entries: [(row: CaptionLine, lines: [String])] = []

    func lines(for rows: [CaptionLine], width: CGFloat, font: UIFont, kern: CGFloat) -> [[String]] {
        if self.width != width || self.font != font || self.kern != kern {
            self.width = width
            self.font = font
            self.kern = kern
            entries.removeAll()
        }
        if entries.map(\.row) != rows {
            let previous = entries
            entries = rows.map { row in
                if let cached = previous.first(where: { $0.row == row }) { return cached }
                return (row, row.wrap(width: width, font: font, kern: kern) ?? [])
            }
        }
        return entries.map(\.lines)
    }
}

struct CaptionOverlay: View {
    let captions: SourceCaptions
    let lifted: Bool
    @Environment(\.scenePhase) private var phase
    @State private var lineLayout = CaptionLineLayout()

    var body: some View {
        GeometryReader { proxy in
            let scale = MACaptionAppearanceGetRelativeCharacterSize(.user, nil)
            let style = captions.style
            let size = max(32, proxy.size.height * 0.044) * max(1, scale)
            let width = proxy.size.width * 0.86
            let font = style.font(size)
            let reverse = captions.translation.active && captions.translationLayout == .bilingual && captions.order == 2
            let reserve = captions.reservesTranslation && (captions.top == reverse)
            let indices = reserve ? (0..<2) : captions.rows.indices
            let blocks = lineLayout.lines(for: captions.rows, width: width, font: font, kern: style.kern(font))
            let visibleCue = phase == .active && blocks.last?.isEmpty == false ? captions.presentationCue : nil
            ZStack {
                VStack(spacing: style.gap(font)) {
                    ForEach(indices, id: \.self) { slot in
                        let index = reverse ? indices.count - 1 - slot : slot
                        let lines = blocks.indices.contains(index) ? blocks[index] : []
                        let count = reserve && index == 1 ? 3 : lines.count
                        ForEach(0..<count, id: \.self) { i in
                            let i = reverse && reserve && index == 1 ? i - (count - lines.count) : i
                            if lines.indices.contains(i) {
                                CaptionText(style: style, font: font, text: lines[i])
                            } else {
                                Color.clear.frame(width: 0, height: ceil(font.lineHeight))
                            }
                        }
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: captions.top ? .top : .bottom)
                .padding(.top, lifted ? 150 : 42)
                .padding(.bottom, lifted ? 158 : 42)

                if !captions.companionHeadline.isEmpty {
                    Text(captions.companionHeadline)
                        .font(.system(size: 26, weight: .semibold))
                        .foregroundStyle(.white)
                        .lineLimit(2)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 22)
                        .padding(.vertical, 10)
                        .background(.black.opacity(0.72), in: Capsule())
                        .frame(maxWidth: proxy.size.width * 0.78)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: captions.top ? .bottom : .top)
                        .padding(.top, lifted ? 150 : 36)
                        .padding(.bottom, lifted ? 158 : 36)
                }

                if let notice = captions.snapshotNotice {
                    Text(notice, bundle: InterfaceLanguage.bundle)
                        .foregroundStyle(.white).padding(18)
                        .background(.black.opacity(0.72), in: Capsule())
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                        .padding(44)
                }
                if captions.snapshotTranslating {
                    ProgressView()
                        .padding(18)
                        .background(.black.opacity(0.72), in: Circle())
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                        .padding(44)
                }

                if !captions.snapshotBubbles.isEmpty {
                    SnapshotTranslationOverlay(boxes: captions.snapshotBubbles)
                        .ignoresSafeArea()
                }
            }
            .onChange(of: blocks) { _, value in captions.traceDiagnosticView(value) }
            .onChange(of: visibleCue, initial: true) { _, cue in
                if cue != nil { captions.measurePresentation() }
                else { captions.cancelPresentationMeasurement() }
            }
        }
        .onDisappear { captions.cancelPresentationMeasurement() }
        #if DEBUG && targetEnvironment(simulator)
        .onChange(of: captions.rows) { _, _ in captions.trace("view") }
        #endif
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}
