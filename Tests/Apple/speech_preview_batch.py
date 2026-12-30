"""Exercise the real TVE tap pump with a deterministic borrowing source."""
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[2]
source = (root / "Vendor/TVEngine/TVEngineKit/App/Core/TVEPlaybackRenderer.swift").read_text()
pump = source[source.index("    func requestAudioPreview(host:"):
              source.index("    // Enqueue receipts feed Rust startup.")]
driver = r'''
import Foundation
struct Stamp { let seconds: Double }
struct Format {
    let mSampleRate = 48000.0, mChannelsPerFrame = 1, mFormatID = 1
    var pointee: Format { self }
}
func CMAudioFormatDescriptionGetStreamBasicDescription(_ f: Format) -> Format? { f }
func clockNowNs() -> Int { 0 }
func tveRustCMTime(_ t: Stamp) throws -> Stamp { t }
func tveRustRational(_ t: Int) throws -> Int { t }
struct TVEAudioTapPacket {
    let sessionID, sourceRevision: UInt64
    let renderPTS, duration: Stamp
    let ptsSeconds, durationSeconds: Double
    let sampleRate: UInt32
    let channels, codecFourCC: Int
    let formatDescription: Format
    let data: UInt64
}
struct Packet {
    let token: UInt64
    let configurationDigest = 1
    var pts: Stamp { Stamp(seconds: Double(token)) }
    let duration = Stamp(seconds: 1)
    var payload: UInt64 { token }
}
struct Binding { let key = 1 }
final class ContractScope {
    var calls = 0
    var limit = 15
    var repeatCursor = false
    func previewMediaAudio(binding: Binding, revision: UInt64, after: UInt64,
                           clock: Int, nowNs: Int) throws -> [Packet] {
        calls += 1
        if repeatCursor { return [Packet(token: after)] }
        if after >= limit { return [] }
        return [Packet(token: after + 1)]
    }
}
final class TVERustMediaHost: @unchecked Sendable {
    let scope = ContractScope()
    var isCancelled = false
    let key = 1
    func currentScope() -> ContractScope? { scope }
}
final class Probe: @unchecked Sendable {
    let previewQueue = DispatchQueue(label:"preview")
    let clockMetaLock = NSLock()
    var previewPending = false
    var previewBinding: Binding? = Binding()
    var previewAudioHandler: (@Sendable (TVEAudioTapPacket) -> Void)?
    var previewEpoch: UInt64 = 0, previewCursor: UInt64 = 0
    var previewOrigin: Stamp?
    var latestPreviewEndSeconds = Double.nan
    let clockSessionID: UInt64 = 1, clockSourceRevision: UInt64 = 1
    let previewFormats = [1:Format()]
    var synchronizer: Probe { self }
    func currentTime() -> Int { 0 }
    var seen: [UInt64] = []
    func run(_ host: TVERustMediaHost) {
        requestAudioPreview(host:host)
        previewQueue.sync {}
        precondition(!previewPending)
    }
''' + pump + r'''
}
let probe = Probe(), host = TVERustMediaHost()
probe.previewAudioHandler = { probe.seen.append($0.data) }
probe.run(host)
precondition(probe.seen == Array(1...12) && host.scope.calls == 12)
probe.run(host)
precondition(probe.seen == Array(1...15) && host.scope.calls == 16)
host.scope.repeatCursor = true
probe.run(host)
precondition(probe.seen.count == 15 && host.scope.calls == 17)
host.scope.repeatCursor = false
host.scope.limit = 30
probe.previewAudioHandler = { packet in
    probe.seen.append(packet.data)
    probe.clockMetaLock.withLock { probe.previewEpoch += 1 }
}
probe.run(host)
precondition(probe.seen == Array(1...16) && host.scope.calls == 18)
host.isCancelled = true
probe.run(host)
precondition(host.scope.calls == 18)
print("PASS bounded preview, ordered progress, empty input, duplicate cursor, epoch change and stop")
'''
with tempfile.TemporaryDirectory() as tmp:
    script = Path(tmp) / "preview.swift"
    script.write_text(driver)
    subprocess.run(["swift", "-swift-version", "6", "-module-cache-path", tmp,
                    str(script)], check=True, timeout=40)
