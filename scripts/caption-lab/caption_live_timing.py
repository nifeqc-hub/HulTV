"""Summarize a HulTV flight recorder without printing text, sources or identifiers.

A ticket is a translation request, not a spoken sentence. The reference is
estimated speech onset, not ground truth. Incomplete log tails are included.
"""
import argparse
from collections import Counter
import json
from math import ceil
from pathlib import Path
import re
from statistics import median


def sessions(lines):
    rows = {}
    for line in lines:
        fields = dict(re.findall(r'(\w+)=(\S+)', line))
        ticket = fields.get('ticket', fields.get('tid'))
        request = '[TRANSLATION] req ' in line
        if '[TRANSLATION] activated ' in line or (request and ticket in rows):
            if rows:
                yield rows
            rows = {}
        if not ticket or not ticket.isdigit():
            continue
        if request:
            rows[ticket] = {'onset': fields.get('onset_ms')}
        elif ticket in rows:
            row = rows[ticket]
            if '[TRANSLATION] done ' in line:
                row['done'] = fields.get('outcome') == 'ok'
            elif '[TRANSLATION] submit ' in line:
                row['failure'] = fields.get('status', 'unknown')
            elif '[CAPTION] show ' in line:
                onset, clock = row['onset'], fields.get('clock_ms')
                row['shown'] = True
                if onset and clock and onset.isdigit() and clock.isdigit():
                    row.setdefault('offset', int(clock) - int(onset))
    if rows:
        yield rows


def report(rows):
    items = list(rows.values())
    offsets = sorted(r['offset'] for r in items if 'offset' in r)
    return dict(requests=len(items), ok=sum(r.get('done', False) for r in items),
                submission_errors=Counter(r['failure'] for r in items if 'failure' in r),
                without_matching_show=sum('shown' not in r for r in items),
                timed=len(offsets), late_over_1s=sum(t > 1000 for t in offsets),
                within_80ms=sum(abs(t) <= 80 for t in offsets),
                median_ms=median(offsets) if offsets else None,
                p95_ms=offsets[ceil(.95 * len(offsets))-1] if offsets else None)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('log', type=Path)
    with parser.parse_args().log.open(errors='replace') as source:
        for session in sessions(source):
            print(json.dumps(report(session)))
