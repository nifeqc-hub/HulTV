"""Short paired gfxinfo windows using the discoveryFixture on IPTVTest."""
from pathlib import Path
import sys
import time
from android_remote import adb, keys, expect, player, RIGHT, OK, BACK, UP, DOWN, HOME, package

folder = Path(sys.argv[1])
expect("Path A")
keys(OK, BACK)
deadline = time.monotonic() + 15
while True:
    connection, first = player()
    if connection and first > 5:
        break
    assert time.monotonic() < deadline
    time.sleep(.2)
time.sleep(1)
for name in ["play", "browse", "return"]:
    before, n = player()
    adb("shell", "dumpsys", "gfxinfo", package, "reset")
    start = time.monotonic()
    if name == "browse":
        adb("shell", "input", "keyevent", *([RIGHT, BACK] * 12), RIGHT)
        time.sleep(.6)
        keys(*([DOWN, UP] * 12))
        keys(BACK)
    time.sleep(max(0, start + 6 - time.monotonic()))
    result = adb("shell", "dumpsys", "gfxinfo", package, "framestats")
    (folder / ("frames-" + name + ".txt")).write_text(result)
    after, count = player()
    print(name, round(time.monotonic() - start, 2), before, after, n, count)
    assert before == after == connection and count > n
keys(HOME)
