import AVFoundation
import Foundation
import SoundAnalysis

// Invoked only for an ambiguous window. One caller can occupy the worker
// at a time. An expired call leaves no pointers or observations to reuse.
enum AcousticEventMonitor {
    private static let worker = Worker()
    private static let rate = 16_000

    static func classify(_ samples: UnsafePointer<Float>, count: Int, timeoutMs: Int,
                         scores: UnsafeMutablePointer<Float>) -> Bool {
        guard timeoutMs > 0, (6400...8 * rate).contains(count) else { return false }
        let deadline = DispatchTime.now() + .milliseconds(timeoutMs)
        guard worker.idle.wait(timeout: .now()) == .success else { return false }
        let audio = Array(UnsafeBufferPointer(start: samples, count: count))
        let reply = Reply()
        worker.queue.async {
            defer { worker.idle.signal() }
            autoreleasepool {
                guard let session = worker.prepared ?? Session(sampleRate: rate) else {
                    reply.finish(nil)
                    return
                }
                // Core ML setup can outlast a cold first call. Only an analyzer
                // that has never received PCM can be saved for a later call.
                if DispatchTime.now() >= deadline {
                    worker.prepared = session
                    reply.finish(nil)
                    return
                }
                worker.prepared = nil
                reply.finish(session.analyze(audio, until: deadline))
                worker.prepared = Session(sampleRate: rate)
            }
        }
        guard let value = reply.wait(until: deadline), DispatchTime.now() < deadline else { return false }
        for i in 0..<4 { scores[i] = value[i] }
        return true
    }

    private final class Worker: @unchecked Sendable {
        let idle = DispatchSemaphore(value: 1)
        let queue = DispatchQueue(label: "iptv.acoustic.event", qos: .userInitiated)
        var prepared: Session? // Accessed only on queue.
    }

    private final class Reply: @unchecked Sendable {
        private let ready = DispatchSemaphore(value: 0)
        private var value: SIMD4<Float>?

        func finish(_ result: SIMD4<Float>?) {
            value = result
            ready.signal()
        }

        func wait(until deadline: DispatchTime) -> SIMD4<Float>? {
            ready.wait(timeout: deadline) == .success ? value : nil
        }
    }

    struct Frame {
        let range: Range<Int>
        let levels: SIMD4<Float>
    }

    // A single musical frame cannot veto a longer utterance. Preserve any
    // detected speech over background sound, and require positive evidence
    // of non-speech in every active frame to report music or effects alone.
    static func aggregate(_ frames: [Frame], audio: [Float]) -> SIMD4<Float>? {
        var maxima = SIMD4<Float>.zero
        var covered = 0
        var active = false
        var allNonSpeech = true
        for frame in frames.sorted(by: { $0.range.lowerBound < $1.range.lowerBound }) {
            let end = min(frame.range.upperBound, audio.count)
            guard frame.range.lowerBound == covered, covered < end else { return nil }
            let levels = frame.levels
            maxima[0] = max(maxima[0], levels[0])
            let energy = audio[covered..<end].reduce(Float.zero) { $0 + $1 * $1 }
            if energy > Float(end - covered) * 0.0025 * 0.0025 {
                active = true
                for i in 1..<4 { maxima[i] = max(maxima[i], levels[i]) }
                if max(levels[1], levels[2], levels[3]) < 0.85 { allNonSpeech = false }
            }
            covered = end
        }
        guard active, covered == audio.count, maxima[0] >= 0.15 || allNonSpeech else { return nil }
        return maxima
    }

    // Each session owns precisely one analyzer, one observer and one PCM
    // window. SoundAnalysis may call the observer from a different thread.
    private final class Session: NSObject, SNResultsObserving {
        private let analyzer: SNAudioStreamAnalyzer
        private let format: AVAudioFormat
        private let done = DispatchSemaphore(value: 0)
        private let lock = NSLock()
        private var frames: [Frame] = []
        private var failed = false

        init?(sampleRate: Int) {
            guard let mono = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: Double(sampleRate),
                                           channels: 1, interleaved: false),
                  let request = try? SNClassifySoundRequest(classifierIdentifier: .version1) else { return nil }
            format = mono
            analyzer = SNAudioStreamAnalyzer(format: mono)
            super.init()
            request.windowDuration = CMTime(value: 1, timescale: 1)
            request.overlapFactor = 0
            do {
                try analyzer.add(request, withObserver: self)
            } catch {
                return nil
            }
        }

        func analyze(_ audio: [Float], until deadline: DispatchTime) -> SIMD4<Float>? {
            defer { analyzer.removeAllRequests() }
            // completeAnalysis does not classify a partial final block.
            // Pad just that tail and measure coverage on original samples.
            let count = (audio.count + rate - 1) / rate * rate
            guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(count)),
                  let dst = buffer.floatChannelData?[0] else { return nil }
            buffer.frameLength = AVAudioFrameCount(count)
            audio.withUnsafeBufferPointer { src in
                dst.update(from: src.baseAddress!, count: audio.count)
            }
            dst.advanced(by: audio.count).update(repeating: 0, count: count - audio.count)
            guard DispatchTime.now() < deadline else { return nil }
            analyzer.analyze(buffer, atAudioFramePosition: 0)
            analyzer.completeAnalysis()
            guard done.wait(timeout: deadline) == .success, DispatchTime.now() < deadline,
                  let results = lock.withLock({ failed ? nil : frames }) else { return nil }
            return aggregate(results, audio: audio)
        }

        func request(_ request: SNRequest, didProduce result: SNResult) {
            guard let result = result as? SNClassificationResult,
                  result.timeRange.start.isNumeric, result.timeRange.end.isNumeric else { return }
            let start = result.timeRange.start.convertScale(Int32(rate), method: .default).value
            let end = result.timeRange.end.convertScale(Int32(rate), method: .default).value
            guard start >= 0, end > start else { return }
            var levels = SIMD4<Float>.zero
            for item in result.classifications {
                let index: Int
                switch item.identifier {
                case "speech", "whispering", "shout", "yell", "children_shouting": index = 0
                case "music", "orchestra", "piano", "guitar", "drum_kit": index = 1
                case "singing", "choir_singing", "rapping", "humming", "yodeling": index = 2
                case "applause", "clapping", "cheering", "laughter", "crowd", "siren",
                     "gunshot_gunfire", "fireworks", "engine", "thunder": index = 3
                default: continue
                }
                levels[index] = max(levels[index], Float(item.confidence))
            }
            lock.withLock { frames.append(Frame(range: Int(start)..<Int(end), levels: levels)) }
        }

        func request(_ request: SNRequest, didFailWithError error: Error) {
            lock.withLock { failed = true }
            done.signal()
        }

        func requestDidComplete(_ request: SNRequest) { done.signal() }
    }
}
