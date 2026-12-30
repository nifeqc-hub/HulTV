"""Replay two contiguous turns against a local host build of Speech/Recognizer.cpp."""
import argparse
import ctypes as c
import json
import re
import unicodedata
from pathlib import Path
import subprocess
import wave

SAMPLES = Path(__file__).resolve().parents[1] / "Speech/Diagnostics"
CATALOG = json.loads((SAMPLES / "Samples.json").read_text())
ANCHOR_US = 1_000_000


def pair(language, tempo):
    source = CATALOG[language]["complex"]
    pcm = bytearray(3200)  # 100 ms lead at 16 kHz, signed 16-bit mono
    with wave.open(str(SAMPLES / source["audio"])) as stream:
        assert (stream.getframerate(), stream.getsampwidth(), stream.getnchannels()) == (16000, 2, 1)
        for n, turn in enumerate(source["turns"]):
            if n:
                pcm.extend(bytes(80 * 32))
            stream.setpos(turn["startMs"] * 16)
            raw = stream.readframes((turn["endMs"] - turn["startMs"]) * 16)
            pcm.extend(subprocess.run([
                "ffmpeg", "-v", "error", "-nostdin", "-f", "s16le", "-ar", "16000", "-ac", "1",
                "-i", "pipe:0", "-af", f"atempo={tempo}", "-f", "s16le", "pipe:1"
            ], input=raw, stdout=subprocess.PIPE, check=True).stdout)
    pcm.extend(bytes(32000 + (-len(pcm) % 640)))
    return pcm


def replay(lib, model, vad, pcm, language, backlog, preset=0):
    ptr, string, integer, long = c.c_void_p, c.c_char_p, c.c_int, c.c_int64

    def bind(name, result, *inputs):
        fn = getattr(lib, "tv_speech_" + name)
        fn.restype, fn.argtypes = result, inputs
        return fn

    open_model = bind("open_preset", ptr, string, string, integer, integer)
    close = bind("close", None, ptr)
    load_vad = bind("load_vad_file", integer, ptr, string)
    preroll = bind("set_preroll", None, ptr, integer)
    push = bind("push", string, ptr, ptr, integer, integer, integer, integer, long, long, ptr)
    attempts = bind("attempts", integer, ptr)
    schedule = bind("schedule", string, ptr)
    handle = open_model(bytes(model), language.encode(), 1, preset)
    if not handle:
        raise RuntimeError("Whisper model failed to load")
    cues = []
    try:
        if not load_vad(handle, bytes(vad)):
            raise RuntimeError("Silero model failed to load")
        preroll(handle, 10000)
        span = (long * 4)()
        base = c.addressof(c.c_char.from_buffer(pcm))
        for pos in range(0, len(pcm), 640):
            pts = ANCHOR_US + pos * 1000 // 32
            text = push(handle, base + pos, 320, 16000, 1, 0, pts, backlog, span)
            plan = (schedule(handle) or b"").decode()
            if backlog or plan.startswith("fast"):
                assert attempts(handle) <= 1, "Unexpected retry under pressure"
            if text:
                assert ANCHOR_US <= span[0] < span[1] <= pts + 20000
                assert not cues or span[0] >= cues[-1]["end_us"], "Replayed a published interval"
                cues.append(dict(trigger_ms=(pts + 20000 - ANCHOR_US) // 1000, plan=plan,
                                 start_us=span[0], end_us=span[1], text=text.decode()))
    finally:
        close(handle)
    return cues


def check_turns(language, cues):
    # A transcript can have accurate endpoints but omit the beginning of
    # the next speaker's sentence. Look for words unique to each opening.
    def units(raw):
        text = unicodedata.normalize("NFKC", raw).casefold()
        if language == "ja":
            return [ch for ch in text if ch.isalnum()]
        return [word for word in re.findall(r"[^\W_]+", text) if len(word) >= 4]

    turns = [units(turn["text"]) for turn in CATALOG[language]["complex"]["turns"]]
    found = set(units(" ".join(cue["text"] for cue in cues)))
    for n, turn in enumerate(turns):
        anchors = set(turn[:(len(turn) + 1) // 2]) - set(turns[1 - n])
        if len(anchors & found) < 2:
            raise AssertionError(f"Missing opening of turn {n + 1}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("library", type=Path)
    parser.add_argument("model", type=Path)
    parser.add_argument("vad", type=Path)
    parser.add_argument("--preset", type=int, choices=[0, 1, 2], default=0, help="0=base, 1=small, 2=large-v3-turbo")
    parser.add_argument("--languages", nargs="+", choices=["en", "es", "ja"], default=["en", "es", "ja"])
    args = parser.parse_args()
    lib = c.CDLL(str(args.library.resolve()))
    for lang in args.languages:
        for tempo in [1.35, 1.55]:
            pcm = pair(lang, tempo)
            for backlog in [0, 1300000]:
                cues = replay(lib, args.model, args.vad, pcm, lang, backlog, args.preset)
                print(json.dumps(dict(language=lang, tempo=tempo, backlog_us=backlog, cues=cues),
                                 ensure_ascii=False), flush=True)
                assert len(cues) >= 2 and cues[0]["trigger_ms"] < 8000, "Missing or delayed turn"
                check_turns(lang, cues)


if __name__ == "__main__":
    main()
