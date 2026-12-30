"""Ordinary zh-Hans APK after hintFixture with a fresh programme_guide.py server."""
from android_remote import adb, keys, screen, choose, expect, BACK, OK, RIGHT, package

expect("Fixture A")
keys(BACK)
choose("节目表管理")
choose("从直播源添加节目表")
item = "M3U 1 · 127.0.0.1 · 1.0"
rows = expect(item)
assert len([row for row in rows if "127.0.0.1" in row]) == 1
assert all("guide.xml" not in row for row in rows)
keys(OK)
assert "添加" in screen()[0]
keys(BACK)
expect(item)
keys(OK)
keys(RIGHT, OK)
rows = expect("M3U 1")
assert any("2/2" in row for row in rows), rows

# Confirm the subscription survives process death. The fixture deliberately
# returns malformed XML for the second GET. A later manual retry must recover.
adb("shell", "am", "force-stop", package)
adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
expect("Fixture A")
keys(BACK)
choose("节目表管理")
expect("M3U 1")
keys(OK)
expect("立即刷新")
keys(OK)
rows = expect("M3U 1")
assert any("2/2" in row for row in rows) and "失败" in "".join(rows), rows
keys(OK)
expect("立即刷新")
keys(OK)
rows = expect("M3U 1")
assert any("2/2" in row for row in rows) and "失败" not in "".join(rows), rows
print("PASS EPG candidate, cancellation, confirmation, restart, malformed refresh and recovery")
