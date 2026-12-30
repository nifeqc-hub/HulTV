"""Compare the three reference pulses with two visible subtitle lines.

Input is a short, full-display, 16:9 recording of caption_streams.py --sync
in the default bilingual style. Requires FFmpeg, FFprobe and NumPy.
No frame images or subtitle text are exported.
"""
import argparse
import json
import subprocess

import numpy as np


def transitions(path):
    info = subprocess.check_output([
        'ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_frames',
        '-show_entries', 'frame=best_effort_timestamp_time', '-of', 'json', path])
    frames = json.loads(info)['frames']
    command = ['ffmpeg', '-nostdin', '-threads', '2', '-loglevel', 'error',
               '-i', path, '-map', '0:v:0', '-vf', 'scale=480:270:flags=area,format=gray',
               '-fps_mode', 'passthrough', '-enc_time_base', '1:1000000', '-f', 'rawvideo', '-']
    pulses, subtitles = [], []
    with subprocess.Popen(command, stdout=subprocess.PIPE) as video:
        for frame in frames:
            ms = round(float(frame['best_effort_timestamp_time']) * 1000)
            image = np.frombuffer(video.stdout.read(480 * 270), dtype=np.uint8).reshape(270, 480)
            pulse = image[34:76, 36:103].mean() > 180
            # Count separate runs of high-contrast glyphs, ignoring isolated specks.
            ys = np.flatnonzero((image[135:264, 75:405] > 125).sum(axis=1) > 4) + 135
            bands = [group for group in np.split(ys, np.flatnonzero(np.diff(ys) > 2) + 1)
                     if group.size >= 3]
            pair = len(bands) == 2 and all(185 <= b[0] and b[-1] < 230 for b in bands)
            for state, history in [(pulse, pulses), (pair, subtitles)]:
                if state != bool(len(history) % 2):
                    history.append(ms)
        if video.stdout.read(1) or video.wait() != 0:
            raise ValueError("Decoded frame count differs from timestamp count")
    # The launch screen may light up the reference region. Only its events
    # preceding the first subtitle interval may be excluded.
    while len(pulses) > 6 and subtitles and pulses[1] < subtitles[0]:
        pulses = pulses[2:]
    if len(pulses) != 6 or len(subtitles) != 6:
        raise ValueError(f"Expected three complete pulses and pairs, got {pulses}, {subtitles}")
    return pulses, subtitles


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('recordings', nargs='+')
    for recording in parser.parse_args().recordings:
        pulse, pair = transitions(recording)
        print(recording, 'all times in ms')
        for i in range(0, 6, 2):
            print('onset delta', pair[i] - pulse[i], 'clear delta', pair[i+1] - pulse[i+1],
                  'reference duration', pulse[i+1] - pulse[i], 'subtitle duration', pair[i+1] - pair[i])
