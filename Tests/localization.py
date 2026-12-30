"""Validate native resources. Optionally check Xcode extraction and compiled bundles."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

root = Path(__file__).resolve().parents[1]
languages = {"zh-Hans", "zh-Hant", "en", "ja", "ko", "de", "es", "it", "fr"}


def check(key, language, text, reference):
    assert text.strip(), (key, language, "empty")
    pattern = r"%(?:\d+\$)?(?:lld|@|d|s)"
    assert re.findall(pattern, text) == re.findall(pattern, reference), (key, language, text)
    if language in {"en", "de", "es", "it", "fr"}:
        assert not re.search("[一-鿿]", text), (key, language, text)


def apple(folder):
    strings = json.loads((folder / "Localizable.xcstrings").read_text())["strings"]
    for key, entry in strings.items():
        assert set(entry["localizations"]) == languages, key
        for locale, unit in entry["localizations"].items():
            assert unit["stringUnit"]["state"] == "translated", (key, locale)
            check(key, locale, unit["stringUnit"]["value"], key)
    print("PASS", folder.name, len(strings), "keys in", len(languages), "languages")
    return strings


def android_path(tag):
    suffix = "" if tag == "en" else "-b+" + tag.replace("-", "+") if tag.startswith("zh") else "-" + tag
    return root / "Android/res" / ("values" + suffix) / "strings.xml"


def playback_feedback():
    """Check the shared Rust-to-native lookup contract, including dynamic keys."""
    policy = (root / "Core/src/playback/feedback.rs").read_text()
    reasons = set(re.findall(r'=> "(playback_fail_\w+)"', policy))
    assert reasons and "playback_fail_unknown" in reasons
    mapping = (root / "Android/src/local/beck/iptv/playback/PlaybackFailure.java").read_text()
    assert reasons == set(re.findall(r"R\.string\.(playback_fail_\w+)", mapping))
    shared = reasons | {"playback_action_retry", "playback_action_reconnect",
                        "playback_failure_title", "playback_attempt_counts"}
    reused = {"playback_" + name for name in (
        "connect_source", "preparing_av", "wait_data", "reconnecting", "refresh_sources",
        "caption_sync", "change_source", "change_engine", "network_offline", "waiting_for_response")}
    catalog = json.loads((root / "Apple/Localizable.xcstrings").read_text())["strings"]
    values = {
        tag: {item.attrib["name"]: item.text for item in ET.parse(android_path(tag)).getroot()}
        for tag in languages
    }
    for key in shared | reused:
        apple_key = key if key in shared else values["zh-Hans"][key]
        if key == "playback_attempt_counts":
            apple_key += " %1$d %2$d"
        entry = catalog[apple_key]["localizations"]
        assert set(entry) == languages, apple_key
        for language in languages:
            unit = entry[language]["stringUnit"]
            assert unit["state"] == "translated", (key, language)
            native = values[language][key].replace("\\'", "'")
            check(apple_key, language, unit["value"], apple_key)
            check(key, language, native, values["en"][key])
            if key in shared:
                assert native == unit["value"], (language, key)
    print("PASS playback feedback", len(shared), "shared and", len(reused),
          "reused keys in", len(languages), "languages on both platforms")


def android():
    resources = {}
    for tag in languages:
        path = android_path(tag)
        entries = ET.parse(path).getroot()
        resources[tag] = {}
        for node in entries:
            key = node.attrib["name"]
            if node.tag == "plurals":
                forms = {child.attrib["quantity"]: child.text for child in node}
                required = {"one", "other"} if tag in {"en", "de", "fr", "es", "it"} else {"other"}
                assert set(forms) == required, (key, tag)
                for text in forms.values():
                    check(key, tag, text, "%1$d")
                resources[tag][key] = forms["other"]
            else:
                resources[tag][key] = node.text
        assert len(resources[tag]) == len(entries), path
    names = set(resources["en"])
    for locale, entries in resources.items():
        assert names == set(entries), (locale, names.symmetric_difference(entries))
        for key, value in entries.items():
            check(key, locale, value, resources["en"][key])
    used = set()
    for path in (root / "Android/src").rglob("*.java"):
        source = path.read_text()
        assert not re.search(r'"[^"\n]*[一-鿿]', source), path
        used.update(re.findall(r'(?<!android\.)\bR\.(?:string|plurals)\.(\w+)', source))
    assert names == used, names.symmetric_difference(used)
    print("PASS Android TV", len(names), "keys in", len(languages), "languages")


def compiled(folder, strings):
    files = list(folder.glob("*.lproj/Localizable.strings"))
    assert {p.parent.stem for p in files} == languages, folder
    for path in files:
        tag = path.parent.stem
        table = json.loads(subprocess.check_output(["plutil", "-convert", "json", "-o", "-", str(path)]))
        for key, entry in strings.items():
            assert table[key] == entry["localizations"][tag]["stringUnit"]["value"], (tag, key)
    print("PASS compiled", folder.name)


parser = argparse.ArgumentParser()
scope = parser.add_mutually_exclusive_group()
scope.add_argument("--derived-data", type=Path)
scope.add_argument("--playback-feedback", action="store_true", help="Only validate playback failure and recovery messages")
args = parser.parse_args()
playback_feedback()
if args.playback_feedback:
    raise SystemExit(0)
android()
app = apple(root / "Apple")
shelf = apple(root / "Apple/TopShelf")
if args.derived_data:
    build = args.derived_data / "Build"
    objects = build / "Intermediates.noindex/IPTV.build/Debug-appletvsimulator/IPTV.build/Objects-normal"
    keys = {unit["key"] for file in objects.glob("*/*.stringsdata")
            for unit in json.loads(file.read_text())["tables"].get("Localizable", [])}
    assert keys and not keys.difference(app), keys.difference(app)
    print("PASS compiler extraction", len(keys), "keys")
    bundle = build / "Products/Debug-appletvsimulator/HulTV.app"
    compiled(bundle, app)
    compiled(bundle / "PlugIns/Recent.appex", shelf)
