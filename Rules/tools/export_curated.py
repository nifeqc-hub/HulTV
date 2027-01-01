"""Build a v3 programme subscription from the built-in curated rules and descriptions."""

import argparse
import hashlib
import json
from pathlib import Path


SOURCE = Path(__file__).resolve().parents[1] / "Builtin"

CATEGORY_SLUGS = {
    "体育": "sports",
    "剧集": "drama",
    "动画": "animation",
    "少儿": "children",
    "文化": "culture",
    "时事": "current-affairs",
    "生活": "lifestyle",
    "科教": "science",
    "纪录片": "documentary",
    "综艺": "variety",
    "财经": "economy",
    "音乐": "music",
}


def encode(document):
    return json.dumps(document, ensure_ascii=False, indent=2)


def category_slug(label):
    if label in CATEGORY_SLUGS:
        return CATEGORY_SLUGS[label]
    return "category-" + hashlib.sha256(label.encode()).hexdigest()[:8]


def curated_document():
    curated = json.loads((SOURCE / "curated.json").read_text(encoding="utf-8"))
    metadata = json.loads((SOURCE / "curated-metadata.json").read_text(encoding="utf-8"))
    labels = sorted({row["category"] for row in curated})
    slugs = {label: category_slug(label) for label in labels}

    programmes = []
    for row in curated:
        match = {
            field: row[field]
            for field in ("channels", "exact", "prefix", "contains", "exclude")
            if row.get(field)
        }
        entry = {
            "id": row["id"],
            "name": row["name"],
            "category": slugs[row["category"]],
        }
        if row.get("event", False):
            entry["kind"] = "event"
        if row.get("language"):
            entry["language"] = row["language"]
        if match:
            entry["match"] = match
        descriptions = metadata.get(row["id"], {}).get("descriptions")
        if descriptions:
            entry["descriptions"] = descriptions
        programmes.append(entry)

    return {
        "$schema": "./schemas/programmes.schema.json",
        "version": 3,
        "kind": "programme",
        "id": "hultv.programmes.curated",
        "name": "HulTV 精选节目",
        "categories": [
            (
                {"id": slugs[label], "path": [part.strip() for part in label.split(" → ")], "sports": True}
                if label == "体育"
                else {"id": slugs[label], "path": [part.strip() for part in label.split(" → ")]}
            )
            for label in labels
        ],
        "programmes": programmes,
    }


def write_programmes(document, output):
    canonical = json.dumps(document, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    document["contentVersion"] = hashlib.sha256(canonical.encode()).hexdigest()[:16]
    body = encode(document) + "\n"
    if "://" in body or len(body.encode()) > 2 * 1024 * 1024:
        raise ValueError("Unexpected URL or oversized programme rule package")
    output.write_text(body, encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    write_programmes(curated_document(), args.output)


if __name__ == "__main__":
    main()
