"""Run after sourceFixture, on the ordinary APK."""
import sys
import time
from pathlib import Path
from android_remote import package, adb, keys, player, screen, expect, choose, DOWN, OK, BACK, HOME

log = Path(sys.argv[1])


def name(value):
    adb("shell", "input", "text", value)
    keys(BACK)
    keys(DOWN)
    keys(OK)


def playing():
    for _ in range(30):
        conn, frames = player()
        if frames > 5:
            print("PASS output", conn, frames)
            return
        time.sleep(.25)
    raise AssertionError(player())


assert log.read_text().splitlines()[-1] == "NOT_MODIFIED"
expect("Alpha")
keys(DOWN, OK)
playing()
assert "STREAM" in log.read_text()
keys(OK)
choose("收藏频道")
expect("取消收藏")
keys(DOWN, OK)
expect("新建分组")
keys(OK)
name("Sport")
expect("Sport")
keys(OK)
expect("已加入")
keys(HOME)
adb("shell", "am", "force-stop", package)
adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
playing()
keys(BACK)
choose("我的频道")
assert any("Sport" in s for s in expect("收藏"))
keys(OK)
expect("Bravo")
keys(OK)
playing()
keys(BACK)
choose("我的频道")
keys(DOWN, OK)
expect("Bravo")
keys(DOWN, OK)
name("Games")
expect("Games")
keys(BACK)
expect("我的频道")
keys(DOWN, OK)
expect("立即刷新")
before = log.read_text().count("NOT_MODIFIED")
keys(OK)
time.sleep(.7)
assert "已是最新" in expect("立即刷新")
assert log.read_text().count("NOT_MODIFIED") == before + 1
keys(BACK)
expect("直播源 1")
print("PASS settings")
