"""Android localFixture. Local playback stays on A while the guide crosses a boundary."""
import gzip
import signal
import tempfile
import time
from datetime import datetime, timezone
from http.server import ThreadingHTTPServer
from pathlib import Path

from watch_paths import generate, Watch


def stamp(epoch):
    return datetime.fromtimestamp(epoch, timezone.utc).strftime("%Y%m%d%H%M%S +0000")


class Boundary(Watch):
    def do_GET(self):
        if self.path == "/guide.xml.gz":
            now = int(time.time())
            edge = now + 45
            print("edge", edge, flush=True)
            body = (f'<tv><channel id="A"><display-name>Path A</display-name></channel>'
                    f'<programme channel="A" start="{stamp(now - 1800)}" stop="{stamp(edge)}">'
                    '<title>Before</title></programme>'
                    f'<programme channel="A" start="{stamp(edge)}" stop="{stamp(edge + 1800)}">'
                    '<title>After</title></programme></tv>')
            return self.send(gzip.compress(body.encode()), "application/gzip")
        super().do_GET()


if __name__ == "__main__":
    def stop(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, stop)
    with tempfile.TemporaryDirectory() as directory, ThreadingHTTPServer(("127.0.0.1", 18767), Boundary) as server:
        server.root = Path(directory)
        generate(server.root)
        print("READY", flush=True)
        server.serve_forever()
