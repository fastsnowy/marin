# /// script
# dependencies = ["numpy", "scipy"]
# ///
"""Original BGM, 96 BPM, D major, 14 bars = 35 s; the drums drop out for bars 5-6 and return on bar 7 (17.5 s). Every sound is synthesised here.

Usage: bgm.py BGM_WAV CHIME_WAV
"""

import sys

import numpy as np
from scipy.io import wavfile
from scipy.signal import butter, fftconvolve, sosfilt

SR, BEAT = 48000, 60 / 96
BAR, N = 4 * BEAT, int(SR * 40)
rng = np.random.default_rng(3)
dry, wet = np.zeros((N, 2)), np.zeros((N, 2))
hz = lambda m: 440 * 2 ** ((m - 69) / 12)


def add(sig, at, gain, pan=0.0, send=0.3):
    i = int(at * SR)
    n = min(len(sig), N - i)
    if n <= 0:
        return
    st = np.stack([sig[:n] * np.cos((pan + 1) * np.pi / 4), sig[:n] * np.sin((pan + 1) * np.pi / 4)], 1) * gain
    dry[i : i + n] += st
    wet[i : i + n] += st * send


def tt(d):
    return np.arange(int(d * SR)) / SR


def ep(m, d=2.2):  # electric piano: 1:1 FM plus a tine
    t, f = tt(d), hz(m)
    a = np.minimum(t / 0.004, 1) * np.exp(-t * 1.9) * np.minimum((d - t) / 0.05, 1)
    return a * (
        np.sin(2 * np.pi * f * t + 1.3 * np.exp(-t * 4) * np.sin(2 * np.pi * f * t))
        + 0.12 * np.exp(-t * 14) * np.sin(2 * np.pi * f * 7 * t)
    )


def bell(m, d=2.0):
    t, f = tt(d), hz(m)
    return (
        np.minimum(t / 0.003, 1)
        * np.exp(-t * 3.2)
        * (np.sin(2 * np.pi * f * t) + 0.35 * np.exp(-t * 5) * np.sin(2 * np.pi * f * 2.76 * t))
        * np.minimum((d - t) / 0.05, 1)
    )


def pad(m, d):
    t, f = tt(d), hz(m)
    e = np.minimum(t / 0.5, 1) * np.minimum((d - t) / 0.6, 1)
    s = sum(
        np.sin(2 * np.pi * f * r * k * t + p) / k**1.8
        for r in (0.997, 1, 1.003)
        for k, p in ((1, 0), (2, 1), (3, 2), (4, 0.5))
    )
    return s * e / 3


def bass(m, d):
    t, f = tt(d), hz(m)
    return (
        np.minimum(t / 0.008, 1)
        * np.minimum((d - t) / 0.04, 1)
        * np.exp(-t * 0.9)
        * (np.sin(2 * np.pi * f * t) + 0.25 * np.sin(4 * np.pi * f * t))
    )


def kick():
    t = tt(0.32)
    return np.sin(2 * np.pi * (46 * t + 70 / 28 * (1 - np.exp(-28 * t)))) * np.exp(-t * 11)


def noise(d, lo, hi, dec):
    t = tt(d)
    return sosfilt(butter(2, [lo, hi], "band", fs=SR, output="sos"), rng.standard_normal(len(t))) * np.exp(-t * dec)


CH = [
    ([62, 66, 69, 73], 38),
    ([59, 66, 69, 74], 35),
    ([55, 62, 66, 71], 43),
    ([57, 61, 64, 71], 45),
]  # Dmaj7 Bm7 Gmaj7 A9
MEL = {
    2: [(0, 78, 1), (1, 81, 0.5), (1.5, 83, 1.5), (3, 81, 1)],
    3: [(0, 78, 1.5), (1.5, 76, 0.5), (2, 74, 2)],
    4: [(0, 71, 1), (1, 74, 0.5), (1.5, 78, 1.5), (3, 76, 1)],
    5: [(0, 76, 1.5), (1.5, 73, 0.5), (2, 69, 2)],
    6: [(0, 78, 0.5), (0.5, 81, 0.5), (1, 86, 1.5), (2.5, 85, 0.5), (3, 81, 1)],
    7: [(0, 90, 1.5), (1.5, 88, 0.5), (2, 86, 1), (3, 81, 1)],
    8: [(0, 79, 1), (1, 78, 0.5), (1.5, 74, 1.5), (3, 71, 1)],
    9: [(0, 73, 1), (1, 76, 1), (2, 81, 2)],
    10: [(0, 83, 1), (1, 86, 1.5), (2.5, 85, 0.5), (3, 81, 1)],
    11: [(0, 81, 1), (1, 79, 1), (2, 76, 2)],
    12: [(0, 79, 1), (1, 81, 1), (2, 83, 1), (3, 85, 1)],
    13: [(0, 86, 3)],
}
for b in range(14):
    ch, root = CH[b % 4] if b < 12 else ([(55, 62, 66, 71), 43] if b == 12 else [(62, 66, 69, 73), 38])
    at = b * BAR
    for i, m in enumerate(ch):
        add(pad(m, BAR + 0.5), at, 0.035, (i - 1.5) * 0.4, 0.5)
    if b == 13:
        add(bell(86, 3), at, 0.10, 0.15, 0.6)
        for i, m in enumerate((50, 62, 66, 69, 73, 78)):
            add(ep(m, 4.5), at + i * 0.05, 0.13, (i - 2.5) * 0.2, 0.5)
        continue
    for i, k in enumerate((0, 1, 2, 3, 2, 1, 2, 3)):
        add(
            ep(ch[k] + (12 if i in (3, 7) else 0)),
            at + i * BEAT / 2 + (0.012 if i % 2 else 0),
            0.12 * (1 if i % 2 == 0 else 0.78),
            -0.25 + 0.07 * i,
            0.35,
        )
    for o, m, d in MEL.get(b, []):
        add(bell(m, d * BEAT + 1), at + o * BEAT, 0.10, 0.15, 0.6)
    if b >= 2:
        for o, d in ((0, 1.4), (1.5, 0.45), (2, 1.5)):
            add(bass(root, d * BEAT), at + o * BEAT, 0.26, 0, 0.02)
        if b in (5, 6):
            for i in range(8 if b == 6 else 0):
                add(noise(0.07, 7000, 15000, 70), at + i * BEAT / 2, 0.02 + 0.012 * i, 0.3, 0.2)
            continue
        for o in (0, 2, 2.5):
            add(kick(), at + o * BEAT, 0.42 if o != 2.5 else 0.25, 0, 0.02)
        for o in (1, 3):
            add(noise(0.22, 900, 6500, 20), at + o * BEAT, 0.13, 0.05, 0.3)
        for i in range(8):
            add(
                noise(0.07, 7000, 15000, 70),
                at + i * BEAT / 2 + (0.02 if i % 2 else 0),
                0.07 if i % 2 else 0.045,
                0.3,
                0.1,
            )
ir = rng.standard_normal((int(SR * 2.2), 2)) * np.exp(-np.arange(int(SR * 2.2)) / SR * 3)[:, None]
ir = sosfilt(butter(2, [250, 5500], "band", fs=SR, output="sos"), ir, axis=0)
ir /= np.sqrt((ir**2).sum(0))
mix = dry + 0.55 * np.stack([fftconvolve(wet[:, c], ir[:, c])[:N] for c in (0, 1)], 1)
mix = np.tanh(mix * 1.3)
mix = mix[: int(35 * SR)]
mix[-int(1.2 * SR) :] *= np.linspace(1, 0, int(1.2 * SR))[:, None] ** 1.5
mix *= 0.7 / np.abs(mix).max()
wavfile.write(sys.argv[1], SR, (mix * 32767).astype(np.int16))
# Star chime: a rising run onto the burst at 0.42 s.
dry[:], wet[:] = 0, 0
for i, m in enumerate((86, 90, 93, 97, 98)):
    add(bell(m, 1.5), 0.42 - (4 - i) * 0.05, 0.13 + 0.03 * i, -0.4 + 0.2 * i, 0.8)
add(noise(0.9, 5000, 14000, 5), 0.42, 0.05, 0, 0.8)
fx = dry + 0.7 * np.stack([fftconvolve(wet[:, c], ir[:, c])[:N] for c in (0, 1)], 1)
fx = fx[: int(3 * SR)]
fx[-SR:] *= np.linspace(1, 0, SR)[:, None]
wavfile.write(sys.argv[2], SR, (fx * 0.8 / np.abs(fx).max() * 32767).astype(np.int16))
