#!/usr/bin/env python3
"""Freeze model-independent ASR input windows from PCM voice activity."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
import wave
from pathlib import Path

RATE = 16_000
SAMPLES_PER_MS = RATE // 1_000
MIN_NATURAL_PAUSE_MS = 640
MIN_SHORT_PAUSE_MS = 160
SHORT_PAUSE_LOOKBACK_MS = 800
MIN_PREFIX_MS = 1_200
PREROLL_MS = 120


def sample_time(ms):
    return ms * SAMPLES_PER_MS


def plan(regions, frames, maximum_ms):
    if maximum_ms < MIN_PREFIX_MS:
        raise ValueError("The window must admit the minimum prefix")
    cursor = 0
    index = 0
    while index < len(regions):
        first, _ = regions[index]
        start = max(cursor, first - sample_time(PREROLL_MS))
        if start >= frames:
            break
        deadline = min(frames, start + sample_time(maximum_ms))
        boundary = None
        short = None
        for j in range(index, len(regions)):
            _, voiced_end = regions[j]
            if voiced_end >= deadline:
                break
            upcoming = regions[j+1][0] if j+1 < len(regions) else frames
            if upcoming - voiced_end >= sample_time(MIN_NATURAL_PAUSE_MS):
                confirmed = voiced_end + sample_time(MIN_NATURAL_PAUSE_MS)
                if confirmed <= deadline:
                    boundary = (voiced_end, confirmed, "pause")
                    break
            if upcoming <= deadline and upcoming - voiced_end >= sample_time(MIN_SHORT_PAUSE_MS):
                cut = (voiced_end + upcoming) // 2
                if cut - start >= sample_time(MIN_PREFIX_MS) and deadline - cut <= sample_time(SHORT_PAUSE_LOOKBACK_MS):
                    short = cut
        if boundary is None:
            if short is not None:
                boundary = (short, deadline, "short_pause")
            else:
                boundary = (deadline, deadline, "end_of_input" if deadline == frames else "window_limit")
        end, ready, reason = boundary
        yield {
            "start_sample": start, "end_sample": end, "available_sample": ready,
            "reason": reason, "continues": reason in ("window_limit", "short_pause"),
        }
        cursor = end
        while index < len(regions) and regions[index][1] <= cursor:
            index += 1


def detect_regions(raw, executable, weights):
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "input.wav"
        with wave.open(str(path), "wb") as audio:
            audio.setparams((1, 2, RATE, 0, "NONE", "not compressed"))
            audio.writeframes(raw)
        result = subprocess.run(
            [str(executable), "-f", str(path), "-vm", str(weights), "-t", "2",
             "-vp", "0", "-vo", "0", "-np"],
            capture_output=True, text=True, check=True,
        )
    return [(round(float(a) * RATE / 100), round(float(b) * RATE / 100))
            for a, b in re.findall(r"start = ([\d.]+), end = ([\d.]+)", result.stdout)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vad", required=True, type=Path)
    parser.add_argument("--weights", required=True, type=Path)
    parser.add_argument("--maximum-ms", required=True, type=int)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("sources", type=Path, nargs="+")
    options = parser.parse_args()
    sources = []
    for source in options.sources:
        raw = source.read_bytes()
        if len(raw) % 2:
            raise ValueError(f"Truncated signed 16-bit PCM: {source}")
        regions = detect_regions(raw, options.vad, options.weights)
        sources.append({
            "path": str(source.resolve()), "sha256": hashlib.sha256(raw).hexdigest(),
            "frames": len(raw)//2, "regions": regions,
            "windows": list(plan(regions, len(raw)//2, options.maximum_ms)),
        })
    out = {
        "sample_rate": RATE, "maximum_ms": options.maximum_ms,
        "vad_sha256": hashlib.sha256(options.weights.read_bytes()).hexdigest(),
        "sources": sources,
    }
    options.output.write_text(json.dumps(out, indent=2, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    main()
