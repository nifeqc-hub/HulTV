"""Fresh ordinary APK on an empty dedicated Android TV 14 IPTVTest emulator."""
from pathlib import Path
import re
import time
import xml.etree.ElementTree as ET
from android_remote import adb, package, keys, expect, hierarchy, screen, OK, DOWN, BACK

english_span = None
for language in ("de", "fr", "es", "it", "en", "ja", "ko", "zh-Hant", "zh-Hans"):
    folder = "values" if language == "en" else "values-" + (
        "b+" + language.replace("-", "+") if language.startswith("zh") else language)
    words = {node.get("name"): node.text.replace("\\'", "'") for node in
             ET.parse(Path("Android/res") / folder / "strings.xml").findall("string")}
    adb("shell", "am", "force-stop", package)
    # Let the launcher finish its closing transition before bringing the app back.
    time.sleep(.8)
    adb("shell", "cmd", "locale", "set-app-locales", package, "--locales", language)
    adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
    assert expect(words["channels"])[0] == words["settings"]
    if language in ("en", "zh-Hans"):
        nodes = hierarchy().iter("node")
        bounds = next(n.get("bounds") for n in nodes if n.get("selected") == "true")
        left, top, right, bottom = map(int, re.findall(r"-?\d+", bounds))
        assert 0 <= left < right and 0 <= top < bottom, bounds
        print("Settings row", language, bounds)
        if language == "en":
            english_span = left, right
        else:
            assert (left, right) == english_span, (bounds, english_span)
    keys(*[DOWN] * 9, OK)
    rows = expect(words["create_backup"])
    assert rows[0] == words["backup_and_restore"]
    if words["preview_restore"] not in rows:
        keys(OK)
    else:
        keys(DOWN)
    keys(OK)
    preview, _ = screen()
    assert words["restore_preview"] in preview[0], preview
    for key in ("subscriptions", "details_needed", "to_remove", "channel_rules",
                "programme_rule_packs", "my_groups", "favourites"):
        assert preview[preview.index(words[key]) + 1] == "0", preview
    assert words["restore_warning"] in preview, preview
    assert words["cancel"].casefold() in [s.casefold() for s in preview]
    assert words["confirm_restore"].casefold() in [s.casefold() for s in preview]
    keys(OK)
    assert expect(words["preview_restore"])[0] == words["backup_and_restore"]
    keys(BACK)
    assert expect(words["backup_and_restore"])[0] == words["settings"]
    print("PASS", language)
