"""Start with the H binding fixture, automatic guide restored, Path A focused."""
from android_remote import adb, keys, expect, screen, player, choose, OK, BACK, DOWN, UP, RIGHT
import time


def enter(value):
    time.sleep(.6)
    adb("shell", "input", "text", value.replace(" ", "%s"))
    keys(BACK)
    keys(DOWN)
    keys(OK)


def hold():
    adb("shell", "input", "keyevent", "--longpress", OK)
    time.sleep(.6)


keys(OK)
time.sleep(1)
connection, frames = player()
assert connection and frames > 5
hold()
expect("搜索频道")
keys(DOWN, OK)
enter("Future")
assert "12 条" in expect("Future 00")[0]
keys(OK)
assert "不在播" in expect("Path A")[1]
keys(OK)
assert "不在播" in "".join(screen()[0]) and player()[0] == connection
keys(BACK)
keys(*([DOWN] * 10))
expect("下一页")
keys(OK)
expect("Future 10")
keys(BACK)
expect("搜索节目")
keys(UP, OK)
enter("Path B")
expect("Path B")
assert player()[0] == connection
keys(OK)
time.sleep(1)
assert player()[0] != connection and player()[1] > 5
keys(OK)
choose("频道节目单")
assert "Path B" in expect("节目表绑定")[0]
keys(BACK)
expect("频道节目单")
keys(BACK)
keys(RIGHT)
expect("Cup")
keys(UP, OK)
keys(DOWN, OK)
choose("即将播出")
assert "12 条" in expect("Future 00")[0]
keys(UP, OK)
keys(*([DOWN] * 6), OK)
expect("Later")
keys(UP, OK)
keys(*([DOWN] * 6), OK)
expect("Future 00")
keys(UP, OK)
keys(DOWN, OK)
choose("全部时段")
keys(UP, OK)
choose("全部分类")
choose("Sport")
assert "1 条" in expect("Cup")[0]
keys(UP, OK)
keys(OK)
enter("Path B")
assert "1 条" in expect("Cup")[0]
keys(OK)
keys(DOWN, OK)
time.sleep(.8)
assert player()[1] > 5
print("PASS search and filters")
