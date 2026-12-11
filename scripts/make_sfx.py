#!/usr/bin/env python3
"""Synthesises the example games' sound effects and the arena's music loop into crates/prism-games/data/*/sfx/.

Every sample is computed here from sine, square, triangle and seeded noise, so the files are original work with no
third-party licence, and the same script always writes the same bytes. Python's standard library only.

    python3 scripts/make_sfx.py            # rewrite the files
    python3 scripts/make_sfx.py --check    # exit 1 if a file on disk differs from what the script makes

The WAV files are the source of truth for the games (like the PNGs): editing one by hand is fine; this script is how
they were first made and how to make more like them.
"""
import math
import struct
import sys
import wave
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent / "crates" / "prism-games" / "data"
RATE = 22050


class Noise:
    """A tiny seeded generator, so the noise (and the files) never change from run to run."""

    def __init__(self, seed):
        self.state = seed & 0xFFFFFFFF

    def next(self):
        self.state = (self.state * 1664525 + 1013904223) & 0xFFFFFFFF
        return (self.state >> 8) / (1 << 23) - 1.0  # -1 .. 1


def square(phase):
    return 1.0 if (phase % 1.0) < 0.5 else -1.0


def triangle(phase):
    p = phase % 1.0
    return 4.0 * p - 1.0 if p < 0.5 else 3.0 - 4.0 * p


def tone(seconds, freq_at, wave_fn, env, rate=RATE):
    """`freq_at(t)` in Hz for t in 0..1 (fraction of the sound), `env(t)` is the volume at the same t."""
    n = int(seconds * rate)
    out, phase = [], 0.0
    for i in range(n):
        t = i / n
        phase += freq_at(t) / rate
        out.append(wave_fn(phase) * env(t))
    return out


def noise_burst(seconds, env, seed, lowpass=0.0, rate=RATE):
    """White noise through a one-pole low-pass (0 = none, towards 1 = darker)."""
    n = int(seconds * rate)
    rng, out, last = Noise(seed), [], 0.0
    for i in range(n):
        last = lowpass * last + (1.0 - lowpass) * rng.next()
        out.append(last * env(i / n))
    return out


def decay(power):
    return lambda t: (1.0 - t) ** power


def attack_decay(attack, power):
    return lambda t: min(1.0, t / attack) * (1.0 - t) ** power if t < 1.0 else 0.0


def mix(*parts):
    n = max(len(p) for p in parts)
    return [sum(p[i] if i < len(p) else 0.0 for p in parts) for i in range(n)]


def gain(samples, g):
    return [s * g for s in samples]


def sequence(*notes):
    out = []
    for n in notes:
        out.extend(n)
    return out


def finish(samples, peak=0.8):
    """Scales to `peak` and fades the last 2 ms so a sound never ends on a click."""
    top = max(abs(s) for s in samples) or 1.0
    k = peak / top
    fade = int(0.002 * RATE)
    out = []
    for i, s in enumerate(samples):
        tail = len(samples) - 1 - i
        f = tail / fade if tail < fade else 1.0
        out.append(max(-1.0, min(1.0, s * k * f)))
    return out


def pcm16(samples):
    return b"".join(struct.pack("<h", int(round(s * 32767))) for s in samples)


def pcm8(samples):
    return bytes(max(0, min(255, int(round(s * 127 + 128)))) for s in samples)


def note(n):
    return 440.0 * 2 ** ((n - 69) / 12)


# ───────────────────────────── platformer ─────────────────────────────


def jump():
    return finish(tone(0.17, lambda t: 260 + 520 * t, square, attack_decay(0.03, 1.5)), 0.55)


def coin():
    a = tone(0.07, lambda t: note(88), square, attack_decay(0.05, 0.6))
    b = tone(0.22, lambda t: note(93), square, attack_decay(0.03, 2.0))
    return finish(sequence(a, b), 0.55)


def land():
    thud = tone(0.14, lambda t: 110 - 60 * t, triangle, decay(2.0))
    dust = noise_burst(0.10, decay(3.0), 7, lowpass=0.8)
    return finish(mix(thud, gain(dust, 0.7)), 0.7)


# ───────────────────────────── arena ─────────────────────────────


def shoot():
    zap = tone(0.10, lambda t: 900 - 700 * t, square, decay(1.6))
    puff = noise_burst(0.05, decay(3.0), 11, lowpass=0.3)
    return finish(mix(gain(zap, 0.6), gain(puff, 0.5)), 0.5)


def hit():
    tick = tone(0.06, lambda t: 220 - 100 * t, square, decay(2.0))
    crunch = noise_burst(0.05, decay(2.0), 13, lowpass=0.5)
    return finish(mix(gain(tick, 0.5), gain(crunch, 0.6)), 0.55)


def kill():
    boom = tone(0.30, lambda t: 190 - 150 * t, triangle, decay(1.6))
    debris = noise_burst(0.28, decay(2.2), 17, lowpass=0.65)
    return finish(mix(boom, gain(debris, 0.9)), 0.75)


def pickup():
    steps = [note(n) for n in (76, 80, 83, 88)]
    parts = [tone(0.07, lambda t, f=f: f, square, attack_decay(0.1, 1.0)) for f in steps]
    parts.append(tone(0.14, lambda t: steps[-1], square, decay(2.0)))
    return finish(sequence(*parts), 0.5)


def dash():
    whoosh = noise_burst(0.22, attack_decay(0.25, 1.2), 19, lowpass=0.55)
    sweep = tone(0.22, lambda t: 300 + 700 * t, triangle, attack_decay(0.2, 1.4))
    return finish(mix(whoosh, gain(sweep, 0.5)), 0.6)


def hurt():
    buzz = tone(0.26, lambda t: 140 - 50 * t, square, decay(1.2))
    grit = noise_burst(0.26, decay(1.5), 23, lowpass=0.4)
    return finish(mix(gain(buzz, 0.6), gain(grit, 0.5)), 0.7)


def death():
    fall = tone(0.9, lambda t: 420 * (1.0 - t) ** 1.6 + 40, square, attack_decay(0.02, 1.0))
    rumble = noise_burst(0.9, decay(1.2), 29, lowpass=0.85)
    return finish(mix(gain(fall, 0.5), gain(rumble, 1.2)), 0.75)


def wave_start():
    notes = [note(n) for n in (64, 67, 71, 76)]
    parts = [tone(0.11, lambda t, f=f: f, triangle, attack_decay(0.08, 0.8)) for f in notes[:-1]]
    parts.append(tone(0.30, lambda t: notes[-1], triangle, decay(1.4)))
    return finish(sequence(*parts), 0.6)


def music():
    """Four bars of Am - F - C - G at about 138 bpm, 11025 Hz and 8 bits: bass, arpeggio, hat. It loops with no seam
    because every note has died away before its step ends."""
    rate = 11025
    step = 2400  # one eighth note, in samples
    chords = [(57, (57, 60, 64)), (53, (53, 57, 60)), (48, (48, 52, 55)), (43, (47, 50, 55))]
    total = 32 * step
    out = [0.0] * total
    hat = Noise(31)

    def add(start, samples):
        for i, s in enumerate(samples):
            if start + i < total:
                out[start + i] += s

    for bar, (root, chord) in enumerate(chords):
        for beat in range(8):
            at = (bar * 8 + beat) * step
            if beat % 2 == 0:  # bass on the beat, an octave below the chord
                add(at, gain(tone(step * 0.9 / rate, lambda t, f=note(root - 12): f, triangle, decay(0.7), rate), 0.55))
            arp = chord[beat % 3] + (12 if beat % 4 >= 2 else 0)
            add(at, gain(tone(step * 0.8 / rate, lambda t, f=note(arp + 12): f, square, decay(1.4), rate), 0.16))
            if beat % 2 == 1:  # hat on the off-beat
                n = int(step * 0.3)
                add(at, [hat.next() * (1.0 - i / n) ** 2 * 0.12 for i in range(n)])
    top = max(abs(s) for s in out)
    return [s * 0.8 / top for s in out], rate


# ───────────────────────────── writing ─────────────────────────────

FILES = {
    "platformer/sfx/jump.wav": (jump, 16),
    "platformer/sfx/coin.wav": (coin, 16),
    "platformer/sfx/land.wav": (land, 16),
    "arena/sfx/shoot.wav": (shoot, 16),
    "arena/sfx/hit.wav": (hit, 16),
    "arena/sfx/kill.wav": (kill, 16),
    "arena/sfx/pickup.wav": (pickup, 16),
    "arena/sfx/dash.wav": (dash, 16),
    "arena/sfx/hurt.wav": (hurt, 16),
    "arena/sfx/death.wav": (death, 16),
    "arena/sfx/wave.wav": (wave_start, 16),
    "arena/sfx/music.wav": (music, 8),
}


def wav_bytes(samples, rate, bits):
    import io

    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(bits // 8)
        w.setframerate(rate)
        w.writeframes(pcm16(samples) if bits == 16 else pcm8(samples))
    return buf.getvalue()


def render(make, bits):
    made = make()
    samples, rate = made if isinstance(made, tuple) else (made, RATE)
    return wav_bytes(samples, rate, bits)


def main():
    check = "--check" in sys.argv[1:]
    stale = 0
    for name, (make, bits) in FILES.items():
        data = render(make, bits)
        path = ROOT / name
        if check:
            same = path.exists() and path.read_bytes() == data
            print(("ok     " if same else "DIFFERS"), name)
            stale += 0 if same else 1
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
            print(f"{len(data):7d} bytes  {name}")
    return 1 if stale else 0


if __name__ == "__main__":
    sys.exit(main())
