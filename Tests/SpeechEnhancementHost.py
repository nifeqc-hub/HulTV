"""Replay identical 20 ms packets through each local recognition configuration.

One JSON line per clip and mode, then per-mode summaries. Push time includes
all synchronous work but excludes loading models and the gap between packets.
Negative cases measure spurious final cues. A dropout is a whole speech clip
with no final text. WER/CER also count missing words within partial captions.
"""
import argparse
from array import array
from collections import Counter
import ctypes as c
import hashlib
import json
import math
from pathlib import Path
import random
import re
import time
import unicodedata
import wave

from SpeechPaceHost import ANCHOR_US, CATALOG, SAMPLES, pair


QUICK = ["en:clean", "es:0", "es:-6:auto", "ja:hum", "en:fast",
         "es:0:busy", "none:noise:auto", "none:tone"]
FULL = QUICK + ["none:silence", "none:noise", "ja:fast:busy", "fr:0:auto",
                "ja:-12", "es:-12", "es:hum:auto", "en:6", "en:fast-noise", "es:0:limited",
                "none:siren", "es:siren"] + [
    case for lang in CATALOG for case in (lang + ":clean", lang + ":-6") if case not in QUICK
]


# Paired regression suite for the score policy and the separate model
# comparison. Do not put multiple variants of one recording in separate
# calibration partitions.
CONFIDENCE = (
    "es:hum:auto ja:hum en:fast-noise fr:clean none:noise none:tone none:siren es:siren es:0 "
    "es:3 es:0:busy es:0:limited en:clean es:clean ja:clean zh-Hans:clean ko:clean it:clean "
    "de:clean en:fast es:fast:busy ja:fast:busy es:-6:auto en:0 zh-Hans:0 ja:0 en:9 "
    "es:9 ja:9 fr:9 es:-12 ja:-12 es:-9 zh-Hans:-6 ko:0 it:0 de:0 "
    "none:silence zh-Hans:9 ko:9 de:9 it:9 es:9:auto ja:9:auto en:fast:busy none:noise:auto "
    "es:hum:compact es:rumble:compact es:fan:auto:compact none:rumble:compact none:fan:compact"
).split()


def siren(i):
    # Same deterministic swept alarm and harmonics as Tests/YamnetHost.cpp.
    t = i * math.tau / 16000
    phase = 1080 * t + (380 / 1.5) * math.sin(t * 1.5)
    return .4 * math.sin(phase) + .06 * math.sin(2 * phase) + .02 * math.sin(3 * phase)


def fixture(case):
    """LANG:clean|fast|fast-noise|hum|rumble|fan|siren|SNR_DB[:auto][:limited|busy][:compact], or none:PROFILE."""
    label, profile, *flags = case.split(":")
    if set(flags) - {"auto", "busy", "limited", "compact"} or {"limited", "busy"} <= set(flags):
        raise ValueError(case)
    language = "auto" if "auto" in flags else ("en" if label == "none" else label.split("-")[0])
    backlog = 1300000 if "busy" in flags else 600000 if "limited" in flags else 0
    if label == "none":
        if profile not in ("silence", "tone", "noise", "siren", "fan", "rumble"):
            raise ValueError(case)
        reference, signal = "", array("h", [0]) * 128000
    else:
        fast = profile in ("fast", "fast-noise")
        clip = CATALOG[label]["complex" if fast else "simple"]
        reference = " ".join(turn["text"] for turn in clip["turns"])
        if fast:
            # Remove pair()'s one-second drain so it stays silent after mixing.
            signal = array("h", pair(label, 1.55)[:-32000])
            profile = "clean" if profile == "fast" else "0"
        else:
            with wave.open(str(SAMPLES / clip["audio"])) as stream:
                assert stream.getparams()[:3] == (1, 2, 16000)
                signal = array("h", stream.readframes(stream.getnframes()))
    if "compact" in flags:
        if profile not in ("rumble", "fan", "hum"):
            raise ValueError(case)
        # Preserve every reference word and reduce the trailing noise-only
        # padding. Short and long versions exercise different headroom.
        end_ms = clip["turns"][-1]["endMs"] + 100 if reference else 3200
        signal = signal[:end_ms * 16]
    if profile == "siren":
        # The same alarm alone, then quieter over dialogue. Keep the speech
        # intact while matching YamnetHost's first two classification patches.
        alarm = array("h", (round(32768 * siren(i)) for i in range(15600 if reference else 31200)))
        if reference:
            for i in range(clip["turns"][-1]["endMs"] * 16):
                signal[i] = min(32767, max(-32768, signal[i] + round(.1 * 32768 * siren(i))))
            alarm.extend(signal)
        signal = alarm
    elif profile not in ("clean", "silence"):
        # Same seeded, alternating-bandwidth interference in each arm.
        rng, noise, previous = random.Random(1849), [], 0.
        for i in range(len(signal)):
            if profile in ("hum", "tone"):
                phase = 2 * math.pi * (60 if profile == "hum" else 530) * i / 16000
                previous = math.sin(phase) + .45 * math.sin(2 * phase)
            elif profile in ("fan", "rumble"):
                # Synthetic steady interference; unlike the alternating-band
                # stress case, this noise floor persists through the whole turn.
                decay = .995 if profile == "rumble" else .64
                previous = previous * decay + math.sqrt(1 - decay**2) * rng.uniform(-1, 1)
            else:
                decay = .88 if (i // 4000) % 2 else .38
                previous = previous * decay + math.sqrt(1 - decay**2) * rng.uniform(-1, 1)
            noise.append(previous)

        def rms(x):
            return math.sqrt(sum(v * v for v in x) / len(x))

        target = .09 * 32768
        if reference:
            db = {"hum": -27, "rumble": -14, "fan": -3}.get(profile)
            if db is None:
                db = float(profile)
            target = rms(signal) * 10**(-db / 20)
        gain = target / rms(noise)
        mixed = [x + gain * n for x, n in zip(signal, noise)]
        scale = max(1., max(map(abs, mixed)) / 32767)
        signal = array("h", (round(s / scale) for s in mixed))
    signal.extend([0] * (16000 + (-len(signal) % 320)))
    return language, backlog, reference, bytearray(signal)


def error_counts(reference, actual, metric):
    def units(raw):
        text = unicodedata.normalize("NFKC", raw).casefold()
        if metric == "cer":
            return [char for char in text if char.isalnum()]
        return re.findall(r"[^\W_]+", text)

    ref, hyp = units(reference), units(actual)
    prev = list(range(len(hyp) + 1))
    for i, word in enumerate(ref, 1):
        row = [i]
        for j, candidate in enumerate(hyp, 1):
            row.append(min(row[-1] + 1, prev[j] + 1, prev[j - 1] + (word != candidate)))
        prev = row
    return prev[-1], len(ref)


P, S, I, L = c.c_void_p, c.c_char_p, c.c_int, c.c_int64


class Timing(c.Structure):
    # TVSpeechTiming in Speech/Recognizer.h
    _fields_ = ([(k, L) for k in "inference_us window_start_us trigger_us vad_us".split()]
                + [(k, I) for k in "final quiet_ms audio_context vad_skipped".split()]
                + [("vad_reason", S), ("asr_reason", S)]
                + [(k, I) for k in ("vad_peak_milli vad_run_frames vad_frames voiced_ms "
                                     "asr_no_speech_milli asr_confidence_milli").split()])


class Score(c.Structure):
    _fields_ = [(k, I) for k in (
        "content_tokens weak_tokens mean_milli geometric_milli units word_geometric_milli p20_milli "
        "aligned vad_hits max_stall grade accepted_segments rejected_segments worst_segment_milli"
    ).split()] + [("rejection", S)]


class Host:
    def __init__(self, args):
        self.args = args
        lib = c.CDLL(str(args.library.resolve()))

        def bind(name, result, *types):
            fn = getattr(lib, "tv_speech_" + name)
            fn.restype, fn.argtypes = result, types
            return fn

        self.open = bind("open_preset", P, S, S, I, I)
        self.close = bind("close", None, P)
        self.vad = bind("load_vad_file", I, P, S)
        self.preroll = bind("set_preroll", None, P, I)
        self.push = bind("push_traced", S, P, P, I, I, I, I, L, L, P, c.POINTER(Timing))
        self.schedule = bind("schedule", S, P)
        self.gate = bind("gate_reason", S, P)
        self.language = bind("language", S, P)
        self.attempts = bind("attempts", I, P)
        self.review = bind("review_us", L, P)
        # Allow running the baseline or Apple classifier with the older host.
        self.observe_enhancement = hasattr(lib, "tv_speech_enhancement")
        if self.observe_enhancement:
            self.reason = bind("enhancement", S, P)
            self.enhance_us = bind("enhancement_us", L, P)
        self.has_deep = hasattr(lib, "tv_speech_cue_grade")
        if self.has_deep:
            self.deep = bind("prepare_deep_filter", I, P, I)
            self.model = bind("enhancement_model", S, P)
            self.score = bind("score", Score, P)
            self.grade = bind("cue_grade", I, P)
        self.classifier = bind("set_classifier", None, P, P)
        if args.classifier:
            self.classify = c.CDLL(str(args.classifier.resolve())).reviewCurrentWindow
        if args.yamnet:
            self.yamnet = bind("load_yamnet_file", I, P, S)
        if args.gtcrn:
            self.gtcrn = bind("load_gtcrn_file", I, P, S)
            if not self.observe_enhancement:
                raise RuntimeError("Missing GTCRN diagnostics")

    def run(self, mode, language, backlog, pcm):
        start = time.monotonic_ns()
        handle = self.open(bytes(self.args.model), language.encode(), 1, self.args.preset)
        if not handle:
            raise RuntimeError("Whisper model failed to load")
        try:
            if not self.vad(handle, bytes(self.args.vad)):
                raise RuntimeError("Silero model failed to load")
            self.preroll(handle, 10000)
            if mode in ("event", "both", "adaptive"):
                if self.args.yamnet:
                    if self.yamnet(handle, bytes(self.args.yamnet)) != 1:
                        raise RuntimeError("YAMNet model failed to load")
                else:
                    self.classifier(handle, self.classify)
            if mode in ("gtcrn", "both", "adaptive") and self.gtcrn(handle, bytes(self.args.gtcrn)) != 1:
                raise RuntimeError("GTCRN model failed to load")
            if mode == "adaptive" and (not self.has_deep or not self.deep(handle, 1)):
                raise RuntimeError("DeepFilterNet 3 failed to load")
            load_ms = (time.monotonic_ns() - start) // 1000000
            return self.replay(handle, pcm, backlog, load_ms)
        finally:
            self.close(handle)

    def replay(self, handle, pcm, backlog, load_ms):
        span = (L * 4)()
        addr = c.addressof(c.c_char.from_buffer(pcm))
        cues, events = [], []
        push_ns = vad_us = asr_us = review_us = enhancement_us = 0
        for offset in range(0, len(pcm), 640):
            pts = ANCHOR_US + offset * 1000 // 32
            timing = Timing()
            start = time.monotonic_ns()
            text = self.push(handle, addr + offset, 320, 16000, 1, 0, pts, backlog, span, c.byref(timing))
            push_ns += time.monotonic_ns() - start
            vad_us += timing.vad_us
            asr_us += timing.inference_us
            review = self.review(handle)
            review_us += review
            enhanced = self.enhance_us(handle) if self.observe_enhancement else 0
            enhancement_us += enhanced
            trigger_ms = (pts + 20000 - ANCHOR_US) // 1000
            if timing.asr_reason or timing.vad_reason or review or enhanced:
                plan = (self.schedule(handle) or b"").decode()
                attempts = self.attempts(handle)
                reason = self.reason(handle) if self.observe_enhancement else None
                model = (self.model(handle) or b"").decode() if self.has_deep else ""
                score = self.score(handle) if self.has_deep else Score()
                if self.has_deep and enhanced:
                    assert model in ("gtcrn", "deepfilternet3"), "Unattributed enhancement"
                assert attempts <= 2, "More than one retry"
                if backlog >= 1200000:
                    assert not (review or enhanced), "Ran optional inference despite heavy backlog"
                if backlog or plan.startswith("fast"):
                    assert not enhanced, "Ran optional enhancement under load"
                    assert attempts <= 1, "Ran extra recognition under load"
                events.append(dict(trigger_ms=trigger_ms, plan=plan, attempts=attempts,
                                   gate=(self.gate(handle) or b"").decode(), review_us=review,
                                   enhancement_model=model, confidence=timing.asr_confidence_milli,
                                   content_mean=score.mean_milli, geometric=score.geometric_milli,
                                   content_tokens=score.content_tokens, weak_tokens=score.weak_tokens,
                                   word_geo=score.word_geometric_milli, p20=score.p20_milli,
                                   aligned=score.aligned, vad_hits=score.vad_hits, grade=score.grade,
                                   rejection=(score.rejection or b"").decode(),
                                   no_speech=timing.asr_no_speech_milli,
                                   vad_peak=timing.vad_peak_milli, vad_run=timing.vad_run_frames,
                                   enhancement=(reason or b"").decode(), enhancement_us=enhanced,
                                   vad=(timing.vad_reason or b"").decode(),
                                   asr=(timing.asr_reason or b"").decode()))
            if text and span[3]:
                assert ANCHOR_US <= span[0] < span[1] <= pts + 20000
                assert not cues or span[0] >= cues[-1]["end_us"], "Overlapping published cues"
                grade = self.grade(handle) if self.has_deep else 0
                if self.has_deep:
                    assert grade in (1, 2), "Unreliable cue published"
                cues.append(dict(grade=grade, start_us=span[0], end_us=span[1], trigger_ms=trigger_ms,
                                 language=self.language(handle).decode(), text=text.decode()))
        return dict(load_ms=load_ms, push_ms=round(push_ns / 1e6, 3), review_ms=review_us / 1000,
                    enhancement_ms=enhancement_us / 1000, vad_ms=vad_us / 1000, asr_ms=asr_us / 1000,
                    events=events, cues=cues)


def summary(mode, rows):
    result = dict(summary=mode, classifier=rows[0]["classifier"],
                  clips=len(rows), dropouts=sum(r["dropout"] for r in rows),
                  negatives=sum(not r["units"] for r in rows),
                  false_cues=sum(r["false_cues"] for r in rows))
    for field in ("audio_ms", "push_ms", "vad_ms", "review_ms", "enhancement_ms", "asr_ms"):
        result[field] = round(sum(r[field] for r in rows), 3)
    for key in ("plan", "gate", "enhancement", "enhancement_model"):
        result[key] = Counter(e[key] for r in rows for e in r["events"] if e.get(key))
    result["rtf"] = round(result["push_ms"] / result["audio_ms"], 4)
    for metric in ("wer", "cer"):
        subset = [r for r in rows if r["metric"] == metric]
        if subset:
            errors = sum(r["errors"] for r in subset)
            units = sum(r["units"] for r in subset)
            result[metric] = dict(errors=errors, units=units, rate=round(errors / units, 4))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("model", type=Path)
    parser.add_argument("vad", type=Path)
    classifier = parser.add_mutually_exclusive_group()
    classifier.add_argument("--classifier", type=Path, help="Host library exporting reviewCurrentWindow")
    classifier.add_argument("--yamnet", type=Path, help="YAMNet ONNX model")
    parser.add_argument("--gtcrn", type=Path, help="GTCRN model")
    parser.add_argument("--preset", type=int, default=0, help="Whisper DTW preset: 0=base, 1=small, 2=large-v3-turbo")
    parser.add_argument("--modes", nargs="+", choices=("baseline", "event", "gtcrn", "both", "adaptive"),
                        default=["baseline", "both"])
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--quick", action="store_true", help="Small multilingual subset")
    selection.add_argument("--confidence", action="store_true", help="46 score cases and five noise controls")
    selection.add_argument("--cases", nargs="+", help=fixture.__doc__)
    args = parser.parse_args()
    if set(args.modes) & {"event", "both", "adaptive"} and not (args.classifier or args.yamnet):
        parser.error("Choose --classifier or --yamnet for event classification")
    if set(args.modes) & {"gtcrn", "both", "adaptive"} and not args.gtcrn:
        parser.error("Provide --gtcrn for enhancement")
    host = Host(args)
    results = {mode: [] for mode in args.modes}
    suite = QUICK if args.quick else CONFIDENCE if args.confidence else FULL
    for case in args.cases or suite:
        language, backlog, reference, pcm = fixture(case)
        metric = "cer" if case.split(":")[0] in ("ja", "zh-Hans", "ko") else "wer"
        for mode, rows in results.items():
            row = host.run(mode, language, backlog, pcm)
            if mode not in ("event", "both", "adaptive"):
                assert not row["review_ms"], "Classifier active in control"
            if mode not in ("gtcrn", "both", "adaptive"):
                assert not row["enhancement_ms"], "Enhancement active in control"
            if mode != "adaptive":
                assert all(e["enhancement_model"] != "deepfilternet3" for e in row["events"])
            actual = " ".join(c["text"] for c in row["cues"])
            errors, units = error_counts(reference, actual, metric)
            classifier = "yamnet" if args.yamnet else "soundanalysis"
            row.update(case=case, mode=mode, language=language, backlog_us=backlog, audio_ms=len(pcm) // 32,
                       classifier=classifier if mode in ("event", "both", "adaptive") else None,
                       pcm_sha256=hashlib.sha256(pcm).hexdigest(), reference=reference,
                       metric=metric if units else None, errors=errors, units=units,
                       dropout=bool(units and not actual), false_cues=0 if units else len(row["cues"]))
            rows.append(row)
            print(json.dumps(row, ensure_ascii=False), flush=True)
    for mode, rows in results.items():
        print(json.dumps(summary(mode, rows)), flush=True)


if __name__ == "__main__":
    main()
