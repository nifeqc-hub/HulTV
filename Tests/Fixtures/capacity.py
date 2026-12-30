"""Offline capacity workload. Pass --faults to exercise window recovery. Each step is consumed before reading the next reply."""
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(sys.argv[1])
START = int(datetime(2026, 12, 16, 23, 30, tzinfo=timezone.utc).timestamp())
STATIONS = 120
cases = []
FAULTS = "--faults" in sys.argv[2:]
rounds = next((int(arg) for arg in sys.argv[2:] if arg != "--faults"), 24)


def stamp(at):
    return datetime.fromtimestamp(at, timezone.utc).strftime('%Y%m%d%H%M%S +0000')


def guide(name, start, count, seconds):
    with (ROOT / name).open('w', encoding='utf8') as out:
        out.write('<tv>')
        for i in range(STATIONS):
            out.write(f'<channel id="s{i}"><display-name>Station {i}</display-name></channel>')
        for slot in range(count):
            at = start + slot * seconds
            for i in range(STATIONS):
                out.write(f'<programme channel="s{i}" start="{stamp(at)}" stop="{stamp(at+seconds)}">'
                          f'<title>节目 {at} {i}</title></programme>')
        out.write('</tv>')


def add(expected, **request):
    cases.append(dict(expected=expected, request=request))


def publish(file, revision, at, expected):
    add(expected, file=file, id=1, name="Test", namespace="test", credential_ref="unused",
        expected_revision=revision, validation=dict(checked=at))


def window(at, total, truncated=False):
    if FAULTS:
        add([total, truncated, at], kind="programmeWindow", reference=at, index=0, filter=dict(scope="live"))
        return
    add([total, truncated, at], kind="guideWindow", reference=at, until=at + 21600,
        filter=dict(scope="live"), **{"from": at})


def workload():
    ROOT.mkdir(parents=True, exist_ok=True)
    for slot in [1, 2]:
        file = f"{slot}.m3u"
        with (ROOT / file).open('w', encoding='utf8') as out:
            out.write('#EXTM3U\n')
            for i in range(6000):
                out.write(f'#EXTINF:-1 tvg-id="s{i}" group-title="Group {i%10}",Station {i}\n'
                          f'https://example.invalid/{slot}/{i}\n')
        add(f"directory {slot}", kind="import", slot=slot, namespace="test", name=f"Feed {slot}", playlist=file)
    guide('dense.xml', START, 72, 300)
    publish('dense.xml', 0, START, 'revision 1')
    window(START, STATIONS, True)
    token = 1
    for step in range(1, 72):
        now = START + step * 300
        add([STATIONS, step < 66, now], kind="advanceProgrammes", token=token,
            reference=now, filter=dict(scope="live"))
        token += 1
    (ROOT / 'bad.xml').write_text('<tv><programme', encoding='utf8')
    for i in range(rounds):
        at = START + 21600 + i * 3600
        name = f"hour-{i}.xml"
        guide(name, at, 1, 3600)
        if i % 4 == 0:
            publish('bad.xml', i+1, at, 'invalidGuide')
            publish(name, i, at, 'staleGuideSource')
            window(at-300 if i == 0 else at-3600, STATIONS)
            token += 1
        publish(name, i+1, at, f'revision {i+2}')
        window(at, STATIONS)
        token += 1
        if FAULTS:
            # Neither a late close nor an invalid replacement may discard the current page.
            add("close", kind="closeProgrammes", token=token-1)
            add("invalidWindow", kind="programmeWindow", reference=at, index=12, filter=dict(scope="live"))
            add("trim", kind="trimMemory")
            add([STATIONS, False, at], kind="programmePage", token=token, offset=50)
        add("close", kind="closeProgrammes", token=token)
        add("staleProgramme", kind="programmePage", token=token, offset=0)
    add("directory 2", kind="snapshot")
    (ROOT / 'cases.json').write_text(json.dumps(cases), encoding='utf8')


if __name__ == '__main__':
    workload()
    print(len(cases), "steps")
