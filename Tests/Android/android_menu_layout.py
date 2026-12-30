"""Dedicated IPTVTest with menuFixture and ordinary APK. Run at the default font scale."""
import re
import time
from pathlib import Path
import xml.etree.ElementTree as ET
from android_remote import adb, package, keys, hierarchy, player, expect, LEFT

first = "International Sports Network HD"
second = "国际体育赛事高清直播频道"


def rect(node):
    return tuple(map(int, re.findall(r"-?\d+", node.get("bounds"))))


def check(words, expanded, focus):
    tree = hierarchy()
    root = tree.find("node")
    parents = {child: n for n in tree.iter() for child in n}
    nodes = list(tree.iter("node"))
    columns = [n for n in nodes if n.get("class") == "android.widget.ListView"]
    assert len(columns) == (3 if expanded else 2)
    panel = columns[0]
    for _ in range(4):
        panel = parents[panel]
    l, t, r, b = rect(panel)
    assert 0 < r - l <= (rect(root)[2] - rect(root)[0]) / 2
    labels = {n.get("text") for n in nodes}
    assert {first, second} <= labels
    for key in ["tv_channels", "other_streams", "original_sources", "provider", "channels"]:
        assert words[key] in labels, (key, labels)
    selected = [n.get("text") for n in nodes if n.get("selected") == "true"]
    assert selected == [focus], selected
    for n in panel.iter("node"):
        x, y, right, bottom = rect(n)
        assert l <= x < right <= r and t <= y < bottom <= b, (rect(panel), rect(n))
    for a, c in zip(columns, columns[1:]):
        assert rect(a)[2] <= rect(c)[0]
    return r - l


def launch(language):
    adb("shell", "am", "force-stop", package)
    time.sleep(.5)
    adb("shell", "cmd", "locale", "set-app-locales", package, "--locales", language)
    adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
    folder = "values" if language == "en" else "values-" + (
        "b+" + language.replace("-", "+") if language.startswith("zh") else language)
    return {n.get("name"): n.text for n in ET.parse(Path("Android/res") / folder / "strings.xml").findall("string")}


if __name__ == "__main__":
    original = adb("shell", "settings", "get", "system", "font_scale").strip()
    try:
        for scale, tags in (("1.0", ["en", "de", "fr", "es", "it", "ja", "ko", "zh-Hant", "zh-Hans"]),
                            ("1.3", ["de", "en", "zh-Hans"])):
            adb("shell", "settings", "put", "system", "font_scale", scale)
            for lang in tags:
                words = launch(lang)
                small = check(words, False, first)
                keys(LEFT, LEFT)
                wide = check(words, True, "North East")
                assert wide >= small and player()[0] is None
                print("PASS", lang, scale, small, wide)
    finally:
        if original == "null":
            adb("shell", "settings", "delete", "system", "font_scale")
        else:
            adb("shell", "settings", "put", "system", "font_scale", original)
