"""Serve the pinned fMP4 master and a TS remux on loopback for P5-A."""
import functools
import http.server
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

with tempfile.TemporaryDirectory() as root:
    directory = Path(root)
    fixed = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent.parent / 'TestStreams/fixed'
    shutil.copytree(fixed, directory / 'fixed', copy_function=shutil.copyfile)
    for name in ('video', 'audio'):
        track = directory / 'fixed' / (name + '.m3u8')
        with track.open('a') as output:
            output.write('\n#EXT-X-ENDLIST\n')
    subprocess.run(['ffmpeg', '-v', 'error', '-i', 'fixed/master.m3u8', '-c', 'copy',
                    '-hls_time', '2', '-hls_list_size', '0', 'transport.m3u8'], cwd=root, check=True, timeout=30)
    shutil.copytree(fixed, directory / 'fixed', dirs_exist_ok=True)
    (directory / 'list.m3u').write_text("""#EXTM3U
#EXTINF:-1 tvg-id="1",Fixed
http://127.0.0.1:18768/fixed/master.m3u8
#EXTINF:-1 tvg-id="2",Transport
http://127.0.0.1:18768/transport.m3u8
""")
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=root)
    with http.server.ThreadingHTTPServer(('127.0.0.1', 18768), handler) as server:
        print('READY', flush=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass
