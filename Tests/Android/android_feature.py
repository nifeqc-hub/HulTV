"""Continue from the P4-E cold start on Path A without programme packs."""
import time
from android_remote import adb, keys, expect, choose, player, BACK, OK, DOWN, RIGHT


def custom(value):
    choose("自定义分类")
    time.sleep(.5)
    adb("shell", "input", "text", value)
    keys(BACK)
    keys(DOWN)
    keys(OK)
    expect("更正当前节目")
    keys(OK)


connection, frames = player()
assert connection and frames > 5
keys(OK)
choose("更正当前节目")
choose("添加为精选节目")
custom("Sport")
assert any("移除精选节目" in row for row in expect("恢复自动识别"))
choose("更正分类")
custom("Match")
choose("恢复默认分类")
expect("更正当前节目")
keys(OK)
assert "恢复默认分类" not in expect("恢复自动识别")
choose("移除精选节目")
keys(RIGHT)
keys(OK)
expect("更正当前节目")
keys(OK)
assert "添加为精选节目" in expect("查找正确节目")
assert player()[0] == connection
print("PASS featured and category")
