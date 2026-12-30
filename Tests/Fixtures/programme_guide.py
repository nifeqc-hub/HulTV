"""Local Debug fixture for --verify-p3. No network media or real addresses."""
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit
import gzip
import json
import re
import subprocess
import tempfile

now = datetime.now(timezone.utc).replace(second=0, microsecond=0)
start = now - timedelta(minutes=30)
media = tempfile.TemporaryDirectory(prefix="iptv-p3-")
root = Path(media.name)
subprocess.run([
    "ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i",
    "testsrc2=size=320x180:rate=25", "-f", "lavfi", "-i", "sine=frequency=550",
    "-t", "48", "-c:v", "libx264", "-preset", "ultrafast", "-g", "50",
    "-sc_threshold", "0", "-c:a", "aac", "-hls_time", "2", "-hls_playlist_type",
    "vod", "-f", "hls", "b.m3u8"
], cwd=root, check=True)
guide_calls = 0
series_calls = 0

def timestamp(value, hours):
    return value.astimezone(timezone(timedelta(hours=hours))).strftime("%Y%m%d%H%M%S %z")

def showing(station, began, ended, title, zone=0, event=None):
    identity = f'<episode-num system="event-id">{event}</episode-num>' if event else ""
    return f'<programme start="{timestamp(began, zone)}" stop="{timestamp(ended, zone)}" channel="{station}"><title>{title}</title>{identity}</programme>'

def station(key, name):
    return f'<channel id="{key}"><display-name>{name}</display-name></channel>'

def playlist(rows):
    return '#EXTM3U x-tvg-url="/guide.xml.gz"\n'  + "\n".join(f'#EXTINF:-1 tvg-id="{key}",{name}\n{address}' for key,name,address in rows) + "\n"

guide = "<tv>" + station("fixture-a", "Guide A") + station("fixture-b", "Guide B") + station("manual-b", "Manual B")
guide += showing("fixture-a", start, now+timedelta(hours=1), "Fixture Cup", 8, "cup-1")
guide += showing("fixture-b", start, now+timedelta(hours=1), "Fixture Cup", -5, "cup-1")
guide += showing("fixture-a", now+timedelta(hours=2), now+timedelta(hours=3), "Fixture Cup", 0, "cup-1")
guide += showing("fixture-a", now+timedelta(hours=4), now+timedelta(hours=5), "Fixture News")
guide += showing("fixture-b", now+timedelta(hours=4), now+timedelta(hours=5), "Fixture News")
guide += showing("manual-b", start, now+timedelta(hours=1), "Fixture Cup", 0, "cup-1") + "</tv>"
guide = gzip.compress(guide.encode())
benchmark_start = now - timedelta(hours=10)
benchmark_guide = "<tv>" + "".join(station(f"bench-{i}", f"Benchmark {i}") for i in range(120))
benchmark_guide += "".join(
    showing(f"bench-{i}", benchmark_start+timedelta(minutes=30*j),
            benchmark_start+timedelta(minutes=30*(j+1)), f"Benchmark {i} programme {j}")
    for j in range(200) for i in range(120)
) + "</tv>"
benchmark_guide = gzip.compress(benchmark_guide.encode())

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        return

    def send(self, payload="", status=200, kind="text/plain"):
        if isinstance(payload, str):
            payload = payload.encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        global guide_calls, series_calls
        path = urlsplit(self.path).path
        if path == "/primary.m3u":
            self.send(playlist([("fixture-a", "Fixture A", "/b.m3u8?lane=main-a"), ("fixture-b", "Fixture B", "/missing.m3u8")]))
        elif path == "/backup.m3u":
            self.send(playlist([("fixture-a", "Fixture A", "/b.m3u8?lane=alternate-a"), ("fixture-b", "Fixture B", "/b.m3u8?lane=alternate-b")]))
        elif path in ("/programme-alpha.json", "/programme-beta.json"):
            identity = path.removeprefix("/programme-").removesuffix(".json")
            self.send(json.dumps({"version": 1, "kind": "programme", "id": identity,
                "name": f"Editorial {identity.title()}", "contentVersion": "fixture-1",
                "categories": [{"id": "sports", "path": ["Sports", "Fixtures"], "sports": True}],
                "rules": [{"id": "cup", "name": f"Editorial {identity.title()}", "category": "sports",
                           "aliases": ["Fixture Cup"], "fields": ["title"], "mode": "exact", "presentation": "event",
                           "discovery": {"namespace": "fixture", "stations": ["fixture-a"], "zone": "UTC",
                                         "confirmed": {"start": int(now.timestamp()), "end": int(now.timestamp()) + 86400}}}]
            }), kind="application/json")
        elif path == "/series.xml":
            began = start - timedelta(weeks=max(0, 2-series_calls))
            series_calls += 1
            self.send("<tv>" + station("fixture-a", "Guide A") +
                      showing("fixture-a", began, began+timedelta(hours=2), "Fixture Cup") + "</tv>")
        elif path == "/other.xml":
            self.send(guide, kind="application/gzip")
        elif path == "/guide.xml.gz":
            guide_calls += 1
            # The stale selection test requires a real content change after rollback.
            changed = gzip.compress(gzip.decompress(guide).replace(b'</programme>', b'<desc>Revised</desc></programme>', 1))
            self.send(gzip.compress(b"<tv><programme") if guide_calls == 2 else changed if guide_calls >= 3 else guide, kind="application/gzip")
        elif path == "/benchmark.m3u":
            self.send(playlist([(f"bench-{i}", f"Benchmark {i}", "/b.m3u8") for i in range(120)]))
        elif path == "/benchmark.xml.gz":
            self.send(benchmark_guide, kind="application/gzip")
        elif re.fullmatch(r"/b\d*\.(m3u8|ts)", path) and (root / path[1:]).exists():
            self.send((root / path[1:]).read_bytes(), kind="application/vnd.apple.mpegurl" if path.endswith("m3u8") else "video/mp2t")
        else:
            self.send(status=404)

if __name__ == "__main__":
    import signal
    def stop(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, stop)
    with media, ThreadingHTTPServer(("127.0.0.1", 18767), Handler) as server:
        server.serve_forever()
