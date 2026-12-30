"""Run on a fresh localFixture against guide_boundary.py. Argument is the fixture log."""
from pathlib import Path
import sys
import time
from android_remote import keys, expect, player, OK, DOWN, BACK


def boundaries():
    return [int(line.split()[1]) for line in Path(sys.argv[1]).read_text().splitlines()
            if line.startswith("edge ")]


edge, = boundaries()
keys(OK)
limit = time.monotonic() + 12
while True:
    connection, frames = player()
    if connection and frames > 5:
        break
    assert time.monotonic() < limit
    time.sleep(.2)
keys(OK)
keys(*[DOWN] * 6, OK)
initial = expect("节目表绑定")
assert "正在播出  ·  Before" in initial[3] and "接下来  ·  After" in initial[4]
time.sleep(max(0, edge + 2 - time.time()))
changed = expect("节目表绑定")
assert "正在播出  ·  After" in changed[4] and "正在播出" not in changed[3]
same, advanced = player()
assert same == connection and advanced > frames
assert boundaries() == [edge]
keys(BACK, BACK)
print("PASS one guide download, local boundary, focus retained, same player", frames, advanced)
