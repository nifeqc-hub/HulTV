"""Verify guide preview, persistence and automatic matching on the dedicated emulator."""
from android_remote import adb, keys, expect, screen, package, player, OK, BACK, DOWN, UP
import time


def hold():
    adb("shell", "input", "keyevent", "--longpress", OK)
    time.sleep(.6)


def schedule(kind):
    labels = expect("节目表绑定")
    assert kind in labels[1], labels
    return labels


expect("Path A")
hold()
rows = schedule("自动绑定")
assert any("正在播出" in row and "Cup" in row for row in rows)
assert any("接下来" in row and "Future 00" in row for row in rows)
keys(DOWN, DOWN, DOWN, OK)
assert "Schedule detail 0" in screen()[0][1]
keys(BACK)
keys(UP, UP, UP, OK)
expect("全部来源")
keys(OK)
keys(DOWN, OK)
expect("来源  ·  Guide")
keys(DOWN, DOWN, OK)
keys(*([DOWN] * 9))
expect("Station 102")
keys(*([UP] * 9))
keys(DOWN, OK)
time.sleep(.5)
adb("shell", "input", "text", "Path")
keys(BACK)
keys(DOWN)
keys(OK)
expect("来源")
keys(DOWN, DOWN, DOWN, DOWN, DOWN, OK)
assert "Offline" in "".join(expect("确认绑定"))
keys(BACK)
expect("Path C")
keys(OK)
keys(OK)
assert "Offline" in "".join(schedule("手动绑定"))
assert player()[0] is None
adb("shell", "am", "force-stop", package)
adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
time.sleep(.7)
hold()
assert "Offline" in "".join(schedule("手动绑定"))
keys(OK)
keys(DOWN, DOWN, OK)
assert "Cup" in "".join(schedule("自动绑定"))
keys(BACK)
expect("Path A")
print("PASS binding")
