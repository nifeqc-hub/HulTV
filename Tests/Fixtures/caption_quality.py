"""Audit a continuous tvOS replay against a separately reviewed transcript.

Times are media seconds, including the stream's PTS offset. Reference CSV
columns are id,pts,source. One row represents one independently meaningful
utterance. The review CSV has id,verdict,tickets. Use correct, wrong, partial
or missing for each reference. Use an empty id and extra for unrelated output.
Separate tickets with spaces. One translation can cover multiple references.
For viewer scoring add voice_onset_pts to the reference and readability to
the review. Omit either field when the corresponding evidence is unavailable.
"""
import argparse
import csv
import json
import math
import statistics
from collections import Counter
from pathlib import Path


def check(condition, message):
    if not condition:
        raise ValueError(message)


def clock(event):
    return int(event["clock_pts"]) / int(event["clock_scale"])


def session(event):
    return event["epoch"], event["revision"]


def window(events, start):
    check(math.isfinite(start), "Invalid start")
    end = start + 600
    check(events[0]["event"] == "start" and events[-1]["event"] == "stop"
          and int(events[-1]["discarded"]) == 0, "Incomplete diagnostics")
    audio = [e for e in events if e["event"] == "audio_enqueue" and clock(e) > 0]
    before = [i for i, e in enumerate(audio) if clock(e) <= start]
    after = [i for i, e in enumerate(audio) if clock(e) >= end]
    check(before and after and before[-1] < after[0], "Missing ten-minute clock span")
    span = audio[before[-1]:after[0]+1]
    key = session(span[0])
    check(all(session(e) == key for e in span), "Session changed")
    first, last = (int(e["uptime_ns"]) for e in (span[0], span[-1]))
    # Enqueues arrive in bursts. Check accumulated playback drift rather than
    # requiring one enqueue every second.
    previous = clock(span[0])
    for e in span[1:]:
        now = clock(e)
        elapsed = (int(e["uptime_ns"]) - first) / 1e9
        check(previous <= now <= previous + 10, "Unverified playback clock gap")
        check(abs(now - clock(span[0]) - elapsed) <= 1, "Playback clock drift")
        previous = now
    shown = {}
    for e in events:
        if e["event"] != "overlay_changed" or not first <= int(e["uptime_ns"]) <= last:
            continue
        if not e.get("translation_id") or not e.get("text", "").strip():
            continue
        check(session(e) == key, "Caption session changed")
        if start <= clock(e) < end:
            ticket = e["translation_id"]
            check(ticket not in shown or shown[ticket][1] == e["text"], "Ambiguous ticket")
            shown.setdefault(ticket, (clock(e), e["text"]))
    return shown


def exposure(events, start):
    """Measure contiguous appearances, including repeat appearances of one ticket.

    Media PTS selects the onset. Host uptime measures how long the overlay
    stays visible. A final overlay without an observed exit is censored.
    """
    visible = window(events, start)
    changes = [e for e in events if e["event"] == "overlay_changed"]
    seconds = []
    for current, following in zip(changes, changes[1:]):
        ticket = current.get("translation_id")
        if ticket not in visible or not current.get("text", "").strip() or not start <= clock(current) < start + 600:
            continue
        duration = (int(following["uptime_ns"]) - int(current["uptime_ns"])) / 1e9
        check(duration >= 0, "Non-monotone overlay clock")
        seconds.append(duration)
    return dict(appearances=len(seconds),
                median_seconds=statistics.median(seconds) if seconds else None,
                under_600ms=sum(t < .6 for t in seconds))


def score(reference, shown, review):
    ids = {r["id"] for r in reference}
    check(ids and "" not in ids and len(ids) == len(reference), "Missing or duplicate reference")
    check(all(r["source"].strip() for r in reference), "Empty source")
    seen, used, extras, counts = set(), set(), set(), Counter()
    for row in review:
        name, verdict = row["id"], row["verdict"]
        tickets = set(row["tickets"].split())
        check(tickets <= shown.keys(), "Unknown or invisible ticket")
        check(not tickets & extras, "Reused extra")
        if verdict == "extra":
            check(not name and len(tickets) == 1 and not tickets & used, "Invalid extra")
            extras.update(tickets)
        else:
            check(name in ids and name not in seen, "Unknown or repeated reference")
            check(verdict in ("correct", "partial", "wrong", "missing"), "Missing verdict")
            check((verdict == "missing") == (not tickets), "Inconsistent tickets")
            seen.add(name)
        used.update(tickets)
        counts[verdict] += 1
    check(seen == ids and used == shown.keys(), "Incomplete review")
    delivered = len(ids) - counts["missing"]
    accuracy = counts["correct"] / max(1, delivered + counts["extra"])
    completeness = (delivered - counts["partial"]) / len(ids)
    return dict(counts=counts, accuracy=accuracy, completeness=completeness,
                passed=min(accuracy, completeness) >= .95)


READABILITY = {"readable", "fragmented", "too_short", "duplicated", "clipped"}
SYNC_TOLERANCE_SECONDS = .080


def presentations(events, shown, start):
    # Match frame measurements to the same appearance and playback binding.
    active = None
    frames = {}
    for event in events:
        if event["event"] == "overlay_changed":
            ticket = event.get("translation_id") if event.get("text", "").strip() else None
            if ticket not in shown or not event.get("clock_pts") or not event.get("clock_scale"):
                active = None
                continue
            binding = (ticket, session(event))
            if clock(event) == shown[ticket][0]:
                active = binding
            elif active != binding:
                active = None
        elif event["event"] == "subtitle_presented":
            ticket = event.get("translation_id")
            if active != (ticket, session(event)) or ticket in frames:
                continue
            pts = (int(event["expected_us"]) + int(event["clock_error_us"])) / 1e6
            if start <= pts < start + 600:
                frames[ticket] = pts
    return frames


def score_viewer(reference, shown, review, frames):
    validated = score(reference, shown, review)
    refs = {row["id"]: row for row in reference}
    effective = pending_readability = timed = synchronized = 0
    for row in review:
        verdict = row["verdict"]
        readability = row.get("readability", "").strip()
        check(not readability or readability in READABILITY, "Invalid readability verdict")
        if verdict == "correct":
            effective += readability == "readable"
            pending_readability += not readability
        if verdict in ("extra", "missing"):
            continue
        onset = refs[row["id"]].get("voice_onset_pts", "").strip()
        if onset:
            onset = float(onset)
            check(math.isfinite(onset), "Invalid reference voice onset")
            first_ticket = min(row["tickets"].split(), key=lambda ticket: shown[ticket][0])
            if first_ticket not in frames:
                continue
            first_show = frames[first_ticket]
            timed += 1
            synchronized += abs(first_show - onset) <= SYNC_TOLERANCE_SECONDS + 1e-9
    total = len(reference)
    denominator = total + validated["counts"]["extra"]
    return dict(
        counts=validated["counts"], completeness=validated["completeness"],
        effectiveness=None if pending_readability else effective / denominator,
        effective=effective, effectiveness_denominator=denominator,
        pending_readability=pending_readability,
        sync_rate=synchronized / timed if timed else None, synchronized=synchronized, timed=timed,
        reference_units=total, sync_tolerance_ms=round(SYNC_TOLERANCE_SECONDS * 1000),
    )


def read_csv(path):
    with path.open(encoding="utf-8-sig", newline="") as file:
        return list(csv.DictReader(file))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("start", type=float)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--review", type=Path)
    parser.add_argument("--legacy-quality", action="store_true",
                        help="Reproduce the historical completeness/accuracy report")
    args = parser.parse_args()
    events = json.loads(args.report.read_text())
    visible = window(events, args.start)
    if args.reference and args.review:
        rows = [r for r in read_csv(args.reference) if args.start <= float(r["pts"]) < args.start + 600]
        review = read_csv(args.review)
        if args.legacy_quality:
            result = score(rows, visible, review)
        else:
            result = score_viewer(rows, visible, review, presentations(events, visible, args.start))
        result["exposure"] = exposure(events, args.start)
        print(json.dumps(result))
    elif args.reference or args.review:
        parser.error("Supply both reference and review")
    else:
        print(json.dumps(visible, ensure_ascii=False, indent=2))
