"""Extended XMLTV and the original watch paths on one isolated server."""
import gzip
import signal
import tempfile
from datetime import datetime, timedelta, timezone
from http.server import ThreadingHTTPServer
from pathlib import Path
from guide_android import Fixture
from watch_paths import guide, generate


def extended():
    now = datetime.now(timezone.utc).replace(second=0, microsecond=0)
    def stamp(minutes):
        return (now + timedelta(minutes=minutes)).strftime("%Y%m%d%H%M%S +0000")
    extras = "".join(f'<channel id="z{i}"><display-name>Station {i:03}</display-name></channel>'
                     for i in range(103))
    body = gzip.decompress(guide()).decode().replace("<tv>", "<tv>" + extras).removesuffix("</tv>")
    # Only A has weekly history. B shares the live event but has no historical samples.
    for weeks in (2, 1):
        minute = -10 - weeks * 7 * 1440
        body += (f'<programme channel="A" start="{stamp(minute)}" stop="{stamp(minute + 100)}">'
                 '<title>Cup</title></programme>')
    for i in range(12):
        body += (f'<programme channel="A" start="{stamp(100 + 10*i)}" stop="{stamp(110 + 10*i)}">'
                 f'<title>Future {i:02}</title><desc>Schedule detail {i}</desc></programme>')
    body += (f'<programme channel="A" start="{stamp(430)}" stop="{stamp(480)}">'
             '<title>Later</title></programme></tv>')
    return gzip.compress(body.encode())


class Discovery(Fixture):
    def do_GET(self):
        if self.path == "/extended":
            return self.send(self.server.extended, "application/gzip")
        super().do_GET()


if __name__ == "__main__":
    def stop(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, stop)
    with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer(("127.0.0.1", 18767), Discovery) as server:
        server.root = Path(directory)
        generate(server.root)
        server.xml = guide()
        server.extended = extended()
        print("READY", flush=True)
        server.serve_forever()
