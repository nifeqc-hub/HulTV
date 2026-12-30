"""Mac host regression for the tvOS speech tap. No app, model or device required."""
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
speech = (root / "Apple/Playback/SpeechCaptions.swift").read_text()
captions = (root / "Apple/Playback/SourceCaptionsSpeech.swift").read_text()
types = (root / "Vendor/TVEngine/TVEngineKit/App/Core/TVETypes.swift").read_text()

# Run the production input queue, conversion, teardown and invalidation closure.
# Replace the ASR boundary with a PCM timestamp sink. Inject a deterministic
# converter error since AAC decoders may conceal a damaged frame without error.
packet = types[types.index("public struct TVEAudioTapPacket:"):].split("\n}", 1)[0] + "\n}"
pipe = speech[speech.index("private struct SpeechPreviewBudget"):speech.index("        let text: UnsafePointer<CChar>?")]
single = speech[speech.index("private final class SingleInput:"):speech.index("@MainActor\nfinal class SpeechCaptions")]
callback = captions[captions.index("        reader.invalidated = { [weak self] failed in"):]
callback = callback[:callback.index("        if ocrCompanion")]
site = "let status = converter.convert("
assert pipe.count(site) == 1
pipe = pipe.replace(site, "let status: AVAudioConverterOutputStatus = packet.data == Data([0xff]) ? .error : converter.convert(")

probe = r'''
@preconcurrency import AVFoundation
final class CaptionDiagnostics: @unchecked Sendable {
    typealias Fields = [String:String]
    static let shared = CaptionDiagnostics()
    var events: [[String:String]] = []
    var samples: [Int64] = []
    var cuts: [Int64] = []
    var delivered: [Int64] = []
    var failures = 0
    var retries = 0
    func audio(_ packet: TVEAudioTapPacket, preview: Bool) -> UInt64? { nil }
    func record(_ name: String, _ fields: [String:String]) {
        events.append(fields.merging(["event": name]) { _, new in new })
    }
}
struct TVEFlightRecorder {
    static let shared = TVEFlightRecorder()
    func record(_ scope: String, _ message: String) {}
}
enum AIMetalGate { static let lock = NSLock() }
enum SpeechModelStore {
    static func resolve() -> (path: String, preset: Int32)? { ("", 0) }
}
func tv_speech_open_preset(_ path: String, _ code: String, _ timed: Int, _ preset: Int32) -> OpaquePointer? {
    OpaquePointer(bitPattern: 1)
}
func tv_speech_load_vad_file(_ model: OpaquePointer, _ path: String) -> Int { 0 }
func tv_speech_set_preroll(_ model: OpaquePointer, _ lead: Int32) {}
func tv_speech_set_classifier(_ model: OpaquePointer,
    _ fn: @convention(c) (UnsafePointer<Float>?, Int32, Int32, UnsafeMutablePointer<Float>?) -> Int32) {}
enum AcousticEventMonitor {
    static func classify(_ samples: UnsafePointer<Float>, count: Int, timeoutMs: Int,
                         scores: UnsafeMutablePointer<Float>) -> Bool { false }
}
func tv_speech_translation_cost(_ model: OpaquePointer, _ generation: UInt64, _ ms: Int32) {}
func tv_speech_reset(_ model: OpaquePointer?) {}
func tv_speech_load_gtcrn_file(_ model: OpaquePointer, _ path: String) -> Int { 0 }
func tv_speech_prepare_deep_filter(_ model: OpaquePointer, _ wait: Int) -> Int { 0 }
func tv_speech_frontend(_ code: String, _ timed: Int) -> OpaquePointer? { OpaquePointer(bitPattern: 2) }
func tv_speech_set_external(_ model: OpaquePointer?, _ enabled: Int) {}
func tv_speech_load_file(_ model: OpaquePointer, _ path: String, _ preset: Int32) -> Int { 1 }
func tv_speech_retry_prepared(_ model: OpaquePointer, _ span: inout [Int64]) -> UnsafePointer<CChar>? {
    CaptionDiagnostics.shared.retries += 1
    return nil
}
struct RemoteAsrResult {
    let text, detectedLanguage: String
    let onsetUs, elapsedUs: Int64
    let endUs: Int64?
}
enum RemoteAsrClient {
    static func detectedLanguage(_ text: String, hint: String) -> String { hint }
}
struct RemoteAsrConfig {
    static func load() -> Self { Self() }
    let isReady = false
}
struct HostAsrPack { let rawValue: String }
enum CoreMlAsrModelStore { static let selected: HostAsrPack? = nil }
enum GgufAsrModelStore { static let active: HostAsrPack? = HostAsrPack(rawValue: "host") }
struct RemoteAsrDecoder {
    static let opening = DispatchSemaphore(value: 0)
    static let proceed = DispatchSemaphore(value: 0)
    private let reject: Bool
    init(config: RemoteAsrConfig, language: String) { fatalError() }
    init(pack: HostAsrPack, language: String) { reject = language == "es" }
    func transcribe(_ pcm: [Float]) -> RemoteAsrResult? { fatalError() }
    func cancel() {}
    func close() {}
    func prepare() -> Bool {
        Self.opening.signal()
        precondition(Self.proceed.wait(timeout: .now() + 3) == .success)
        return !reject
    }
}
typealias CoreMlAsrDecoder = RemoteAsrDecoder
typealias GgufAsrDecoder = RemoteAsrDecoder
func tv_speech_cancel(_ model: OpaquePointer?) {}
func tv_speech_close(_ model: OpaquePointer?) {}
''' + packet + "\n" + pipe + r'''
        if usingExternal {
            CaptionDiagnostics.shared.cuts.append(start)
            withPreparedDecoder { [weak self] in
                guard let self, !self.lock.withLock({ self.stopped }), let _ = self.model else { return }
                CaptionDiagnostics.shared.delivered.append(start)
            }
        } else {
            CaptionDiagnostics.shared.samples.append(start)
        }
    }
    private func deliverLocal(_ model: OpaquePointer, _ text: UnsafePointer<CChar>, _ span: [Int64],
                              costMs: UInt64, backlog: Int64) { fatalError() }
    static func flush() { queue.sync {} }
    static func finishLoading() {
        modelLoader.sync {}
        queue.sync {}
        queue.sync {}
    }
}
''' + single + r'''
final class Host {
    var binding: Int? = 1
    var enabled = true, speechFailed = false
    var pendingLanguage: String?, speechLanguage: String?
    var invalidated: ((Bool) -> Void)?
    var restored: [Bool] = []
    var resumed = 0
    func stopOutput() { binding = nil }
    func turnOff(restoreLive: Bool) { restored.append(restoreLive) }
    func resumeSpeech() { resumed += 1 }
    func install() {
        let reader = self, key = 1, language = "en"
''' + callback + r'''
    }
}

// AAC 5.1 has the center first. The native downmix expects center at index 2.
func checkAudioLayout() throws {
    let layout = AVAudioChannelLayout(layoutTag: kAudioChannelLayoutTag_AAC_5_1)!
    let input = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48000,
                              interleaved: false, channelLayout: layout)
    let converter = SpeechPipe.audioConverter(from: input, rate: 48000)!
    let output = converter.outputFormat
    precondition(output.channelCount == 6 && output.isInterleaved)
    let src = AVAudioPCMBuffer(pcmFormat: input, frameCapacity: 1024)!
    src.frameLength = 1024
    for c in 0..<6 {
        src.floatChannelData![c].update(repeating: Float(c+1) / 8, count: 1024)
    }
    let dst = AVAudioPCMBuffer(pcmFormat: output, frameCapacity: 1024)!
    try converter.convert(to: dst, from: src)
    let channels = (0..<6).map { dst.floatChannelData![0][$0] * 8 }
    precondition(channels == [2, 3, 1, 6, 4, 5], "Incorrect channel order: \(channels)")
}
try checkAudioLayout()

private var lead = SpeechPreviewBudget()
for (position, available, expected) in [(0, 10, 0), (4, 8, 0), (8, 10, 8000), (12, 10, 8000), (16, 3, 10000), (20, 4, 3000)] {
    lead.observe(position: Double(position), end: Double(position + available))
    precondition(lead.milliseconds == expected)
}
let trace = CaptionDiagnostics.shared
private let pipe = SpeechPipe(language: "en", route: nil, timedPhrases: true, lookahead: 10, prerollMs: 0,
    measure: false, deliver: { _, _, _, _, _ in }, failure: { CaptionDiagnostics.shared.failures += 1 })
var desc = AudioStreamBasicDescription(mSampleRate: 48000, mFormatID: kAudioFormatMPEG4AAC,
    mFormatFlags: 2, mBytesPerPacket: 0, mFramesPerPacket: 1024, mBytesPerFrame: 0,
    mChannelsPerFrame: 1, mBitsPerChannel: 0, mReserved: 0)
let aac = AVAudioFormat(streamDescription: &desc)!
aac.magicCookie = Data([0x11, 0x88])
let silence = Data([0x01, 0x18, 0x20, 0x07]) // One silent mono AAC-LC access unit.
let bad = Data([0xff])
private func submit(_ n: Int64, _ data: Data, _ format: AVAudioFormat = aac,
                    into target: SpeechPipe = pipe) {
    let pts = CMTime(value: 1024*n, timescale: 48000)
    let duration = CMTime(value: 1024, timescale: 48000)
    let packet = TVEAudioTapPacket(sessionID: 10, sourceRevision: 2, renderPTS: pts,
        duration: duration, ptsSeconds: pts.seconds, durationSeconds: duration.seconds,
        sampleRate: 48000, channels: 1, codecFourCC: format.streamDescription.pointee.mFormatID,
        formatDescription: format.formatDescription, data: data)
    target.submit(packet, preview: true)
}

submit(0, silence)
submit(1, bad)
submit(2, silence)
SpeechPipe.flush()
precondition(trace.failures == 0 && trace.samples == [0, 42667], "AAC decode or single error recovery failed \(trace.samples) \(trace.events)")
let initialDecode = trace.events.filter { $0["event"]?.hasPrefix("audio_decode_") == true }
precondition(initialDecode.map { $0["event"] } == ["audio_decode_drop", "audio_decode_resumed"])
precondition(initialDecode[0]["reason"] == "conversion")
submit(3, bad)
submit(4, bad)
submit(5, silence)
SpeechPipe.flush()
precondition(trace.failures == 0 && trace.samples.last == 106667)
precondition(trace.events.last?["dropped"] == "2")
for (i, codec) in [kAudioFormatALaw, kAudioFormatULaw].enumerated() {
    let format = AVAudioFormat(settings: [AVFormatIDKey:codec, AVSampleRateKey:8000, AVNumberOfChannelsKey:1])!
    submit(Int64(6 + i), silence, format)
}
submit(8, silence)
SpeechPipe.flush()
precondition(trace.events.filter { $0["reason"] == "unsupported_format" }.count == 2)
precondition(trace.failures == 0 && trace.samples.last == 170667)
submit(9, Data())
submit(10, silence)
SpeechPipe.flush()
precondition(trace.failures == 0 && trace.samples.last == 213333)
for n in 11...40 { submit(Int64(n), bad) }
submit(41, silence)
SpeechPipe.flush()
precondition(trace.failures == 1 && trace.samples.count == 5)
precondition(trace.events.filter { $0["action"] == "stop_speech" }.count == 1)
precondition(trace.events.last?["consecutive"] == "3")
pipe.stop()
SpeechPipe.flush()
for cancel in [false, true] {
    trace.cuts = []
    trace.delivered = []
    let loading = SpeechPipe(language: "en", route: "host", timedPhrases: true,
        lookahead: 10, prerollMs: 0, measure: false, deliver: { _, _, _, _, _ in },
        failure: { fatalError() })
    precondition(RemoteAsrDecoder.opening.wait(timeout:.now() + 3) == .success)
    submit(0, silence, into: loading)
    submit(1, silence, into: loading)
    SpeechPipe.flush()
    precondition(trace.cuts == [0] && trace.delivered.isEmpty)
    if cancel { loading.stop() }
    RemoteAsrDecoder.proceed.signal()
    SpeechPipe.finishLoading()
    precondition(trace.delivered == (cancel ? [] : [0, 21333]))
    loading.stop()
    SpeechPipe.flush()
    SpeechPipe.finishLoading()
}
print("PASS pre-cut while loading, ordered resume without new input, cancel while loading")
private let failedLoader = SpeechPipe(language: "es", route: "host", timedPhrases: true,
    lookahead: 10, prerollMs: 0, measure: false, deliver: { _, _, _, _, _ in },
    failure: { fatalError() })
precondition(RemoteAsrDecoder.opening.wait(timeout:.now() + 3) == .success)
submit(0, silence, into: failedLoader)
SpeechPipe.flush()
precondition(trace.retries == 0)
RemoteAsrDecoder.proceed.signal()
SpeechPipe.finishLoading()
precondition(trace.retries == 1)
failedLoader.stop()
SpeechPipe.flush()
print("PASS failed model load triggers one immediate fallback with no extra packet")
let host = Host()
host.install()
host.invalidated?(true)
host.invalidated?(true)
precondition(host.speechFailed && host.restored == [false] && host.resumed == 0)
let moved = Host()
moved.install()
moved.binding = 2
moved.invalidated?(true)
precondition(!moved.speechFailed && moved.restored.isEmpty && moved.binding == 2)
let timeline = Host()
timeline.install()
timeline.invalidated?(false)
precondition(timeline.resumed == 1 && !timeline.speechFailed && timeline.restored.isEmpty)
print("PASS: AAC recovery, unsupported and empty packets, cutoff, stale callbacks and timeline recovery")
'''

with tempfile.TemporaryDirectory() as folder:
    script = Path(folder) / "SpeechPacketProbe.swift"
    # Type-check the complete production decoder against its real C API too.
    # The runtime test below replaces only the inference boundary.
    bridge = probe[:probe.index("func tv_speech_open_preset")]
    bridge += probe[probe.index("enum AcousticEventMonitor"):probe.index("func tv_speech_translation_cost")]
    bridge += probe[probe.index("struct RemoteAsrResult"):probe.index("func tv_speech_cancel")]
    full = speech[speech.index("private struct SpeechPreviewBudget"):speech.index("@MainActor\nfinal class SpeechCaptions")]
    script.write_text(bridge + packet + "\n" + full)
    subprocess.run(["xcrun", "swiftc", "-swift-version", "6", "-typecheck",
                    "-import-objc-header", str(root/"Speech/Recognizer.h"), str(script)], check=True)
    script.write_text(probe)
    subprocess.run(["xcrun", "swift", "-swift-version", "6", str(script)], check=True)
