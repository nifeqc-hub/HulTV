"""Seed disposable, two-source SQLite catalogs with the real playback history API."""
import ctypes as c
import json
from pathlib import Path
import sys


def seed(lib, folder, count):
    path = folder / f"channels-{count}.sqlite"
    if path.exists():
        raise FileExistsError(path)
    core = lib.iptv_open(bytes(path))
    if not core:
        raise RuntimeError("open failed")

    def send(**fields):
        ptr = lib.iptv_request(core, json.dumps(fields).encode())
        if not ptr:
            raise RuntimeError("empty reply")
        try:
            reply = json.loads(c.string_at(ptr))
            if "error" in reply:
                raise ValueError(reply["error"])
            return reply
        finally:
            lib.iptv_free_reply(ptr)

    try:
        for slot, lane in enumerate(("main", "spare"), 1):
            text = "#EXTM3U\n" + "".join(
                f'#EXTINF:-1 tvg-id="s6-{i}" group-title="Group {i//50}",Channel {i:04d}\n'
                f'http://127.0.0.1:18767/A/{lane}.m3u8?channel={i}\n' for i in range(count))
            # The watch fixture has a strict path matcher. Keep the resume URL query-free.
            text = text.replace("?channel=0\n", "\n")
            snapshot = send(kind="import", slot=slot, name=lane, namespace="s6", text=text)
        rows = snapshot["channels"]
        assert len(rows) == count and all(row["line_count"] == 2 for row in rows)
        channel = next(row for row in rows if row["name"] == "Channel 0000")
        cmd = send(kind="select", id=channel["id"], now=1)["command"]
        assert cmd["address"].endswith("/A/main.m3u8")
        output = send(kind="media", event="output", attempt=cmd["attempt"], now=2)
        assert output["history"]["last_channel"] == channel["id"]
        print(path, count, flush=True)
    finally:
        lib.iptv_close(core)


if __name__ == "__main__":
    lib = c.CDLL(sys.argv[1])
    lib.iptv_open.argtypes = [c.c_char_p]
    lib.iptv_open.restype = c.c_void_p
    lib.iptv_request.argtypes = [c.c_void_p, c.c_char_p]
    lib.iptv_request.restype = c.c_void_p
    lib.iptv_free_reply.argtypes = lib.iptv_close.argtypes = [c.c_void_p]
    lib.iptv_free_reply.restype = lib.iptv_close.restype = None
    for size in (500, 6000):
        seed(lib, Path(sys.argv[2]), size)
