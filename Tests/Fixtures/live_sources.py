"""Local P4-F service. Includes the P4-E media paths, without logging credentials."""
import json
import signal
import tempfile
from http.server import ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit, parse_qs
from watch_paths import Watch, guide, generate


class Sources(Watch):
    def do_GET(self):
        parts = urlsplit(self.path)
        if parts.path == "/list":
            if self.headers.get("If-None-Match") == '"v1"':
                print("NOT_MODIFIED", flush=True)
                self.send_response(304)
                self.end_headers()
                return
            print("PLAYLIST", flush=True)
            body = b'#EXTM3U\n#EXTINF:-1 tvg-id="a",Alpha\n/A/main.m3u8\n'
            self.send_response(200)
            self.send_header("ETag", '"v1"')
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if parts.path == "/bad":
            return self.send(b"bad data", "text/plain")
        if parts.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "http://localhost:18767/list")
            self.end_headers()
            return
        if parts.path == "/panel/player_api.php":
            query = parse_qs(parts.query)
            action = query.get("action", ["auth"])[0]
            valid = query.get("username") == ["user"] and query.get("password") == ["a+b"]
            responses = {"auth": {"user_info": {"auth": int(valid)}},
                         "get_live_categories": [{"category_id": 1, "category_name": "News"}],
                         "get_live_streams": [{"stream_id": 77, "name": "Bravo", "category_id": 1}]}
            print("PANEL", action, valid, flush=True)
            return self.send(json.dumps(responses[action]).encode(), "application/json")
        if parts.path == "/panel/live/user/a%2Bb/77.m3u8":
            print("STREAM", flush=True)
            self.path = "/A/main.m3u8"
        elif parts.path.startswith("/panel/live/"):
            self.path = "/A/" + parts.path.split("/")[-1]
        super().do_GET()


if __name__ == "__main__":
    def stop(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, stop)
    with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer(("127.0.0.1", 18767), Sources) as server:
        server.root = Path(directory)
        generate(server.root)
        server.xml = guide()
        print("READY", flush=True)
        server.serve_forever()
