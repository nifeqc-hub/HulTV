"""Build the shared caption fixture from a pinned FLEURS revision (CC BY 4.0)."""
import array
import csv
import io
import json
import random
import subprocess
import tarfile
import wave
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.request import Request, urlopen

REVISION = "70bb2e84b976b7e960aa89f1c648e09c59f894dd"
BASE = f"https://huggingface.co/datasets/google/fleurs/resolve/{REVISION}/data"
CONFIGS = {"zh-Hans": "cmn_hans_cn", "en": "en_us", "ja": "ja_jp", "es": "es_419",
           "ko": "ko_kr", "de": "de_de", "fr": "fr_fr", "it": "it_it"}
RATE = 16000
OUT = Path(__file__).resolve().parents[2] / "Speech" / "Diagnostics"


def fetch(url):
    return urlopen(Request(url, headers={"User-Agent": "IPTV caption fixture preparation"}), timeout=60)


def pcm_for_timed_fixture(source):
    raw = subprocess.check_output(["ffmpeg", "-v", "error", "-i", "pipe:0",
                                   "-f", "s16le", "-ac", "1", "-ar", str(RATE), "-"],
                                  input=source)
    pcm = array.array("h", raw)
    if len(pcm) < RATE * 2:
        raise ValueError("Recording too short for its reference")
    level = sorted(abs(sample) for sample in pcm)[len(pcm) * 95 // 100]
    if level < 8:
        raise ValueError("Missing voice")
    threshold = max(10, int(level * 0.06))
    audible = [i for i, sample in enumerate(pcm) if abs(sample) >= threshold]
    if not audible or audible[-1] - audible[0] < RATE * 2:
        raise ValueError("Incomplete voice")
    gain = min(40, 5200 / level)
    return array.array("h", (max(-32768, min(32767, int(value * gain)))
                            for value in pcm[max(0, audible[0] - 320):audible[-1] + 321]))


def select_recordings(config, split):
    url = f"{BASE}/{config}"
    with fetch(url + f"/{split}.tsv") as metadata:
        table = {entry[1]: entry for entry in csv.reader(io.TextIOWrapper(metadata), delimiter="\t")
                 if len(entry) >= 7 and 25000 <= int(entry[5]) <= 185000 and entry[2].strip()}
    pool = {}
    first_short = None
    with fetch(url + f"/audio/{split}.tar.gz") as audio, tarfile.open(fileobj=audio, mode="r|gz") as archive:
        for member in archive:
            name = Path(member.name).name
            if not member.isfile() or name not in table:
                continue
            meta = table[name]
            speaker_group = meta[6]
            if speaker_group not in ("FEMALE", "MALE"):
                continue
            group = pool.setdefault(speaker_group, [])
            short_limit = 130000 if config == "ja_jp" else 105000
            needs_short = first_short is None and int(meta[5]) < short_limit
            if len(group) >= 3 and not needs_short:
                continue
            if any(entry[0] == meta[0] for entry, _ in group):
                continue
            with archive.extractfile(member) as stream:
                try:
                    recording = (meta, pcm_for_timed_fixture(stream.read()))
                except (ValueError, subprocess.CalledProcessError):
                    continue
            group.append(recording)
            if needs_short:
                first_short = recording
            if first_short is not None and all(len(pool.get(label, [])) >= 2 for label in ("FEMALE", "MALE")):
                first = next(item for item in pool["FEMALE"] if item[0][0] != first_short[0][0])
                other = next((item for item in pool["MALE"]
                              if item[0][0] not in (first_short[0][0], first[0][0])), None)
                if other is not None:
                    return first_short, first, other
    raise RuntimeError(f"Missing suitable entries for {config}")


def build_language(item):
    language, config = item
    split = "train" if config == "de_de" else "test"
    standard, first, second = select_recordings(config, split)
    cases = {}
    noise = random.Random(20261223)
    for difficulty, lines in (("simple", [standard]), ("complex", [first, second])):
        pcm = array.array("h", [0] * (RATE // 4))
        turns = []
        for i, (meta, source) in enumerate(lines):
            if i:
                pcm.extend([0] * (2 * RATE))
            start = len(pcm) * 1000 // RATE
            if difficulty == "complex":
                source = array.array("h", (max(-32768, min(32767, sample + noise.randint(-120, 120)))
                                           for sample in source))
            pcm.extend(source)
            turns.append({"text": meta[2].strip(), "startMs": start,
                          "endMs": len(pcm) * 1000 // RATE, "recording": meta[1]})
        pcm.extend([0] * (3 * RATE))
        audio = f"{language}-{difficulty}.wav"
        with wave.open(str(OUT / audio), "wb") as wav:
            wav.setparams((1, 2, RATE, 0, "NONE", "not compressed"))
            wav.writeframes(pcm.tobytes())
        cases[difficulty] = {"audio": audio, "turns": turns, "corpus": config, "split": split}
    print(language, [turn["recording"] for sample in cases.values() for turn in sample["turns"]], flush=True)
    return language, cases


def traditional(cases):
    """Use the same Mandarin recording with a Traditional Chinese reference."""
    def convert(line):
        code = ('import Foundation; if let input = readLine() { '
                'print(input.applyingTransform(StringTransform("Simplified-Traditional"), reverse: false) ?? input) }')
        return subprocess.check_output(["xcrun", "swift", "-e", code], input=line, text=True).strip()

    samples = {}
    for difficulty, sample in cases.items():
        samples[difficulty] = {**sample, "turns": [{**turn, "text": convert(turn["text"])} for turn in sample["turns"]]}
    return samples


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    with ThreadPoolExecutor(max_workers=4) as workers:
        cases = dict(workers.map(build_language, CONFIGS.items()))
    cases["zh-Hant"] = traditional(cases["zh-Hans"])
    (OUT / "Samples.json").write_text(json.dumps(cases, ensure_ascii=False, indent=2) + "\n")
    (OUT / "Attribution.txt").write_text(
        "FLEURS (Google), https://huggingface.co/datasets/google/fleurs\n"
        f"Source revision: {REVISION}. Corpus splits and recordings are listed in Samples.json.\n"
        "Creative Commons Attribution 4.0: https://creativecommons.org/licenses/by/4.0/\n"
        "Edited for this app: resampled to 16 kHz mono PCM, level-normalized, and trimmed at the edges. "
        "Complex samples combine two original recordings with a two-second pause and light noise. "
        "Traditional Chinese uses the same Mandarin voices and converted reference text.\n"
        "Conneau et al. (2022), FLEURS: Few-shot Learning Evaluation of Universal Representations of Speech. "
        "https://arxiv.org/abs/2205.12446\n")
    for sample in OUT.glob("zh-Hant-*.wav"):
        sample.unlink()  # Superseded copies made by the synthetic generator.


if __name__ == "__main__":
    main()
