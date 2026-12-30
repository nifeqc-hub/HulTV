"""Run on the ordinary APK after guideFixture and the first foreground refresh."""
import time
from android_remote import adb, keys, expect, choose, player, screen, BACK, OK, DOWN, RIGHT, LEFT


def enter(value):
    time.sleep(.5)
    adb("shell", "input", "text", value)
    keys(BACK)
    keys(DOWN)
    keys(OK)


expect("Path A")
keys(BACK)
choose("节目表管理")
expect("Local")
keys(OK)
expect("立即刷新")
keys(DOWN, OK)
expect("开启自动更新")
keys(OK)
expect("关闭自动更新")
keys(BACK)
keys(OK)
keys(OK)
assert "已是最新" in expect("Local")
keys(BACK)
expect("节目表管理")
keys(DOWN, OK)
expect("导入节目规则")
keys(OK)
enter("http://127.0.0.1:18767/rules")
expect("取消")
keys(DOWN)
expect("安装")
keys(OK)
expect("已启用")
keys(OK)
keys(OK)
expect("已停用")
keys(OK)
keys(OK)
expect("已启用")
keys(BACK)
keys(RIGHT)
assert any("Sport" in row and "Cup" in row for row in expect("Cup"))
keys(OK)
expect("Path A")
keys(DOWN, DOWN, OK)
expect("查找正确节目")
keys(OK)
enter("Chosen")
choose("Chosen  ·  Sport")
labels = screen()[0]
assert "节目更正已保存" in labels
assert len([row for row in labels if "Chosen" in row and "Cup" in row]) == 1
keys(LEFT)
expect("Path A")
keys(OK, BACK)
time.sleep(1)
connection, frames = player()
assert connection and frames > 5
keys(OK)
choose("更正当前节目")
assert "Chosen" in expect("恢复自动识别")[0]
keys(OK)
expect("更正当前节目")
keys(OK)
assert "恢复自动识别" not in expect("查找正确节目")
assert player()[0] == connection
print("PASS guide and editorial")
