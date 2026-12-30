"""Fresh discoveryFixture, zh-Hans, ordinary APK. Leave Path A focused."""
import time
from android_remote import adb, keys, expect, player, RIGHT, OK, BACK, UP, DOWN

expect("Path A")
keys(OK, BACK)
deadline = time.monotonic() + 15
while True:
    connection, first = player()
    if connection and first > 5:
        break
    assert time.monotonic() < deadline, "No initial video frames"
    time.sleep(.2)

# Exit before the query completes. An old response must not reopen its menu
# or close the final programme window.
adb("shell", "input", "keyevent", *([RIGHT, BACK] * 12), RIGHT)
time.sleep(.6)
expect("Cup")
keys(*([DOWN, UP] * 12))
expect("Cup")
keys(OK)
expect("Path A")
keys(BACK, BACK)
last_connection, last = player()
assert last_connection == connection and last > first, (connection, first, last_connection, last)
print("PASS same playback connection, advancing video frames", first, last)
