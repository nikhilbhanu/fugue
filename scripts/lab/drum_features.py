# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "scipy", "soundfile", "pyloudnorm", "matplotlib"]
# ///
"""What one drum hit is like, in numbers a person can set knobs from: where the
pitch starts and lands, how long it lasts, how bright it is, how it arrives.

    uv run scripts/lab/drum_features.py 'drums.kick' 'drums.kick { decay = 200ms }' …
    uv run scripts/lab/drum_features.py --play old/fugue-play 'drums.kick' --play target/release/fugue-play 'drums.kick'

Each argument is a library item with its braces, or the body of a process
(`out = sine(50Hz) * adsr(0s, 100ms, 0, 100ms, 0, trig)`). A `--play` holds for the arguments
after it, so two versions of a drum print one under the other. The figures are
means over four strikes at different times, since a noise or a free-running
oscillator is another at each.

  pitch   Hz of the strongest partial below 600 Hz, at 5, 15, 40 and 100 ms (`-`: under a
          tenth of the power there is below 600 Hz)
  -20 -40 ms from the peak of the envelope (5 ms RMS) to the last time it is above that
  tone    share of the power in partials: bins 8 times over the median of the 500 Hz round them
  crest   peak over RMS of the first 10 ms, dB
  click   power above 1 kHz in the first 10 ms against all the hit's, dB
  mid     Hz with half the power on each side
  bands   dB of the hit's power in the octave round each frequency
  LUFS    of four strikes a second, and `peak` of one, dBFS
"""
import pathlib
import sys
import tempfile

import numpy as np
from scipy import ndimage, signal

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import library as L  # noqa: E402
import measure as M  # noqa: E402

SR = 48000
STRIKES = (0.31, 0.4337, 0.53, 0.97)  # s
OCTAVES = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000]
PITCH_AT = (5, 15, 40, 100)  # ms


def process(use, name="x"):
    """`use` as a process called `name`."""
    return f"process {name}(trig) {{\n{use}\n}}" if "out = " in use else f"process {name} = {use}"


def strike(bench, use, at, seconds=1.6):
    """One hit from its onset on, the first sample over 3% of the peak."""
    x = bench.render(f'tempo = {60 / at:.6f}bpm\n{process(use)}\n"<[~ 1 ~ ~]{" ~" * 15}>" -> x -> out\n', at + seconds).mean(axis=1)
    x = x[int(at * SR) - 2:]
    return x[int(np.argmax(np.abs(x) > 0.03 * np.abs(x).max())):][:int((seconds - 0.05) * SR)]


def power(x):
    p = np.abs(np.fft.rfft(x * np.hanning(2 * len(x))[len(x):], 1 << 17)) ** 2
    return np.fft.rfftfreq(1 << 17, 1 / SR), p


def pitch(x, ms):
    """The strongest partial below 600 Hz of the 30 ms round `ms`, or None."""
    n = int(0.015 * SR)
    at = int(ms * SR / 1000)
    part = np.pad(x, (n, n))[at:at + 2 * n] * np.hanning(2 * n)
    f = np.fft.rfftfreq(1 << 16, 1 / SR)
    p = np.abs(np.fft.rfft(part, 1 << 16)) ** 2
    low = (f > 25) & (f < 600)
    return float(f[low][np.argmax(p[low])]) if p[low].sum() > 0.1 * p.sum() else None


def features(x):
    f, p = power(x)
    env = M._env(x, SR, 0.005)
    top = env.max()
    last = lambda db: float(np.flatnonzero(env > top * 10 ** (-db / 20))[-1] - np.argmax(env))  # noqa: E731
    # Welch in 1.5 Hz-wide bins would smear a falling pitch: 85 ms frames, all of them
    fr, _, s = signal.stft(x, SR, nperseg=4096)
    s = (np.abs(s) ** 2).sum(axis=1)
    tonal = s[s > 8 * ndimage.median_filter(s, int(500 / fr[1]), mode="constant")].sum() / s.sum()
    head = x[:SR // 100]
    fh, ph = np.fft.rfftfreq(len(head), 1 / SR), np.abs(np.fft.rfft(head)) ** 2
    click = ph[fh > 1000].sum() / len(head) * 2 / np.sum(x ** 2)
    half = f[np.searchsorted(np.cumsum(p), p.sum() / 2)]
    bands = [10 * np.log10(p[(f >= c / 2 ** .5) & (f < c * 2 ** .5)].sum() / p.sum() + 1e-9) for c in OCTAVES]
    return {"pitch": [pitch(x, ms) for ms in PITCH_AT], "t20": last(20), "t40": last(40), "tone": 100 * tonal,
            "crest": M.db(np.abs(head).max()) - M.db(np.sqrt(np.mean(head ** 2))), "click": 10 * np.log10(click + 1e-9),
            "mid": float(half), "bands": bands, "peak": M.db(np.abs(x).max())}


def loudness(bench, use, bar='"1*8"', tempo=120, seconds=8):
    """LUFS as both speakers play it (BS.1770 counts a mono file 3 dB less)."""
    import pyloudnorm
    x = bench.render(f"tempo = {tempo}bpm\n{process(use)}\n{bar} -> x -> out\n", seconds)
    return pyloudnorm.Meter(SR).integrated_loudness(x) + (3.01 if x.shape[1] == 1 else 0)


def mean(rows):
    out = {}
    for k in rows[0]:
        v = [r[k] for r in rows]
        if isinstance(v[0], list):
            out[k] = [None if any(e is None for e in col) else float(np.mean(col)) for col in zip(*v)]
        else:
            out[k] = float(np.mean(v))
    return out


def of(bench, use):
    return mean([features(strike(bench, use, at)) for at in STRIKES]) | {"lufs": loudness(bench, use)}


HEAD = f"{'pitch at 5, 15, 40, 100 ms':26} {'-20':>4} {'-40':>4} {'tone':>4} {'crest':>5} {'click':>5} {'mid':>5}  " \
       + " ".join(f"{b if b < 1000 else str(b // 1000) + 'k':>4}" for b in OCTAVES) + f" {'LUFS':>6} {'peak':>5}"


def row(f):
    p = " ".join("{:>6}".format("-" if v is None else f"{v:.0f}") for v in f["pitch"])
    return f"{p:26} {f['t20']:4.0f} {f['t40']:4.0f} {f['tone']:4.0f} {f['crest']:5.1f} {f['click']:5.0f} {f['mid']:5.0f}  " \
        + " ".join(f"{b:4.0f}" for b in f["bands"]) + f" {f['lufs']:6.1f} {f['peak']:5.1f}"


def main():
    play, args = str(L.REPO / "target/release/fugue-play"), sys.argv[1:]
    if not args or args[0] in ("-h", "--help"):
        sys.exit(__doc__)
    with tempfile.TemporaryDirectory() as tmp:
        print(HEAD)
        while args:
            a = args.pop(0)
            if a == "--play":
                play = args.pop(0)
                continue
            print(f"{a.splitlines()[0]}\n{row(of(L.Bench(play, tmp), a))}", flush=True)


if __name__ == "__main__":
    main()
