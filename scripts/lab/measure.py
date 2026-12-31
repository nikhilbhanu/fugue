# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "scipy", "soundfile", "pyloudnorm", "matplotlib"]
# ///
"""Measurements of a rendered WAV: one WAV in, one JSON object out on stdout.
`tone_try.py` builds on the functions below; `selftest_tone.py` checks them.

    uv run measure.py render.wav [--plot render.png]
"""
import argparse
import json
import sys

import numpy as np
import pyloudnorm
import soundfile as sf
from scipy import signal

BANDS = [  # name, low Hz, high Hz
    ("sub", 20, 60), ("bass", 60, 250), ("lowmid", 250, 500),
    ("mid", 500, 2000), ("highmid", 2000, 6000), ("air", 6000, 20000),
]


def db(x, floor=-120.0):
    return float(max(floor, 20 * np.log10(max(abs(x), 1e-12))))


def measure(path):
    x, sr = sf.read(path, always_2d=True, dtype="float64")
    n, ch = x.shape
    mono = x.mean(axis=1)
    out = {"v": 1, "file": path, "sample_rate": sr, "channels": ch,
           "seconds": round(n / sr, 4)}

    # Level
    peak = float(np.max(np.abs(x)))
    out["sample_peak_db"] = db(peak)
    over = signal.resample_poly(x, 4, 1, axis=0)
    loudest = np.abs(over).max(axis=1)
    out["true_peak_db"] = db(float(loudest.max()))
    out["true_peak_at_s"] = round(float(loudest.argmax()) / (4 * sr), 3)
    rms = float(np.sqrt(np.mean(mono ** 2)))
    out["rms_db"] = db(rms)
    out["crest_db"] = round(out["sample_peak_db"] - out["rms_db"], 2)
    if n / sr >= 0.5 and rms > 1e-9:
        meter = pyloudnorm.Meter(sr)
        out["lufs_integrated"] = round(float(meter.integrated_loudness(x)), 2)
    else:
        out["lufs_integrated"] = None
    out["clipped_samples"] = int(np.sum(np.abs(x) >= 0.999))
    out["dc_offset"] = round(float(np.mean(mono)), 6)

    # Silence: share of 50 ms frames below -60 dBFS
    hop = int(0.05 * sr)
    frames = mono[: n // hop * hop].reshape(-1, hop)
    frame_db = 20 * np.log10(np.sqrt(np.mean(frames ** 2, axis=1)) + 1e-12)
    out["silent_fraction"] = round(float(np.mean(frame_db < -60)), 3)
    out["leading_silence_s"] = round(float(np.argmax(frame_db >= -60) * 0.05), 2) if np.any(frame_db >= -60) else None

    # Spectrum
    f, pxx = signal.welch(mono, sr, nperseg=8192)
    total = float(np.sum(pxx)) + 1e-30
    bands = {}
    for name, lo, hi in BANDS:
        m = (f >= lo) & (f < hi)
        bands[name] = round(10 * np.log10(float(np.sum(pxx[m])) / total + 1e-12), 1)
    out["band_db_rel"] = bands
    out["centroid_hz"] = round(float(np.sum(f * pxx) / total), 1)

    # Stereo
    if ch == 2:
        l, r = x[:, 0], x[:, 1]
        denom = float(np.sqrt(np.sum(l ** 2) * np.sum(r ** 2)))
        out["stereo_correlation"] = round(float(np.sum(l * r) / denom), 3) if denom > 0 else None
        mid, side = (l + r) / 2, (l - r) / 2
        out["side_to_mid_db"] = round(db(np.sqrt(np.mean(side ** 2))) - db(np.sqrt(np.mean(mid ** 2))), 1)

    # Dynamics over time: short-term level curve, 400 ms window
    win = int(0.4 * sr)
    if n > win * 2:
        c = np.cumsum(np.insert(mono ** 2, 0, 0))
        st = 10 * np.log10((c[win:] - c[:-win]) / win + 1e-12)[:: hop]
        out["short_term_db_range"] = round(float(np.percentile(st, 95) - np.percentile(st, 10)), 1)
    return out, (x, sr, mono)


# ── Tone measurements ────────────────────────────────────────────────────
# Each takes one channel (a 1-D array) and the sample rate, and returns plain
# numbers. `tone_try.py` decides which test signal goes in; these only read
# what comes out. `selftest_tone.py` checks each against a patch whose answer
# is known.

def _env(y, sr, win_s, step_s=0.001):
    """RMS level over a centred window of `win_s`, one value per `step_s`."""
    win = max(1, int(win_s * sr))
    c = np.cumsum(np.insert(y.astype(np.float64) ** 2, 0, 0.0))
    half = win // 2
    idx = np.arange(0, len(y), max(1, int(step_s * sr)))
    lo, hi = np.clip(idx - half, 0, len(y)), np.clip(idx - half + win, 0, len(y))
    return np.sqrt((c[hi] - c[lo]) / np.maximum(hi - lo, 1))


def _dbv(v):
    return 20 * np.log10(np.maximum(v, 1e-6))  # floor -120 dB, as `db`


def _r(v, n=1):
    return None if v is None else round(float(v), n)


def echoes(y, sr, ref, at):
    """Discrete repeats of a short burst. `ref` is the burst as it went in and
    `at` the sample where it started. The output is matched against the
    burst, so a repeat stands out of a reverb wash by its shape, and each
    level is a gain against the input: 0 dB is the burst unchanged.

    A repeat is a peak at least 15 ms after the burst that stands 8 dB above
    the median of the 60 ms around it, and no more than 45 dB under the
    loudest arrival. The main echo is the loudest repeat; `drop_db` is how
    much quieter the repeat at twice its time is (null when there is none)."""
    c = signal.correlate(y, ref, mode="valid")
    env = np.abs(signal.hilbert(c)) / float(np.sum(ref ** 2))
    lag = (np.arange(len(env)) - at) / sr * 1000.0
    e = _dbv(env)
    direct = (lag >= -1) & (lag < 15)
    direct_db = float(e[direct].max()) if direct.any() else -120.0
    from scipy.ndimage import median_filter
    base = median_filter(e, size=int(0.06 * sr), mode="nearest")
    peaks, _ = signal.find_peaks(e, distance=int(0.008 * sr))
    top = max(direct_db, float(e[lag >= 15].max()) if (lag >= 15).any() else -120.0)
    reps = []
    for p in peaks:
        if lag[p] < 15 or e[p] - base[p] < 8 or e[p] < top - 45 or e[p] < -100:
            continue
        # sub-sample position from a parabola through the peak
        if 0 < p < len(e) - 1:
            a, b, d = e[p - 1], e[p], e[p + 1]
            off = 0.5 * (a - d) / (a - 2 * b + d) if (a - 2 * b + d) != 0 else 0.0
        else:
            off = 0.0
        reps.append([round(float(lag[p] + off * 1000.0 / sr), 1), round(float(e[p]), 1)])
    out = {"direct_db": _r(direct_db) if direct_db > -100 else None,
           "ms": None, "db": None, "drop_db": None, "repeats": reps[:12],
           "rt60_s": decay_time(y[at:], sr)}
    if reps:
        ms, lvl = max(reps, key=lambda r: r[1])
        out["ms"], out["db"] = ms, lvl
        near = [r for r in reps if abs(r[0] - 2 * ms) <= max(3.0, 0.02 * ms)]
        if near:
            out["drop_db"] = round(lvl - max(near, key=lambda r: r[1])[1], 1)
    return out


def decay_time(y, sr):
    """Reverberation time from the response to a burst at sample 0: the
    Schroeder energy-decay curve, a line fitted from -5 to -25 dB, extended
    to 60 dB (T20). Null when the decay never reaches -25 dB in the render
    or is over within 10 ms."""
    edc = np.cumsum((y ** 2)[::-1])[::-1]
    if edc[0] <= 0:
        return None
    edc = 10 * np.log10(edc / edc[0] + 1e-30)
    i5, i25 = int(np.argmax(edc <= -5)), int(np.argmax(edc <= -25))
    if edc[-1] > -25 or i25 - i5 < int(0.01 * sr):
        return None
    t = np.arange(i5, i25) / sr
    slope = np.polyfit(t, edc[i5:i25], 1)[0]
    return round(float(-60.0 / slope), 2) if slope < 0 else None


def _rate(trace, fs, lo=0.1, hi=20.0):
    x = (trace - trace.mean()) * np.hanning(len(trace))
    n = 1 << 20
    s = np.abs(np.fft.rfft(x, n))
    f = np.fft.rfftfreq(n, 1 / fs)
    m = (f >= lo) & (f <= hi)
    return float(f[m][np.argmax(s[m])])


def modulation(y, sr, f0, t0, t1):
    """Amplitude and pitch modulation of a held sine at `f0`, read between
    `t0` and `t1` seconds. The output is band-passed around `f0` (so the
    harmonics a drive adds do not count), and its analytic signal gives the
    envelope (tremolo) and the instantaneous frequency (vibrato, chorus,
    phaser, photocell vibe). Both traces are smoothed to 30 Hz.

    Rates are the strongest line in each trace between 0.1 and 20 Hz; a rate
    is null when the depth is too small to trust or fewer than 1.5 cycles fit
    the window. `*_rise_fraction` is the share of the time the envelope (or
    the phase) is rising: 0.5 is a symmetric sweep, far from 0.5 lopsided."""
    sos = signal.butter(4, [0.7 * f0, 1.4 * f0], btype="bandpass", fs=sr, output="sos")
    a = signal.hilbert(signal.sosfiltfilt(sos, y))
    i0, i1 = int(t0 * sr), int(t1 * sr)
    amp, ph = np.abs(a)[i0:i1], np.unwrap(np.angle(a))[i0:i1]
    t = np.arange(len(ph)) / sr
    slope, icpt = np.polyfit(t, ph, 1)
    fc = slope / (2 * np.pi)
    lp = signal.butter(4, 30, fs=sr, output="sos")
    dec = sr // 1000
    trim = 100  # 0.1 s at 1 kHz: the smoothing filter's edges
    amp = signal.sosfiltfilt(lp, amp)[::dec][trim:-trim]
    resid = signal.sosfiltfilt(lp, ph - (slope * t + icpt))[::dec][trim:-trim]
    inst = np.gradient(resid, 1e-3) / (2 * np.pi)  # Hz away from the carrier
    span = len(amp) / 1000.0
    out = {"carrier_hz": _r(fc, 2)}
    if amp.min() <= 0 or amp.max() < 1e-6:
        return out | {"am_rate_hz": None, "am_depth_db": None, "am_depth": None, "am_rise_fraction": None,
                      "pm_rate_hz": None, "pm_depth_cents": None, "pm_rise_fraction": None}
    am_db = 20 * np.log10(amp.max() / amp.min())
    out["am_depth_db"] = _r(am_db, 2)
    out["am_depth"] = _r((amp.max() - amp.min()) / (amp.max() + amp.min()), 3)
    r = _rate(amp, 1000.0) if am_db >= 0.1 else None
    out["am_rate_hz"] = _r(r, 2) if r and r * span >= 1.5 else None
    out["am_rise_fraction"] = _r(np.mean(np.diff(amp) > 0), 2) if am_db >= 0.1 else None
    dev = (inst.max() - inst.min()) / 2
    cents = 1200 * np.log2((fc + dev) / fc) if fc > 0 else 0.0
    out["pm_depth_cents"] = _r(cents, 2)
    r = _rate(resid, 1000.0) if cents >= 0.5 else None  # the phase, not its spikier derivative
    out["pm_rate_hz"] = _r(r, 2) if r and r * span >= 1.5 else None
    out["pm_rise_fraction"] = _r(np.mean(inst > 0), 2) if cents >= 0.5 else None
    return out


def _onset(env, floor_db=40.0):
    """First index where `env` comes within `floor_db` of its maximum."""
    return int(np.argmax(env >= env.max() * 10 ** (-floor_db / 20)))


def onset_shape(y, sr):
    """The level just after a note's onset, which is where the output first
    comes within 40 dB of its loudest (a plucked string sounds about one
    period after its trigger). `env_db` is the level every 10 ms from 0 to
    150 ms, against the loudest point in those 150 ms; `peak_ms` is that
    point; `attack_ms` is the first time the level is within 3 dB of the
    loudest point of the first 500 ms (long for a swell); `rise_db` is how
    far the level climbs from 10 ms to the loudest point after 20 ms (above
    0: the sound grows after the attack, as a reverse does)."""
    env = _env(y, sr, 0.01)  # one per ms
    o = _onset(env[:2000])
    head, wide = env[o:o + 151], env[o:o + 500]
    if len(head) < 151 or head.max() < 1e-9:
        return {"env_db": None, "peak_ms": None, "attack_ms": None, "rise_db": None}
    return {
        "env_db": [round(float(v), 1) for v in _dbv(head[::10] / head.max())],
        "peak_ms": int(np.argmax(head)),
        "attack_ms": int(np.argmax(wide >= wide.max() / np.sqrt(2))),
        "rise_db": _r(_dbv(head[20:].max()) - _dbv(head[10])),
    }


def sustain(y, sr, drop_db=10.0):
    """Seconds from a note's onset until its level (50 ms RMS) first falls
    `drop_db` under the loudest point of its first 200 ms. Echoes and reverb
    in the output count as holding the note. `held_to_end` when it never
    falls that far within the render."""
    env = _env(y, sr, 0.05)
    o = _onset(env[:2000])
    p = o + int(np.argmax(env[o:o + 200]))
    below = np.nonzero(env[p:] < env[p] * 10 ** (-drop_db / 20))[0]
    end = p + below[0] if len(below) else len(env)
    return {"sustain_s": round((end - o) / 1000.0, 2), "held_to_end": not len(below)}


def sag(y, sr, f0):
    """For a loud tone at `f0` that starts at sample 0: how far the level dips after
    the first 30 ms (`dip_db`, against the loudest point of those 30 ms) and
    how much of the dip it climbs back by 300 to 400 ms (`recover_db`). A
    plain compressor dips and stays; supply sag dips and recovers."""
    env = _dbv(_env(y, sr, 4.0 / f0))  # four whole periods, so the sine itself does not ripple
    first, low, late = env[:30].max(), env[30:200].min(), env[300:400].mean()
    return {"dip_db": _r(first - low), "recover_db": _r(late - low)}


def centroid(y, sr, fmin=20.0):
    p = np.abs(np.fft.rfft(y * np.hanning(len(y)))) ** 2
    f = np.fft.rfftfreq(len(y), 1 / sr)
    m = f >= fmin
    return float(np.sum(f[m] * p[m]) / (np.sum(p[m]) + 1e-30))


def centroid_level_corr(y, sr, seconds=1.5, frame=0.03):
    """Correlation between level and spectral centroid over the frames of
    one note (frames within 40 dB of its loudest). An envelope filter makes
    the colour follow the level; a plucked string alone already does a
    little, so compare against dry."""
    n, hop = int(frame * sr), int(frame * sr / 2)
    seg = y[: int(seconds * sr)]
    rows = []
    for i in range(0, len(seg) - n, hop):
        w = seg[i:i + n]
        rows.append((db(float(np.sqrt(np.mean(w ** 2)))), centroid(w, sr)))
    rows = np.array(rows)
    keep = rows[:, 0] > rows[:, 0].max() - 40
    if keep.sum() < 5:
        return None
    return round(float(np.corrcoef(rows[keep, 0], rows[keep, 1])[0, 1]), 2)


def _bh_power(y, n):
    """Power spectrum of the last `n` samples under a 4-term Blackman-Harris
    window, whose own leakage sits near -92 dB (a plain Blackman's, near
    -58 dB, would cap an aliasing reading)."""
    x = y[-n:] * signal.windows.blackmanharris(n, sym=False)
    return np.abs(np.fft.rfft(x)) ** 2


def alias(y, sr, f0, n=65536, guard=40.0):
    """Harmonic power over inharmonic power, in dB, for a sine at `f0`:
    `below_f0_db` counts only inharmonic power between 20 Hz and the
    fundamental (where aliases are least masked), `below_5k_db` between
    20 Hz and 5 kHz. Bins within `guard` Hz of a harmonic count as harmonic,
    which also keeps tremolo or vibrato sidebands out of the alias figure.
    Higher is cleaner; a capped reading means no inharmonic power at all."""
    p = _bh_power(y, n)
    f = np.fft.rfftfreq(n, 1 / sr)
    harm = np.zeros(len(f), bool)
    for k in range(1, int(f[-1] / f0) + 1):
        harm |= np.abs(f - k * f0) <= guard
    hp = float(p[harm].sum()) + 1e-30

    def ratio(hi):
        m = (~harm) & (f >= 20) & (f < hi)
        return round(min(200.0, 10 * np.log10(hp / (float(p[m].sum()) + 1e-30))), 1)
    return {"below_f0_db": ratio(f0), "below_5k_db": ratio(5000)}


def click(y, sr, at, band=2000.0):
    """A parameter moved at `at` seconds under a steady low sine. `dbc` is
    the peak above `band` Hz around the move against the settled full-band
    peak; `over_db` is that peak against the same band once settled, before
    and after. A click needs both: a driven tone's own harmonics sit near
    0 dBc all the time, so there `over_db` stays near 0 and the probe is
    blind. `selftest_tone.py` holds the known answers: a bare gain switch
    reads -12 to -3 dBc, the same switch under a square wave stays blind."""
    h = np.abs(signal.sosfiltfilt(signal.butter(4, band, "hp", fs=sr, output="sos"), y))
    i = lambda t: int(t * sr)  # noqa: E731
    settled = (slice(i(at - 0.5), i(at - 0.05)), slice(len(y) - i(0.6), len(y) - i(0.1)))
    full = max(float(np.abs(y[s]).max()) for s in settled) + 1e-12
    floor = max(float(h[s].max()) for s in settled) + 1e-12
    peak = float(h[i(at - 0.01):i(at + 0.8)].max()) + 1e-12
    return {"dbc": round(20 * np.log10(peak / full), 1), "over_db": round(20 * np.log10(peak / floor), 1)}


def imd(y, sr, f1, f2, n=65536, hi=5000):
    """Two tones at whole-number `f1` and `f2`. Products that are neither a
    harmonic of `f1` nor of `f2` (for a fifth 110 + 165 Hz: 55, 275, 385 Hz,
    ...) up to `hi` Hz, against the two tones, in dB. `difference_db` is the
    lowest one, the difference tone, alone."""
    import math
    p = _bh_power(y, n)
    f = np.fft.rfftfreq(n, 1 / sr)
    band = lambda fc: float(p[np.abs(f - fc) <= 4].sum())  # noqa: E731
    tones = band(f1) + band(f2) + 1e-30
    g = math.gcd(int(f1), int(f2))
    prods = [m * g for m in range(1, hi // g + 1) if (m * g) % f1 and (m * g) % f2]
    return {"products_db": _r(10 * np.log10(sum(band(q) for q in prods) / tones + 1e-30)),
            "difference_db": _r(10 * np.log10(band(abs(f2 - f1)) / tones + 1e-30))}


def harmonics_dbc(x, sr, f0, orders=range(2, 8)):
    """Each harmonic against the fundamental, in dB (floor -120)."""
    p = _bh_power(x, len(x))
    f = np.fft.rfftfreq(len(x), 1 / sr)
    band = lambda fc: float(p[np.abs(f - fc) <= 4].sum())  # noqa: E731
    h1 = band(f0) + 1e-30
    return {f"h{k}": round(max(-120.0, 10 * np.log10(band(k * f0) / h1 + 1e-30)), 1) for k in orders}


def plot(path, data, m):
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    x, sr, mono = data
    fig, ax = plt.subplots(3, 1, figsize=(12, 9), constrained_layout=True)
    t = np.arange(len(mono)) / sr
    ax[0].plot(t, mono, lw=0.3)
    ax[0].set(title=f"{m['file']}  LUFS {m['lufs_integrated']}  TP {m['true_peak_db']:.1f} dB  crest {m['crest_db']} dB",
              xlim=(0, t[-1]), ylim=(-1, 1), ylabel="amplitude")
    f, tt, s = signal.spectrogram(mono, sr, nperseg=2048, noverlap=1536)
    ax[1].pcolormesh(tt, f, 10 * np.log10(s + 1e-12), shading="auto", vmin=-110, vmax=-30)
    ax[1].set(yscale="log", ylim=(30, sr / 2), ylabel="Hz")
    names = list(m["band_db_rel"])
    ax[2].bar(names, [m["band_db_rel"][k] for k in names])
    ax[2].set(ylabel="dB relative to total", ylim=(-60, 0))
    fig.savefig(path, dpi=90)


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("wav")
    ap.add_argument("--plot")
    a = ap.parse_args()
    m, data = measure(a.wav)
    if a.plot:
        plot(a.plot, data, m)
        m["plot"] = a.plot
    json.dump(m, sys.stdout)
    print()
