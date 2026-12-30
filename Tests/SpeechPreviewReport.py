#!/usr/bin/env python3
"""Read QA95 English paired replay logs. Example: python3 Tests/SpeechPreviewReport.py 106 109

Each run has a first-draw control, three original probes and two extra checks.
Count only a complete probe in a single draw, ignoring case, punctuation and line
wraps. A blank shown_ms means no such draw. Dwell and time since enable use
elapsedRealtime. Shown time and signed onset lag use the render clock. Never
substitute the timestamp of a rejected ASR decision for a matching subtitle.
"""
import argparse
import csv
import json
from pathlib import Path
import re
import sys

BUILD = Path(__file__).resolve().parents[1] / ".build"
# Frozen en onsets in whole-sentence-ab82/onsets.csv plus 21,312 us AAC offset.
ONSET_US = {1: 3_021_312, 2: 9_201_312, 3: 21_481_312}
END_US = {1: 8_021_312, 2: 19_641_312, 3: 29_241_312}
PROBES = (
    (1, "first_draw", None, r"\bthe (?:cabbage|cabest) juice\b"),
    (1, "basic+chemical", r"\bbasic\b.*\bchemical\b", None),
    (2, "to the north", r"\bto the north\b", r"\bto the north\b"),
    (3, "slow communication channels", r"\bslow communication channels\b", r"\bhowever\b"),
    # Additional regressions tracked separately from the original three.
    (2, "made famous", r"\bmade famous\b", None),
    (3, "however", r"\bhowever\b", r"\bhowever\b"),
)
HEADER = ("run", "unit", "phrase", "shown_ms", "dwell_ms", "lag_ms",
          "first_after_enable_ms", "stalls", "underruns", "matched_draw")
RECOVERY_HEADER = ("run", "start_ms", "trigger_ms", "reason", "first_cost_ms", "clock_ms",
                   "action", "retry_start_ms", "retry_trigger_ms", "retry_cost_ms", "result",
                   "decision_ms", "shown_ms", "matched_draw")
TIMELINE_HEADER = ("run", "unit", "onset_ms", "end_ms", "any_first_lag_ms", "first_dwell_ms",
                   "max_blank_ms", "visible_ms", "first_draw")
FIRST_HEADER = ("run", "onset_ms", "onset_packet_clock_ms", "trigger_pts_ms", "trigger_packet_clock_ms",
                "asr_wall_ms", "result_clock_ms", "cue_start_ms", "draw_clock_ms",
                "anchor_error_ms", "late_vs_cue_ms", "late_vs_onset_ms", "over_80ms_ms",
                "lead_at_trigger_ms", "trigger_to_result_wall_ms", "non_inference_wall_ms",
                "result_to_draw_wall_ms")
HANDOFF_HEADER = ("run", "cue_start_ms", "audio_end_ms", "ready_ms", "latest_ms",
                  "draw_ms", "from_ready_or_onset_ms", "previous_text_replaced",
                  "next_change_ms", "observed_dwell_ms", "outcome", "text")


def logs(labels):
    seen = set()
    for label in labels:
        folder = BUILD / ("qa" + label)
        found = sorted(folder.glob("**/results/android-paired.m3u8.log"),
                       key=lambda p: (len(p.parts), str(p)))
        if not found:
            raise ValueError(f"{folder}: missing paired replay log")
        for path in found:
            if path not in seen:
                seen.add(path)
                yield path.parent.parent.relative_to(BUILD).as_posix()[2:], path


def recovery_events(run, text, frames):
    """Verify model acceptance separately from the view actually showing the cue."""
    decisions = []
    for msg in re.findall(r"CutQA\s*:\s*([^\r\n]*)", text):
        if msg.startswith("lead="):
            decisions.append(dict(re.findall(r"(\w+)=([^ ]+)", msg)))
        elif msg.startswith("cue=") and decisions:
            cue, _ = json.JSONDecoder().raw_decode(msg[4:])
            decisions[-1].setdefault("cues", []).append(cue)
    for index, first in enumerate(decisions):
        if first["schedule"] != "preview_held":
            continue
        if index + 1 == len(decisions):
            raise ValueError(f"{run}: unresolved final recovery")
        retry = decisions[index + 1]
        if retry["schedule"] not in ("preview_expired", "preview_rejected", "preview_recovered", "preview_prefix"):
            raise ValueError(f"{run}: missing outcome for {first['trigger_us']}")
        shown = matched = ""
        for cue in retry.get("cues", []):
            normalized = " ".join(re.findall(r"[a-z0-9]+", cue["text"].casefold()))
            for _, clock, raw, words in frames:
                if (normalized and words == normalized and int(retry["clock"]) <= clock
                        and cue["start_us"] <= clock <= cue["end_us"] + 500000):
                    shown, matched = round(clock / 1000), raw
                    break
            if matched:
                break
        def ms(row, key):
            return round(int(row[key]) / 1000)
        yield (run, ms(first, "window_start_us"), ms(first, "trigger_us"), first["asr_reason"],
               ms(first, "inference_us"), ms(first, "clock"), retry["schedule"],
               ms(retry, "window_start_us"), ms(retry, "trigger_us"), ms(retry, "inference_us"),
               retry["asr_reason"], ms(retry, "clock"), shown, matched)


def timeline(run, frames, last_tick):
    # Occupancy measures blank screens only. A hallucination or a wrong
    # word can occupy the screen too, so it is not a completeness score.
    for unit, onset in ONSET_US.items():
        end = END_US[unit]
        lag = dwell = first = ""
        visible = largest = 0
        cursor = onset
        for i, (wall, clock, raw, _) in enumerate(frames):
            if not raw or clock >= end:
                continue
            until = min(end, frames[i + 1][1] if i + 1 < len(frames) else last_tick)
            if until <= cursor:
                continue
            if not first:
                lag = round((clock - onset) / 1000)
                dwell = frames[i + 1][0] - wall if i + 1 < len(frames) else ""
                first = raw
            largest = max(largest, clock - cursor)
            visible += until - max(cursor, clock)
            cursor = until
        yield (run, unit, round(onset / 1000), round(end / 1000), lag, dwell,
               round(max(largest, end - cursor) / 1000), round(visible / 1000), first)


def first_stage(run, text, frames):
    # Fixture-specific AAC packet duration at 48 kHz. Never treat a packet
    # after a hole as proof that an earlier sample arrived.
    packets = [(int(x), int(y)) for x, y in
               re.findall(r"QA95\s*:\s*pcm (-?\d+) (-?\d+)", text)]
    def arrival(pts):
        return next((round(y / 1000) for x, y in packets if x <= pts < x + 21333), "")

    matches = re.findall(r"CutQA\s*:\s*(lead=[^\r\n]*)", text)
    if not matches:
        raise ValueError(f"{run}: no decisions")
    first = dict(re.findall(r"(\w+)=([^ ]+)", matches[0]))
    onset = ONSET_US[1]
    trigger = int(first["trigger_us"])
    decision = int(first["clock"])
    if first["asr_reason"] != "recognized" or not int(first["bytes"]):
        raise ValueError(f"{run}: first decision not published, check recovery log")
    first_cue = re.search(r"CutQA\s*:\s*cue=(\{[^\r\n]*)", text)
    if not first_cue:
        raise ValueError(f"{run}: missing first cue")
    cue = json.JSONDecoder().raw_decode(first_cue[1])[0]
    draw, words = next((clock, words) for _, clock, _, words in frames if words)
    if words != " ".join(re.findall(r"[a-z0-9]+", cue["text"].casefold())) or draw < decision:
        raise ValueError(f"{run}: earliest cue does not match first draw")
    anchor = cue["start_us"]
    # All durations below use a single logcat wall-clock domain. Never
    # subtract media progress from model wall time to infer queue overhead.
    def wall(line):
        h, m, s, ms = map(int, re.split("[:.]", line.split()[1]))
        return ((h * 60 + m) * 60 + s) * 1000 + ms
    trigger_wall = decision_wall = draw_wall = None
    for line in text.splitlines():
        if trigger_wall is None and (m := re.search(r"QA95\s*:\s*pcm (-?\d+) ", line)):
            if int(m[1]) <= trigger < int(m[1]) + 21333:
                trigger_wall = wall(line)
        if decision_wall is None and re.search(r"CutQA\s*:\s*lead=", line):
            decision_wall = wall(line)
        if decision_wall is not None and f" draw {draw} " in line:
            draw_wall = wall(line)
            break
    def elapsed(a, b):
        if a is None or b is None:
            return ""
        value = (b - a) % 86_400_000
        return value if value < 60_000 else ""
    step = elapsed(trigger_wall, decision_wall)
    inference = round(int(first["inference_us"]) / 1000)
    lead = next((round((onset - y) / 1000) for x, y in packets if x <= trigger < x + 21333), "")
    yield (run, round(onset / 1000), arrival(onset), round(trigger / 1000), arrival(trigger),
           inference, round(decision / 1000), round(anchor / 1000),
           round(draw / 1000), round((anchor-onset) / 1000), round((draw-anchor) / 1000),
           round((draw-onset) / 1000), max(0, round((draw-onset-80000) / 1000)), lead,
           step, step - inference if step != "" else "", elapsed(decision_wall, draw_wall))


def handoffs(run, text, frames, last_tick):
    """Compare individual preview finals with the actual view in publication order.

    Use the policy introduced in Build 110. A view-tree draw can trail renderer
    admission by a frame, so retain any observed overrun instead of discarding it.
    """
    if int(run.split("/")[0]) < 110:
        raise ValueError("Handoff deadlines require Build 110 or newer")
    cursor = 0
    for raw, ready in re.findall(r"CutQA\s*:\s*cue=(\{[^\r\n]+\}) clock=(\d+)", text):
        cue = json.loads(raw)
        if cue["stage"] != "final" or not cue.get("readable_preview"):
            continue
        start, end, ready = cue["start_us"], cue["end_us"], int(ready)
        if start >= END_US[3]:
            continue
        limit = min(start + 2_500_000, end + 500_000, cue.get("latest_start_us", end + 500_000))
        words = " ".join(re.findall(r"[a-z0-9]+", cue["text"].casefold()))
        match = next((i for i in range(cursor, len(frames))
                      if words and frames[i][3] == words and ready <= frames[i][1] < end + 2_000_000), None)
        draw = after = replaced = until = dwell = ""
        if match is None:
            status = "not_seen" if last_tick >= limit else "observation_ended"
        else:
            cursor = match + 1
            wall, pts, _, _ = frames[match]
            draw = round(pts / 1000)
            after = round((pts - max(start, ready)) / 1000)
            replaced = int(match > 0 and bool(frames[match - 1][2]))
            if cursor < len(frames):
                until = round(frames[cursor][1] / 1000)
                dwell = frames[cursor][0] - wall
            status = "early" if pts < start else "after_limit" if pts > limit else "in_window"
        yield (run, round(start / 1000), round(end / 1000), round(ready / 1000),
               round(limit / 1000), draw, after, replaced, until, dwell, status, cue["text"].strip())


def report(run, path, recovery=False, occupancy=False, first=False, handoff=False):
    text = path.read_text(errors="replace")
    events = re.findall(r"QA95[ \t]*:[ \t]*(\d+) ([^\r\n]*)", text)
    launches = [msg.strip() for _, msg in events if msg.startswith("launch ")]
    enables = [(int(ms), msg) for ms, msg in events if msg.startswith("enable ASR ")]
    if launches != ["launch paired.m3u8 en"] or len(enables) != 1:
        raise ValueError(f"{path}: expected one English replay and ASR enable")
    enabled, mode = enables[0]
    if "translation=false" not in mode or not any(msg.strip() == "app_preroll_ms=0" for _, msg in events):
        raise ValueError(f"{path}: expected ASR only and zero app preroll")
    frames = []
    last_tick = 0
    for ms, msg in events:
        if msg.startswith("tick "):
            last_tick = int(msg.split()[2])
        if msg.startswith("draw ") and int(ms) >= enabled:
            clock, _, raw = msg[5:].partition(" ")
            words = " ".join(re.findall(r"[a-z0-9]+", raw.casefold()))
            frames.append((int(ms), int(clock), raw.strip(), words))
    if last_tick < 29_241_312:
        raise ValueError(f"{path}: playback did not reach the third sentence end")
    if recovery:
        yield from recovery_events(run, text, frames)
        return
    if occupancy:
        yield from timeline(run, frames, last_tick)
        return
    if first:
        yield from first_stage(run, text, frames)
        return
    if handoff:
        yield from handoffs(run, text, frames, last_tick)
        return
    stalls = text.count("stall underrun-pause")
    underruns = text.count("previous underrun")
    for unit, phrase, pattern, head in PROBES:
        shown = dwell = lag = since_enable = matched = ""
        for i, (wall, clock, raw, words) in enumerate(frames):
            if pattern and not ONSET_US[unit] - 150000 <= clock <= END_US[unit] + 500000:
                continue
            if not words or (pattern and not re.search(pattern, words)):
                continue
            matched = raw
            shown = round(clock / 1000)
            if i + 1 < len(frames):
                dwell = frames[i + 1][0] - wall
            if head and re.search(head, words):
                lag = round((clock - ONSET_US[unit]) / 1000)
            if pattern is None:
                since_enable = wall - enabled
            break
        yield (run, unit, phrase, shown, dwell, lag, since_enable, stalls, underruns, matched)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--recovery", action="store_true", help="Audit held windows against live draws")
    modes.add_argument("--timeline", action="store_true", help="Measure visible and blank time")
    modes.add_argument("--first", action="store_true", help="Audit first window and timestamp offsets")
    modes.add_argument("--handoff", action="store_true", help="Compare cue deadlines with view changes")
    parser.add_argument("runs", nargs="+", help="e.g. 106 107 (includes repeat subfolders)")
    args = parser.parse_args()
    try:
        rows = [row for run, log in logs(args.runs)
                for row in report(run, log, args.recovery, args.timeline, args.first, args.handoff)]
    except ValueError as error:
        parser.error(str(error))
    writer = csv.writer(sys.stdout, lineterminator="\n")
    header = RECOVERY_HEADER if args.recovery else TIMELINE_HEADER if args.timeline else HEADER
    writer.writerow(HANDOFF_HEADER if args.handoff else FIRST_HEADER if args.first else header)
    writer.writerows(rows)
