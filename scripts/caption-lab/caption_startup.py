"""Compare QA startup stages without treating pre-speech time as display lag."""
import argparse
import json
import re
from datetime import datetime
from pathlib import Path


def startup(events, log):
    start = events[0]
    if start['event'] != 'start' or sum(e['event'] == 'start' for e in events) != 1:
        raise ValueError('expected one capture')
    def ms(e):
        return (int(e['uptime_ns']) - int(start['uptime_ns'])) / 1e6
    def rows(kind):
        return [e for e in events if e['event'] == kind]
    # The recorder can contain earlier launches and repeated generation IDs.
    # Match wall-clock time of the first frame to this capture across midnight.
    anchor = datetime.fromtimestamp(float(start['wall_unix_s']))
    anchor_ms = ((anchor.hour * 60 + anchor.minute) * 60 + anchor.second) * 1000 + anchor.microsecond / 1000
    frames = []
    for h, m, s, frac, cost in re.findall(
            r'\[(\d\d):(\d\d):(\d\d)\.(\d{3})\] \[DISPLAY\] gen=\d+ firstFrameMS=(\d+)', log):
        wall = ((int(h) * 60 + int(m)) * 60 + int(s)) * 1000 + int(frac)
        delta = (wall - anchor_ms + 43200000) % 86400000 - 43200000
        if delta >= 0 and abs(delta - int(cost)) < 2000:
            frames.append((delta, int(cost)))
    if len(frames) != 1:
        raise ValueError('missing or ambiguous first frame in recorder')
    frame, cost = frames[0]
    cues = [e for e in rows('recognition') if e['stage'] == 'final']
    shows = [e for e in rows('subtitle_presented') if e.get('translation_id')]
    accepted = [e for e in rows('translation_submission') if e['status'] == 'queued']
    first = shows[0] if shows else None
    def elapsed(rows, i=0):
        return round(ms(rows[i]), 1) if len(rows) > i else None
    return dict(first_frame_ms=cost, first_frame_elapsed_ms=round(frame, 1),
                first_final_ms=elapsed(cues),
                first_queued_ms=elapsed(accepted), second_queued_ms=elapsed(accepted, 1),
                frame_to_translation_ms=round(ms(first)-frame, 1) if first else None,
                first_display_error_ms=int(first['clock_error_us'])/1000 if first else None,
                first_final_onset_us=int(cues[0]['speech_start_us']) if cues else None,
                first_display_onset_us=int(first['expected_us']) if first else None,
                first_minute_displays=sum(0 <= ms(e)-frame < 60000 for e in shows),
                first_minute_outside_80ms=sum(0 <= ms(e)-frame < 60000 and
                                               abs(int(e['clock_error_us'])) > 80000 for e in shows))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('captures', nargs='+', type=Path)
    for path in parser.parse_args().captures:
        print(path.stem, json.dumps(startup(json.loads(path.read_bytes()),
                                           path.with_suffix('.log').read_text(errors='replace'))))
