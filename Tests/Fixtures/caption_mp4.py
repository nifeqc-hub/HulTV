"""Loopback timed-text and plain MP4 for the Android TV P5-B2 probes."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory

with TemporaryDirectory() as tmp:
    root = Path(tmp)
    for name, text in (("both", "比赛还没结束。\nNot over yet."), ("en","One more minute.")):
        (root / f"{name}.srt").write_text("".join(
            f"{i+1}\n00:{n//60:02}:{n%60:02},000 --> 00:{(n+4)//60:02}:{(n+4)%60:02},000\n{text}\n\n"
            for i,n in enumerate(range(1,180,6))))
    (root / "list.m3u").write_text(
        "#EXTM3U\n#EXTINF:-1,CaptionFixture\nhttp://127.0.0.1:18768/with-text.mp4\n"
        "#EXTINF:-1,PlainFixture\nhttp://127.0.0.1:18768/plain.mp4\n")
    run(["ffmpeg","-v","error","-f","lavfi","-i","color=c=0x265578:size=640x360:r=24",
         "-f","lavfi","-i","anullsrc","-i","both.srt","-i","en.srt","-map","0:v","-map","1:a",
         "-map","2","-map","3","-t","180","-c:v","libx264","-preset","ultrafast","-c:a","aac",
         "-c:s","mov_text","-metadata:s:s:0","language=zho","-metadata:s:s:1","language=eng",
         "-movflags","+faststart","with-text.mp4"], cwd=root, check=True)
    run(["ffmpeg","-v","error","-i","with-text.mp4","-sn","-c","copy","-movflags","+faststart",
         "plain.mp4"],cwd=root,check=True)
    with ThreadingHTTPServer(("127.0.0.1",18768),partial(SimpleHTTPRequestHandler,directory=tmp)) as server:
        server.serve_forever()
