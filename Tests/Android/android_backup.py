"""Run on a fresh IPTVTest sourceFixture with the ordinary APK."""
import time
from android_remote import adb, keys, expect, screen, player, package, UP, DOWN, RIGHT, OK, BACK, HOME


def feed():
    keys(OK)
    time.sleep(.7)
    adb("shell", "input", "text", "http://127.0.0.1:18767/list")
    keys(BACK)
    for _ in range(3):
        keys(DOWN)
    keys(OK)
    time.sleep(.7)
    assert "订阅已保存" in expect("立即刷新")


def restart():
    keys(HOME)
    adb("shell", "am", "force-stop", package)
    adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
    time.sleep(2)
    assert player()[1] > 5


def preview(pending, action):
    rows, _ = screen()
    assert "恢复预览" in rows[0] and action in rows
    for item in ("订阅 2", "需重新填写 " + str(pending), "将移除 0", "收藏 1"):
        label, count = item.rsplit(" ", 1)
        assert rows[rows.index(label) + 1] == count, rows


expect("Alpha")
keys(DOWN, OK)
time.sleep(2)
connection, frames = player()
assert connection and frames > 5
keys(OK)
keys(DOWN, DOWN, DOWN, OK)
expect("取消收藏")
keys(BACK)
keys(BACK)
keys(*[DOWN] * 9, OK)
keys(OK)
assert "已保存备份" in expect("预览恢复")
keys(UP, OK)
assert "替换备份" in screen()[0]
keys(OK)
expect("创建备份")
keys(DOWN, OK)
preview(0, "停止播放")
keys(OK)
expect("预览恢复")
assert player()[0] == connection
keys(OK)
keys(RIGHT, OK)
preview(0, "确认恢复")
assert player()[0] is None
keys(BACK)
expect("预览恢复")
keys(BACK)
keys(*[UP] * 9, OK)
expect("Bravo")
keys(OK)
time.sleep(2)
keys(OK)
keys(DOWN, DOWN, DOWN, OK)
expect("收藏频道")
keys(BACK)
keys(BACK)
keys(DOWN, DOWN, DOWN, OK)
keys(DOWN)
feed()
keys(BACK)
keys(*[DOWN] * 6, OK)
keys(DOWN, OK)
preview(1, "确认恢复")
keys(BACK)
expect("预览恢复")
keys(OK)
preview(1, "确认恢复")
assert player()[0] is None
keys(RIGHT, OK)
assert "已恢复" in expect("预览恢复")
keys(BACK)
assert any("Alpha feed" in row and "需重新填写" in row for row in expect("备份与恢复"))
restart()
keys(OK)
assert "取消收藏" in expect("播放来源")
keys(BACK)
keys(BACK)
keys(DOWN, DOWN, DOWN, OK)
assert not any("立即刷新" in row for row in expect("重新填写 M3U"))
feed()
keys(BACK)
keys(UP, UP, UP, OK)
assert "Alpha" in screen()[0]
print("PASS preview, cancellation, stop, restore, favorite, pending and refill")
