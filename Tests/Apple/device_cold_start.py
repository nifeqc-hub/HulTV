"""Measure launches of the isolated TVE Cold Test app. Run after installing the temporary build."""
import argparse, json, re, subprocess, time
from pathlib import Path

BUNDLE = "local.beck.capacityd6"

def dev(device, *command, timeout=35):
    subprocess.run(['xcrun','devicectl','device',*command[:2],'--device',device,
                    '--timeout',str(timeout),'--quiet',*command[2:]], check=True, timeout=timeout+25)

def capture(device, out, label):
    for attempt in range(3):
        dest=out/f'{label}-{attempt}.log'
        if dest.exists():
            continue
        try:
            dev(device,'copy','from','--domain-type','appDataContainer','--domain-identifier',BUNDLE,
                '--source','Library/Caches/IPTV/tve-live.log','--destination',str(dest),timeout=20)
            return dest.read_text(errors='replace')
        except subprocess.SubprocessError:
            time.sleep(1)
    raise RuntimeError('Failed to retrieve the test app flight recorder')

def session(text,pid):
    m = re.search(r'^.*\[APP\] launch pid='+str(pid)+r'$',text,re.M)
    if not m: return ''
    rest = text[m.start():]
    return re.split(r'\n[^\n]*\[APP\] launch pid=',rest, maxsplit=1)[0]

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('device')
    ap.add_argument('out',type=Path)
    ap.add_argument('--rounds',type=int,default=20)
    args=ap.parse_args()
    args.out.mkdir(exist_ok=True,parents=True)
    seen={}
    previous=None
    for i in range(1,args.rounds+1):
        result=args.out/f'launch-{i:02d}.json'
        if not result.exists():
            if previous is not None:
                # Target only the previous launch of this specific disposable app.
                pid=previous['processIdentifier']
                executable=previous['executable'].removeprefix('file://')
                running=subprocess.check_output(['xcrun','devicectl','device','info','processes',
                        '--device',args.device,'--timeout','20'],text=True)
                if any(line.split()[:2]==[str(pid),executable] for line in running.splitlines()):
                    dev(args.device,'process','terminate','--pid',str(pid),'--wait','--wait-timeout','8')
                time.sleep(2)
            dev(args.device,'process','launch','--json-output',str(result),BUNDLE)
            time.sleep(4.5)
        previous=json.loads(result.read_text())['result']['process']
        pid=previous['processIdentifier']
        if pid in seen: raise RuntimeError('Repeated PID')
        seen[pid]=i
        print(i, pid, time.strftime('%H:%M:%S'),flush=True)
        if i in (1,5,10,15,args.rounds) and not (args.out/f'{i:02d}.log').exists():
            log=capture(args.device,args.out,f'check-{i}')
            for pid2,j in seen.items():
                s=session(log,pid2)
                if s:
                    (args.out/f'{j:02d}.log').write_text(s)
            s=session(log,pid)
            print('check',i,'launch',log.count('[APP] launch pid='),'clock',log.count('[STARTUP] applied'),
                  'error',log.count('TVE_ERROR'),'frame',bool(re.search(r'status=playing .*displayed=[1-9]',s)),flush=True)
            if 'kind=master delayMS=' not in s or '[STARTUP] applied' not in s or not re.search(r'status=playing .*displayed=[1-9]',s):
                raise RuntimeError('Inspect the test launch before continuing')
if __name__=='__main__': main()
