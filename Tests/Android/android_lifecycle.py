"""Run with localFixture, guide_boundary.py and an isolated IPTVTest emulator."""
import time
from android_remote import adb, keys, package, player, screen, OK, HOME


def wait_player(playing):
    limit = time.monotonic() + 15
    while True:
        connection, frames = player()
        if (playing and connection and frames > 5) or (not playing and connection is None):
            return connection
        assert time.monotonic() < limit, (playing, connection, frames)
        time.sleep(.2)


def launch():
    adb("shell", "am", "start", "-W", "-a", "android.intent.action.MAIN",
        "-c", "android.intent.category.LAUNCHER", "-n", package + "/.LiveActivity")


pid = adb("shell", "pidof", package).strip()
initial = screen()[1]
assert initial and "Path A" in initial[0], initial
for cycle in range(4):
    keys(OK)
    print("Output", cycle, wait_player(True))
    if cycle == 3:
        # Decoder frames can precede visible output and the acknowledgement tick.
        time.sleep(2)
        assert player()[1] > 5
        assert not any("正在连接" in line for line in screen()[0])
    keys(HOME)
    wait_player(False)
    if cycle == 1:
        adb("shell", "am", "send-trim-memory", package, "BACKGROUND")
    launch()
    assert pid == adb("shell", "pidof", package).strip()
    texts, focus = screen()
    assert focus == initial and not any("正在连接" in line for line in texts)
    assert player()[0] is None
adb("shell", "am", "force-stop", package)
launch()
assert pid != adb("shell", "pidof", package).strip()
print("Cold output", wait_player(True))
keys(HOME)
wait_player(False)
print("PASS four warm returns, background trim, cold output and final release")
