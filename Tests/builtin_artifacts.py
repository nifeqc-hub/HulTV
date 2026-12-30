"""Regression check for accidentally shipping the private rule source or literal labels."""
from pathlib import Path
import hashlib
import json
import sys
import zipfile


ROOT = Path(__file__).resolve().parents[1]
RULES = ROOT / "Rules/Builtin"
channels = (RULES / "channels.json").read_bytes()
programmes = (RULES / "programmes.json").read_bytes()
prog_rows = json.loads(programmes)["programmes"]
entries = json.loads(channels) + prog_rows
labels = {label for row in entries
          for label in [row["name"], *row.get("aliases", []), *row.get("match", {}).get("exact", []), *row.get("localizedNames", {}).values()]}
# Very short brand abbreviations (e.g. CGTN) are also allowed provider names.
needles = {label.encode() for label in labels if len(label.encode()) >= 5}
needles.update(row["id"].encode() for row in prog_rows if len(row["id"]) >= 10)
curated = (RULES / "curated.json").read_bytes()
extra_channels = (RULES / "channel-aliases.json").read_bytes()
supplemental = (RULES / "channels-2.json").read_bytes()
needles.update([channels, programmes, curated, extra_channels, supplemental, (RULES / "curated-metadata.json").read_bytes()])
# Many of the international names are common words (Report, Nature, etc).
# Check distinctive literals and source IDs as well as the full source files.
for row in json.loads(curated):
    for word in [row["id"], row["name"], *row.get("exact", []), *row.get("prefix", []),
                 *row.get("contains", []), *row["channels"]]:
        if len(word.encode()) >= 12:
            needles.add(word.encode())
for row in json.loads(extra_channels) + json.loads(supplemental):
    for word in [row["key"], row["name"], *row["aliases"]]:
        if len(word.encode()) >= 12:
            needles.add(word.encode())


def contents(path):
    if path.is_dir():
        for file in path.rglob("*"):
            if file.is_file():
                yield str(file.relative_to(path)), file.read_bytes()
    else:
        with zipfile.ZipFile(path) as apk:
            for name in apk.namelist():
                yield name, apk.read(name)


def verify(path):
    found = set()
    samples = {hashlib.sha256(b"iptv-index-v1" + kind + label.encode()).digest()
               for kind, label in [(b"C", "cctv1"), (b"C", "cctvhealth"), (b"P", "新闻联播")]}
    leaks = []
    for name, data in contents(path):
        if Path(name).name in (
            "channels.json", "programmes.json", "curated.json", "curated-metadata.json", "local-artwork.json",
            "channel-aliases.json", "channels-2.json", "matches.bin", "labels.bin", "channel-labels.bin",
            "programme-labels.bin", "programme-scope.bin",
        ):
            leaks.append(name)
        for key in samples:
            if key in data:
                found.add(key)
        for word in needles:
            if word in data:
                leaks.append((name, word[:50].decode(errors="replace")))
    if leaks or found != samples:
        raise SystemExit(f"{path}: index keys {len(found)}/{len(samples)}, plaintext hits {leaks[:10]}")
    print(f"PASS {path.name}: all index samples present; no standalone tables or {len(needles)} literal probes")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit("Provide a compiled .app directory or APK")
    for file in sys.argv[1:]:
        verify(Path(file))
