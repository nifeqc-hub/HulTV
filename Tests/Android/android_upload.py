"""Continue from android_rules.py. Upload from inside IPTVTest, without a real LAN peer."""
import os
from pathlib import Path
import re
import subprocess
import time
from android_remote import adb, serial, keys, expect, hierarchy, OK, DOWN, BACK, UP, RIGHT, LEFT


def send(body):
    nodes = hierarchy().iter("node")
    label = next(n.get("text") for n in nodes if "http://" in n.get("text", ""))
    match = re.search(r"http://(10\.0\.2\.\d+):(\d+)/([a-f0-9]{16})", label)
    assert match
    host, port, token = match.groups()
    assert "inet " + host + "/" in adb("shell", "ip", "-4", "-o", "addr", "show")
    header = (f"POST /{token} HTTP/1.1\r\nHost: {host}:{port}\r\nX-IPTV: upload\r\n"
              f"Origin: http://{host}:{port}\r\nContent-Length: {len(body)}\r\n\r\n")
    result = subprocess.run(["adb", "-P", os.environ["ANDROID_ADB_SERVER_PORT"], "-s", serial,
                             "shell", "-T", "toybox", "nc", "-w", "5", host, port],
                            input=header.encode() + body, stdout=subprocess.PIPE, timeout=10)
    assert b"204 No Content" in result.stdout
    time.sleep(.9)


expect("局域网导入")
keys(OK)
send((Path(__file__).resolve().parents[2] / "Rules/channels.json").read_bytes())
assert "Sample Channels" in expect("取消")[0]
keys(OK)
assert "Sample Channels" not in "".join(expect("局域网导入"))
keys(OK)
send((Path(__file__).resolve().parents[2] / "Rules/channels.json").read_bytes())
keys(DOWN, OK)
time.sleep(.5)
expect("Sample Channels")
keys(BACK)
keys(*[UP]*14, OK)
keys(DOWN, DOWN, DOWN)
expect("局域网导入")
keys(OK)
send(b"#EXTM3U\n#EXTINF:-1,Local Upload\nhttp://127.0.0.1:18767/A/main.m3u8\n")
assert "1 个频道" in "".join(expect("取消"))
keys(DOWN, OK)
time.sleep(.7)
assert "导入完成" in "".join(expect("编辑为 M3U"))
keys(BACK)
keys(UP, UP, UP, OK)
# The merged view may keep the selected channel from slot 2. Check slot 1 directly.
keys(UP, RIGHT, OK)
rows = expect("Local Upload")
assert "Path A" not in rows
keys(LEFT, LEFT, DOWN)
assert "Path A" in expect("2 · M3U 2")
print("PASS file preview, cancel, install, playlist replacement")
