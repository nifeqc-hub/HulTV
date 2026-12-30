#!/usr/bin/env python3
"""Evaluate caption reliability offline, with one scalar temperature per model.

    python3 -B scripts/caption_calibration.py fit.ndjson eval.ndjson
    python3 -B scripts/caption_calibration.py - --bins 10 --thresholds .35 .4 .55

Supply one or more UTF-8 NDJSON files, or "-" for stdin. Each row needs
model (use the exact model variant and weight digest), split ("fit" or
"eval"), group (original recording ID), score (0..1), correct (boolean)
and grade ("A" through "D"). Keep every augmentation, replay and model
of an original recording in the same split. Other fields are ignored.

Each row has equal weight. A row is kept when its score >= the threshold.
The JSON report gives raw counts, Brier loss and equal-width binary ECE,
plus held-out results for sigmoid(logit(score) / T) where supported.
Only the scalar transform clips scores to [1e-6, 1-1e-6] for finite logits.
It uses no vocabulary logits. T minimizes binary log loss on fit rows only.

Minimum support per model is 100 rows from 5 recordings for fit and 50 rows
from 3 recordings for eval, each with at least 10 correct and 10 incorrect.
These are reporting safeguards. A raw_only report gives no fitted values.
Thresholds are descriptive. The script neither selects a threshold on eval
nor writes settings, labels or caption text back to the application.
"""
import argparse
from bisect import bisect_left
from collections import defaultdict
from contextlib import nullcontext
import json
import math
import sys
from typing import NamedTuple


MINIMUM = {"fit": (100, 5), "eval": (50, 3)}
MIN_CLASS = 10
THRESHOLDS = tuple(i / 20 for i in range(21))


class Observation(NamedTuple):
    group: str
    score: float
    correct: bool
    grade: str


def read_rows(paths):
    models = defaultdict(lambda: {"fit": [], "eval": []})
    splits = {}
    for path in paths:
        with (nullcontext(sys.stdin) if path == "-" else open(path, encoding="utf-8-sig")) as stream:
            for line_no, line in enumerate(stream, 1):
                if not line.strip():
                    continue
                where = f"{path}:{line_no}"
                try:
                    row = json.loads(line)
                except json.JSONDecodeError as exc:
                    raise ValueError(f"{where} invalid JSON") from exc
                if not isinstance(row, dict):
                    raise ValueError(f"{where} expected an object")
                for key in ("model", "group"):
                    if not isinstance(row.get(key), str) or not row[key].strip():
                        raise ValueError(f"{where} invalid {key}")
                group, model = row["group"].strip(), row["model"].strip()
                split, score = row.get("split"), row.get("score")
                if split not in ("fit", "eval"):
                    raise ValueError(f"{where} invalid split")
                if type(score) not in (int, float) or not 0 <= score <= 1:
                    raise ValueError(f"{where} invalid score")
                if type(row.get("correct")) is not bool:
                    raise ValueError(f"{where} invalid correct label")
                if row.get("grade") not in ("A", "B", "C", "D"):
                    raise ValueError(f"{where} invalid grade")
                if splits.setdefault(group, split) != split:
                    raise ValueError(f"{where} recording group occurs in both fit and eval")
                models[model][split].append(Observation(group, float(score), row["correct"], row["grade"]))
    if not models:
        raise ValueError("no observations")
    return models


def logit(score):
    p = min(1 - 1e-6, max(1e-6, score))
    return math.log(p) - math.log1p(-p)


def sigmoid(x):
    e = math.exp(-abs(x))
    return 1 / (1 + e) if x >= 0 else e / (1 + e)


def fit_temperature(rows):
    # Binary log loss is convex in inverse temperature. Its derivative
    # increases monotonically. Refuse both boundary-only solutions (T=0
    # and T=infinity) instead of reporting an arbitrary clipped optimum.
    margins = [logit(r.score) * (1 if r.correct else -1) for r in rows]

    def slope(beta):
        return math.fsum(-z * sigmoid(-beta * z) for z in margins)

    if all(z >= 0 for z in margins) or slope(0) >= 0:
        return None
    lo, hi = 0., 1.
    while slope(hi) < 0:
        hi *= 2
    for _ in range(64):
        mid = (lo + hi) / 2
        if slope(mid) < 0:
            lo = mid
        else:
            hi = mid
    return 1 / hi


def metrics(rows, bins, thresholds):
    # Last bin includes exactly 1.0. Summing signed errors within each
    # bin and then taking absolute values accounts for unequal bin sizes.
    errors = [0.] * bins
    for row in rows:
        errors[min(bins - 1, int(row.score * bins))] += row.score - row.correct
    good = sorted(r.score for r in rows if r.correct)
    bad = sorted(r.score for r in rows if not r.correct)
    scan = []
    for threshold in thresholds:
        lost, rejected = bisect_left(good, threshold), bisect_left(bad, threshold)
        scan.append(dict(threshold=threshold, kept_correct=len(good) - lost,
                         kept_incorrect=len(bad) - rejected, dropped_correct=lost,
                         dropped_incorrect=rejected))
    return dict(ece=math.fsum(map(abs, errors)) / len(rows),
                brier=math.fsum((r.score - r.correct) ** 2 for r in rows) / len(rows),
                thresholds=scan)


def counts(rows):
    correct = sum(r.correct for r in rows)
    return dict(n=len(rows), groups=len({r.group for r in rows}),
                correct=correct, incorrect=len(rows) - correct)


def report(splits, bins, thresholds):
    result = dict(status="raw_only", reasons=[])
    for split, (minimum_rows, minimum_groups) in MINIMUM.items():
        rows = splits[split]
        data = result[split] = counts(rows)
        if not rows:
            result["reasons"].append(f"missing_{split}")
            continue
        data["raw"] = metrics(rows, bins, thresholds)
        data["grades"] = {grade: counts([r for r in rows if r.grade == grade]) for grade in "ABCD"}
        if data["n"] < minimum_rows:
            result["reasons"].append(f"too_few_{split}_rows")
        if data["groups"] < minimum_groups:
            result["reasons"].append(f"too_few_{split}_groups")
        if min(data["correct"], data["incorrect"]) < MIN_CLASS:
            result["reasons"].append(f"too_few_{split}_examples_per_class")
    if result["reasons"]:
        return result
    temperature = fit_temperature(splits["fit"])
    if temperature is None:
        result["reasons"].append("no_finite_positive_optimum")
        return result
    adjusted = [r._replace(score=sigmoid(logit(r.score) / temperature)) for r in splits["eval"]]
    result.update(status="evaluated", temperature=temperature)
    result["eval"]["calibrated"] = metrics(adjusted, bins, thresholds)
    return result


def analyze(paths, bins=10, thresholds=THRESHOLDS):
    if not 1 <= bins <= 1000:
        raise ValueError("bins must be between 1 and 1000")
    if not thresholds or any(not 0 <= t <= 1 for t in thresholds):
        raise ValueError("thresholds must be in [0, 1]")
    models = read_rows(paths)
    return dict(bins=bins, models={name: report(models[name], bins, thresholds) for name in sorted(models)})


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", nargs="+", help="NDJSON input or - for stdin")
    parser.add_argument("--thresholds", type=float, nargs="+", default=THRESHOLDS)
    parser.add_argument("--bins", type=int, default=10)
    args = parser.parse_args()
    try:
        output = analyze(args.paths, args.bins, args.thresholds)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    print(json.dumps(output, allow_nan=False, ensure_ascii=False))


if __name__ == "__main__":
    main()
