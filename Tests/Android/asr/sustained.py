"""Generate 60 s of alternating speech for the isolated Android probe."""
from array import array
from hashlib import sha256
from pathlib import Path
from shutil import copyfile
from subprocess import check_output, run
import json
import sys

root = Path(sys.argv[1]).resolve()
base = root/'http'
refs = json.loads((root/'references.json').read_text())
dest = base/'continuous'
dest.mkdir()
copyfile(base/'en/master.m3u8',dest/'master.m3u8')
copyfile(base/'en/list.m3u',dest/'list.m3u')
video = base/'en/video'
with (dest/'source.mp4').open('wb') as out:
    for name in ('init-a1.mp4','segment-a1-000.m4s'):
        out.write((video/name).read_bytes())

# Repeat the same four phrases with pauses between them. Keep the full
# timeline in a single session, with no seeks or recognizer resets by the host.
sequence = [('zh-Hans', 400), ('sport', 4600), ('mixed', 9400), ('en', 16900)]
if '--mandarin' in sys.argv:
    sequence = [('zh-Hans', 400), ('mixed', 4200), ('zhrepeat', 11400), ('zhweather', 15000)]
tracks = list(dict.fromkeys(lang.split('-')[0] for lang, _ in sequence))
inputs = []
filters = []
parts = []
for i, name in enumerate(tracks):
    inputs += ['-i', str(root/(name+'.aiff'))]
    filters.append(f'[{i}:a]asplit=3[{name}0][{name}1][{name}2]')
for cycle in range(3):
    for lang, offset in sequence:
        key = lang.split('-')[0]
        t = cycle*20000+offset
        delay = 0 if key in ('mixed','sport') else 3000
        start = t+refs[lang]['start']-delay
        end = t+refs[lang]['end']-delay
        parts.append(dict(lang=lang,start=start,end=end,ref=refs[lang]['ref']))
        filters.append(f'[{key}{cycle}]adelay={t}:all=1[out{len(parts)}]')
filters.append(''.join(f'[out{i+1}]' for i in range(len(parts)))+
               f'amix=inputs={len(parts)}:normalize=0,apad=whole_dur=64')
for track, args in [
    ('video',['-stream_loop','3','-i','source.mp4','-c:v','copy']),
    ('audio',inputs+['-filter_complex',';'.join(filters),'-ar','48000','-ac','2','-c:a','aac'])]:
    # A single segment isolates inference from segment-boundary recovery.
    segment = '8' if '--segmented' in sys.argv else '64'
    run(['ffmpeg','-loglevel','error',*args,'-t','64','-f','hls','-hls_time',segment,
         '-hls_playlist_type','vod','-hls_segment_type','fmp4',
         '-hls_fmp4_init_filename',track+'-init.mp4',
         '-hls_segment_filename',track+'-%03d.m4s',track+'.m3u8'],cwd=dest,check=True)
(dest/'source.mp4').unlink()
h=sha256()
for file in [dest/'audio-init.mp4',*sorted(dest.glob('audio-*.m4s'))]:
    h.update(file.read_bytes())
samples = array('h',check_output(['ffmpeg','-loglevel','error','-i',str(dest/'audio.m3u8'),
                                 '-ar','16000','-ac','1','-f','s16le','-']))
active = [i//16 for i in range(0,len(samples),320)
          if sum(x*x for x in samples[i:i+320]) > 320*(.004*32768)**2]
for part in parts:
    span = [t for t in active if part['start']-250 <= t <= part['end']+250]
    if not span or (span[0],span[-1]+20) != (part['start'],part['end']):
        raise ValueError(f"Speech boundary mismatch at {part['start']} ms")
ref = dict(ref=' '.join(p['ref'] for p in parts),start=parts[0]['start'],
           end=parts[-1]['end'],sha256=h.hexdigest(),parts=parts)
with (root/'continuous.json').open('x') as f:
    json.dump({'continuous':ref},f,ensure_ascii=False,indent=2)
    f.write('\n')
