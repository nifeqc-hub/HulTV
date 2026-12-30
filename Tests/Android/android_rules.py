"""Fresh IPTVTest with localFixture, ordinary APK in zh-Hans, Tests/Fixtures/guide_android.py."""
import time
from android_remote import adb, keys, expect, hierarchy, OK, DOWN, BACK, UP, RIGHT, package


def subscribe(programme):
    file = "programmes.json" if programme else "channels.json"
    name = "Sample Programmes" if programme else "Sample Channels"
    start = "导入节目规则" if programme else "规则文件地址"
    expect(start)
    keys(OK)
    time.sleep(.6)
    adb("shell", "input", "text", "http://127.0.0.1:18767/" + file)
    keys(BACK)
    keys(DOWN)
    keys(OK)
    time.sleep(.7)
    preview = expect("取消")
    assert name in preview[0] and "规则订阅" in preview
    if not programme:
        assert "4 → 4" in "".join(preview)
    keys(DOWN, DOWN, OK)
    expect("24 h")
    keys(OK)
    time.sleep(.5)
    assert "24 h" in "".join(expect(name))
    for _ in range(2):
        keys(OK)
        keys(DOWN, OK)
        time.sleep(.5)
        assert "已是最新" in expect(name)
    keys(OK)
    keys(DOWN, DOWN, OK)
    assert "168 h" in "".join(expect(name))
    keys(OK)
    keys(OK)
    assert "已停用" in "".join(expect(name))
    keys(OK)
    keys(OK)
    assert "已启用" in "".join(expect(name))
    print("PASS", file)


expect("Path A")
keys(BACK)
keys(*[DOWN]*17, OK)
subscribe(False)
keys(BACK)
expect("频道规则库")
keys(*[UP]*11, OK)
subscribe(True)
adb("shell", "am", "force-stop", package)
time.sleep(.8)
adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
assert "Sports" in expect("竞技台")
keys(BACK)
keys(*[DOWN]*17, OK)
assert "168 h" in "".join(expect("Sample Channels"))
keys(OK)
keys(DOWN, DOWN, DOWN, OK)
keys(RIGHT, OK)
assert "规则订阅" not in "".join(expect("Sample Channels"))
keys(OK)
keys(DOWN, OK)
keys(RIGHT, OK)
expect("规则文件地址")
keys(DOWN, OK)
assert any("http://" in n.get("text", "") for n in hierarchy().iter("node"))
keys(BACK)
expect("局域网导入")
print("PASS restart, detach, delete, LAN cancellation")
