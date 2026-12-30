"""Loopback fixtures for the tvOS simulator's --verify-live-inputs run.

Run with Python 3 and ffmpeg on the Mac. Pass the printed base URL and a
permitted HLS URL as the flag's two arguments on a disposable simulator.
For an offline run, omit the list-stream argument and pass the printed base
URL with /hls/direct.m3u8 appended as the second flag argument. The report is
in the app data container at Library/Caches/live-inputs-qa.txt.
"""

import argparse
import base64
import json
import re
import secrets
import subprocess
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from time import monotonic, sleep
from urllib.parse import parse_qs, urlsplit


def serve(list_stream, sample):
    tvh_rows = [
        {"uuid": "a" * 32, "name": "Tvheadend One", "enabled": True},
        {"uuid": "b" * 32, "name": "Tvheadend Disabled", "enabled": False},
        {"uuid": "c" * 32, "name": "Tvheadend Two", "enabled": True},
    ]
    tickets = {}
    streamed = set()
    boxcast = {"live": False, "views": []}
    schedule_reference = datetime.now(timezone.utc).replace(microsecond=0)

    def event(identifier, name, start, stop, **flags):
        return {
            "id": identifier,
            "name": name,
            "starts_at": (schedule_reference + timedelta(seconds=start)).isoformat(),
            "stops_at": (schedule_reference + timedelta(seconds=stop)).isoformat(timespec="milliseconds"),
            **flags,
        }

    class Handler(BaseHTTPRequestHandler):
        def log_request(self, code="-", size="-"):
            self.log_message('%s %s %s', self.command, urlsplit(self.path).path, code)

        def reply(self, body, content_type):
            self.send_response(200)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path.startswith(("/boxcast-test/", "/channels/", "/broadcasts/")):
                self.boxcast_live()
            elif self.path.startswith("/tvh/"):
                self.tvheadend()
            elif self.path == "/channels.m3u":
                stream = list_stream or f"http://127.0.0.1:{self.server.server_port}/hls/list.m3u8"
                self.reply(f"#EXTM3U\n#EXTINF:-1,List public test\n{stream}\n".encode(), "audio/x-mpegurl")
            elif self.path == "/redirect-playlist":
                self.send_response(302)
                self.send_header("Location", "/fixtures/channels.m3u")
                self.end_headers()
            elif self.path == "/fixtures/channels.m3u":
                self.reply(b"#EXTM3U\n#EXTINF:-1,Relative channel\n../auto/v19.1\n", "audio/x-mpegurl")
            elif self.path == "/live.m3u8":
                self.reply(b"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6,\nsegment.ts\n", "application/vnd.apple.mpegurl")
            elif self.path == "/lineup.json":
                # The endpoint advertises a different host, as a tuner queried by mDNS can do.
                port = self.server.server_port
                lineup = [
                    {"GuideNumber": "19.1", "GuideName": "Simulated HDHomeRun", "URL": f"http://192.0.2.10:{port}/auto/v19.1"},
                    {"GuideNumber": "19.2", "GuideName": "Protected fixture", "URL": f"http://192.0.2.10:{port}/auto/v19.2", "DRM": 1},
                ]
                self.reply(json.dumps(lineup).encode(), "application/json")
            elif self.path == "/auto/v19.1":
                self.stream_tuner()
            elif self.path.startswith("/hls/"):
                self.hls_fixture(self.path.removeprefix("/hls/"))
            else:
                self.send_error(404)

        def boxcast_live(self):
            request = urlsplit(self.path)
            query = parse_qs(request.query)
            if request.path == "/boxcast-test/go-live":
                boxcast["live"] = True
                self.reply(b"{}", "application/json")
            elif request.path == "/boxcast-test/views":
                self.reply(json.dumps(boxcast["views"]).encode(), "application/json")
            elif request.path == "/channels/partner-fixture/broadcasts" and query.get("q") == ["timeframe:current"]:
                broadcasts = [
                    event("ticketed", "Ticketed broadcast", -300, 600, is_ticketed=True),
                    event("private", "Private broadcast", -300, 600, is_private=True),
                    {"id": "finished"},
                    event("authorized-live", "Live studio & guests", -300, 600, description="From the publisher"),
                ] if boxcast["live"] else []
                self.reply(json.dumps(broadcasts).encode(), "application/json")
            elif request.path == "/channels/partner-fixture/broadcasts" and query.get("q") == ["timeframe:future"]:
                upcoming = [
                    event("next-show", "Next live event", 620, 720),
                    event("later-show", "Evening live event", 800, 1000),
                    event("private-future", "Private upcoming broadcast", 605, 610, is_private=True),
                    event("invalid-future", "Invalid duration", 1300, 1200),
                ]
                self.reply(json.dumps(upcoming).encode(), "application/json")
            elif re.fullmatch(r"/broadcasts/[a-z-]+/view", request.path) and query.get("channel_id") == ["partner-fixture"]:
                broadcast = request.path.split("/")[2]
                boxcast["views"].append(broadcast)
                if broadcast not in {"finished", "authorized-live"}:
                    self.send_error(403)
                    return
                stream = f"http://127.0.0.1:{self.server.server_port}/hls/direct.m3u8"
                response = {"status": "live" if broadcast == "authorized-live" else "recorded", "playlist": stream}
                self.reply(json.dumps(response).encode(), "application/json")
            else:
                self.send_error(404)

        def tvheadend(self):
            request = urlsplit(self.path)
            query = parse_qs(request.query)
            if request.path == "/tvh/status":
                self.reply(json.dumps({"streamed": len(streamed)}).encode(), "application/json")
                return
            if request.path.startswith("/tvh/stream/channelid/"):
                ticket = query.get("ticket", [""])[0]
                channel_id = request.path.rsplit("/", 1)[1]
                if tickets.get(ticket) != channel_id or query.get("profile") != ["pass"]:
                    self.send_error(403)
                    return
                streamed.add(ticket)
                self.stream_tuner()
                return
            expected = "Basic " + base64.b64encode(b"viewer:fixture-only").decode()
            if self.headers.get("Authorization") != expected:
                self.send_response(401)
                self.send_header("WWW-Authenticate", 'Basic realm="Tvheadend fixture"')
                self.end_headers()
                return
            if request.path == "/tvh/api/channel/grid":
                start = int(query.get("start", ["0"])[0])
                page = {"total": len(tvh_rows), "entries": tvh_rows[start:start + 1]}
                self.reply(json.dumps(page).encode(), "application/json")
            elif request.path.startswith("/tvh/playlist/ticket/m3u/channel/"):
                channel_ids = {"a" * 32: "905", "c" * 32: "907"}
                channel_id = channel_ids.get(request.path.rsplit("/", 1)[1])
                if channel_id is None:
                    self.send_error(404)
                    return
                ticket = secrets.token_hex(16)
                tickets[ticket] = channel_id
                line = f"http://192.0.2.10/stream/channelid/{channel_id}?ticket={ticket}&profile=pass"
                self.reply(f"#EXTM3U\n#EXTINF:-1,Fixture\n{line}\n".encode(), "audio/x-mpegurl")
            else:
                self.send_error(404)

        def hls_fixture(self, name):
            if name in {"direct.m3u8", "list.m3u8"}:
                name, content_type = "sample.m3u8", "application/vnd.apple.mpegurl"
            elif re.fullmatch(r"sample[0-9]+\.ts", name):
                content_type = "video/mp2t"
            else:
                self.send_error(404)
                return
            try:
                data = sample.with_name(name).read_bytes()
            except FileNotFoundError:
                self.send_error(404)
            else:
                self.reply(data, content_type)

        def stream_tuner(self):
            self.send_response(200)
            self.send_header("Content-Type", "video/mp2t")
            self.end_headers()
            with subprocess.Popen(
                ["ffmpeg", "-nostdin", "-loglevel", "error", "-re", "-stream_loop", "-1",
                 "-i", str(sample), "-c", "copy", "-f", "mpegts", "pipe:1"],
                stdout=subprocess.PIPE,
            ) as process:
                try:
                    while block := process.stdout.read(188 * 32):
                        self.wfile.write(block)
                except (BrokenPipeError, ConnectionResetError):
                    pass
                finally:
                    process.terminate()

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        print(f"http://127.0.0.1:{server.server_port}", flush=True)
        server.serve_forever()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("list_stream", nargs="?", help="Authorized stream URL to put in the M3U list")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="live-inputs-") as directory:
        sample = Path(directory) / "tuner.mp4"
        subprocess.run(
            ["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25",
             "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-t", "35", "-c:v", "libx264",
             "-preset", "ultrafast", "-g", "50", "-c:a", "aac", str(sample)],
            check=True,
        )
        with subprocess.Popen(
            ["ffmpeg", "-nostdin", "-loglevel", "error", "-re", "-stream_loop", "-1",
             "-i", str(sample), "-c", "copy", "-f", "hls", "-hls_time", "2", "-hls_list_size", "5",
             "-hls_flags", "delete_segments+omit_endlist+temp_file", str(sample.with_name("sample.m3u8"))],
        ) as hls:
            try:
                deadline = monotonic() + 12
                while not sample.with_name("sample.m3u8").exists():
                    if hls.poll() is not None or monotonic() > deadline:
                        raise RuntimeError("Could not start HLS fixture")
                    sleep(0.1)
                serve(args.list_stream, sample)
            except KeyboardInterrupt:
                pass
            finally:
                hls.terminate()


if __name__ == "__main__":
    main()
