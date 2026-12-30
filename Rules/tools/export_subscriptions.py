"""Export the two public HulTV v3 subscription files from the built-in rule data."""

import argparse
import hashlib
import json
from pathlib import Path

from export_curated import SOURCE, curated_document, encode, write_programmes


def load(name):
    return json.loads((SOURCE / f"{name}.json").read_text(encoding="utf-8"))


def channels_document():
    primary = {row["key"]: dict(row, aliases=list(row.get("aliases", []))) for row in load("channels")}
    for row in load("channel-aliases"):
        if row["key"] in primary:
            primary[row["key"]]["aliases"].extend([row["name"], *row.get("aliases", [])])
        else:
            primary[row["key"]] = dict(row, aliases=list(row.get("aliases", [])))

    seen_exact_names = set()
    channels = []
    for row in [*primary.values(), *load("channels-2")]:
        name = row["name"]
        if name in seen_exact_names:
            continue
        seen_exact_names.add(name)
        aliases = []
        for alias in row.get("aliases", []):
            if alias and alias != name and alias not in seen_exact_names:
                seen_exact_names.add(alias)
                aliases.append(alias)
        entry = {
            "id": "hultv." + row["key"].removeprefix("builtin."),
            "name": name,
            "group": row.get("group", "Uncategorized"),
        }
        for field in ("region", "provider", "position", "localizedNames"):
            if row.get(field):
                entry[field] = row[field]
        if aliases:
            entry["match"] = {"names": aliases}
        channels.append(entry)

    if not 1 <= len(channels) <= 4096:
        raise ValueError("Channel subscription exceeds the channel count limit")
    doc = {
        "$schema": "./schemas/channels.schema.json",
        "version": 3,
        "kind": "channel",
        "id": "hultv.channels",
        "name": "HulTV 频道规则",
        "channels": channels,
    }
    canonical = json.dumps(doc, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    doc["contentVersion"] = hashlib.sha256(canonical.encode()).hexdigest()[:16]
    return doc


def programmes_document():
    curated = curated_document()
    # Keep the subscription ID so existing installations receive the same feed update.
    curated["id"] = "hultv.programmes.combined"
    return curated


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    channels = encode(channels_document()) + "\n"
    if "://" in channels or len(channels.encode()) > 1024 * 1024:
        raise ValueError("Unexpected URL or oversized channel rule package")
    (args.output / "channels.json").write_text(channels, encoding="utf-8")
    write_programmes(programmes_document(), args.output / "programme-rules.json")


if __name__ == "__main__":
    main()
