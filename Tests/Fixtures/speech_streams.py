"""Loop a local spoken sentence through the actual TVE HLS/AAC pipeline."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import copytree
from subprocess import run
from sys import argv
from tempfile import TemporaryDirectory

with TemporaryDirectory() as tmp:
    root = Path(tmp)
    copytree(Path(__file__).parents[1] / "TestStreams/fixed", root, dirs_exist_ok=True)
    voices = {
        "en": ("Samantha", "Good morning, welcome to the morning news."),
        "zh": ("Tingting", "大家好，欢迎收看今天的新闻。"),
        "ja": ("Kyoko", "皆さん、こんにちは。今日のニュースをお伝えします。"),
        "es": ("Mónica", "Buenos días, bienvenidos a las noticias de hoy."),
        "ko": ("Yuna", "안녕하세요. 오늘의 뉴스를 전해 드리겠습니다."),
    }
    language = next((v for v in voices if "--" + v in argv), "en")
    audio = root / "voice.aiff"
    if "--voice" in argv:
        audio = Path(argv[argv.index("--voice") + 1]).resolve(strict=True)
    else:
        name, sentence = voices[language]
        run(["say", "-v", name, "-o", audio, sentence], check=True)
    # A single phrase after three seconds of silence removes the random join
    # position from render-lag measurements. Default mode still loops for soak.
    effect = "adelay=3000:all=1,apad=pad_dur=16" if "--timed" in argv else "apad=pad_dur=1"
    run(["ffmpeg", "-loglevel", "error", "-y", "-i", audio,
         "-af", effect, "loop.wav"], cwd=root, check=True)
    run(["ffmpeg", "-loglevel", "error", "-y", "-stream_loop", "-1", "-i", "loop.wav",
         "-t", "16", "-c:a", "aac", "-ar", "48000", "-ac", "2", "-hls_time", "20",
         "-hls_segment_type", "fmp4", "-hls_fmp4_init_filename", "init.mp4",
         "-hls_segment_filename", "audio/segment-%03d.m4s", "audio/test.m3u8"], cwd=root, check=True)
    if "--live" not in argv:
        for name in ("video", "audio"):
            with (root / f"{name}.m3u8").open("a") as stream:
                stream.write("\n#EXT-X-ENDLIST\n")
    # Optional control for decoder contention. Keep the audio playlist and
    # timing identical. This run does not qualify the 720p playback path.
    if "--light-video" in argv:
        run(["ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i",
             "testsrc2=size=320x180:rate=25", "-t", "16", "-c:v", "libx264",
             "-threads", "1", "-profile:v", "high", "-level:v", "3.1",
             "-bf", "0", "-g", "400", "-sc_threshold", "0", "-b:v", "240k",
             "-hls_time", "20", "-hls_segment_type", "fmp4",
             "-hls_fmp4_init_filename", "small.mp4", "-hls_segment_filename",
             "small-%03d.m4s", "video.m3u8"], cwd=root, check=True)
        master = root / "master.m3u8"
        master.write_text(master.read_text().replace("1280x720", "320x180"))
    (root / "backup.m3u8").write_text((root / "master.m3u8").read_text())
    for label, path in [("list", "master"), ("fallback", "backup")]:
        (root / f"{label}.m3u").write_text(
            '#EXTM3U\n#EXTINF:-1 tvg-id="speech.b3",CaptionFixture\n'
            f'http://127.0.0.1:18769/{path}.m3u8\n')
    with ThreadingHTTPServer(("127.0.0.1", 18769), partial(SimpleHTTPRequestHandler, directory=tmp)) as server:
        server.serve_forever()
