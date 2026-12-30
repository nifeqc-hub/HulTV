import AVFoundation
import CoreVideo
import Foundation
import NaturalLanguage
import TVEngineKit
import Vision

/// On-screen hardcoded subtitle OCR for tvOS using Apple Vision (`VNRecognizeTextRequest`).
/// Samples the active video frame at ~2.5 fps on a background utility queue with a fast
/// ROI luma-MAD change gate and feeds observations into Rust Core's shared OCR stabilizer.
final class ScreenCaptions: @unchecked Sendable {
    enum Region: Int {
        case bottom = 0
        case top = 1
        case full = 2

        /// Vision normalized ROI (origin at bottom-left).
        var visionRect: CGRect {
            switch self {
            case .bottom: return CGRect(x: 0.05, y: 0.03, width: 0.90, height: 0.30)
            case .top:    return CGRect(x: 0.05, y: 0.67, width: 0.90, height: 0.30)
            case .full:   return CGRect(x: 0.03, y: 0.03, width: 0.94, height: 0.94)
            }
        }

        /// Top-down normalized vertical band `(top, bottom)` for fast luma sampling.
        var topDownBand: (Double, Double) {
            switch self {
            case .bottom: return (0.67, 0.97)
            case .top:    return (0.03, 0.33)
            case .full:   return (0.03, 0.97)
            }
        }
    }

    private weak var engine: TVEnginePlayer?
    private weak var item: AVPlayerItem?
    private var videoOutput: AVPlayerItemVideoOutput?
    private let core: CoreBridge
    private let worker: DispatchQueue
    private let ocrQueue = DispatchQueue(label: "iptv.captions.ocr", qos: .utility)
    private let key: [String: UInt64]
    private let language: String
    private let region: Region
    private let companionID: UInt64
    private var companion: Bool { companionID != 0 }
    private let lock = NSLock()
    private var stopped = false
    private var busy = false
    private var sequence: UInt64 = 0
    private var timer: DispatchSourceTimer?
    private var lastLuma: [UInt8]?
    private var lastOcrNs: UInt64 = 0

    var update: ((CoreReply?) -> Void)?
    var companionUpdate: ((String?, String?) -> Void)?

    init(engine: TVEnginePlayer?, item: AVPlayerItem?, core: CoreBridge, worker: DispatchQueue,
         key: [String: UInt64], language: String, region: Int, companionID: UInt64 = 0) {
        self.engine = engine
        self.item = item
        self.core = core
        self.worker = worker
        self.key = key
        self.language = language
        self.region = Region(rawValue: region) ?? (companionID != 0 ? .top : .bottom)
        self.companionID = companionID

        if engine == nil, let item {
            let attrs: [String: Any] = [
                kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
            ]
            let output = AVPlayerItemVideoOutput(pixelBufferAttributes: attrs)
            item.add(output)
            self.videoOutput = output
        }

        if !companion {
            worker.async { [core, key] in
                _ = try? core.call(["kind": "subtitles", "input": ["binding": key, "action": "bind"]])
            }
        }

        let intervalMs = companion ? 650 : 400
        let timer = DispatchSource.makeTimerSource(queue: ocrQueue)
        timer.schedule(deadline: .now() + .milliseconds(300), repeating: .milliseconds(intervalMs), leeway: .milliseconds(100))
        timer.setEventHandler { [weak self] in self?.tick() }
        self.timer = timer
        timer.resume()
    }

    func refresh() {
        let active = lock.withLock { !stopped }
        guard active else { return }
        worker.async { [weak self] in
            guard let self else { return }
            let result = try? self.core.call(["kind": "subtitles", "input": ["binding": self.key, "action": "ocrRefresh"]])
            guard result?.unchanged != true else { return }
            Task { @MainActor [weak self] in
                guard let self, !self.isStopped else { return }
                self.update?(result)
            }
        }
    }

    func stop() {
        let (timer, output, item) = lock.withLock { () -> (DispatchSourceTimer?, AVPlayerItemVideoOutput?, AVPlayerItem?) in
            stopped = true
            let t = self.timer
            self.timer = nil
            let o = self.videoOutput
            self.videoOutput = nil
            return (t, o, self.item)
        }
        timer?.cancel()
        if let output, let item {
            Task { @MainActor in item.remove(output) }
        }
    }

    private var isStopped: Bool { lock.withLock { stopped } }

    private func tick() {
        let shouldRun = lock.withLock { () -> Bool in
            if stopped || busy { return false }
            busy = true
            return true
        }
        guard shouldRun else { return }
        defer { lock.withLock { busy = false } }

        guard let pixelBuffer = grabFrame() else { return }
        let nowNs = DispatchTime.now().uptimeNanoseconds

        // Fast luma-MAD change gate: skip Vision when the ROI is visually static
        // (still allow a heartbeat every 1.2s so watermark/clear timers progress).
        let sample = sampleLumaGrid(pixelBuffer)
        let changed = isSignificantlyChanged(sample)
        if !changed && lastOcrNs != 0 && nowNs &- lastOcrNs < 1_200_000_000 {
            return
        }
        lastLuma = sample
        lastOcrNs = nowNs

        let (text, confidence) = recognize(pixelBuffer)
        guard !isStopped else { return }

        let seq = lock.withLock { () -> UInt64 in
            sequence += 1
            return sequence
        }
        let observedUs = Int64(nowNs / 1_000)
        let lang = language == "auto" ? Self.languageHint(text) : language
        let action = companion ? "ocrCompanion" : "ocr"
        worker.async { [weak self] in
            guard let self, !self.isStopped else { return }
            let input: [String: Any] = [
                "action": action,
                "binding": self.key,
                "reader_id": self.companionID,
                "sequence": seq,
                "observed_us": observedUs,
                "text": text,
                "language": lang,
                "confidence": Double(confidence),
            ]
            let result = try? self.core.call(["kind": "subtitles", "input": input])
            guard result?.unchanged != true else { return }
            Task { @MainActor [weak self] in
                guard let self, !self.isStopped else { return }
                if self.companion {
                    self.companionUpdate?(result?.companion_text, result?.companion_language)
                } else {
                    self.update?(result)
                }
            }
        }
    }

    // Short or uncertain strings are resolved conservatively by the shared
    // stabilizer. Run language identification on the OCR queue, never on UI.
    private static func languageHint(_ text: String) -> String {
        guard text.count >= 20 else { return "und" }
        let recognizer = NLLanguageRecognizer()
        recognizer.processString(text)
        guard let (code, confidence) = recognizer.languageHypotheses(withMaximum: 1).first,
              confidence >= 0.85 else { return "und" }
        switch code.rawValue {
        case "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "es", "fr", "it":
            return code.rawValue
        default:
            return "und"
        }
    }

    private func grabFrame() -> CVPixelBuffer? {
        DispatchQueue.main.sync {
            if let engine {
                return engine.copyDisplayedPixelBuffer()
            }
            if let item, let output = videoOutput {
                let t = item.currentTime()
                if t.isNumeric, output.hasNewPixelBuffer(forItemTime: t) {
                    return output.copyPixelBuffer(forItemTime: t, itemTimeForDisplay: nil)
                }
            }
            return nil
        }
    }

    private func recognize(_ pixelBuffer: CVPixelBuffer) -> (String, Float) {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = true
        request.regionOfInterest = region.visionRect
        request.minimumTextHeight = 0.025
        if language != "auto" {
            request.recognitionLanguages = [Self.visionLanguage(language)]
        } else if #available(tvOS 16.0, *) {
            request.automaticallyDetectsLanguage = true
        }

        let handler = VNImageRequestHandler(cvPixelBuffer: pixelBuffer, orientation: .up, options: [:])
        do {
            try handler.perform([request])
        } catch {
            return ("", 0)
        }
        guard let observations = request.results, !observations.isEmpty else {
            return ("", 0)
        }

        // Group observations into visual lines (top-to-bottom, left-to-right).
        let sorted = observations.sorted { a, b in
            let dy = abs(a.boundingBox.midY - b.boundingBox.midY)
            let lineTol = max(a.boundingBox.height, b.boundingBox.height) * 0.5
            if dy > lineTol { return a.boundingBox.midY > b.boundingBox.midY }
            return a.boundingBox.minX < b.boundingBox.minX
        }
        var lines: [String] = []
        var confSum: Float = 0
        var count: Float = 0
        for obs in sorted {
            guard let top = obs.topCandidates(1).first else { continue }
            let trimmed = top.string.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            lines.append(trimmed)
            confSum += top.confidence
            count += 1
        }
        guard count > 0 else { return ("", 0) }
        return (lines.joined(separator: "\n"), confSum / count)
    }

    private func sampleLumaGrid(_ buffer: CVPixelBuffer) -> [UInt8]? {
        CVPixelBufferLockBaseAddress(buffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }

        let isPlanar = CVPixelBufferIsPlanar(buffer)
        let width = isPlanar ? CVPixelBufferGetWidthOfPlane(buffer, 0) : CVPixelBufferGetWidth(buffer)
        let height = isPlanar ? CVPixelBufferGetHeightOfPlane(buffer, 0) : CVPixelBufferGetHeight(buffer)
        let bytesPerRow = isPlanar ? CVPixelBufferGetBytesPerRowOfPlane(buffer, 0) : CVPixelBufferGetBytesPerRow(buffer)
        guard width >= 32, height >= 32,
              let base = (isPlanar ? CVPixelBufferGetBaseAddressOfPlane(buffer, 0) : CVPixelBufferGetBaseAddress(buffer)) else {
            return nil
        }
        let ptr = base.assumingMemoryBound(to: UInt8.self)
        let pixelStride = isPlanar ? 1 : max(1, bytesPerRow / max(1, width))
        let (topFrac, bottomFrac) = region.topDownBand
        let yStart = Int(Double(height) * topFrac)
        let yEnd = max(yStart + 1, Int(Double(height) * bottomFrac))
        let xStart = Int(Double(width) * 0.05)
        let xEnd = max(xStart + 1, Int(Double(width) * 0.95))

        let cols = 32
        let rows = 12
        var grid = [UInt8](repeating: 0, count: cols * rows)
        for r in 0..<rows {
            let y = min(height - 1, yStart + (yEnd - yStart) * r / rows)
            let rowBase = y * bytesPerRow
            for c in 0..<cols {
                let x = min(width - 1, xStart + (xEnd - xStart) * c / cols)
                grid[r * cols + c] = ptr[rowBase + x * pixelStride]
            }
        }
        return grid
    }

    private func isSignificantlyChanged(_ current: [UInt8]?) -> Bool {
        guard let current, let previous = lastLuma, current.count == previous.count, !current.isEmpty else {
            return true
        }
        var diffSum = 0
        for i in 0..<current.count {
            diffSum += abs(Int(current[i]) - Int(previous[i]))
        }
        return Double(diffSum) / Double(current.count) >= 3.5
    }

    private static func visionLanguage(_ tag: String) -> String {
        switch tag {
        case "zh", "zh-Hans": return "zh-Hans"
        case "zh-Hant": return "zh-Hant"
        case "en": return "en-US"
        case "ja": return "ja-JP"
        case "ko": return "ko-KR"
        case "fr": return "fr-FR"
        case "de": return "de-DE"
        case "es": return "es-ES"
        case "it": return "it-IT"
        case "ru": return "ru-RU"
        default: return tag
        }
    }

    private final class SendableBuffer: @unchecked Sendable {
        let value: CVPixelBuffer
        init(_ value: CVPixelBuffer) { self.value = value }
    }

    /// One-shot full-screen OCR snapshot returning normalized top-left text boxes for floating bubble translation.
    @MainActor
    static func captureFullScreen(engine: TVEnginePlayer?, item: AVPlayerItem?, language: String) async -> [ScreenTextBox] {
        let wrapped: SendableBuffer
        if let buffer = engine?.copyDisplayedPixelBuffer() {
            wrapped = SendableBuffer(buffer)
        } else if let item {
            let output = AVPlayerItemVideoOutput(pixelBufferAttributes: [
                kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
            ])
            item.add(output)
            defer { item.remove(output) }
            // A newly attached video output may only receive the next decoded frame.
            var frame: CVPixelBuffer?
            for attempt in 0..<12 {
                if attempt > 0 { try? await Task.sleep(for: .milliseconds(25)) }
                guard !Task.isCancelled else { return [] }
                let time = item.currentTime()
                if time.isNumeric, let buffer = output.copyPixelBuffer(forItemTime: time, itemTimeForDisplay: nil) {
                    frame = buffer
                    break
                }
            }
            guard let frame else { return [] }
            wrapped = SendableBuffer(frame)
        } else { return [] }
        return await withCheckedContinuation { cont in
            DispatchQueue.global(qos: .userInitiated).async {
                let buffer = wrapped.value
                let request = VNRecognizeTextRequest()
                request.recognitionLevel = .accurate
                request.usesLanguageCorrection = true
                request.minimumTextHeight = 0.024
                if language != "auto" {
                    request.recognitionLanguages = [visionLanguage(language)]
                } else if #available(tvOS 16.0, *) {
                    request.automaticallyDetectsLanguage = true
                }
                let handler = VNImageRequestHandler(cvPixelBuffer: buffer, orientation: .up, options: [:])
                do {
                    try handler.perform([request])
                } catch {
                    cont.resume(returning: [])
                    return
                }
                guard let results = request.results, !results.isEmpty else {
                    cont.resume(returning: [])
                    return
                }
                struct RawBox {
                    var text: String
                    var x: Double
                    var y: Double
                    var width: Double
                    var height: Double
                }
                var raw: [RawBox] = []
                for obs in results {
                    guard let top = obs.topCandidates(1).first else { continue }
                    let trimmed = top.string.trimmingCharacters(in: .whitespacesAndNewlines)
                    let minConf: Float = trimmed.count <= 4 ? 0.72 : 0.58
                    guard top.confidence >= minConf else { continue }
                    guard trimmed.count >= 2, !isSnapshotNoise(trimmed) else { continue }
                    let bb = obs.boundingBox
                    guard bb.height >= 0.018, bb.width >= 0.02 else { continue }
                    // Convert Vision bottom-left origin to UI top-left origin.
                    let topY = max(0, min(1, 1.0 - bb.maxY))
                    raw.append(RawBox(text: trimmed, x: bb.minX, y: topY, width: bb.width, height: bb.height))
                }
                // Sort top-to-bottom, left-to-right, then merge fragments on the same visual line.
                raw.sort { a, b in
                    let dy = abs((a.y + a.height / 2) - (b.y + b.height / 2))
                    if dy < min(a.height, b.height) * 0.55 {
                        return a.x < b.x
                    }
                    return a.y < b.y
                }
                var merged: [RawBox] = []
                for item in raw {
                    if var prev = merged.last {
                        let prevMidY = prev.y + prev.height / 2
                        let itemMidY = item.y + item.height / 2
                        let avgH = (prev.height + item.height) / 2
                        let gap = item.x - (prev.x + prev.width)
                        if abs(prevMidY - itemMidY) <= avgH * 0.5 && gap >= -avgH * 0.4 && gap <= avgH * 1.8 {
                            let newX = min(prev.x, item.x)
                            let newRight = max(prev.x + prev.width, item.x + item.width)
                            let newY = min(prev.y, item.y)
                            let newBottom = max(prev.y + prev.height, item.y + item.height)
                            prev.text = prev.text + " " + item.text
                            prev.x = newX
                            prev.y = newY
                            prev.width = newRight - newX
                            prev.height = newBottom - newY
                            merged[merged.count - 1] = prev
                            continue
                        }
                    }
                    merged.append(item)
                }
                let displaySize = CVImageBufferGetDisplaySize(buffer)
                let boxes = merged.prefix(10).enumerated().map { idx, b in
                    ScreenTextBox(id: idx, text: b.text, rect: CGRect(x: b.x, y: b.y, width: b.width, height: b.height),
                                  displaySize: displaySize)
                }
                cont.resume(returning: boxes)
            }
        }
    }

    private static func isSnapshotNoise(_ s: String) -> Bool {
        let trimmed = s.trimmingCharacters(in: .whitespacesAndNewlines)
        let upper = trimmed.uppercased()
        if ["HD", "UHD", "4K", "8K", "LIVE", "REC", "SD", "TV"].contains(upper) { return true }
        if upper.allSatisfy({ $0.isNumber || $0 == ":" || $0 == "." || $0 == " " || $0 == "-" || $0 == "/" }) { return true }
        let letters = trimmed.unicodeScalars.filter { CharacterSet.letters.contains($0) }.count
        if letters == 0 { return true }
        if trimmed.isASCII && letters <= 2 { return true }
        return false
    }
}

private extension String {
    var isASCII: Bool { unicodeScalars.allSatisfy(\.isASCII) }
}
