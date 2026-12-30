"""Checks static matte menus on an isolated IPTVTest emulator with Path A focused."""
import re
import time

from android_remote import adb, choose, expect, keys, package, player, screen, BACK, HOME, OK


def assert_no_sampler():
    pid = adb("shell", "pidof", package).strip()
    assert pid
    threads = adb("shell", "ps", "-AT", "-p", pid)
    assert not any(line.endswith("MenuGlass") for line in threads.splitlines()), threads


def measure(panel):
    assert_no_sampler()
    ident, start = player()
    assert ident == connection
    adb("shell", "dumpsys", "gfxinfo", package, "reset")
    time.sleep(4)
    report = adb("shell", "dumpsys", "gfxinfo", package)
    ident, end = player()
    assert ident == connection and end > start, (ident, start, end)
    assert_no_sampler()
    print(panel, ident, "frames advanced", end - start,
          re.findall(r"(?:Total frames rendered|Janky frames|[0-9]+th percentile): [^\n]+", report))


expect("Path A")
keys(OK, BACK)
time.sleep(2)
connection, _ = player()
assert connection

keys(BACK)
choose("通用")
texts, _ = screen()
assert "通用" in texts
assert all("菜单材质" not in row and "液态玻璃" not in row for row in texts), texts
measure("Settings")

keys(BACK)
expect("通用")
keys(BACK)
keys(OK)
expect("播放来源")
measure("Playback status")
keys(HOME)
time.sleep(1)
assert_no_sampler()
print("PASS static matte menus, return focus and playback continuity")
