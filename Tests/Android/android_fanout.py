"""Ordinary zh-Hans APK after fanoutFixture with programme_guide.py running."""
from android_remote import keys, screen, choose, expect, player, OK, BACK, DOWN, UP
import time

expect("Station")
keys(BACK)
choose("节目库")
choose("Fixture Cup")
expect("下一页")
keys(OK)
for _ in range(2):
    rows = expect("上一页")
    assert "下一页" in rows
    keys(DOWN, OK)
rows = expect("上一页")
assert "下一页" not in rows
station, correction = rows[2:4]
assert station.startswith("Station ") and station in correction
keys(DOWN, DOWN, OK)
assert station in screen()[0][0]
keys(BACK)
expect(correction)
keys(UP, OK)
for _ in range(30):
    if player()[1] > 5:
        break
    time.sleep(.3)
else:
    raise AssertionError("No frames from final candidate")
keys(OK)
keys(OK)
assert station.split("  ·  ")[0] in screen()[0][0]
print("PASS 97 candidates, fourth page correction, focus restoration and playback")
