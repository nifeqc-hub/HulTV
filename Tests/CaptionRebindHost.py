"""Exercise the real Apple caption adapter with an intentionally late provider."""
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
adapter = (root / "Apple/Playback/CaptionTranslation.swift").read_text().replace("import TVEngineKit", "")
driver = r"""
enum IPTVError: Error { case core(String) }
struct TranslationBackend {}
struct TranslationService {
    init(core: CoreBridge, origin: String, model: String, backend: TranslationBackend?, vault: String) {}
    var joinsSpeech: Bool { false }
    func retire() {}
    func prepareOffline() {}
    func translate(_ text: String, _ from: String, _ to: String, context: [String]) async throws -> String { text }
}
struct TVEFlightRecorder {
    static let shared = Self()
    func record(_ type: String, _ value: String) {}
}
struct CaptionDiagnostics {
    static let shared = Self()
    func record(_ type: String, _ value: [String:String]) {}
}
struct CoreReply {
    var translation_job: CaptionJob?
    var translation_generation: UInt64?
    var translation_layout: String? = "translatedOnly"
    var refresh_clock: Bool? = true
    var status: String? = "queued"
    var translation_rejection: String?
    var translation_preroll_ready: Bool? = nil
}
final class CoreBridge: @unchecked Sendable {
    var accepted: [String] = []
    func call(_ payload: [String:Any]) throws -> CoreReply {
        let input = payload["input"] as! [String:Any]
        if input["action"] as? String == "translated" {
            let text = (input["text"] as? String) ?? "timeout"
            accepted.append(text)
            if text == "reject" { return CoreReply(status:"rejected") }
        }
        return CoreReply()
    }
}
actor Gate {
    var held: CheckedContinuation<String,Never>?
    func run(_ text: String) async -> String {
        if text != "old" { return text }
        return await withCheckedContinuation { held = $0 }
    }
    func release() { held?.resume(returning: "old"); held = nil }
}
@main struct Test {
    @MainActor static func main() async throws {
        let gate = Gate(), adapter = CaptionTranslation(), core = CoreBridge()
        let queue = DispatchQueue(label: "test.core")
        adapter.configure(target:"fr") { text,_,_ in await gate.run(text) }
        var signals = 0
        adapter.prerollReady = { signals += 1 }
        func offer(_ generation: UInt64, _ ticket: UInt64, _ text: String) -> CoreReply {
            let job = CaptionJob(generation:generation, ticket:ticket, source:"en", target:"fr", text:text,
                context:nil, speech_onset_us:text == "untimed" ? nil : Int64(generation * 1000), cue_id:nil, cue_revision:nil,
                joined_from_us:nil, context_mode:nil, display_budget_ms:nil)
            return CoreReply(translation_job:job, translation_generation:generation)
        }
        adapter.bind(["epoch":1], core:core, worker:queue, eager:true)
        adapter.acceptEager(offer(1,1,"old"))
        for _ in 0..<200 {
            if await gate.held != nil { break }
            try await Task.sleep(for:.milliseconds(5))
        }
        let holding = await gate.held != nil
        precondition(holding)
        adapter.acceptEager(offer(1,2,"stale pending"))
        adapter.bind(["epoch":2], core:core, worker:queue, eager:true)
        adapter.acceptEager(offer(2,1,"new"))
        adapter.acceptEager(offer(2,1,"duplicate"))
        adapter.acceptEager(offer(1,3,"late"))
        for _ in 0..<200 {
            if adapter.translatedPTS == 2000 { break }
            try await Task.sleep(for:.milliseconds(5))
        }
        precondition(adapter.translatedPTS == 2000)
        precondition(signals == 1 && adapter.prerollReadyAt != nil)
        await gate.release()
        try await Task.sleep(for:.milliseconds(50))
        precondition(queue.sync { core.accepted } == ["new"])
        adapter.unbind()
        precondition(adapter.translatedPTS == nil && adapter.prerollReadyAt == nil)
        adapter.bind(["epoch":3], core:core, worker:queue, eager:true)
        for (i, text) in ["reject", "untimed", "accepted", "next"].enumerated() {
            var acknowledged = false
            adapter.repaint = { acknowledged = true }
            adapter.acceptEager(offer(3, UInt64(i+1), text))
            for _ in 0..<200 {
                if acknowledged { break }
                try await Task.sleep(for:.milliseconds(5))
            }
            precondition(acknowledged)
            precondition(signals == (i < 2 ? 1 : 2))
        }
        print("PASS generation change, late replies and immediate release on first accepted timed translation")
    }
}
"""
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "Rebind.swift"
    path.write_text(adapter + driver)
    subprocess.run(["swiftc", "-parse-as-library", str(path), "-o", "test"], cwd=tmp, check=True)
    subprocess.run(["./test"], cwd=tmp, check=True, timeout=10)
