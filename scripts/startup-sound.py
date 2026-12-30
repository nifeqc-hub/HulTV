"""Generate the original tvOS power-switch sound as a short, quiet PCM sample."""
from math import exp, pi, sin
from pathlib import Path
from random import Random
from struct import pack
import wave

rate = 48000
frames = [0.0] * int(rate * 0.72)
rng = Random(1979)


def contact(at, gain, pitch):
    # Plastic button, metal contact and a short, damped cabinet response.
    modes = [(194, .038, .44), (374, .027, .51), (708, .016, .36),
             (1128, .009, .39), (1798, .006, .31), (2745, .004, .15)]
    start = round(at * rate)
    low = mid = 0
    for i in range(round(.22 * rate)):
        t = i / rate
        mid += .38 * (rng.uniform(-1, 1) - mid)
        low += .09 * (mid - low)
        impact = 2.4 * (mid - low) * exp(-t / .007)
        for frequency, decay, weight in modes:
            impact += weight * sin(2 * pi * pitch * frequency * t) * exp(-t / decay)
        frames[start + i] += gain * impact * (1 - exp(-t / .0006))


contact(.006, .34, 1.29)
contact(.038, 1, 1)
contact(.048, .23, 1.08)
contact(.069, .085, .86)

for i in range(round(.04 * rate), len(frames)):
    t = i / rate - .04
    # A transformer settling, with a soft rising harmonic as the tube warms up.
    hum = sin(2 * pi * 120 * t) + .45 * sin(2 * pi * 240 * t)
    charge = sin(2 * pi * (480 * t - 22 * (1 - exp(-t / .12))))
    envelope = (1 - exp(-t / .025)) * exp(-t / .185) * min(1, (.68 - t) / .12)
    # Leave the click intact, then bring the hum up 8 dB and the more audible
    # midrange up 12 dB, even on speakers with limited bass.
    ramp = min(1, max(0, (t - .04) / .055))
    ramp = ramp * ramp * (3 - 2 * ramp)
    hum_gain = 1 + (10 ** (8 / 20) - 1) * ramp
    charge_gain = 1 + (10 ** (12 / 20) - 1) * ramp
    frames[i] += envelope * (.18 * hum_gain * hum + .072 * charge_gain * charge)

output = Path(__file__).resolve().parents[1] / 'Apple/Assets.xcassets/StartupSound.dataset/PowerOn.wav'
peak = max(map(abs, frames))
with wave.open(str(output), 'wb') as stream:
    stream.setparams((1, 2, rate, 0, 'NONE', 'not compressed'))
    stream.writeframes(b''.join(pack('<h', round(x / peak * 8600)) for x in frames))
