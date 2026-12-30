"""Serve local HLS with three authored WebVTT renditions for the simulator."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from subprocess import run
from sys import argv
from shutil import copytree
from tempfile import TemporaryDirectory

with TemporaryDirectory() as tmp:
    root = Path(tmp)
    copytree(Path(__file__).parents[1] / "TestStreams/fixed", root, dirs_exist_ok=True)
    if "--sync" in argv:
        # A visible reference and audible tone share the exact English cue
        # windows. A moving strip keeps the video clock observable in gaps.
        common = ["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"]
        tail = ["-t", "16", "-hls_time", "20", "-hls_segment_type", "fmp4",
                "-hls_fmp4_init_filename", "init.mp4", "-hls_segment_filename", "segment-%03d.m4s", "ref.m3u8"]
        video = ("color=c=0x151515:s=1280x720:r=25:d=16,"
                 "drawbox=x=64:y=72:w=256:h=144:color=white:t=fill:"
                 "enable='between(mod(n,75),25,49)'[base];"
                 "color=c=gray:s=32x32:r=25:d=16[dot];"
                 "[base][dot]overlay=x='mod(n*10,1180)':y=20")
        run(common + [video, "-c:v", "libx264", "-threads", "2", "-profile:v", "high",
                      "-level:v", "3.1", "-bf", "0", "-g", "400"] + tail, cwd=root/"video", check=True)
        tone = "aevalsrc=0.07*sin(2*PI*440*t)*gte(mod(t\\,3)\\,1)*lt(mod(t\\,3)\\,2):s=48000:d=16"
        run(common + [tone, "-ac", "2", "-c:a", "aac"] + tail, cwd=root/"audio", check=True)
        for kind in ("audio", "video"):
            path = root / (kind + ".m3u8")
            path.write_text("\n".join(
                '#EXT-X-MAP:URI="' + kind + '/init.mp4"' if line.startswith("#EXT-X-MAP:")
                else kind + '/segment-000.m4s' if line.endswith(".m4s") else line
                for line in path.read_text().splitlines()) + "\n")
    for name in ("video", "audio"):
        with (root / f"{name}.m3u8").open("a") as stream:
            stream.write("\n#EXT-X-ENDLIST\n")
    master = root / "master.m3u8"
    (root / "plain.m3u8").write_text(master.read_text())
    options = []
    for lang, label, text in (("zh", "Bilingual", "比赛还没结束。\nNot over yet."),
                              ("en", "English", "Not over yet."),
                              ("zh-Hans", "Chinese", "比赛还没结束。")):
        options.append(f'#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="cc",NAME="{label}",LANGUAGE="{lang}",DEFAULT=NO,AUTOSELECT=NO,URI="{lang}.m3u8"')
        segments = []
        for start, duration, times in ((0,8,(1,4,7)),(8,8,(7,10,13))):
            file = f"{lang}-{start}.vtt"
            segments.append(f"#EXTINF:{duration}.000,\n{file}\n")
            span = 1 if lang == "en" else 2
            (root / file).write_text(
                "WEBVTT\nX-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:0\n\n" +
                "".join(f"00:00:{i:02}.000 --> 00:00:{i+span:02}.000\n{text}\n\n" for i in times))
        (root / f"{lang}.m3u8").write_text(
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:8\n#EXT-X-MEDIA-SEQUENCE:0\n" +
            "".join(segments) + "#EXT-X-ENDLIST\n")
    master.write_text(master.read_text().replace("#EXT-X-STREAM-INF:",
        "\n".join(options) + '\n#EXT-X-STREAM-INF:SUBTITLES="cc",'))
    (root / "list.m3u").write_text("#EXTM3U\n#EXTINF:-1,CaptionFixture\nhttp://127.0.0.1:18769/master.m3u8\n")
    with ThreadingHTTPServer(("127.0.0.1", 18769), partial(SimpleHTTPRequestHandler, directory=tmp)) as server:
        server.serve_forever()
