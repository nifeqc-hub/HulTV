"""Reconcile the archived first-cue traces. Emits timings only, never transcripts.

Run with android or apple. The two archives have different time origins.
Android uses the ASR switch and a manually marked onset. Apple uses the
diagnostic start and the recognized onset. Neither measures panel latency.
"""
import argparse
import csv
import json
from pathlib import Path
import re
import sys

from caption_startup import startup


def only(rows, label):
    rows = list(rows)
    if len(rows) != 1:
        raise ValueError(f"expected one {label}, got {len(rows)}")
    return rows[0]


def android_budget(row):
    """Keep the retrospective media shift separate from the 1x wall estimate."""
    onset = int(row["onset_ms"])
    trigger = int(row["trigger_pts_ms"])
    clock = int(row["trigger_packet_clock_ms"])
    post = int(row["trigger_to_result_wall_ms"]) + int(row["result_to_draw_wall_ms"])
    # The original export rounds differences independently of absolute PTS.
    lead = int(row["lead_at_trigger_ms"])
    lag = int(row["late_vs_onset_ms"])
    if (trigger < onset or post < int(row["asr_wall_ms"]) or
            abs(lead-(onset-clock)) > 1 or abs(lag-(int(row["draw_clock_ms"])-onset)) > 1):
        raise ValueError("inconsistent trigger or inference")
    return dict(onset_ms=onset, trigger_ms=trigger, clock_at_trigger_ms=clock,
                onset_lead_ms=lead, pcm_lead_ms=trigger-clock,
                inference_ms=int(row["asr_wall_ms"]), post_pcm_ms=post,
                required_pcm_lead_1x_ms=trigger-onset+post,
                extra_at_1x_ms=max(0, post-lead), observed_shift_ms=max(0, lag))


def log_ms(line):
    h, m, s, ms = map(int, re.split("[:.]", line.split()[1]))
    return ((h*60+m)*60+s)*1000+ms


def android_trace(row, lines, size):
    start = only((log_ms(line) for line in lines if "enable ASR" in line
                  and "translation=false" in line), "ASR enable")
    def elapsed(line):
        return (log_ms(line)-start+43200000) % 86400000-43200000

    fetch = only((elapsed(line) for line in lines if
                  f"kind=MEDIA status=200 bytes={size} split-hit=1" in line), "audio fetch")
    cue = next(line for line in lines if "CutQA" in line and "trigger_us=" in line)
    trigger = int(re.search(r"trigger_us=(\d+)", cue)[1])
    frames = [(elapsed(line), int(m[1]), int(m[2])) for line in lines
              if (m := re.search(r"QA95\s*:\s*pcm (-?\d+) (-?\d+)", line))]
    # The frozen fixture uses one 1024-sample AAC frame at 48 kHz per callback.
    ready, _, clock = only((f for f in frames if 0 <= trigger-f[1] < 21333),
                           "trigger PCM")
    budget = android_budget(row)
    if (abs(trigger/1000-budget["trigger_ms"]) > 1 or
            abs(clock/1000-budget["clock_at_trigger_ms"]) > 1 or
            abs(elapsed(cue)-ready-int(row["trigger_to_result_wall_ms"])) > 1 or
            ready < fetch):
        raise ValueError(f"trace mismatch for {row['run']}")
    return dict(run=row["run"], audio_fetch_ms=fetch, trigger_pcm_ms=ready,
                fetch_to_pcm_ms=ready-fetch, **budget)


def android(root):
    # Match by size only within this one paired fixture and a single request.
    web = root/".build/qa95/web"
    size = (web/"a2.m4s").stat().st_size
    if [p.name for p in web.glob("[av][0-9]*.m4s") if p.stat().st_size == size] != ["a2.m4s"]:
        raise ValueError("ambiguous fixture fragment")
    with (root/"Docs/reports/data/Android-ASR-first-20261229.csv").open() as f:
        rows = list(csv.DictReader(f))
    for build in ("109", "110", "111"):
        for suffix in ("", "/repeat", "/third"):
            run = build + suffix
            row = only((r for r in rows if r["run"] == run), run)
            if not 4011 <= int(row["trigger_pts_ms"]) < 6016:
                raise ValueError("trigger outside a2.m4s")
            log = root/".build"/("qa"+run)/"results/android-paired.m3u8.log"
            yield android_trace(row, log.read_text(errors="replace").splitlines(), size)


def apple_trace(run, events, log):
    stats = startup(events, log)
    def elapsed(e):
        return (int(e["uptime_ns"])-int(events[0]["uptime_ns"]))/1e6

    def first(kind, **fields):
        for e in events:
            if e["event"] == kind and all(e.get(k) == v for k, v in fields.items()):
                return e
        raise ValueError(f"missing matching {kind} for {run}")

    request = first("translation_requested")
    scope = {k: request[k] for k in ("epoch", "revision")}
    job = dict(scope, ticket=request["ticket"], generation=request["generation"])
    inference = first("speech_inference", **scope, cue_id=request["cue_id"])
    a = elapsed(first("audio_input", **scope))
    b = elapsed(inference)
    c = elapsed(request)
    d = elapsed(first("translation_finished", **job, outcome="returned"))
    e = elapsed(first("translation_submission", **job, status="queued"))
    display = first("subtitle_presented", **scope, translation_id=request["ticket"])
    f = elapsed(display)
    if not (a <= b <= c <= d <= e <= f and
            display is next(x for x in events if x["event"] == "subtitle_presented"
                            and x.get("translation_id")) and
            int(request["speech_start_us"]) == int(display["expected_us"]) ==
            stats["first_final_onset_us"] == stats["first_display_onset_us"] and
            round(e, 1) == stats["first_queued_ms"]):
        raise ValueError(f"first cue mismatch for {run}")
    frame = stats["first_frame_elapsed_ms"]
    return dict(run=run, audio_input_ms=round(a, 1), inference_ms=round(int(inference["inference_us"])/1000, 1),
                inference_done_ms=round(b, 1), request_ms=round(c, 1),
                service_ms=round(d-c, 1), queued_ms=round(e, 1),
                frame_elapsed_ms=frame, frame_minus_queued_ms=round(frame-e, 1),
                presented_ms=round(f, 1), recognized_onset_ms=round(int(display["expected_us"])/1000, 1))


def apple(root):
    pairs = [(95, name) for name in ("zh", "ja", "en", "es")]
    for build, name in pairs + [(b, "paired") for b in (96, 97, 98)]:
        path = root/f".build/qa{build}/results/tv-{name}.m3u8.json"
        yield apple_trace(f"{build}/{name}", json.loads(path.read_bytes()),
                          path.with_suffix(".log").read_text(errors="replace"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=("android", "apple"))
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    args = parser.parse_args()
    data = list((android if args.platform == "android" else apple)(args.root))
    writer = csv.DictWriter(sys.stdout, fieldnames=list(data[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(data)
