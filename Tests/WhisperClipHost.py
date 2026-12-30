"""Compare local Whisper weights on complete identical 16 kHz clips."""
import argparse
import ctypes as c
import hashlib
import json
from pathlib import Path
import time

from SpeechEnhancementHost import CONFIDENCE, error_counts, fixture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("probe", type=Path)
    parser.add_argument("model", type=Path)
    parser.add_argument("--layers", type=int, choices=[4, 32], required=True)
    parser.add_argument("--cpu", action="store_true")
    parser.add_argument("--cases", nargs="+", default=CONFIDENCE)
    args = parser.parse_args()
    lib = c.CDLL(str(args.probe.resolve()))
    ptr, string, integer = c.c_void_p, c.c_char_p, c.c_int
    lib.clip_open.argtypes, lib.clip_open.restype = (string, integer, c.c_bool), ptr
    lib.clip_decode.argtypes = (ptr, ptr, integer, string, c.POINTER(c.c_float), c.POINTER(string))
    lib.clip_decode.restype = string
    lib.clip_close.argtypes, lib.clip_close.restype = (ptr,), None
    ctx = lib.clip_open(bytes(args.model), args.layers, not args.cpu)
    if not ctx:
        raise RuntimeError("Failed to load a model of the expected dimensions")
    try:
        # Warm the backend on separate input. No text or decoder prompt is carried.
        for case in [None, *args.cases]:
            language, _, ref, pcm = fixture(case or "en:clean")
            audio = (c.c_int16 * (len(pcm) // 2)).from_buffer(pcm)
            no_speech, lang = c.c_float(), string()
            start = time.perf_counter_ns()
            out = lib.clip_decode(ctx, audio, len(audio), language.encode(),
                                  c.byref(no_speech), c.byref(lang))
            ms = (time.perf_counter_ns() - start) / 1e6
            if out is None:
                raise RuntimeError(f"Decode failed: {case}")
            if case is None:
                continue
            actual = out.decode("utf-8", errors="replace").strip()
            metric = "cer" if case.split(":")[0] in ("ja", "zh-Hans", "ko") else "wer"
            errors, units = error_counts(ref, actual, metric)
            print(json.dumps(dict(case=case, language=language, model=args.model.name,
                                  pcm_sha256=hashlib.sha256(pcm).hexdigest(),
                                  audio_ms=len(pcm) // 32, asr_ms=round(ms, 3),
                                  detected=lang.value.decode() if lang.value else None,
                                  no_speech=round(no_speech.value, 5), actual=actual,
                                  errors=errors, units=units, metric=metric if units else None,
                                  dropout=bool(units and not actual),
                                  false_cues=int(not units and bool(actual))),
                             ensure_ascii=False), flush=True)
    finally:
        lib.clip_close(ctx)


if __name__ == "__main__":
    main()
