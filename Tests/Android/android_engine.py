"""Run on the dedicated Android TV 14 IPTVTest AVD seeded with engineFixture."""
import time
from android_remote import adb, expect, keys, player, DOWN, UP, OK, BACK, HOME


def open_player():
    keys(OK)
    keys(*([DOWN] * 8))
    expect("播放器")
    keys(OK)


def main():
    expect("Fixed")
    keys(OK, BACK)
    time.sleep(2)
    open_player()
    expect("MediaPlayer")
    keys(DOWN, OK)
    time.sleep(3)
    open_player()
    assert any("TVEngine" in row and "当前" in row for row in expect("TVEngine"))
    assert player()[0] is None
    keys(BACK, BACK)
    keys(DOWN)
    time.sleep(3)
    assert player()[1] > 5, player()
    open_player()
    assert any("MediaPlayer" in row and "当前" in row for row in expect("MediaPlayer"))
    keys(DOWN, OK)
    time.sleep(1)
    keys(HOME)
    time.sleep(5)
    assert player()[0] is None
    assert not adb("logcat", "-b", "crash", "-d").count("Process: local.beck.iptv")
    print("PASS engine retry, default on channel change, Home")


if __name__ == "__main__":
    main()
