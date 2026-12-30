"""Serve original live test patterns, authored captions, and a rolling XMLTV guide."""
import argparse
from contextlib import ExitStack
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import re
import subprocess
import tempfile
import time
from urllib.parse import urlsplit
import xml.etree.ElementTree as ET


CHANNELS = {
    "studio": ("Review Studio", "Studio", "testsrc2=size=640x360:rate=25", 440),
    "events": ("Review Events", "Events", "smptebars=size=640x360:rate=25", 660),
}
SEGMENT_SECONDS = 2
# The AAC encoder primes one 1024-sample frame at 48 kHz.
VIDEO_START_TICKS = 1920
SEGMENT_NAME = re.compile(r"segment-(\d+)\.(ts|vtt)")


def playlist():
    lines = ['#EXTM3U x-tvg-url="guide.xml"']
    for key, (name, group, _, _) in CHANNELS.items():
        lines += [f'#EXTINF:-1 tvg-id="review-{key}" group-title="{group}",{name}', f'{key}/master.m3u8']
    return "\n".join(lines) + "\n"


def guide():
    root = ET.Element("tv", {"generator-info-name": "App Review Live Sample"})
    for key, (name, _, _, _) in CHANNELS.items():
        channel = ET.SubElement(root, "channel", id=f"review-{key}")
        ET.SubElement(channel, "display-name").text = name
    interval = 600
    start = int(time.time()) // interval * interval
    for key, (name, _, _, _) in CHANNELS.items():
        for slot in range(-1, 145):
            begin = start + slot * interval
            program = ET.SubElement(root, "programme", channel=f"review-{key}",
                                    start=timestamp(begin), stop=timestamp(begin + interval))
            label = ("Test Pattern", "Signal Check")[(begin // interval) % 2]
            ET.SubElement(program, "title", lang="en").text = f"{name} — {label}"
    return ET.tostring(root, encoding="utf-8", xml_declaration=True)


def timestamp(seconds):
    return datetime.fromtimestamp(seconds, timezone.utc).strftime("%Y%m%d%H%M%S +0000")


def master():
    return (
        '#EXTM3U\n#EXT-X-VERSION:6\n'
        '#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="cc",NAME="English",LANGUAGE="en",'
        'DEFAULT=NO,AUTOSELECT=YES,URI="subtitles.m3u8"\n'
        '#EXT-X-STREAM-INF:BANDWIDTH=1000000,RESOLUTION=640x360,FRAME-RATE=25.000,'
        'CODECS="avc1.42c01e,mp4a.40.2",SUBTITLES="cc"\nvideo.m3u8\n'
    )


def encode(root, ffmpeg, key, video, tone):
    folder = root / key
    folder.mkdir()
    return subprocess.Popen([
        ffmpeg, "-nostdin", "-loglevel", "error",
        "-re", "-f", "lavfi", "-i", video,
        "-f", "lavfi", "-i", f"sine=frequency={tone}:sample_rate=48000",
        "-c:v", "libx264", "-threads", "2", "-pix_fmt", "yuv420p", "-preset", "ultrafast",
        "-profile:v", "baseline", "-level:v", "3.0", "-g", "50", "-sc_threshold", "0",
        "-b:v", "500k", "-maxrate", "750k", "-bufsize", "1000k",
        "-c:a", "aac", "-ac", "2", "-b:a", "96k",
        "-f", "hls", "-hls_time", str(SEGMENT_SECONDS), "-hls_list_size", "8", "-hls_delete_threshold", "6",
        "-hls_segment_options", "mpegts_copyts=1",
        "-hls_flags", "delete_segments+omit_endlist+independent_segments+temp_file",
        "-hls_segment_filename", "segment-%08d.ts", "video.m3u8",
    ], cwd=folder)


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        path = urlsplit(self.path).path.lstrip("/")
        try:
            body, media_type = self.resolve(path)
        except FileNotFoundError:
            self.send_error(404)
            return
        data = body.encode("utf-8") if isinstance(body, str) else body
        self.send_response(200)
        self.send_header("Content-Type", media_type)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def resolve(self, path):
        if path == "review.m3u":
            return playlist(), "audio/x-mpegurl"
        if path == "guide.xml":
            return guide(), "application/xml"
        key, _, name = path.partition("/")
        if key not in CHANNELS:
            raise FileNotFoundError(path)
        if name == "master.m3u8":
            return master(), "application/vnd.apple.mpegurl"
        folder = self.server.root / key
        if name == "video.m3u8":
            return (folder / name).read_bytes(), "application/vnd.apple.mpegurl"
        if name == "subtitles.m3u8":
            video = (folder / "video.m3u8").read_text()
            return video.replace(".ts", ".vtt"), "application/vnd.apple.mpegurl"
        segment = SEGMENT_NAME.fullmatch(name)
        if not segment:
            raise FileNotFoundError(path)
        if segment[2] == "ts":
            return (folder / name).read_bytes(), "video/mp2t"
        if not (folder / name.replace(".vtt", ".ts")).is_file():
            raise FileNotFoundError(path)
        # Keep the subtitle map on the same 90 kHz timeline as the video segments.
        pts = (VIDEO_START_TICKS + int(segment[1]) * SEGMENT_SECONDS * 90000) % (1 << 33)
        caption = f"{CHANNELS[key][0]} — English test captions"
        return (f"WEBVTT\nX-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:{pts}\n\n"
                f"00:00:00.150 --> 00:00:01.850\n{caption}\n"), "text/vtt"


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=18771)
    parser.add_argument("--ffmpeg", default="ffmpeg")
    args = parser.parse_args()
    with ExitStack() as resources:
        root = Path(resources.enter_context(tempfile.TemporaryDirectory()))
        encoders = []
        for key, (_, _, video, tone) in CHANNELS.items():
            process = encode(root, args.ffmpeg, key, video, tone)
            encoders.append(process)
            resources.callback(stop, process)
        deadline = time.monotonic() + 20
        while not all((root / key / "segment-00000003.ts").is_file() for key in CHANNELS):
            if time.monotonic() >= deadline or any(p.poll() is not None for p in encoders):
                raise RuntimeError("The live encoders did not produce four segments.")
            time.sleep(0.2)
        server = resources.enter_context(ThreadingHTTPServer((args.host, args.port), Handler))
        server.root = root
        print(f"Live sample ready on http://{args.host}:{args.port}/review.m3u", flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
