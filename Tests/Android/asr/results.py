"""Read the A8 fixture logs. A row without an end event is never a success."""
import csv
import json
import re
import sys
import unicodedata
from pathlib import Path

dictionary = Path(__file__).resolve().parents[3] / 'Android/speech/TSCharacters.txt'
simplify = {ord(a): b[0] for a, b in (line.split('\t') for line in dictionary.read_text().splitlines()
                                    if '\t' in line)}

def units(text, lang):
    norm = unicodedata.normalize('NFKC', text).casefold()
    if lang.startswith(('zh', 'mixed', 'continuous')):
        norm = norm.translate(simplify)
    if lang.startswith(('zh', 'ja', 'mixed', 'continuous')):
        return [x for x in norm if x.isalnum()]
    return re.findall(r'[^\W_]+', norm)

def edits(ref, hyp):
    prev = list(range(len(hyp)+1))
    for i, a in enumerate(ref, 1):
        row = [i]
        for j, b in enumerate(hyp, 1):
            row.append(min(prev[j]+1,row[-1]+1,prev[j-1]+(a!=b)))
        prev = row
    return prev[-1]

def parse(path, refs):
    raw = path.read_text(errors='replace')
    def timestamp(marker):
        match = re.search(r'^(?:\d+-\d+ )?(\d+):(\d+):(\d+)\.(\d+).*?'+re.escape(marker), raw, re.M)
        if match:
            h, m, s, ms = map(int, match.groups())
            return ((h*60+m)*60+s)*1000+ms
    def since_finish(marker):
        start = timestamp('finish clock=')
        stop = timestamp(marker)
        if start is not None and stop is not None:
            return (stop-start) % 86400000
    def last(key):
        values = re.findall(r'\b'+key+r'=(\d+)',raw)
        return int(values[-1]) if values else None
    lang, mode = path.stem.split('-',1)[1].rsplit('-',1)
    ref = refs[lang]
    events = [(int(t)//1000, int(start), int(end), int(final), text.strip())
        for t,start,end,final,text in re.findall(r'ASR pts=(\d+) from=(\d+) to=(\d+) final=(\d+) text=(.*)',raw)]
    draws = [(int(t)//1000, ' '.join(item['body'] for item in json.loads(rows) or []))
             for t,rows in re.findall(r'HUD pts=(\d+) lag=-?\d+ rows=(.*)',raw)]
    visible = [(t,row) for t,row in draws if row]
    finals = [(t, text) for t,_,_,final,text in events if final]
    text = ' '.join(x for _,x in finals)
    # The A8 tap observes raw engine output before script conversion.
    expected = units(refs['zh-Hans']['ref'] if lang == 'zh-Hant' else ref['ref'], lang)
    hyp = units(text, lang)
    rss = re.search(r'VmHWM:\s*(\d+)',raw)
    rows = [row for _, row in visible]
    # A partial can revise a previous draw. Only concatenate final-only runs.
    # Keep repeated draws: the same words can belong to separate utterances.
    final_only = mode.endswith('asr') and all(final for _,_,_,final,_ in events)
    screen_errors = edits(expected, units(' '.join(rows), lang)) if final_only else None
    finish = last('clock')
    intervals = list(zip(draws,draws[1:]))
    cleared = [t for (_,row),(t,new) in intervals if row and not new]
    if finish is not None and draws:
        intervals.append((draws[-1],(finish//1000,'')))
    duration = sum(max(0, end-start) for (start,row),(end,_) in intervals if row)
    deltas = re.findall(r'prevDeltaUs=(-?\d+)',raw)
    result = dict(case=path.stem,language=lang,mode=mode,
        preload='primeMs=' in raw,
        complete='finish clock=' in raw,probe='PASS TVE' in raw,
        release='physical=true retirement=Succeeded' in raw,
        underruns=max([int(v) for v in re.findall(r'underruns=(\d+)',raw)],default=None),
        rssMiB=round(int(rss[1])/1024,1) if rss else None,
        firstMs=events[0][0]-ref['start'] if events else None,
        screenMs=visible[0][0]-ref['start'] if visible else None,
        screenFromEnd=visible[0][0]-ref['end'] if visible else None,
        finalMs=finals[-1][0]-ref['end'] if finals else None,
        errors=edits(expected,hyp) if mode.endswith('asr') else None,
        units=len(expected),text=text,screen=' | '.join(dict.fromkeys(rows)),
        screenErrors=screen_errors,screenCount=len(rows),
        lastScreenFromEnd=visible[-1][0]-ref['end'] if visible else None,
        visibleMs=duration,firstClearMs=cleared[0] if cleared else None,
        finalCount=len(finals),clockDeltaUs=int(deltas[-1]) if deltas else None,
        closed='AudioPath: closed' in raw,closedMs=since_finish('AudioPath: closed'),
        retiredMs=since_finish('physical=true retirement=Succeeded'),
        observedInit='active=true' in raw.split('finish clock=')[0],
        events=events,visible=visible)
    for k in ('elapsedMs','audio','video','late','discarded','peakUs','busyUs','cpuMs','frontendMs','openMs','primeMs'):
        result[k]=last(k)
    # The sink also logs "frames" for the AudioTrack buffer. Count only the
    # frames processed by the recognizer at this fixture's 48 kHz input.
    match = re.search(r'finish clock=.*? frames=(\d+) discarded=', raw)
    frames = int(match[1]) if match else 0
    result['processedMs'] = round(frames/48, 1) if match else None
    result['pushMsPerSec'] = (round(result['busyUs']*48/frames, 1)
                              if frames and result['busyUs'] is not None else None)
    if lang == 'continuous':
        # Fixed checkpoints are cumulative, including the CPU time used to
        # submit frames. Do not mistake them for per-interval counters.
        checkpoints = []
        for line in raw.splitlines():
            if 'AudioPath: checkpoint=' in line or 'IPTVAudioProbe: finish clock=' in line:
                fields = {k:int(v) for k,v in re.findall(r'\b(\w+)=(\d+)', line)}
                if 'clock' in fields:
                    fields['pts'] = fields.pop('clock')
                    fields['checkpoint'] = 60
                    # The final CPU measurement is logged on its own line.
                    cpu = re.findall(r'AudioPath: cpuMs=(\d+)',raw)
                    if cpu:
                        fields['cpuMs'] = int(cpu[-1])
                checkpoints.append(fields)
        result['checkpoints'] = checkpoints
    return result

def collect(dirs):
    cases = []
    known = {}
    for directory in dirs:
        refs = json.loads((directory/'references.json').read_text())
        if (directory/'continuous.json').exists():
            refs.update(json.loads((directory/'continuous.json').read_text()))
        variant = directory/'variant.txt'
        for name, ref in refs.items():
            if known.setdefault(name,ref) != ref:
                raise ValueError(f'Changed fixture {name}')
        for path in sorted(directory.glob('*-*.log')):
            if path.stem.endswith(('_asr','-asr','-off','_off')):
                case = parse(path,refs)
                if variant.exists():
                    case['variant'] = variant.read_text().strip()
                cases.append(case)
    return cases

if __name__ == '__main__':
    m=Path(sys.argv[1])
    cases=collect([Path(d) for d in sys.argv[1:]])
    for c in cases:
        row=' '.join(str(c[k]) if c[k]!=None else '-' for k in
            ('case','elapsedMs','underruns','late','firstMs','screenMs','screenFromEnd','finalMs','errors','units','cpuMs','rssMiB','discarded','text'))
        print(row)
    (m/'results.json').write_text(json.dumps(cases,ensure_ascii=False,indent=2)+'\n')
    if cases:
        with (m/'results.csv').open('w',encoding='utf-8-sig',newline='') as stream:
            fields = dict.fromkeys(k for c in cases for k in c if k not in ('events','visible','checkpoints'))
            writer = csv.DictWriter(stream,list(fields),
                                    extrasaction='ignore',lineterminator='\n')
            writer.writeheader()
            writer.writerows(cases)
