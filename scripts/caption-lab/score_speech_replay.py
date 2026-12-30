#!/usr/bin/env python3
"""Compare final ASR text in one NewsQA session with id,pts,source reference rows.

Counts are textual differences. They do not measure semantic completeness or
translation quality. Use references aligned to the same media timeline. Deletion
locations come from one global alignment without timestamps. Repeated words
can make them disagree with the separate time-bounded phrase matches.
"""
from __future__ import annotations

import argparse
import csv
import json
import re
import unicodedata
from collections import Counter
from pathlib import Path


def units(text, language, reference=False):
    text = unicodedata.normalize("NFKC", text).replace("’", "'")
    if reference and language == "en":
        text = re.sub(r"\[[^\]]+\]|[A-Z ]+?(?: \(VOICEOVER\))?: ", " ", text)
    text = text.lower()
    if language == "ja":
        return [c for c in text if c.isalnum()]
    return re.findall("[a-z0-9]+(?:'[a-z]+)?", text)


def edit_counts(gold, heard, owners):
    """Levenshtein costs with ties broken by fewer substitutions, then insertions."""
    n, m = len(gold), len(heard)
    # Pack (total, substitutions, insertions) in one integer. Store one byte
    # per cell for tracing missing reference units back to their row IDs.
    radix = n + m + 1
    delete = radix * radix
    insert, change = delete + 1, delete + radix
    prev = [i * insert for i in range(m + 1)]
    trace = [bytearray([1]) * (m + 1)]
    for i, word in enumerate(gold, 1):
        row = [i * delete]
        step = bytearray(m + 1)
        step[0] = 2
        for j, candidate in enumerate(heard, 1):
            score = prev[j - 1]
            if word != candidate:
                score += change
                if row[-1] + insert < score:
                    score = row[-1] + insert
                    step[j] = 1
                if prev[j] + delete < score:
                    score = prev[j] + delete
                    step[j] = 2
            row.append(score)
        trace.append(step)
        prev = row
    lost = Counter()
    i, j = n, m
    while i or j:
        step = trace[i][j]
        if step == 2:
            lost[owners[i - 1]] += 1
        i -= step != 1
        j -= step != 2
    total, remainder = divmod(prev[-1], delete)
    substitutions, insertions = divmod(remainder, radix)
    return dict(edits=total, substitutions=substitutions, insertions=insertions,
                deletions=sum(lost.values()), candidate_deletions_by_row=dict(lost.most_common()))


def phrase_hits(ref, heard, spans, end, tolerance, max_lag, max_gap):
    """Match reference substrings once, in order. Extra words outside a hit are allowed."""
    paths = {0: []}
    for i, (key, start, phrase) in enumerate(ref):
        stop = ref[i + 1][1] if i + 1 < len(ref) else end
        old = paths.copy()
        for a in range(len(heard) - len(phrase) + 1):
            b = a + len(phrase)
            if (spans[a][1] < start - tolerance or spans[a][0] > start + max_lag
                    or spans[b - 1][0] > stop + tolerance):
                continue
            if heard[a:b] != phrase:
                continue
            if any(spans[j][0] - spans[j - 1][1] > max_gap for j in range(a + 1, b)):
                continue
            best = max((path for offset, path in old.items() if offset <= a), key=len)
            if len(best) + 1 > len(paths.get(b, [])):
                paths[b] = best + [(key, spans[a][2] != spans[b - 1][2])]
    return max(paths.values(), key=len)


def score(args):
    with args.reference.open(encoding="utf-8-sig", newline="") as f:
        ref = [(r["id"], float(r["pts"]), units(r["source"], args.language, reference=True))
               for r in csv.DictReader(f) if args.start <= float(r["pts"]) < args.end]
    if not ref or any(not words for _, _, words in ref):
        raise ValueError("Reference must have nonempty speech in the scoring interval")
    if any(a[1] > b[1] for a, b in zip(ref, ref[1:])) or len({r[0] for r in ref}) != len(ref):
        raise ValueError("Reference needs chronological rows with distinct IDs")
    events = json.loads(args.session.read_text(encoding="utf-8"))
    cues = [e for e in events if e["event"] == "recognition" and e["stage"] == "final"
            and args.start <= int(e["speech_start_us"]) / 1e6 < args.end]
    if len({(e["epoch"], e["revision"]) for e in cues}) > 1 or any(e["language"] != args.language for e in cues):
        raise ValueError("Score one language, epoch and source revision at a time")
    if len({e["cue_id"] for e in cues}) != len(cues):
        raise ValueError("Ambiguous duplicate final cue, check revisions")
    gold = [w for _, _, words in ref for w in words]
    owners = [key for key, _, words in ref for _ in words]
    heard, spans = [], []
    for e in sorted(cues, key=lambda c: int(c["speech_start_us"])):
        words = units(e["text"], args.language)
        heard.extend(words)
        spans.extend([(int(e["speech_start_us"]) / 1e6, int(e["speech_end_us"]) / 1e6,
                       e["cue_id"])] * len(words))
    counts = edit_counts(gold, heard, owners)
    matches = phrase_hits(ref, heard, spans, args.end, args.tolerance, args.max_lag, args.max_gap)
    return dict(language=args.language, final_cues=len(cues), reference_units=len(gold),
                heard_units=len(heard), **counts, error_rate=counts["edits"] / len(gold),
                reference_rows=len(ref), exact_phrase_hits=len(matches),
                single_cue=[k for k, split in matches if not split],
                multi_cue=[k for k, split in matches if split])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("language", choices=["en", "ja"])
    parser.add_argument("reference", type=Path)
    parser.add_argument("session", type=Path)
    parser.add_argument("--start", type=float, default=29.4, help="inclusive media seconds")
    parser.add_argument("--end", type=float, default=629.4, help="exclusive media seconds")
    parser.add_argument("--tolerance", type=float, default=2.0, help="row matching slack in seconds")
    parser.add_argument("--max-lag", type=float, default=8.0, help="latest first cue relative to row start")
    parser.add_argument("--max-gap", type=float, default=8.0, help="maximum gap between cues in seconds")
    args = parser.parse_args()
    if min(args.tolerance, args.max_lag, args.max_gap) < 0 or args.start >= args.end:
        parser.error("Expected nonnegative time limits and increasing media bounds")
    print(json.dumps(score(args), ensure_ascii=False, indent=2))
