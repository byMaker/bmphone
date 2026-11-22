#!/usr/bin/env python3
"""Generate 48 kHz 16-bit signed linear (.sln48) reference tones for Asterisk extension 609."""

import array
import math
import os

SAMPLE_RATE = 48_000
AMPLITUDE = 8_230  # -12.0 dBFS comfortable headphone reference level
TONE_DURATION_SEC = 12.0
SWEEP_STEP_SEC = 1.4
SWEEP_GAP_SEC = 0.1
FADE_SAMPLES = 384  # 8 ms raised-cosine envelope (zero onset/release click)

TONE_MAP = [
    ("1", 100.0),
    ("2", 250.0),
    ("3", 500.0),
    ("4", 1_000.0),
    ("5", 2_000.0),
    ("6", 3_200.0),
    ("7", 4_500.0),
    ("8", 6_500.0),
    ("9", 10_000.0),
    ("0", 14_000.0),
]


def synthesize_tone_samples(freq_hz: float, total_samples: int) -> array.array:
    buf = array.array("h", [0]) * total_samples
    omega = 2.0 * math.pi * freq_hz / SAMPLE_RATE
    fade = min(FADE_SAMPLES, total_samples // 4)
    for i in range(total_samples):
        env = 1.0
        if i < fade:
            env = 0.5 * (1.0 - math.cos(math.pi * i / fade))
        elif i >= total_samples - fade:
            rem = total_samples - 1 - i
            env = 0.5 * (1.0 - math.cos(math.pi * rem / fade))
        buf[i] = int(round(AMPLITUDE * env * math.sin(omega * i)))
    return buf


def main() -> None:
    out_dir = os.environ.get("TONES_OUT_DIR", "/var/lib/asterisk/sounds/en/tones")
    os.makedirs(out_dir, exist_ok=True)

    tone_samples = int(SAMPLE_RATE * TONE_DURATION_SEC)
    step_samples = int(SAMPLE_RATE * SWEEP_STEP_SEC)
    gap_samples = int(SAMPLE_RATE * SWEEP_GAP_SEC)
    sweep = array.array("h")

    for key, freq in TONE_MAP:
        pcm = synthesize_tone_samples(freq, tone_samples)
        path = os.path.join(out_dir, f"tone_{key}.sln48")
        with open(path, "wb") as f:
            pcm.tofile(f)

        sweep.extend(synthesize_tone_samples(freq, step_samples))
        sweep.extend([0] * gap_samples)

    sweep_path = os.path.join(out_dir, "sweep_all.sln48")
    with open(sweep_path, "wb") as f:
        sweep.tofile(f)


if __name__ == "__main__":
    main()

