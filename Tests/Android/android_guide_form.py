"""Continue from android_guide.py on the dedicated emulator."""
import time
from android_remote import adb, keys, expect, choose, BACK, OK, DOWN, RIGHT, UP


keys(BACK)
keys(BACK)
keys(BACK)
choose("节目表管理")
choose("添加节目表订阅")
time.sleep(.7)
adb("shell", "input", "text", "http://127.0.0.1:18767/guide.xml.gz")
keys(BACK)
for _ in range(3):
    keys(DOWN)
keys(OK)
time.sleep(1)
assert "订阅已保存" in expect("XMLTV")
keys(OK)
choose("停用")
assert "已停用" in expect("XMLTV")[2]
keys(OK)
choose("删除节目表")
keys(BACK)
expect("删除节目表")
keys(OK)
keys(RIGHT)
keys(OK)
keys(UP)
assert not any("XMLTV " in item for item in expect("Local"))
print("PASS guide form")
