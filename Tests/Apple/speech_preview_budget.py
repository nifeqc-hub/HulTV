"""Exercise the production Swift speech budget without starting a tvOS player."""
from pathlib import Path
import subprocess
import tempfile


def main():
    root = Path(__file__).resolve().parents[2]
    source = (root / "Apple/Playback/SpeechCaptions.swift").read_text(encoding="utf-8")
    # Compile just the platform-independent type alongside the assertions.
    start = source.index("private struct SpeechPreviewBudget {")
    catchup = source.index("private struct SpeechQueueCatchup {", start)
    progress = source.index("private struct SpeechInputProgress {", catchup)
    end = source.index("\n}", progress) + 2
    checks = r"""
private var budget = SpeechPreviewBudget()
func sample(_ position: Double, _ lead: Double, _ expected: Int) {
    budget.observe(position: position, end: position + lead)
    precondition(budget.milliseconds == expected, "position \(position), lead \(lead)")
}

// No promotion after a single HLS burst. The smaller of the two
// consecutive peaks determines the lead, floored to 500 ms.
sample(0, 11, 0)
sample(3.8, 6, 0)
sample(4, 8.2, 0)
sample(7.8, 5, 0)
sample(8, 12, 8000)
sample(12, 14, 8000)
sample(16, 3, 10000)
sample(17, .nan, 10000)
sample(20, 11, 3000)
sample(24, 11, 3000)
sample(28, 8, 10000)
sample(32, 6, 8000)
sample(36, 9, 6000)

// A newly bound channel must earn its own lead.
budget = SpeechPreviewBudget()
sample(100, 7.99, 0)
sample(104, 10, 0)
sample(108, 10, 7500)
sample(112, 10, 10000)
sample(116, -1, 10000)
sample(120, 10, 0)

// A burst during preroll is queued future audio. Only genuinely stale
// packets are eligible once the render clock is running.
precondition(SpeechQueueCatchup.cutoff(backlog: 9, playingAt: nil) == nil)
precondition(SpeechQueueCatchup.cutoff(backlog: 8, playingAt: 12) == nil)
precondition(SpeechQueueCatchup.cutoff(backlog: 9, playingAt: .nan) == nil)
precondition(SpeechQueueCatchup.cutoff(backlog: 9, playingAt: 12) == 11)
private var input = SpeechInputProgress()
precondition(!input.stalled(at: 6_000_000_000, idle: true, producedCue: false))
input.received(1_000_000_000)
precondition(!input.stalled(at: 6_000_000_000, idle: true, producedCue: false))
input.modelReady = true
precondition(!input.stalled(at: 4_999_999_999, idle: true, producedCue: false))
precondition(input.stalled(at: 5_000_000_000, idle: true, producedCue: false))
input.received(4_800_000_000)
precondition(!input.stalled(at: 5_399_999_999, idle: true, producedCue: false))
precondition(input.stalled(at: 5_400_000_000, idle: true, producedCue: false))
precondition(!input.stalled(at: 5_400_000_000, idle: false, producedCue: false))
precondition(!input.stalled(at: 5_400_000_000, idle: true, producedCue: true))
print("Speech preview budget checks passed")
"""
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "main.swift"
        path.write_text(source[start:end] + "\n" + checks, encoding="utf-8")
        subprocess.run(["swift", "-module-cache-path", directory, str(path)], check=True)


if __name__ == "__main__":
    main()
