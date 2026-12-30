"""Loopback-only fixture for --verify-guide-refresh. Restart for each run."""
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from collections import Counter
from time import sleep, time

calls = Counter()
modified = "Wed, 16 Dec 2026 01:00:00 GMT"
now = datetime.now(timezone.utc)
start = (now - timedelta(minutes=15)).strftime("%Y%m%d%H%M%S")
end = (now + timedelta(hours=1)).strftime("%Y%m%d%H%M%S")


class Fixture(BaseHTTPRequestHandler):
    def send(self, status, body="", tag=None):
        data = body.encode()
        self.send_response(status)
        if tag:
            self.send_header("ETag", tag)
            self.send_header("Last-Modified", modified)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if data:
            self.wfile.write(data)

    def do_GET(self):
        if self.path == "/received":
            return self.send(200, str(calls["/a"]))
        if self.path == "/live":
            return self.send(200, '#EXTM3U\n#EXTINF:-1 tvg-id="a",One\n/a.m3u8\n#EXTINF:-1 tvg-id="b",Two\n/b.m3u8\n')
        if self.path not in ("/a", "/b"):
            return self.send(404)
        calls[self.path] += 1
        n = calls[self.path]
        key = self.path[1:]
        tag = self.headers.get("If-None-Match")
        date = self.headers.get("If-Modified-Since")
        print(time(), key, n, tag, date, flush=True)
        if key == "a":
            if n in (2, 3, 4) and (tag != '"a1"' or date != modified):
                return self.send(412)
            if n == 2:
                return self.send(304)
            if n == 3:
                return self.send(200, "<tv><programme", '"poison"')
            if n in (5, 9):
                sleep(5)
            if n == 7:
                sleep(1)
            if n == 8:
                sleep(35)
        elif n == 1:
            return self.send(304)
        body = (f'<tv><channel id="{key}"><display-name>{key}</display-name></channel>'
                f'<programme start="{start}" stop="{end}" channel="{key}"><title>{key}{n}</title></programme></tv>')
        try:
            self.send(200, body, f'"{key}{n}"')
        except BrokenPipeError:
            pass


ThreadingHTTPServer(("127.0.0.1", 18768), Fixture).serve_forever()
