"""Measure repeated process-cold launches of a Debug IPTV build on a dedicated tvOS simulator."""
from pathlib import Path
import argparse, csv, os, re, subprocess, time

APP = 'local.beck.iptvrebuild'
PLAYLIST = '#EXTM3U\n#EXTINF:-1,Cold\nhttps://localhost:18770/master.m3u8\n'
SIM = ['xcrun', 'simctl']
FRAME = r'\[STATS\] status=playing .*displayed=[1-9]\d*'
EVENTS = dict(app=r'\[APP\] launch pid=', adapter=r'\[ADAPTER\] start id=\d+ engine=tvEngine',
              master=r'\[HTTP\] req=1 kind=master status=200', child=r'\[HTTP\] req=2 kind=videoPlaylist status=200',
              key=r'\[HTTP\] req=3 kind=key status=200', data=r'\[HTTP\] req=4 kind=media status=200',
              fmt=r'\[FORMAT\] initial ', clock=r'\[STARTUP\] applied ', present=r'\[PRESENT\] ', stats=FRAME)

def sim(*args):
    return subprocess.check_output(SIM + list(args), text=True, timeout=100).strip()

def parse(s):
    def at(pattern):
        m = re.search(r'^\[(\d+):(\d+):(\d+)\.(\d+)\] ' + pattern, s, re.M)
        if m:
            h, minute, sec, ms = map(int, m.groups())
            return ((h*60+minute)*60+sec)*1000+ms
    stamps = {k:at(v) for k,v in EVENTS.items()}
    def delta(a,b):
        if stamps[a] is not None and stamps[b] is not None:
            return (stamps[b]-stamps[a]) % 86400000
    def number(pattern):
        match = re.search(pattern, s)
        return int(match[1]) if match else None
    return dict(app_to_engine=delta('app','adapter'), master=delta('adapter','master'), child=delta('master','child'),
                key=delta('child','key'), first_data=delta('child','data'), post_key=delta('key','data'),
                data_to_format=delta('data','fmt'), format_to_clock=delta('fmt','clock'),
                engine=delta('adapter','clock'), app_clock=delta('app','clock'),
                app_present=delta('app','present'), stats=delta('app','stats'),
                prefix=number(r'req=4 kind=media status=200 bytes=(\d+)'),
                key_reuse=int('req=3 kind=key reused=true' in s),
                media_reuse=int('early=ciphertext reused=true' in s),
                retries=s.count(' retry='), starts=s.count('[ADAPTER] start'),
                dropped=number(FRAME + r'.* dropped=(\d+)'))

def run():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('device')
    ap.add_argument('output',type=Path)
    ap.add_argument('--rounds', type=int, default=20)
    ap.add_argument('--skip-prime', action='store_true')
    args = ap.parse_args()
    if not any('TVE-Cold-' in s and f'({args.device}) (Booted)' in s for s in sim('list','devices').splitlines()):
        raise SystemExit('Use a dedicated booted simulator named TVE-Cold-*')
    log = Path(sim('get_app_container', args.device, APP, 'data')) / 'Library/Caches/IPTV/tve-live.log'
    args.output.mkdir(parents=True,exist_ok=False)
    seen = set()
    with (args.output/'runs.csv').open('x',newline='') as f:
        writer = None
        for i in range(1 if args.skip_prime else 0, args.rounds+1):
            row = dict(run=i, pid='', status='timeout', load1=round(os.getloadavg()[0],2),
                       start_epoch_ms=round(time.time()*1000))
            data = ''
            try:
                result = subprocess.check_output(SIM+['launch',args.device,APP,
                    '--verify-foreground'],env=dict(os.environ,SIMCTL_CHILD_IPTV_REMOTE_FIXTURE=PLAYLIST),
                    text=True,timeout=100).strip()
                pid = int(result.rsplit(':',1)[1])
                row['pid'] = pid
                if pid in seen:
                    raise ValueError('repeated PID')
                seen.add(pid)
                end = time.monotonic()+100
                while time.monotonic()<end:
                    all_text = log.read_text(errors='replace') if log.exists() else ''
                    m = re.search(r'^.*\[APP\] launch pid='+str(pid)+r'$', all_text,re.M)
                    if m:
                        data = all_text[m.start():]
                        if 'sceneActive=false' in data and not re.search(FRAME, data):
                            row['status']='backgrounded'
                            break
                        if re.search(FRAME,data):
                            row['status']='ok'
                            break
                    time.sleep(.12)
            except (subprocess.SubprocessError, ValueError, IndexError) as e:
                row['status']=type(e).__name__
            row.update(parse(data))
            if row['status']=='ok' and (row['engine'] is None or row['starts']!=1 or
                    'TVE_ERROR' in data or 'ENGINE_SWITCH' in data or row['prefix'] is None):
                row['status']='unexpected'
            (args.output/f'{i:02d}.log').write_text(data)
            if not writer:
                writer=csv.DictWriter(f,fieldnames=row.keys())
                writer.writeheader()
            writer.writerow(row)
            f.flush()
            print(i,row['pid'],row['status'],row['engine'],row['app_clock'],row['app_present'],flush=True)
            if i==0 and row['status']!='ok':
                raise SystemExit('Check fixture before measuring.')
            # Avoid racing tvOS returning to Home against the next launch.
            subprocess.run(SIM+['terminate',args.device,APP], timeout=100, check=False)
            time.sleep(2)

if __name__ == '__main__':
    run()
