"""Generate a shared, network-free replay or check both simulator outputs."""
import json
import sys
from pathlib import Path

channel = '["fixture","b"]'
clock = 1735689600  # 2025-01-01 00:00 UTC
xml = '<tv><channel id="a"><display-name>A</display-name></channel><channel id="b"><display-name>B</display-name></channel>'
for key, start, stop in [('a', '20250101073000 +0800', '20250101083000 +0800'),
                         ('b', '20241231183000 -0500', '20241231193000 -0500')]:
    xml += (f'<programme channel="{key}" start="{start}" stop="{stop}"><title>决赛 🏆</title>'
            '<episode-num system="event-id">cup</episode-num></programme>')
xml += ('<programme channel="a" start="20250101004000 +0000" stop="20250101011000 +0000">'
        '<title>CCTV新闻联播</title><desc>Fixture guide text</desc></programme>')
rows = []
for slot in (1, 2):
    text = '#EXTM3U\n' + ''.join(f'#EXTINF:-1 tvg-id="{key}",频道 {key}\nhttps://fixture.invalid/{slot}/{key}\n'
                                 for key in 'ab')
    rows.append(dict(kind='import', name=f'M3U {slot}', namespace='fixture', slot=slot, text=text))
rows.extend([
    dict(kind='favorite', id=channel, enabled=True),
    dict(xml=xml + '</tv>', id=1, name='XMLTV', namespace='fixture', credential_ref='fixture',
         expected_revision=0, validation=dict(checked=clock)),
    dict(kind='guideWindow', reference=clock, **{'from': clock}, until=clock+21600, filter=dict(scope='live')),
    dict(kind='selectProgramme', token=1, programme='1:0', channel=channel, source=1, wall=clock, now=100),
])
for attempt, event, now in [(1, 'failure', 200), (1, 'released', 220), (1, 'output', 240),
                             (2, 'output', 300), (2, 'tick', 10300), (2, 'released', 10400)]:
    rows.append(dict(kind='media', attempt=attempt, event=event, now=now))
rows.extend([dict(kind='snapshot'), dict(kind='select', id=channel, now=10500),
             dict(kind='stop', now=10600), dict(kind='media', attempt=3, event='released', now=10700)])

rows.extend([
    dict(kind='channelPage', text='频道 B', offset=0),
    dict(kind='channelPage', text='', schedule=True, offset=0),
    dict(kind='refreshPlan', now=clock, browsing=True),
    dict(kind='refreshPlan', now=clock),
    dict(kind='ruleFeed', operation='list', now=clock),
    dict(rows[0], text=rows[0]['text'].replace('频道 a', 'CCTV1 HD')),
    dict(kind='guideWindow', reference=clock+2500, **{'from': clock+2500}, until=clock+3600,
         filter=dict(scope='live', language='zh-Hans', recognized=True)),
    dict(kind='programmeLibrary', text='', offset=0),
    dict(kind='advanceProgrammes', token=2, reference=clock+2600, focus='3:0', filter=dict(scope='live')),
    dict(kind='advanceProgrammes', token=3, reference=clock+3600, focus='3:0', filter=dict(scope='live')),
    dict(kind='advanceProgrammes', token=4, reference=clock+4200, filter=dict(scope='live')),
    dict(kind='snapshot'),
    dict(kind='channelDisplay', language='en', show_adult=False, known_catalog=3),
    dict(kind='channelDisplay', language='en', show_adult=False, known_catalog=3),

])

def verify(path):
    results = json.loads(Path(path).read_text())
    assert len(rows) == len(results)
    for index, result in enumerate(results):
        assert 'error' not in result, (index, result)
    assert [c['line_count'] for c in results[1]['channels']] == [2, 2]
    programmes = results[4]['guide_page']['programmes']
    assert len(programmes) == 1 and programmes[0]['title'] == '决赛 🏆'
    assert len(programmes[0]['channels']) == 2
    commands = [r.get('command') or {} for r in results]
    assert [x.get('kind') for x in commands[5:12]] == ['start','release','start',None,'playing','release','end']
    assert [commands[i]['address'] for i in [5,7]] == ['https://fixture.invalid/1/b','https://fixture.invalid/2/b']
    assert commands[11]['reason'] == 'exhausted'
    assert results[12]['personal']['favorites'] == [channel] and results[12]['personal']['last_channel'] == channel
    assert [x.get('kind') for x in commands[13:16]] == ['start', 'release', 'end']
    assert programmes[0]['live'] and all(c['live'] for c in programmes[0]['channels'])
    assert results[4]['guide_page']['next_change'] == clock + 1800
    assert results[16]['channel_page'] == dict(ids=[channel], offset=0, size=10, total=1)
    assert results[17]['channel_page']['ids'] == [c['id'] for c in results[12]['channels']]
    assert results[18]['refresh_plan'] == dict(sources=[], check_after=15, check_rules=False)
    assert results[19]['refresh_plan'] == dict(sources=[], check_after=900, check_rules=True)
    assert results[20]['rule_intervals'] == [0, 6, 24, 168]
    assert [r['slot'] for r in results[12]['directory'] if r['mode'] == 'RAW'] == [1, 2]
    assert results[20]['rule_feeds'] == [] and results[21]['packs'] == []
    assert any(c['id'].startswith('rule:builtin.') and c['name'] == 'CCTV1 HD' and c['line_count'] == 2 for c in results[21]['channels'])
    show, = results[22]['guide_page']['programmes']
    assert show['recognition']['target']['id'].startswith('programme:builtin.programmes/')
    assert show['recognition']['target']['name'] == show['title'] == 'CCTV新闻联播'
    assert results[23]['programme_library']['rows'][0]['target']['name'] == show['title']
    assert show['description'] == 'Fixture guide text' and '综合新闻' in show['editorial_description']
    assert 'artwork' not in show and results[23]['programme_library']['total'] == 1
    before, rolled, ended = (result['guide_page'] for result in results[24:27])
    assert before['wake_at'] == clock + 3600 and before['restored'] == show['id']
    assert rolled['from'] == clock + 3600 and rolled['wake_at'] == clock + 4200
    assert rolled['restored'] == rolled['programmes'][0]['id']
    assert not ended['programmes'] and ended['wake_at'] == ended['until']
    assert results[27]['catalog_version'] == 3
    assert results[28]['channel_names'] == {} and 'channels' not in results[28]
    assert results[29]['channels'] == results[27]['channels']
    print('PASS', path, len(results), 'decisions')
    return results

if len(sys.argv) == 1:
    print(json.dumps(rows, ensure_ascii=False))
else:
    apple, android = map(verify, sys.argv[1:])
    for i, (left, right) in enumerate(zip(apple, android)):
        assert left == right, (i, left, right)
    print('PASS all replies identical')
