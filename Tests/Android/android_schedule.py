"""Fresh discoveryFixture on IPTVTest, ordinary APK, Path A initially focused."""
import time
from android_remote import adb, keys, expect, screen, player, package, UP, DOWN, RIGHT, OK, BACK


def restart():
    adb("shell", "am", "force-stop", package)
    adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
    time.sleep(2)
    assert player()[1] > 5


def preferences():
    keys(BACK)
    keys(*[DOWN] * 8, OK)
    keys(*[DOWN] * 3, OK)
    assert expect("关注节目")[0] == "Cup"


def enter(text):
    time.sleep(.7)
    adb("shell", "input", "text", text)
    keys(BACK)
    keys(DOWN)
    keys(OK)


keys(OK)
time.sleep(2)
connection, frames = player()
assert connection and frames > 5
keys(RIGHT)
keys(OK)
keys(*[DOWN] * 4, OK)
assert "同台 3 次，间隔约 168 小时" in screen()[0][1]
keys(BACK)
keys(DOWN, OK)
assert "同台样本不足" in screen()[0][1]
keys(BACK)
expect("播出频次  ·  Path B")
keys(BACK)
keys(BACK)
preferences()
keys(DOWN, OK)
expect("解除屏蔽")
keys(BACK, BACK, BACK, RIGHT)
assert "2 条" in expect("Offline")[0]
keys(BACK)
keys(OK)
keys(*[DOWN] * 6, OK)
assert "正在播出  ·  Cup" in expect("节目表绑定")[3]
keys(BACK)
keys(BACK)
assert player()[0] == connection
restart()
adb("shell", "input", "keyevent", "--longpress", OK)
time.sleep(.6)
keys(DOWN, OK)
enter("Cup")
assert "0 条" in expect("重新搜索")[0]
keys(BACK)
keys(BACK)
preferences()
keys(DOWN)
expect("解除屏蔽")
keys(OK)
keys(DOWN, OK)
keys(*[DOWN] * 3, OK)
enter("2359")
expect("23:59")
keys(DOWN, OK)
enter("0")
assert "时长（分钟）" in screen()[0]
keys(BACK)
expect("时长  ·  不限")
keys(BACK)
keys(OK)
assert "开播时间  ·  不限" in expect("不定期")
keys(OK)
keys(*[UP] * 4, OK)
assert "星期  ·  每天" in expect("每天")
keys(DOWN, DOWN, OK)
keys(*[DOWN] * 3, OK)
expect("UTC")
keys(DOWN, DOWN, OK)
enter("100")
expect("100 分钟")
keys(DOWN, OK)
keys(DOWN, DOWN, OK)
expect("Path A  ·  已选")
keys(BACK)
keys(DOWN, OK)
expect("已自定义")
restart()
keys(RIGHT)
keys(OK)
assert "Path B" not in "".join(expect("Path A"))
keys(BACK)
keys(BACK)
preferences()
keys(DOWN, DOWN, OK)
rows = expect("每天")
assert all(item in "".join(rows) for item in ("UTC", "100 分钟", "已选 1 个频道"))
keys(*[DOWN] * 7, OK)
keys(RIGHT, OK)
assert "已恢复默认排期" in expect("排期")
keys(BACK, BACK, BACK, RIGHT)
keys(OK)
assert "Path B" in "".join(expect("Path A"))
keys(BACK)
keys(BACK)
print("PASS frequency, blocking, schedule, persistence and reset")
