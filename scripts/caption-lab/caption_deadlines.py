#!/usr/bin/env python3
"""Attribute subtitle deadline misses in a single NewsQA session.

This measures the first stage already past the deadline, not causality or
semantic accuracy. Media limits apply to the expected cue PTS. A joined
translation has one request but separate display deadlines. No caption text
is needed or emitted. Use the continuity checker separately for acceptance.
"""
import argparse
from bisect import bisect_left
from collections import Counter
import json
from pathlib import Path
from statistics import median


def unique(rows, field):
    result = {}
    for event in rows:
        key = event[field]
        if key in result:
            raise ValueError(f"ambiguous {field}={key}")
        result[key] = event
    return result


def interpolate(samples, onset_us):
    """Estimate only between consecutive same-rate video clock samples."""
    index = bisect_left(samples, (onset_us,))
    if not 0 < index < len(samples):
        return None
    (p, a), (q, b) = samples[index-1:index+1]
    if not 0 < q-p <= 1_500_000 or b <= a or abs((b-a)/1000 - (q-p)) > 25_000:
        return None
    return a + (onset_us-p) * (b-a) // (q-p)


def coverage(events, final, requests, finished, submitted, start_us, end_us):
    # Inventory by original speech cue, including missing and rejected jobs.
    # A joined display has two independent origins and one provider ticket.
    clocks = [(round(int(e["clock_pts"]) * 1e6 / int(e["clock_scale"])), int(e["enqueue_ns"]))
              for e in events if e["event"] == "video_enqueue" and int(e["clock_scale"]) > 0]
    if any(a[0] > b[0] for a, b in zip(clocks, clocks[1:])):
        clocks = []
    shown, drops = {}, {}
    for e in events:
        if e["event"] == "subtitle_presented":
            shown.setdefault(e["expected_us"], []).append(e.get("translation_id", ""))
        elif e["event"] == "speech_drop":
            drops[e["start_us"]] = e
    by_onset = {}
    for ticket, req in requests.items():
        by_onset.setdefault(req["speech_start_us"], []).append(ticket)
        if req.get("joined_from_us"):
            by_onset.setdefault(req["joined_from_us"], []).append(ticket)
    counts, reasons, gaps = Counter(), Counter(), []
    for onset, cue in final.items():
        if not start_us <= int(onset) < end_us:
            continue
        tickets = by_onset.get(onset, [])
        visible = [t for t in shown.get(onset, []) if t]
        if visible:
            counts["translated" if visible[0] in tickets else "other_ticket"] += 1
            continue
        last = tickets[-1] if tickets else None
        result = submitted.get(last, {})
        outcome = finished.get(last, {}).get("outcome")
        if not last:
            stage = "no_request"
        elif outcome != "returned":
            stage = outcome or "unfinished"
        elif result.get("status") == "queued":
            stage = "queued_unseen"
        else:
            stage = result.get("status", "no_submission")
        reason = result.get("reason") or ""
        if reason:
            reasons[reason] += 1
        counts[stage] += 1
        due = interpolate(clocks, int(onset))
        decision = drops.get(onset)
        if decision and (onset in shown or decision.get("cue_id", cue["cue_id"]) != cue["cue_id"]):
            decision = None
        gaps.append(dict(onset_us=int(onset), cue_id=cue["cue_id"], tickets=tickets,
                         stage=stage, reason=reason, source_visible=onset in shown,
                         display_drop=None if not decision else {
                             key: decision[key] for key in ("stage", "reason", "clock_us", "deadline_us")
                             if key in decision},
                         estimated_ready_lead_ms=None if due is None else
                         round((due-int(cue["ready_ns"]))/1e6, 1)))
    return dict(counts=dict(counts), rejection_reasons=dict(reasons), gaps=gaps)


def analyze(events, start_us, end_us, tolerance_us=80000):
    if end_us <= start_us or tolerance_us < 0:
        raise ValueError("invalid interval or tolerance")
    if any(int(e.get("discarded", 0)) for e in events if e["event"] == "stop"):
        raise ValueError("incomplete diagnostic log")
    relevant = {"video_enqueue", "recognition", "translation_requested", "translation_finished",
                "translation_submission", "subtitle_presented", "speech_inference", "speech_drop"}
    events = [e for e in events if e["event"] in relevant]
    if len({(e["epoch"], e["revision"]) for e in events}) != 1:
        raise ValueError("select a single playback epoch and source revision")
    if len({e["generation"] for e in events if e["event"].startswith("translation_")}) > 1:
        raise ValueError("select a single translation generation")

    def rows(name):
        return [e for e in events if e["event"] == name]

    def inside(us):
        return start_us <= int(us) < end_us

    final = unique([e for e in rows("recognition") if e["stage"] == "final"], "speech_start_us")
    requests = unique(rows("translation_requested"), "ticket")
    # Native subtitle tracks and OCR have no acoustic onset. Exclude both the
    # request and its displayed reply from the speech deadline calculation.
    untimed = {ticket for ticket, req in requests.items() if req.get("speech_start_us") in ("", None)}
    if untimed:
        requests = {ticket: req for ticket, req in requests.items() if ticket not in untimed}
        events = [e for e in events if e["event"] != "subtitle_presented"
                  or e.get("translation_id") not in untimed]
    finished = unique(rows("translation_finished"), "ticket")
    submitted = unique(rows("translation_submission"), "ticket")
    traces = unique([e for e in rows("speech_inference") if e.get("cue_id")
                     and e["final_window"] == "1"], "cue_id")
    results = Counter()
    for ticket, request in requests.items():
        if inside(request["speech_start_us"]):
            outcome = finished.get(ticket, {}).get("outcome", "no_reply")
            results[submitted.get(ticket, {}).get("status", "no_submission")
                    if outcome == "returned" else outcome] += 1

    counts, late, seen = Counter(), [], set()
    trigger_leads, ready_leads = [], []
    def summary(values):
        return dict(n=len(values), minimum=round(min(values), 2),
                    median=round(median(values), 2), maximum=round(max(values), 2)) if values else None
    presented = rows("subtitle_presented")
    translated_onsets = {row["expected_us"] for row in presented if row.get("translation_id")}
    for output in presented:
        onset, ticket = output["expected_us"], output.get("translation_id", "")
        if not inside(onset) or (ticket, onset) in seen:
            continue
        seen.add((ticket, onset))
        if not ticket:
            # A temporary original followed by a translation is one cue, not
            # both a missing translation and a successful display.
            if onset not in translated_onsets:
                counts["source_only"] += 1
            continue
        error = int(output["clock_error_us"])
        shown = int(output["uptime_ns"])
        due = shown - error * 1000
        origin = final.get(onset)
        if origin:
            ready_leads.append((due-int(origin["ready_ns"]))/1e6)
            trace = traces.get(origin["cue_id"])
            if trace and int(trace["trigger_arrival_ns"]) > 0 and int(trace["trigger_us"]) > 0:
                # Project the triggering audio PTS onto the same rate-one clock.
                trigger_leads.append((due-int(trace["trigger_arrival_ns"]))/1e6 +
                                     (int(trace["trigger_us"])-int(onset))/1000)
        if abs(error) <= tolerance_us:
            counts["on_time"] += 1
            continue
        if error < 0:
            counts["early"] += 1
            continue
        deadline = due + tolerance_us * 1000
        request = requests[ticket]
        cue = final[request["speech_start_us"]]
        ready = int(cue["ready_ns"])
        sent = int(request["uptime_ns"])
        done = int(finished[ticket]["uptime_ns"])
        accepted = int(submitted[ticket]["uptime_ns"])
        if not ready <= sent <= done <= accepted <= shown:
            raise ValueError(f"inconsistent clocks for ticket {ticket}")
        stages = [(ready, "recognition"), (sent, "dispatch"), (done, "provider"),
                  (accepted, "validation"), (shown, "presentation")]
        stage = next(label for time, label in stages if time > deadline)
        counts[stage] += 1
        row = dict(ticket=ticket, onset_us=int(onset), first_late=stage,
                   error_ms=error / 1000, ready_lead_ms=(due-ready)/1e6,
                   dispatch_ms=(sent-ready)/1e6, service_ms=(done-sent)/1e6,
                   validation_ms=(accepted-done)/1e6, presentation_ms=(shown-accepted)/1e6)
        trace = traces.get(cue["cue_id"])
        if trace and int(trace["trigger_arrival_ns"]) > 0:
            row.update(trigger_lead_ms=(due-int(trace["trigger_arrival_ns"]))/1e6,
                       audio_queue_ms=int(trace["queue_us"])/1000,
                       inference_ms=int(trace["inference_us"])/1000)
        late.append(row)
    fields = sorted({key for row in late for key in row if key.endswith("_ms")})
    medians = {}
    for key in fields:
        values = [row[key] for row in late if key in row]
        medians[key] = dict(n=len(values), median=round(median(values), 2))
    # Detector windows may contain silence or music. Keep them separate from
    # confirmed, timed utterances that failed to reach the display.
    windows = [e for e in rows("speech_inference") if e.get("trigger_us")
               and int(e["trigger_us"]) > 0 and inside(e["trigger_us"])]
    decisions = {field: dict(Counter(e[field] for e in windows if e.get(field)))
                 for field in ("vad_reason", "gate_reason", "schedule", "attempts", "enhancement_model", "enhancement", "asr_grade", "rejection", "asr_reason")}
    reviews = [int(e["review_us"]) / 1000 for e in windows if int(e.get("review_us") or 0) > 0]
    enhancements = [int(e["enhancement_us"]) / 1000 for e in windows if int(e.get("enhancement_us") or 0) > 0]
    return dict(requests=dict(results), displays=dict(counts), late_medians=medians, late=late,
                requests_without_speech_onset=len(untimed),
                speech_windows=decisions, review_ms=summary(reviews), enhancement_ms=summary(enhancements),
                trigger_audio_lead_ms=summary(trigger_leads), final_ready_lead_ms=summary(ready_leads),
                coverage=coverage(events, final, requests, finished, submitted, start_us, end_us))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("session", type=Path)
    parser.add_argument("--start", type=float, required=True)
    parser.add_argument("--end", type=float, required=True)
    parser.add_argument("--tolerance-ms", type=int, default=80)
    args = parser.parse_args()
    data = json.loads(args.session.read_text(encoding="utf-8"))
    print(json.dumps(analyze(data if isinstance(data, list) else data["events"],
                             round(args.start * 1e6), round(args.end * 1e6),
                             args.tolerance_ms * 1000), indent=2))
