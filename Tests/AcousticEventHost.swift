// Host-only SoundAnalysis regression. Run from the repository root after
// compiling together with Apple/Playback/AcousticEventMonitor.swift.
import AVFoundation
import Foundation
import SoundAnalysis

@main
struct AcousticEventHost {
    typealias Monitor = AcousticEventMonitor
    typealias Frame = Monitor.Frame

    static func main() throws {
        let active = Array(repeating: Float(0.05), count: 32_000)
        let music = Frame(range: 0..<16_000, levels: [0.05, 0.9, 0.1, 0.1])
        let effect = Frame(range: 16_000..<32_000, levels: [0.09, 0.12, 0.05, 0.95])
        let speech = Frame(range: 16_000..<32_000, levels: [0.75, 0.46, 0.1, 0])
        let unclear = Frame(range: 16_000..<32_000, levels: [0.1, 0.8, 0.3, 0.12])
        let gap = Frame(range: 16_001..<32_000, levels: effect.levels)
        precondition(Monitor.aggregate([music], audio: active) == nil)
        precondition(Monitor.aggregate([music, unclear], audio: active) == nil)
        precondition(Monitor.aggregate([music, gap], audio: active) == nil)
        precondition(Monitor.aggregate([music, speech], audio: active) == [0.75, 0.9, 0.1, 0.1])
        precondition(Monitor.aggregate([effect, music], audio: active) == [0.09, 0.9, 0.1, 0.95])

        let request = try SNClassifySoundRequest(classifierIdentifier: .version1)
        let labels = Set(request.knownClassifications)
        precondition(["speech", "singing", "music", "applause"].allSatisfy(labels.contains))
        print("SoundAnalysis labels", labels.count)
        let file = try AVAudioFile(forReading: URL(fileURLWithPath:
            ".build/speech/whisper.cpp-1.8.3/bindings/go/samples/jfk.wav"))
        let buffer = AVAudioPCMBuffer(pcmFormat: file.processingFormat, frameCapacity: 128_000)!
        try file.read(into: buffer)
        precondition(buffer.format.sampleRate == 16_000 && buffer.format.channelCount == 1)
        let samples = buffer.floatChannelData![0]
        var outcome = [Float](repeating: -1, count: 4)
        precondition(!Monitor.classify(samples, count: 128_000, timeoutMs: 0, scores: &outcome))
        let first = Monitor.classify(samples, count: 128_000, timeoutMs: 1, scores: &outcome)
        if !first {
            Thread.sleep(forTimeInterval: 0.5)
            precondition(outcome == [-1, -1, -1, -1])
        }
        var ok = false
        for _ in 0..<10 {
            if Monitor.classify(samples, count: 128_000, timeoutMs: 3_000, scores: &outcome) {
                ok = true
                break
            }
            Thread.sleep(forTimeInterval: 0.4)
        }
        precondition(ok && outcome[0] > 0.5)
        print("Eight seconds of speech", outcome)
        for (count, limit) in [(6_400, 35), (16_000, 35), (44_800, 100), (128_000, 100)] {
            Thread.sleep(forTimeInterval: 0.5)
            let start = DispatchTime.now()
            outcome = [Float](repeating: -1, count: 4)
            let success = Monitor.classify(samples, count: count, timeoutMs: limit, scores: &outcome)
            let duration = Double(DispatchTime.now().uptimeNanoseconds - start.uptimeNanoseconds) / 1_000_000
            print("Samples", count, "budget", limit, "elapsed", duration, "success", success, outcome)
            if !success { precondition(outcome == [-1, -1, -1, -1]) }
        }
        Thread.sleep(forTimeInterval: 0.5)
        let silence = [Float](repeating: 0, count: 16_000)
        outcome = [Float](repeating: -1, count: 4)
        precondition(!Monitor.classify(silence, count: silence.count, timeoutMs: 1_000, scores: &outcome))
        precondition(outcome == [-1, -1, -1, -1])
        print("PASS SoundAnalysis timed classification and coverage")
    }
}
