"""Build one shared programme subscription. Only the Rust core interprets match rules."""
import argparse
import hashlib
import html
import io
import json
from pathlib import Path
import re
import subprocess
import tempfile

import yaml
from PIL import Image, ImageOps

RULES = Path(__file__).resolve().parents[1]
SOURCE = RULES / "Community"
REPO = RULES.parent
LOCAL = RULES / "LocalArtwork"
Image.MAX_IMAGE_PIXELS = 16_000_000


class StrictLoader(yaml.SafeLoader):
    def compose_node(self, parent, index):
        if self.check_event(yaml.AliasEvent):
            raise ValueError("YAML aliases are not supported")
        return super().compose_node(parent, index)

    def construct_mapping(self, node, deep=False):
        result = super().construct_mapping(node, deep)
        if len(result) != len(node.value):
            raise ValueError("duplicate YAML key at " + str(node.start_mark))
        return result


def check(condition, message):
    if not condition:
        raise ValueError(message)


def read(path, keys):
    check(path.stat().st_size <= 65536, f"{path}: oversized YAML")
    data = yaml.load(path.read_text(encoding="utf-8"), Loader=StrictLoader)
    check(isinstance(data, dict) and data.keys() <= set(keys.split()), f"{path}: invalid fields")
    return data


def digest(data):
    return hashlib.sha256(data).hexdigest()


def encode(data):
    return json.dumps(data, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def image_files(path, out):
    check(path.stat().st_size <= 12 * 1024**2, f"{path}: file too large")
    with Image.open(path, formats=["JPEG"]) as original:
        check(original.width * original.height <= Image.MAX_IMAGE_PIXELS, f"{path}: too many pixels")
        image = ImageOps.exif_transpose(original).convert("RGB")
    check(image.width >= 640 and abs(image.width * 9 - image.height * 16) <= 16,
          f"{path}: expected 16:9 at least 640 pixels wide")
    result = {}
    for name, width, height in [("preview", 640, 360), ("full", 1920, 1080)]:
        variant = image.copy()
        variant.thumbnail((width, height), Image.Resampling.LANCZOS)
        buffer = io.BytesIO()
        variant.save(buffer, format="JPEG", quality=85, optimize=True)
        data = buffer.getvalue()
        result[name] = digest(data)
        (out / "assets" / (result[name] + ".jpg")).write_bytes(data)
    return result


def artwork(folder, entry, out, credits, roles, local=None):
    files = {role for role in roles if (folder / (role + ".jpg")).is_file()}
    info = folder / "artwork.yaml"
    metadata = read(info, " ".join(roles)) if info.exists() else {}
    check(set(metadata) == files, f"{folder}: artwork.yaml must describe each image")
    for role in sorted(files):
        record = metadata[role]
        check(isinstance(record, dict) and set(record) == {"source", "author", "license", "ai"}
              and isinstance(record["ai"], bool)
              and all(isinstance(record[k], str) and record[k].strip()
                      and not record[k].startswith("请填写") for k in ("author", "source", "license")),
              f"{info}: incomplete {role} attribution")
        entry[role] = image_files(folder / (role + ".jpg"), out)
        credits.append(dict(record, id=entry["id"], role=role, artwork=entry[role]))
    if local and "background" not in entry:
        path = LOCAL / (entry["id"] + ".jpg")
        check(not path.is_symlink() and digest(path.read_bytes()) == local["sha256"], f"{path}: changed")
        entry["background"] = image_files(path, out)
        credits.append(dict(local, id=entry["id"], role="background", artwork=entry["background"]))


def examples(rule, tests):
    check(isinstance(tests, dict) and tests.keys() <= {"match", "reject"}, rule["id"])
    for key, values in tests.items():
        check(isinstance(values, list), rule["id"] + ": tests must be lists")
        for case in values:
            if isinstance(case, str):
                case = {"title": case}
            check(isinstance(case, dict) and case and
                  case.keys() <= {"title", "subtitle", "description", "channel"}, rule["id"])
            yield {**{"title": ""}, **case, "id": rule["id"], "expected": key == "match"}


def build(source, out, include_local=False):
    check(not source.is_symlink(), "source must be a directory")
    for path in source.rglob("*"):
        check(not path.is_symlink(), f"{path}: symbolic link")
        if path.is_file() and path.relative_to(source).parts[0] in ("categories", "programmes"):
            definition = "category.yaml" if path.is_relative_to(source / "categories") else "programme.yaml"
            allowed = {definition, "background.jpg", "artwork.yaml"}
            if definition == "programme.yaml":
                allowed.add("cover.jpg")
            check(path.name in allowed and (path.parent / definition).is_file(), f"{path}: unexpected file")
    local = json.loads((RULES / "local-artwork.json").read_text()) if include_local else {}
    package = read(source / "package.yaml", "id name")
    package.update(version=3, kind="programme", categories=[], programmes=[])
    credits, cases = [], []
    origins = {"programmes": {}, "categories": {}}
    (out / "assets").mkdir(parents=True)
    for folder, definition, key, fields in [
        ("categories", "category.yaml", "categories", "id path sports"),
        ("programmes", "programme.yaml", "programmes",
         "id name category kind aliases match presentation descriptions discovery tests")
    ]:
        for path in sorted((source / folder).rglob(definition)):
            try:
                entry = read(path, fields)
            except (ValueError, yaml.YAMLError) as exc:
                raise ValueError(f"{path}: {exc}") from exc
            identity = entry.get("id")
            check(identity not in origins[key], f"{path}: duplicate ID also in {origins[key].get(identity)}")
            origins[key][identity] = path
            check(identity == path.parent.name and re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,63}", identity),
                  f"{path}: folder name must equal stable id")
            if key == "programmes":
                check(entry.get("category") in origins["categories"], f"{path}: unknown category")
                check(isinstance(entry.get("name"), str), f"{path}: missing programme name")
                presentation = entry.pop("presentation", None)
                if "kind" not in entry and presentation == "event":
                    entry["kind"] = "event"
                aliases = entry.pop("aliases", [])
                raw_match = entry.pop("match", {})
                check(isinstance(raw_match, dict), path)
                match = {}
                if raw_match.keys() <= {"mode", "fields"} and ("mode" in raw_match or "fields" in raw_match):
                    mode = raw_match.get("mode", "exact")
                    terms = [entry["name"], *aliases]
                    match[mode] = terms
                    if raw_match.get("fields") and raw_match["fields"] != ["title"]:
                        match["fields"] = raw_match["fields"]
                else:
                    check(raw_match.keys() <= {"channels", "fields", "exact", "prefix", "contains", "exclude"}, path)
                    match = {k: v for k, v in raw_match.items() if v}
                    if aliases:
                        match["exact"] = [*match.get("exact", [entry["name"]]), *aliases]
                if match:
                    entry["match"] = match
                try:
                    cases.extend(examples(entry, entry.pop("tests", {})))
                except ValueError as exc:
                    raise ValueError(f"{path}: {exc}") from exc
                artwork(path.parent, entry, out, credits, ["cover", "background"])
            else:
                artwork(path.parent, entry, out, credits, ["background"], local.get(identity))
            package[key].append(entry)
        package[key].sort(key=lambda item: item["id"])
    package["contentVersion"] = digest(encode(package))
    document = out / "programmes.json"
    document.write_bytes(encode(package))
    (out / "credits.json").write_bytes(encode(credits))
    with tempfile.TemporaryDirectory() as tmp:
        fixtures = Path(tmp) / "examples.json"
        fixtures.write_bytes(encode(cases))
        result = subprocess.run(["cargo", "run", "--quiet", "--locked", "--manifest-path",
                        str(REPO / "Core/Cargo.toml"), "--features", "authoring", "--example",
                        "check_programmes", "--", str(document), str(fixtures)], capture_output=True, text=True)
        if result.returncode:
            message = result.stderr.strip()
            for identity, path in origins["programmes"].items():
                if message.startswith(f'Error: "{identity} '):
                    message = f"{path}: {message}"
                    break
            raise ValueError(message)
    preview = ['<!doctype html><meta charset="utf-8"><title>节目资源预览</title>']
    for entry in package["categories"] + package["programmes"]:
        title = entry.get("name") or " / ".join(entry["path"])
        preview.append("<h2>" + html.escape(title) + "</h2>")
        for language, text in entry.get("descriptions", {}).items():
            preview.append("<p>" + html.escape(language + " " + text) + "</p>")
        for role in ("cover", "background"):
            if role in entry:
                preview.append(f'<img width="320" alt="{role}" src="assets/{entry[role]["preview"]}.jpg">')
    (out / "index.html").write_text("\n".join(preview), encoding="utf-8")
    print(f'{len(package["programmes"])} programmes, {len(package["categories"])} categories, '
          f'{len(cases)} examples, {len(credits)} images, {package["contentVersion"]}')


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--local", action="store_true", help="Include private, unreviewed local images")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    dest = args.out or REPO / ".build/resources" / ("private" if args.local else "public")
    check(not dest.exists(), f"{dest}: select a new output directory")
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as stage:
        bundle = Path(stage) / "bundle"
        build(SOURCE, bundle, args.local)
        bundle.rename(dest)
