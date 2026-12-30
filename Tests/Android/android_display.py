"""Dedicated IPTVTest with localFixture + displayFixture, Simplified Chinese."""
import time
from android_remote import adb, package, keys, player, expect, UP, DOWN, LEFT, RIGHT, BACK, OK

rows = expect("体育台")
assert "Restricted" not in rows and "Test" in rows
keys(LEFT, DOWN, RIGHT)
assert "体育台" not in expect("Path C")
keys(LEFT, UP, RIGHT)
expect("体育台")
keys(OK)
time.sleep(2)
conn, start = player()
assert conn
keys(BACK)
keys(*[DOWN] * 13, OK)
assert expect("跟随系统  ✓")[0] == "频道名称语言"
keys(DOWN, OK)
expect("默认语言  ✓")
keys(BACK)
expect("频道名称语言  ·  默认语言")
keys(DOWN, OK)
expect("隐藏成人频道  ✓")
keys(DOWN, OK)
expect("显示成人频道  ✓")
keys(BACK)
expect("内容显示  ·  显示成人频道")
keys(BACK)
keys(LEFT)
assert "Restricted" in expect("Sports")
assert player()[0] == conn and player()[1] > start
keys(BACK)
adb("shell", "am", "force-stop", package)
time.sleep(1)
adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
time.sleep(2)
keys(LEFT)
assert "Restricted" in expect("Sports")
keys(DOWN, OK)
time.sleep(3)
assert player()[1] > 5
keys(BACK)
keys(*[DOWN] * 14, OK)
expect("显示成人频道  ✓")
keys(UP, OK)
expect("隐藏成人频道  ✓")
assert player()[0] is None
keys(BACK)
keys(UP, OK)
keys(UP, OK)
keys(BACK)
keys(*[UP] * 13, OK)
rows = expect("体育台")
assert "Restricted" not in rows
assert player()[0] is None
print("PASS name, live connection, visibility, focus, restart and hidden channel stop")
