"""After android_backup.py, check overwrite and leaving preview via Home."""
import time
from android_remote import adb, keys, expect, screen, package, DOWN, RIGHT, OK, HOME

expect("Alpha")
keys(DOWN, DOWN, DOWN, OK)
keys(*[DOWN] * 9, OK)
keys(OK)
keys(RIGHT, OK)
assert "已保存备份" in expect("预览恢复")
keys(OK)
preview, _ = screen()
assert preview[preview.index("需重新填写") + 1] == "0"
keys(HOME)
time.sleep(1)
adb("shell", "am", "start", "-W", "-n", package + "/.LiveActivity")
time.sleep(.7)
assert "已恢复" not in expect("预览恢复")
keys(OK)
assert "确认恢复" in screen()[0]
keys(OK)
expect("预览恢复")
print("PASS overwrite, Home dismiss and fresh preview")
