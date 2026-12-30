"""P4-E. Serve only local, synthetic channels. No external playlist or media inputs."""
import gzip
import re
import subprocess
import tempfile
import time
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

def generate(root):
    for lane, tone in [('main', 440), ('spare', 880)]:
        image = 'testsrc2=size=320x180:rate=25' + (',negate' if lane == 'spare' else '')
        subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'lavfi', '-i', image,
                        '-f', 'lavfi', '-i', f'sine=frequency={tone}', '-t', '100',
                        '-c:v', 'libx264', '-preset', 'ultrafast', '-g', '50', '-sc_threshold', '0',
                        '-c:a', 'aac', '-hls_time', '2', '-hls_playlist_type', 'vod', '-f', 'hls',
                        lane + '.m3u8'], cwd=root, check=True)

def guide():
    now = datetime.now(timezone.utc).replace(second=0, microsecond=0)
    def stamp(minutes, zone):
        return (now + timedelta(minutes=minutes)).astimezone(timezone(timedelta(hours=zone))).strftime('%Y%m%d%H%M%S %z')
    xml = '<tv>' + ''.join(f'<channel id="{c}"><display-name>Path {c}</display-name></channel>' for c in 'ABCD')
    for c, zone in [('A', 8), ('B', -5), ('C', 0), ('D', 0)]:
        name = 'Cup' if c in 'AB' else 'Offline' if c == 'C' else 'Short'
        xml += (f'<programme channel="{c}" start="{stamp(-10, zone)}" stop="{stamp(90, zone)}">'
                f'<title>{name}</title><episode-num system="event-id">{name}</episode-num></programme>')
    return gzip.compress((xml + '</tv>').encode())

class Watch(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, data, kind):
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(data)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        try:
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def do_GET(self):
        # Per-run subscription generations: live primary, two dead URLs, repaired pair.
        rotation = re.fullmatch(r'/rotate/([a-zA-Z0-9-]+)/(main|spare).m3u', self.path)
        if rotation:
            key = rotation.groups()
            generation = self.server.rotations.get(key, 0)
            self.server.rotations[key] = generation + 1
            lane = key[1]
            channel = ('D', 'C', 'A')[min(generation, 2)]
            print('rotate', lane, generation + 1, flush=True)
            body = f'#EXTM3U\n#EXTINF:-1 tvg-id="rotate",Rotation\n/{channel}/{lane}.m3u8\n'
            return self.send(body.encode(), 'audio/x-mpegurl')
        if self.path in ('/primary.m3u', '/backup.m3u'):
            lane = 'main' if self.path == '/primary.m3u' else 'spare'
            rows = ''.join(f'#EXTINF:-1 tvg-id="{c}",Path {c}\n/{c}/{lane}.m3u8\n' for c in 'ABCD')
            return self.send(('#EXTM3U\n' + rows).encode(), 'audio/x-mpegurl')
        if self.path == '/guide.xml.gz':
            return self.send(self.server.xml, 'application/gzip')
        media = re.fullmatch(r'/([ABCD])/(main|spare)(\.m3u8|[0-9]+\.ts)', self.path)
        if not media:
            return self.send_error(404)
        channel, lane, suffix = media.groups()
        file = self.server.root / (lane + suffix)
        if suffix == '.m3u8':
            print(time.monotonic_ns() // 1000000, channel, lane, flush=True)
            if channel == 'C' or (channel == 'B' and lane == 'main'):
                return self.send_error(404)
            data = file.read_bytes()
            if channel == 'D' and lane == 'main':
                data = data.split(b'main1.ts\n')[0] + b'main1.ts\n#EXT-X-ENDLIST\n'
            return self.send(data, 'application/vnd.apple.mpegurl')
        if file.exists():
            return self.send(file.read_bytes(), 'video/mp2t')
        self.send_error(404)

if __name__ == '__main__':
    import signal
    def stop(*_):
        raise SystemExit(0)
    signal.signal(signal.SIGTERM, stop)
    with tempfile.TemporaryDirectory(prefix='iptv-watch-') as directory, ThreadingHTTPServer(('127.0.0.1', 18767), Watch) as server:
        server.rotations = {}
        server.root = Path(directory)
        generate(server.root)
        server.xml = guide()
        print('READY', flush=True)
        server.serve_forever()
