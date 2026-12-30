"""Freeze A8 short-form source boundaries and references before reading results."""
from array import array
from hashlib import sha256
from pathlib import Path
from shutil import copytree
from subprocess import check_output, run
import json
import sys

refs = {'en':'Good morning, welcome to the morning news.',
        'sport':'London leads Madrid by three goals to two with five minutes left to play.',
        'mixed':'现在是北京时间晚上八点，欢迎收看 NBA 篮球直播。',
        'zh-Hans':'大家好，欢迎收看今天的新闻。',
        'zh-Hant':'大家好，歡迎收看今天的新聞。',
        'ja':'皆さん、こんにちは。今日のニュースをお伝えします。',
        'es':'Buenos días, bienvenidos a las noticias de hoy.'}
if '--mandarin' in sys.argv:
    refs.update({'zhrepeat':'加油，加油，中国队加油！',
                 'zhweather':'明天北京多云，最高气温二十五度。',
                 'zhmusic':''})
if '--fast' in sys.argv:
    refs.update({'zhfast':'现在是北京时间晚上八点，欢迎收看 NBA 篮球直播。',
                 'enfast':'London leads Madrid by three goals to two with five minutes left to play.',
                 'jafast':'皆さん、こんにちは。今日のニュースをお伝えします。続いて天気予報です。',
                 'esfast':'Buenos días, bienvenidos a las noticias de hoy. Ahora vamos con el tiempo.'})
root = Path(sys.argv[1])
if (root/'references.json').exists():
    raise FileExistsError('Use a new output directory to preserve the frozen references')
if '--render' in sys.argv:
    voices = dict(en='Samantha',sport='Samantha',zh='Tingting',
                  mixed='Tingting',ja='Kyoko',es='Mónica')
    if '--mandarin' in sys.argv:
        voices.update(zhrepeat='Tingting', zhweather='Tingting')
    if '--fast' in sys.argv:
        voices.update({lang+'fast':voices[lang] for lang in ('zh','en','ja','es')})
    for key, voice in voices.items():
        dest = root/'http'/key
        copytree(Path(__file__).parents[2]/'TestStreams/fixed',dest)
        audio = root/(key+'.aiff')
        if not audio.exists():
            run(['say','-v',voice,'-o',str(audio),refs['zh-Hans' if key=='zh' else key]],check=True)
        fast = key.endswith('fast')
        delay = 1000 if fast else 0 if key in ('mixed','sport') else 3000
        tempo = 'atempo=1.35,' if fast else ''
        run(['ffmpeg','-loglevel','error','-y','-i',str(audio.resolve()),
             '-af',f'{tempo}adelay={delay}:all=1,apad=pad_dur=16','loop.wav'],cwd=dest,check=True)
        run(['ffmpeg','-loglevel','error','-y','-stream_loop','-1','-i','loop.wav',
             '-t','16','-c:a','aac','-ar','48000','-ac','2','-hls_time','20',
             '-hls_segment_type','fmp4','-hls_fmp4_init_filename','init.mp4',
             '-hls_segment_filename','audio/segment-%03d.m4s','audio/test.m3u8'],
            cwd=dest,check=True)
        for track in ('audio','video'):
            with (dest/(track+'.m3u8')).open('a') as f:
                f.write('\n#EXT-X-ENDLIST\n')
        (dest/'list.m3u').write_text('#EXTM3U\n#EXTINF:-1 tvg-id="speech.b3",CaptionFixture\n'
                                    'http://127.0.0.1:18769/master.m3u8\n')
if '--music' in sys.argv or '--mandarin' in sys.argv:
    # Mix an original instrumental pattern under the score. Keep the clean
    # speech boundaries, not the bounds of the backing track.
    chord = ('0.024*exp(-3*mod(t,0.5))*(sin(2*PI*220*t)+sin(2*PI*330*t)'
             '+sin(2*PI*440*t)+sin(2*PI*554*t))')
    for option, key in [('--music','music'),('--mandarin','zhmusic')]:
        dest = root/'http'/key
        if option not in sys.argv or dest.exists():
            continue
        copytree(root/'http/sport', dest)
        mix = 'amix=inputs=2:normalize=0' if key == 'music' else 'amix=inputs=2:weights=0|1:normalize=0'
        run(['ffmpeg','-loglevel','error','-y','-i','loop.wav','-f','lavfi','-i',
             f"aevalsrc='{chord}':s=22050:d=9",
             '-filter_complex','[0:a][1:a]'+mix,'-t','16',
             '-c:a','aac','-ar','48000','-ac','2','-hls_time','20',
             '-hls_segment_type','fmp4','-hls_fmp4_init_filename','init.mp4',
             '-hls_segment_filename','audio/segment-%03d.m4s','audio/test.m3u8'],
            cwd=dest,check=True)
if (root/'http/music').is_dir():
    refs['music'] = refs['sport']
times = {}
for lang, text in refs.items():
    audio = root/'http'/lang.split('-')[0]/'audio'
    data = (audio/'init.mp4').read_bytes() + (audio/'segment-000.m4s').read_bytes()
    samples = array('h', check_output(['ffmpeg','-loglevel','error','-i','pipe:0','-ac','1',
                              '-ar','16000','-f','s16le','-'],input=data))
    # Last nonquiet 20 ms of the same decoded AAC. This is not an ASR endpoint.
    active = [i for i in range(0,len(samples),320)
              if sum(x*x for x in samples[i:i+320]) > 320*(.004*32768)**2]
    times[lang] = dict(ref=text,sha256=sha256(data).hexdigest(),
                       start=active[0]//16,end=(active[-1]+320)//16)
    if lang == 'music':
        times[lang].update(start=times['sport']['start'],end=times['sport']['end'])
    print(lang,times[lang]['start'],times[lang]['end'])
with (root/'references.json').open('x') as f:
    json.dump(times,f,ensure_ascii=False,indent=2)
