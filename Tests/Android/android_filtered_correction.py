"""After preferences, Path A's first source has changed. Its second source remains independent."""
from android_remote import adb, keys, expect, screen, choose, player, OK, RIGHT, UP, BACK, DOWN
import time

connection, frames = player()
assert connection and frames > 5
keys(RIGHT)
keys(UP, OK)
choose("只看关注")
expect("Cup")
keys(UP, OK)
keys(OK)
time.sleep(.6)
adb("shell", "input", "text", "Path%sA")
keys(BACK)
keys(DOWN)
keys(OK)
expect("Cup")
keys(OK)
choose("更正  ·  Path A  ·  M3U 2")
choose("Chosen  ·  Sport")
labels = expect("筛选与搜索")
assert not any("Chosen" in row for row in labels) and any("更正已保存" in row for row in labels)
keys(RIGHT)
choose("Cup\nChosen  ·  Sport")
choose("更正  ·  Path A  ·  M3U 1")
choose("恢复自动识别")
rows, focus = screen()
assert "Chosen" not in focus[0] and "节目更正已保存" in rows
assert player()[0] == connection
print("PASS filtered-out and restored focus")
