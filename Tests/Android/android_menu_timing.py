"""Android TV 14, ordinary APK on IPTVTest seeded with menuFixture."""
import re
import time
from android_menu_layout import first, launch
from android_remote import adb, expect, BACK, OK

# View flags in dumpsys show visibility, focus and selection on API 34.
def ready():
    dump = adb("shell", "dumpsys", "activity", "top")
    _, marker, menu = dump.rpartition("local.beck.iptv.ChannelMenu{")
    if not marker or not re.match(r"\S+ V", menu):
        return False
    return bool(re.search(r"android.widget.ListView\{\S+ V\S+ .F.*\n\s*android.widget.TextView\{\S+ V\S+ ..S", menu))


if __name__ == "__main__":
    launch("zh-Hans")
    expect(first)
    samples = []
    for _ in range(20):
        adb("shell", "input", "keyevent", BACK)
        time.sleep(.25)
        assert not ready()
        start = time.monotonic()
        adb("shell", "input", "keyevent", OK)
        while not ready():
            assert time.monotonic() - start < 3, "missing selected row"
            time.sleep(.01)
        samples.append(round((time.monotonic() - start) * 1000, 1))
    expect(first)
    p95 = sorted(samples)[18]
    print("Settings to channel focus, including adb and dumpsys, ms", samples, "P95", p95)
    assert p95 <= 300
