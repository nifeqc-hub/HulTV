#!/usr/bin/env python3
"""Check actual dispatches and estimate adjacent prompt reuse, without inference.

Only supports the local HY-MT NewsQA profile. Rebuilds the exact instruction
from logged context_mode, the original request and the preceding final cue.
An equal instruction is necessary, not sufficient, for a successful KV reuse.
"""
import argparse
from collections import Counter
import json
from pathlib import Path
from statistics import median

if __package__:
    from .caption_lab import Local
else:
    from caption_lab import Local


def report(events, engine, start, end):
    cues = [e for e in events if e['event'] == 'recognition' and e['stage'] == 'final']
    positions = {c['speech_start_us']: i for i, c in enumerate(cues)}
    req = [e for e in events if e['event'] == 'translation_requested']
    finishes = {e['ticket']: e for e in events if e['event'] == 'translation_finished'}
    submissions = {e['ticket']: e for e in events if e['event'] == 'translation_submission'}
    if len(positions) != len(cues) or len({(j['epoch'], j['revision'], j['generation']) for j in req}) != 1:
        raise ValueError('expected unique final onsets in a single session')
    if not all('context_mode' in e for e in req):
        raise ValueError('record actual context_mode before using this report')
    previous_instruction = {}
    equal = Counter()
    elapsed = {}
    decisions = []
    failures = []
    modes = Counter()
    attempts = {}
    for job in req:
        onset, ticket, mode = job['speech_start_us'], job['ticket'], job['context_mode']
        idx = positions[onset]
        previous = cues[idx - 1]['text'].strip() if idx else ''
        if job.get('joined_from_us'):
            mode = 'joined'
        if mode not in ('none', 'repair', 'readonly', 'joined', 'retry'):
            raise ValueError('unknown mode')
        if mode == 'retry' and attempts.get(onset) != 'readonly':
            raise ValueError('orphan or duplicate context retry')
        attempts[onset] = mode
        inside = start <= int(onset) < end
        for key, prior in [('actual', previous if mode in ('repair', 'readonly') else ''),
                           ('off', previous if mode == 'repair' else ''),
                           ('ungated', previous if mode not in ('joined', 'retry') else '')]:
            instruction = engine.instruction(job, job['text'], prior)[0]
            if inside and instruction == previous_instruction.get(key):
                equal[key] += 1
            previous_instruction[key] = instruction
        if not inside:
            continue
        modes[mode] += 1
        if ticket in finishes:
            elapsed.setdefault(mode, []).append((int(finishes[ticket]['uptime_ns'])-int(job['uptime_ns']))/1e6)
        sub = submissions.get(ticket, {})
        if sub.get('status') != 'queued':
            failures.append((ticket, sub.get('reason') or 'unavailable'))
        if mode != 'none':
            decisions.append((ticket, mode, onset))
    return dict(requests=sum(modes.values()), modes=dict(modes), decisions=decisions,
                failed=failures, median_service_ms={k: round(median(v),1) for k,v in elapsed.items()},
                equal_adjacent_instructions=dict(equal))


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('capture', type=Path)
    p.add_argument('--library', type=Path, default=Path('.build/caption-lab/libcaption_lab.dylib'))
    p.add_argument('--start', type=float, required=True)
    p.add_argument('--end', type=float, required=True)
    args = p.parse_args()
    engine = Local(args.library, Path('.'))  # no model loaded
    try:
        print(json.dumps(report(json.loads(args.capture.read_bytes()), engine,
                                args.start * 1e6, args.end * 1e6), indent=2))
    finally:
        engine.close()
