#!/usr/bin/env python3
"""Replay bounded waits on recorded final cues. No API calls or text output.

Compare an offered job's actual dispatch time with the next cue's availability.
Use only previously finished jobs to budget a wait. Observed display times and
human verdicts are for retrospective evaluation only, never for scheduling.
This is an opportunity count, not a simulation of a new provider response.
"""
import argparse
import csv
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path


def replay(events, start_us, end_us, wait_ms, wrong):
    def rows(name):
        return [e for e in events if e["event"] == name]

    def host(e):
        return int(e["uptime_ns"])

    cues = [e for e in rows("recognition") if e["stage"] == "final"
            and start_us <= int(e["speech_start_us"]) < end_us]
    if len({(e["epoch"], e["revision"]) for e in cues}) != 1:
        raise ValueError("expected a single epoch and revision")
    jobs = rows("translation_requested")
    if len({j["generation"] for j in jobs}) != 1:
        raise ValueError("expected a single translation generation")
    req = {e["ticket"]: e for e in jobs}
    sent = {}
    for job in jobs:
        sent.setdefault(job["speech_start_us"], host(job))
    staged = {e["ticket"]: host(e) for e in rows("translation_submission")
              if e["status"] == "queued"}
    first_jobs = {}
    for j in jobs:
        first_jobs.setdefault(j["speech_start_us"], j)
    done = [(host(f), host(f)-host(req[f["ticket"]])) for f in rows("translation_finished")
            if f["outcome"] == "returned" and f["ticket"] in req]
    shown = {}
    for e in rows("subtitle_presented"):
        shown.setdefault(e["expected_us"], host(e)-1000*int(e["clock_error_us"]))
    clocks = [(int(e["enqueue_ns"]), round(int(e["clock_pts"])*1e6/int(e["clock_scale"])))
              for e in rows("video_enqueue") if int(e["clock_scale"]) > 0]
    def budget(now, key):
        """Estimated remaining time and trailing service P90, both in ns."""
        # Select the most recent eight by completion time before ranking.
        costs = sorted([cost for end, cost in done if end <= now][-8:])
        history = [(t, pts) for t, pts in clocks if t <= now]
        if len(costs) < 4 or len(history) < 2:
            return None
        (last, p), (t, pts) = history[-2:]
        if not (0 <= now-t < 1_500_000_000 and 0 < t-last <= 1_500_000_000
                and abs((pts-p)*1000 - (t-last)) <= 25_000_000):
            return None
        return t + (int(key)-pts)*1000 - now, costs[(9*len(costs)-1)//10]

    done.sort()
    clocks.sort()
    counts = Counter()
    for a, b in zip(cues, cues[1:]):
        key = a["speech_start_us"]
        if key not in sent:
            continue
        now = sent[key]
        # Do not use future ASR or the next cue's properties to allocate time.
        current = budget(now, key)
        allowance = 0
        if current:
            lead, p90 = current
            allowance = min(wait_ms*1_000_000, max(0, lead+80_000_000-p90-40_000_000))
        available = int(b["uptime_ns"])
        counts["first_jobs"] += 1
        if (a["language"] != b["language"] or a["speaker"] != b["speaker"]
                or a["split_reason"].startswith(("speaker", "hard_silence"))
                or int(a["pause_ms"]) >= 800 or not 0 <= int(b["speech_start_us"])-int(a["speech_end_us"]) <= 1_100_000
                or a["text"].strip().endswith(("!", "?", "。", "！", "？", "…"))):
            compatible = False
        else:
            compatible = True
        # Separate shadow strategy: preserve the first reply and evaluate a
        # replacement at the second dispatch. No eligibility based on labels.
        right = first_jobs.get(b["speech_start_us"])
        left = first_jobs[key]
        if (compatible and right and not left.get("joined_from_us")
                and not right.get("joined_from_us") and left["ticket"] in staged
                and max(available, staged[left["ticket"]]) <= host(right)):
            reserve = budget(host(right), key)
            if reserve and reserve[0] >= max(1_500_000_000, reserve[1]+40_000_000):
                counts["staged_budget"] += 1
                if int(key) in wrong:
                    counts["wrong_staged_budget"] += 1
                if a["speaker"] == "unknown":
                    counts["staged_unknown_speaker"] += 1
        if available > now+allowance:
            continue
        counts["next_available"] += 1
        if int(key) in wrong:
            counts["wrong_with_next"] += 1
        if not compatible:
            continue
        counts["compatible"] += 1
        if int(key) in wrong:
            counts["wrong_compatible"] += 1
        if key in shown and max(now, available) <= shown[key]+80_000_000:
            counts["before_deadline_no_service_cost"] += 1
    return dict(counts)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sessions", nargs="+", type=Path)
    parser.add_argument("--review", type=Path)
    parser.add_argument("--start", type=float, required=True)
    parser.add_argument("--end", type=float, required=True)
    args = parser.parse_args()
    for path in args.sessions:
        raw = path.read_bytes()
        events = json.loads(raw)
        wrong = set()
        if args.review:
            with args.review.open(encoding="utf-8-sig") as f:
                rows = [r for r in csv.DictReader(f) if r["sha256"] == sha256(raw).hexdigest()]
            if not rows:
                raise ValueError("no matching reviewed capture")
            wrong = {int(r["first_pts_us"]) for r in rows if r["verdict"] == "wrong"}
        results = {ms: replay(events, round(args.start*1e6), round(args.end*1e6), ms, wrong)
                   for ms in [0, 120, 250]}
        print(json.dumps(dict(session=path.stem, reviewed_wrong=len(wrong), waits=results)))
