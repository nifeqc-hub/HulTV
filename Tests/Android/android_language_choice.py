"""Ordinary zh-Hans IPTVTest with localFixture, Path A focused."""
import time
from android_remote import adb, package, keys, expect, player, DOWN, UP, OK, BACK, LEFT


def open_language():
    keys(BACK)
    keys(*[DOWN] * 11, OK)


expect("Path A")
keys(OK, BACK)
time.sleep(2)
connection, start = player()
assert connection
open_language()
expect("跟随系统  ✓")
for name, title in [
        ("简体中文", "应用语言"), ("繁體中文", "應用程式語言"), ("English", "App Language"),
        ("Español", "Idioma de la aplicación"), ("한국어", "앱 언어"), ("Deutsch", "App-Sprache"),
        ("Français", "Langue de l’application"), ("Italiano", "Lingua dell’app"), ("日本語", "アプリの言語")]:
    keys(DOWN, OK)
    assert expect(name + "  ✓")[0] == title
keys(*[UP] * 6, OK)
keys(BACK)
assert expect("App Language  ·  English")[0] == "Settings"
keys(DOWN, OK)
assert expect("System Default")[0] == "Region"
keys(*[DOWN] * 7, OK)
assert expect("United States  ✓")[0] == "Region"
keys(BACK)
assert expect("Region  ·  United States")[0] == "Settings"
keys(BACK)
keys(LEFT)
assert {"Channels", "Provider", "Original Sources"} <= set(expect("Path A"))
same, end = player()
assert connection == same and end > start
adb("shell", "am", "force-stop", package)
time.sleep(1)
adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
time.sleep(2)
open_language()
assert expect("English  ✓")[0] == "App Language"
keys(UP, UP, UP, OK)
assert expect("跟随系统  ✓")[0] == "应用语言"
keys(BACK)
assert expect("应用语言  ·  跟随系统")[0] == "设置"
keys(DOWN, OK)
assert expect("美国  ✓")[0] == "地区"
keys(*[UP] * 7, OK)
expect("跟随系统  ✓")
keys(BACK)
expect("地区  ·  跟随系统")
print("PASS all choices, connection", connection, start, end, "restart, reset and focus")
