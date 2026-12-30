"""Fresh discoveryFixture, ordinary APK, English app locale on IPTVTest."""
import time
from android_remote import adb, keys, expect, player, screen, DOWN, OK, RIGHT, BACK


def search(text):
    keys(OK)
    time.sleep(.7)
    adb("shell", "input", "text", text.replace(" ", "%s"))
    keys(BACK)
    keys(DOWN)
    keys(OK)


expect("Path A")
keys(OK, BACK)
time.sleep(2)
connection, frames = player()
assert connection and frames > 5
keys(RIGHT)
rows = expect("Cup")
assert "3 results" in rows[0] and "Filter and Search" in rows[1]
keys(OK)
keys(*[DOWN] * 4, OK)
summary = screen()[0][1]
assert "Airings on this channel 3" in summary and "168 h" in summary
keys(BACK)
keys(BACK)
keys(BACK)
adb("shell", "input", "keyevent", "--longpress", OK)
time.sleep(.6)
expect("Search Channels")
search("Path B")
assert expect("Path B")[0].endswith("1 channel")
keys(BACK)
keys(DOWN)
search("Cup")
assert expect("Cup")[0].endswith("1 result")
keys(BACK)
keys(BACK)
assert player()[0] == connection
print("PASS localised guide, frequency, search counts and uninterrupted playback")
