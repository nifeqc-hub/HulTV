"""Fresh IPTVTest, localFixture + directoryFixture, ordinary APK in Simplified Chinese."""
from pathlib import Path
import re
import sys
import time
from android_remote import adb, hierarchy, keys, expect, player, screen, OK, UP, DOWN, LEFT, RIGHT, BACK

log = Path(sys.argv[1])


def playing(lane):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        conn, frames = player()
        if conn and frames > 5 and log.read_text().splitlines()[-1].endswith(lane):
            return conn, frames
        time.sleep(.25)
    raise AssertionError((lane, player(), log.read_text().splitlines()[-3:]))


def menu_width(count):
    tree = hierarchy()
    root = tree.find("node")
    parents = {child: node for node in tree.iter() for child in node}
    lists = [n for n in tree.iter("node") if n.get("class") == "android.widget.ListView"]
    assert len(lists) == count
    panel = lists[0]
    for _ in range(4):  # ListView, column, horizontal strip, directory, panel
        panel = parents[panel]
    def width(node):
        left, _, right, _ = map(int, re.findall(r"-?\d+", node.get("bounds")))
        return right - left
    print("Width", count, width(panel), width(root), [width(n) for n in lists])
    assert 0 < width(panel) <= width(root) // 2
    return width(panel)


rows = expect("Path A")
compact = menu_width(2)
assert "地区" not in rows and "League" in rows and "News" in rows
keys(OK)
connection, start = playing("A main")
expect("Path A")
assert menu_width(2) == compact
keys(LEFT, DOWN, RIGHT)
expect("Path C")
keys(LEFT, UP, LEFT)
assert "Path A" in "".join(expect("East"))
assert menu_width(3) > compact
keys(DOWN)
assert {"League", "Path B"} <= set(expect("West"))
keys(BACK)
assert "地区" not in expect("League")
keys(BACK)
keys(LEFT)
expect("Path A")
keys(UP, RIGHT, OK)
expect("Path D")
keys(UP, RIGHT, OK)
expect("Path A")
keys(LEFT, LEFT, DOWN)
expect("2 · M3U 2")
keys(RIGHT, RIGHT)
adb("shell", "input", "keyevent", "--longpress", OK)
time.sleep(.5)
assert "Cup" in "".join(expect("节目表绑定"))
keys(BACK)
assert "2 · M3U 2" in expect("Path A")
same, end = player()
assert same == connection and end > start
keys(OK)
assert playing("A spare")[0] != connection
expect("Path A")
keys(BACK, BACK)
keys(OK)
keys(OK)
rows = expect("M3U 2")
assert "当前" in rows[1] and not any("M3U 1" in r for r in rows)
keys(BACK)
keys(BACK)
keys(LEFT)
assert {"原始来源", "分组", "未分类"} <= set(expect("Path A"))
keys(BACK)
keys(BACK)
keys(*[DOWN] * 15, OK)
expect("简版频道菜单  ·  已停用")
keys(DOWN, OK)
rows = expect("Path A")
assert "来源" in rows and "电视频道" not in rows
keys(BACK)
expect("原始来源")
keys(*[UP] * 7, OK)
keys(OK)
assert "已保存备份" in expect("预览恢复")
keys(BACK)
keys(*[DOWN] * 6, OK)
expect("简版频道菜单  ·  已启用")
keys(*[UP] * 6, OK)
keys(DOWN, OK)
assert "停止播放" in screen()[0]
keys(RIGHT, OK)
assert "确认恢复" in screen()[0]
keys(RIGHT, OK)
expect("预览恢复")
keys(BACK)
keys(*[DOWN] * 6)
expect("简版频道菜单  ·  已停用")
keys(*[UP] * 15, OK)
assert "地区" in expect("Path A")
keys(BACK)
expect("频道")
print("PASS directory, no retune, raw lane, guide, compact restore")
