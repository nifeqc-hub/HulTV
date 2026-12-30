"""Run after discovery, with the ordinary APK playing Path B."""
from android_remote import adb, keys, expect, choose, screen, player, DOWN, UP, RIGHT, BACK, OK
import time


def enter(value):
    time.sleep(.6)
    adb("shell", "input", "text", value)
    keys(BACK)
    keys(DOWN)
    keys(OK)


connection, frames = player()
assert connection and frames > 5
keys(BACK)
keys(*([DOWN] * 8), OK)
choose("Cup\nSport")
expect("关注节目")
keys(OK)
expect("取消关注")
choose("新建节目分组")
enter("Ball")
choose("Ball")
expect("已加入")
keys(BACK)
expect("Cup")
keys(BACK)
expect("节目偏好")
keys(RIGHT)
keys(UP, OK)
choose("只看关注")
assert "1 条" in expect("Cup")[0]
keys(UP, OK)
choose("节目分组")
choose("Ball")
labels = expect("Cup")
assert "1 条" in labels[0] and "Ball" in labels[1] and "关注" in labels[1]
keys(UP, OK)
choose("只看精选")
assert "0 条" in expect("筛选与搜索")[0]
keys(OK)
choose("取消精选筛选")
expect("Cup")
keys(BACK)
assert player()[0] == connection
keys(RIGHT)
expect("Cup")
keys(OK)
keys(DOWN, DOWN, OK)
choose("Chosen  ·  Sport")
rows, focus = screen()
assert "Chosen" in focus[0] and "节目更正已保存" in rows
assert player()[0] == connection
print("PASS preferences, combined filters and correction focus")
