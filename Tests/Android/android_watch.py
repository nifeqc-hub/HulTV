"""Run against the IPTVTest emulator with watch_paths fixtures and the ordinary APK."""
import sys
import time
from itertools import groupby
from pathlib import Path
from android_remote import package, adb, keys, player, screen, expect, choose, UP, DOWN, LEFT, RIGHT, OK, BACK, HOME

log = Path(sys.argv[1])


def lanes():
    rows = [line.split()[1:] for line in log.read_text().splitlines()[offset:]]
    return ["/".join(row) for row, _ in groupby(rows)]


def wait(path="", stopped=False):
    global offset
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        conn, frames = player()
        if lanes() == path.split() and (conn is None if stopped else frames > 5):
            print("PASS", path or "release", conn, frames)
            offset = len(log.read_text().splitlines())
            return conn
        time.sleep(.2)
    raise AssertionError((path, lanes(), player()))


offset = len(log.read_text().splitlines())
expect("Path A")
keys(OK, BACK)
wait("A/main")
keys(OK)
keys(OK)
assert "当前" in expect("M3U 1")[1]
keys(DOWN, OK)
connection = wait("A/spare")
keys(OK)
keys(OK)
assert "当前" in expect("M3U 2")[2]
keys(OK)
assert player()[0] == connection and not lanes()
keys(OK)
keys(OK)
keys(BACK)
expect("播放来源")
keys(BACK)
keys(RIGHT)
choose("Cup")
assert any("Path B" in item for item in expect("Path A"))
assert player()[0] == connection and not lanes()
keys(DOWN, OK)
wait("B/main B/spare")
keys(OK)
keys(OK)
assert "当前" in expect("M3U 2")[2]
keys(UP, OK)
wait("B/main B/spare")
keys(RIGHT)
choose("Offline")
expect("Path C")
keys(OK)
wait("C/main C/spare", stopped=True)
assert "线路均不可用" in "".join(screen()[0])
keys(RIGHT)
keys(BACK)
keys(OK)
keys(DOWN, OK)
wait("C/main C/spare", stopped=True)
assert "线路均不可用" in "".join(screen()[0])
keys(LEFT)
expect("Path C")
keys(DOWN, OK, BACK)
wait("D/main")
wait("D/spare")
keys(UP, UP, UP)
time.sleep(2)
assert lanes()[-1] == "A/main" and player()[1] > 5, (lanes(), player())
print("PASS rapid", lanes(), player())
offset = len(log.read_text().splitlines())
keys(OK)
keys(DOWN, DOWN, OK)
expect("Path A")
wait(stopped=True)
keys(OK)
wait("A/main")
keys(HOME)
wait(stopped=True)
adb("shell", "am", "force-stop", package)
adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
wait("A/main")
print("PASS Android watch")
