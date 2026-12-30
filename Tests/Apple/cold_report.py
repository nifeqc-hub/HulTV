"""Join app milestones to actual local server timings and render a standalone report."""
import argparse
import csv
from datetime import datetime
import json
import math
from pathlib import Path
import re
from statistics import median

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('batch', type=Path)
parser.add_argument('--server-events',type=Path, help='Simulator only. Device runs use FIXTURE records.')
parser.add_argument('output',type=Path)
args=parser.parse_args()
args.output.mkdir(exist_ok=True, parents=True)
if args.server_events:
    with (args.batch/'runs.csv').open() as f:
        runs = [r for r in csv.DictReader(f) if int(r['run']) > 0]
    events = [json.loads(s) for s in args.server_events.read_text().splitlines()]
else:
    from cold_start import parse, FRAME
    runs,events=[],[]
    for file in sorted(args.batch.glob('launch-*.json')):
        n=int(file.stem.split('-')[1])
        launch=json.loads(file.read_text())
        pid=launch['result']['process']['processIdentifier']
        mode='terminate-existing' if '--terminate-existing' in launch['info']['arguments'] else 'separate'
        path=args.batch/f'{n:02d}.log'
        s=path.read_text()
        metrics=parse(s)
        ok=metrics['engine'] is not None and metrics['starts']==1 and 'TVE_ERROR' not in s and re.search(FRAME,s)
        ok=ok and 'ENGINE_SWITCH' not in s and metrics['prefix'] is not None
        status='ok' if ok else 'unexpected'
        if metrics['engine'] is None and 'sceneActive=false' in s and 'background resumeLive=' in s:
            status='backgrounded'
        runs.append(dict(metrics,run=n,pid=pid,status=status,mode=mode,
                         start_epoch_ms=0,load1=0))
paths = {'master':'/master.m3u8', 'child':'/video.m3u8', 'key':'/key', 'media':'/9.ts'}
seen = set()

def measure(r, end):
    n, pid = int(r['run']), r['pid']
    text = (args.batch/f'{n:02d}.log').read_text()
    def num(pattern):
        match=re.search(pattern, text)
        return int(match[1]) if match else None
    def elapsed(a,b):
        def time(pattern):
            m = re.search(r'^\[(\d+):(\d+):(\d+)\.(\d+)\] '+pattern,text,re.M)
            if m:
                h, minute, sec, ms=map(int,m.groups())
                return ((h*60+minute)*60+sec)*1000+ms
        x,y=time(a),time(b)
        return (y-x)%86400000 if x is not None and y is not None else None
    start = int(r['start_epoch_ms'])
    served = [e for e in events if start <= e['at'] < end]
    m = {'run':n,'pid':pid, 'status':r['status'], 'time':datetime.fromtimestamp(start/1000).strftime('%H:%M:%S'),
         'load1':float(r['load1'])}
    if pid:
        assert pid not in seen, pid
        seen.add(pid)
    for name in ('app_to_engine','master','child','key','first_data','post_key','data_to_format',
                 'format_to_clock','engine','app_clock','stats','prefix','key_reuse','media_reuse','retries','starts','dropped'):
        m[name]=int(r[name]) if r[name] not in ('',None) else None
    if r['status']=='ok':
        assert f'launch pid={pid}\n' in text and re.search(r'status=playing .*displayed=[1-9]',text)
        assert m['engine']==sum(m[k] for k in ['master','child','first_data','data_to_format','format_to_clock'])
        assert m['app_clock']==m['engine']+m['app_to_engine']
    m['master_before_get']=num(r'req=1 kind=master .*?setupMS=(\d+)')
    m['master_tls']=num(r'req=1 kind=master .*?tlsMS=(-?\d+)')
    m['master_first_byte']=num(r'req=1 kind=master .*?waitMS=(\d+)')
    m['media_first_byte']=num(r'early=ciphertext .*?waitMS=(\d+)')
    m['media_first_data']=num(r'opening bytes=\d+ firstDataMS=(\d+)')
    m['format_to_decoder']=elapsed(r'\[FORMAT\] initial ',r'\[DECODER\]')
    m['decoder_to_clock']=elapsed(r'\[DECODER\]',r'\[STARTUP\] applied')
    m['clock_to_stats']=elapsed(r'\[STARTUP\] applied',r'\[STATS\] status=playing .*displayed=[1-9]')
    m['start_session_count']=text.count('[CTRL] startSession')
    m['mode']=r.get('mode','simulator')
    m['exit_ms']=elapsed(r'\[ADAPTER\] start ',r'\[APP\] sceneActive=false')
    m['displayed']=num(r'status=playing .*?displayed=([1-9]\d*)')
    m['backgrounded']=int('sceneActive=false' in text)
    for key,path in paths.items():
        entry=next((e for e in served if e['path']==path),None)
        m['server_'+key]=entry['actual'] if entry else None
        m['target_'+key]=entry['delay'] if entry else None
    m['app_cover']=elapsed(r'\[APP\] launch pid=',r'\[FIXTURE\] coverRemoved')
    m['clock_to_cover']=elapsed(r'\[STARTUP\] applied',r'\[FIXTURE\] coverRemoved')
    m['app_active']=elapsed(r'\[APP\] launch pid=',r'\[APP\] sceneActive=true')
    m['hardware']=int('hardware=true' in text)
    m['tail_bytes']=sum(map(int,re.findall(r'kind=media status=206 bytes=(\d+) .*stream_tail=',text)))
    if not args.server_events:
        m.pop('load1')
        t=re.search(r'^\[([0-9:.]+)\] \[APP\] launch',text)
        m['time']=t[1] if t else ''
        for field,target in dict(master=250,child=250,key=160,media=200).items():
            m['server_'+field]=num(r'\[FIXTURE\] kind='+field+r' delayMS=(\d+)')
            m['target_'+field]=target
    return m

rows=[measure(r, int(runs[i+1]['start_epoch_ms']) if i+1<len(runs) else float('inf')) for i,r in enumerate(runs)]
if not rows: parser.error('No launches found')
with (args.output/'cold-start.csv').open('w',encoding='utf-8-sig',newline='') as f:
    w=csv.DictWriter(f,fieldnames=rows[0].keys())
    w.writeheader()
    w.writerows(rows)
ok=[r for r in rows if r['status']=='ok']
print('OK',len(ok),'/',len(rows),'unique PIDs',len(seen))
print('metric min median P90 P95 max')
for key in ['app_clock','app_active','clock_to_cover','app_cover','engine','app_to_engine','master','master_before_get','master_tls','master_first_byte',
            'child','key','first_data','media_first_byte','data_to_format','format_to_clock','format_to_decoder','decoder_to_clock',
            'server_master','server_child','server_key','server_media','stats']:
    a=sorted(r[key] for r in ok if r[key] is not None)
    if a:
        print(key,a[0],median(a),a[math.ceil(.9*len(a))-1],a[math.ceil(.95*len(a))-1],a[-1])
print('slowest',[(r['run'],r['engine']) for r in sorted(ok,key=lambda r:-r['engine'])[:4]])
print('retry,drop,media_reuse,key_reuse',*[sum(r[k] or 0 for r in ok) for k in ('retries','dropped','media_reuse','key_reuse')])
page=Path(__file__).with_name('cold_report.html').read_text()
(args.output/'cold-start.html').write_text(page.replace('/*DATA*/[]',json.dumps(rows,ensure_ascii=False).replace('<',r'\u003c')))
