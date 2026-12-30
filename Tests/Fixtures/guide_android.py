"""Serve synthetic P4-G data and the ordinary P4-E media paths."""
import json
import signal
import tempfile
import time
from http.server import ThreadingHTTPServer
from pathlib import Path
from watch_paths import Watch, guide, generate


class Fixture(Watch):
    def do_GET(self):
        if self.path in ("/channels.json", "/programmes.json"):
            data = (Path(__file__).resolve().parents[2] / "Rules" / self.path[1:]).read_bytes()
            tag = '"shared-1"'
            code = 304 if self.headers.get("If-None-Match") == tag else 200
            print(int(time.time()), "RULE", self.path, code, flush=True)
            self.send_response(code)
            self.send_header("ETag", tag)
            self.send_header("Content-Length", str(len(data) if code == 200 else 0))
            self.end_headers()
            if code == 200:
                self.wfile.write(data)
            return
        if self.path == "/rules":
            pack = dict(version=1, kind="programme", id="fixture", name="Local", contentVersion="1",
                        categories=[dict(id="sport", path=["Sport"])], rules=[
                            dict(id=key, name=name, category="sport", aliases=[alias],
                                 fields=["title"], mode="exact", presentation="programme")
                            for key, name, alias in [("cup", "Cup", "Tournament"), ("chosen", "Chosen", "Final")]])
            return self.send(json.dumps(pack).encode(), "application/json")
        if self.path == "/feed":
            tag = self.headers.get("If-None-Match")
            if not tag:
                self.server.checks = 0
            self.server.checks += 1
            n = self.server.checks
            code = 200 if n in (1, 3) else 304
            if n > 1 and (tag != '"valid"' or self.headers.get("If-Modified-Since") != self.date):
                code = 412
            print(int(time.time()), "GUIDE", n, code, flush=True)
            body = self.server.xml if n == 1 else b"<broken" if n == 3 else b""
            self.send_response(code)
            self.send_header("Content-Length", str(len(body)))
            if code == 200:
                self.send_header("ETag", '"valid"' if n == 1 else '"bad"')
                self.send_header("Last-Modified", self.date)
            self.end_headers()
            self.wfile.write(body)
            return
        super().do_GET()

    date = "Wed, 16 Dec 2026 01:00:00 GMT"


if __name__ == "__main__":
    def stop(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, stop)
    with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer(("127.0.0.1", 18767), Fixture) as server:
        server.root = Path(directory)
        generate(server.root)
        server.xml = guide()
        print("READY", flush=True)
        server.serve_forever()
