import os
import re
import subprocess
import time
import xml.etree.ElementTree as ET

package = "local.beck.iptv"
serial = os.environ["ANDROID_SERIAL"]
UP, DOWN, LEFT, RIGHT, OK, BACK, HOME = 19, 20, 21, 22, 23, 4, 3


def adb(*args):
    return subprocess.check_output(["adb", "-P", os.environ["ANDROID_ADB_SERVER_PORT"],
                                    "-s", serial, *map(str, args)], text=True, timeout=15)


def keys(*events):
    adb("shell", "input", "keyevent", *events)
    time.sleep(.35)


def hierarchy():
    target = "/data/local/tmp/iptv.xml"
    # During a locale change the accessibility root can briefly be unavailable.
    # Never consume an old dump or resend the previous remote action.
    for attempt in range(3):
        adb("shell", "rm", "-f", target)
        result = adb("shell", "uiautomator", "dump", target)
        if "dumped to" in result:
            break
        time.sleep(.4)
    else:
        raise AssertionError(("UI hierarchy unavailable", result))
    root = ET.fromstring(adb("exec-out", "cat", target))
    adb("shell", "rm", "-f", target)
    return root


def screen():
    root = hierarchy()
    texts = [n.get("text") for n in root.iter("node") if n.get("text")]
    focused = [n.get("text") for n in root.iter("node") if n.get("selected") == "true"]
    print("UI", texts, focused)
    return texts, focused


def expect(label):
    texts, focus = screen()
    assert focus and label in focus[0], (label, texts, focus)
    return texts


def choose(title):
    texts, focus = screen()
    delta = texts.index(title) - texts.index(focus[0])
    keys(*([DOWN if delta > 0 else UP] * abs(delta)), OK)


def player():
    dump = adb("shell", "dumpsys", "media.player")
    match = re.search(r"packageName: local\.beck\.iptv[^\n]*connId\((\d+)\)", dump)
    if not match:
        return None, 0
    client = dump[match.end():].split("AttributionSource(", 1)[0]
    frames = re.search(r"numFramesTotal\((\d+)\)", client)
    return match[1], int(frames[1]) if frames else 0


if not serial.startswith("emulator-") or adb("emu", "avd", "name").splitlines()[0] != "IPTVTest":
    raise SystemExit("Requires isolated IPTVTest emulator")
