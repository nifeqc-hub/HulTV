#!/usr/bin/env python3
"""Offline paired capture replay. A/B use ASR; C/D require verified overrides.
Compare the effect of offering the previous source (not a live queue simulation).
Only local instruction, normalization and validation actions are exposed.
"""
import argparse
import ctypes as ct
import hashlib
import json
from pathlib import Path
import time


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()


def cases(events, signature, corrections, start, end):
    cues = [x for x in events if x['event'] == 'recognition' and x['stage'] == 'final']
    jobs = [x for x in events if x['event'] == 'translation_requested']
    if len({(x['epoch'], x['revision'], x['generation']) for x in jobs}) != 1:
        raise ValueError('expected one translation binding')
    by_start = {x['speech_start_us']: i for i, x in enumerate(cues)}
    if len(cues) != len(by_start) or len({x['ticket'] for x in jobs}) != len(jobs):
        raise ValueError('ambiguous cues or tickets')
    edits = {}
    for row in corrections:
        key = str(row['onset_us'])
        if (row['sha256'] != signature or key in edits or not row['provenance'].strip()
                or not row['corrected'].strip() or key not in by_start
                or row['original'] != cues[by_start[key]]['text']):
            raise ValueError('unverified reference or capture mismatch')
        edits[key] = row
    for job in jobs:
        key = job['speech_start_us']
        if not start <= int(key) < end or job.get('joined_from_us') or job.get('context_mode') == 'retry':
            continue
        i = by_start[key]
        curr = cues[i]
        if curr['text'].strip() != job['text'].strip():
            raise ValueError('source differs from final cue')
        prev = cues[i - 1] if i else None
        if prev and any(curr.get(k) != prev.get(k) for k in ('language', 'speaker', 'epoch', 'revision')):
            prev = None
        if prev and int(prev['speech_end_us']) > int(key):
            prev = None
        prev_key = prev['speech_start_us'] if prev else None
        prior = prev['text'].strip() if prev else ''
        variants = {'A': (job['text'], ''), 'B': (job['text'], prior)}
        if key in edits or prev_key in edits:
            fixed = edits[key]['corrected'] if key in edits else job['text']
            fixed_prior = edits[prev_key]['corrected'] if prev_key in edits else prior
            variants.update(C=(fixed, ''), D=(fixed, fixed_prior))
        yield job, variants


class Local:
    def __init__(self, library, model):
        lib = ct.CDLL(str(library.resolve()))
        def fn(name, result, *args):
            f = getattr(lib, name)
            f.argtypes, f.restype = args, result
            return f
        ptr, string = ct.c_void_p, ct.c_char_p
        self.core = fn('iptv_open', ptr, string)(b':memory:')
        self.request = fn('iptv_request', ptr, ptr, string)
        self.free = fn('iptv_free_reply', None, ptr)
        self.shutdown = fn('iptv_close', None, ptr)
        self.session = fn('tv_offline_new', ptr)()
        self.finish = fn('tv_offline_close', None, ptr)
        self.translate = fn('tv_offline_run', string, ptr, string, string, string)
        self.path = bytes(model.resolve())
        if not self.core or not self.session:
            raise RuntimeError('could not start local runtime')
        self.generation = 0

    def close(self):
        self.finish(self.session)
        self.shutdown(self.core)

    def call(self, action, **args):
        req = json.dumps(dict(kind='translation', input=dict(action=action, **args))).encode()
        raw = self.request(self.core, req)
        if not raw:
            raise RuntimeError('no core reply')
        try:
            return json.loads(ct.string_at(raw))
        finally:
            self.free(raw)

    def instruction(self, job, text, prior):
        args = self.call('cloud', choice='offline-hymt', op='instruction', text=text,
                         source=job['source'], target=job['target'], previous_caption=prior)
        return args['service_text'], args.get('service_body', text)

    def measure(self, job, source_text, instruction):
        prompt, body = instruction
        before = time.monotonic_ns()
        raw = self.translate(self.session, self.path, prompt.encode(), body.encode())
        elapsed = (time.monotonic_ns() - before) / 1e6
        result = self.call('cloud', choice='offline', op='offlineResult',
                           text=raw.decode(), target=job['target']) if raw else {}
        self.generation += 1
        submitted = self.call('submit', generation=self.generation, source=job['source'],
                              target=job['target'], text=source_text)
        text = result.get('service_text')
        checked = self.call('reply', generation=self.generation, ticket=submitted['ticket'],
                            text=text, complete=bool(text))
        return dict(ms=round(elapsed, 2), raw=raw.decode() if raw else None,
                    accepted=checked.get('text'), error=checked.get('error'),
                    instruction_sha256=hashlib.sha256(prompt.encode()).hexdigest())


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('capture', type=Path)
    p.add_argument('--library', type=Path, default=Path('.build/caption-lab/libcaption_lab.dylib'))
    p.add_argument('--model', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--corrections', type=Path)
    p.add_argument('--tickets', nargs='+')
    p.add_argument('--start', type=float, default=0)
    p.add_argument('--end', type=float, default=float('inf'))
    args = p.parse_args()
    fingerprint = dict(capture=digest(args.capture), model=digest(args.model),
                       library=digest(args.library), corrections=digest(args.corrections) if args.corrections else None)
    refs = json.loads(args.corrections.read_bytes()) if args.corrections else []
    rows = list(cases(json.loads(args.capture.read_bytes()), fingerprint['capture'], refs,
                      args.start*1e6, args.end*1e6))
    if args.tickets:
        rows = [(j, v) for j, v in rows if j['ticket'] in args.tickets]
        if len(rows) != len(set(args.tickets)):
            p.error('requested ticket missing or not an independent request')
    if not rows:
        p.error('empty evaluation')
    engine = Local(args.library, args.model)
    try:
        warm = engine.instruction(rows[0][0], 'The sky is clear.', '')
        for _ in range(3):
            if engine.translate(engine.session, engine.path, *(s.encode() for s in warm)):
                break
        else:
            raise RuntimeError('offline model failed to warm up')
        with args.out.open('x', encoding='utf-8') as out:
            for i, (job, inputs) in enumerate(rows):
                results, seen = {}, {}
                for label in sorted(inputs, reverse=bool(i % 2)):
                    text, previous = inputs[label]
                    instruction = engine.instruction(job, text, previous)
                    key = (text, instruction)
                    if key in seen:
                        results[label] = dict(results[seen[key]], reused_from=seen[key], ms=None)
                    else:
                        results[label] = engine.measure(job, text, instruction)
                        seen[key] = label
                record = dict(**fingerprint, ticket=job['ticket'], onset_us=job['speech_start_us'],
                              source=job['source'], results=results)
                print(json.dumps(record, ensure_ascii=False), file=out, flush=True)
    finally:
        engine.close()


if __name__ == '__main__':
    main()
