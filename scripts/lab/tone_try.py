# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "scipy", "soundfile", "pyloudnorm", "matplotlib"]
# ///
"""One turn of the loop for a live tone: check it, play test signals through
it, measure, and test against expectations.

    uv run tone_try.py tone.fugue [--expect request.toml] [--full]

A tone is `process main(in: audio) { ... }` and `live -> main -> out`. Nobody is
playing while an agent works, so the input is replaced by known signals:

  sine     a steady 220 Hz tone at three levels, for how much the tone
           distorts, harmonic by harmonic, how much it evens out loud and
           soft playing, and whether a loud note sags
  phrase   a bar of plucked notes across the guitar's range, then a bar of
           nothing, for loudness, colour, width and how long it rings on
  hot      the loudest input there can be, for the ceiling
  idle     silence, for anything that sounds by itself
  burst    a 5 ms burst of 1 kHz, for echo times and the drop per repeat
  held     220 Hz held for two bars, then stopped, for tremolo and vibrato
           rate and depth, and for what the tone does once playing stops
  pluck    one plucked A2, soft and hard, for touch (colour and level
           against how hard the note is picked), the shape of the first
           150 ms and how long the note holds
  noise    hiss at -70 dBFS and nothing else, for a noise gate
  alias    sines at 1244.5 and 2489 Hz, firm and hard, for aliasing
  fifth    110 + 165 Hz together, for intermodulation
  click    a soft 440 Hz sine while one unsmoothed parameter jumps from the
           bottom of its range to the top, once per such parameter, for the
           click a bare switch or knob makes

`--full` holds the sine for six bars instead of two, so modulation slower
than about 0.4 Hz gets a rate.

Fields beyond level and colour (each documented where `measure.py` computes
it; `selftest_tone.py` holds a known answer for each):

  harmonics_dbc.<soft|firm|hard>.h2..h7   each harmonic against the fundamental
  sag.dip_db, sag.recover_db              the hard sine's first 400 ms
  echo.<left|right>.ms, .db, .drop_db     the loudest repeat, its level against
                                          the input, the drop to the next one;
                                          .direct_db, .repeats, .rt60_s
  mod.<left|right>.am_rate_hz, .am_depth_db, .am_depth, .am_rise_fraction
  mod.<left|right>.pm_rate_hz, .pm_depth_cents, .pm_rise_fraction
  release.after_vs_during_db, .swell_db   what happens once playing stops
  touch.centroid_ratio, .centroid_level_corr, .squash_db   hard against soft
  onset.env_db, .peak_ms, .attack_ms, .rise_db             the first 150 ms
  sustain.sustain_s                       until 10 dB under the note's peak
  gate.noise_out_db, .note_out_db, .margin_db
  alias.<hz>_<level>.below_f0_db, .below_5k_db, alias.worst_db
  imd.products_db, imd.difference_db
  click.<param>.dbc, .over_db             a parameter with no `smooth`, jumped
  click.worst_dbc                         the loudest that stands out, or null
  click.smoothed, click.unread            parameters not probed, and why

Modulation, echoes and reverb in a tone also show up where they are not the
thing measured: a vibrato's sidebands and a delay's onsets read as
inharmonic power in `alias`, and a dry note summed with a delayed or
modulated copy of itself reads as deep AM and PM in `mod`.

`click` moves a parameter by rewriting its declaration into a signal, which
is the same thing only where there is no `smooth`: a `smooth` on a parameter
glides only from one value it is given to another, and a signal given to it
is not such a step, so smoothed parameters are listed and left alone here.
A driven tone
hides a click under its own harmonics: `over_db` near 0 says the probe saw
nothing, not that there is nothing.

The same signals through `out = in` give the dry reference the colour is
measured against. The plucked string is Fugue's `karplus`, not a guitar: it
is brighter than a pickup, so read the colour figures as differences from
dry, never as absolute.

Prints one JSON object. Exit codes: 0 pass (or nothing expected), 1 does not
compile or the tool failed, 3 an expectation is false.
"""
import argparse
import json
import os
import pathlib
import re
import subprocess
import sys
import tomllib
from concurrent.futures import ThreadPoolExecutor

import numpy as np
import soundfile as sf

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import measure as M  # noqa: E402

REPO = pathlib.Path(__file__).resolve().parents[2]
PLAY = REPO / "target/release/fugue-play"
OUT = REPO / "target/lab/tone"

HEADER = re.compile(r"process\s+main\s*\(\s*in\s*:\s*audio\s*\)\s*\{")
LIVE = re.compile(r"^live\s*->.*$", re.M)
DRY = "process main(in: audio) {\n    out = in\n}\nlive -> main -> out\n"

SINE_HZ = 220
# Peak level of the sine, in dBFS: a soft note, a firm one, a hard strum.
SINE_LEVELS = {"soft": -30, "firm": -18, "hard": -6}
TEMPO = 100
BAR = 240 / TEMPO
PHRASE = '"<[e2 a2 d3 g3 b3 e4 g3 d3] ~>"'
PLUCK = "karplus(note, 0.996, trig)"
# One plucked A2: karplus peaks near 0.95, so these are about -26 and -2
# dBFS, 24.1 dB apart.
PLUCK_LEVELS = {"soft": 0.05, "hard": 0.8}
# The burst: 5 ms of 1 kHz under a Hann window, starting at 0.1 s. The
# window is sin^2 of a 100 Hz sine, which is zero at both ends.
BURST_AT, BURST_LEN, BURST_HZ = 0.1, 0.005, 1000
ALIAS_HZ = (1244.5, 2489.0)
FIFTH = (110, 165)
# The click probe: the parameter jumps at CLICK_AT, a quarter period past a
# whole number of cycles, so the sine is at its crest and a jump in gain is
# a jump in value. The ramp that times it lasts 8 s, longer than the render.
CLICK_HZ, CLICK_AT, CLICK_S = 440, 1.5 + 0.25 / 440, 4.0
CLICK_STEP = f"clamp((phasor(0.125Hz) - {CLICK_AT / 8:.9f}) * 1000000000.0, 0.0, 1.0)"
PARAM = re.compile(r"^(\s*)(\w+)(\s*=\s*)param\.\w+\(([^,()]+),\s*([^()]+)\)[^|\n]*?(\|>\s*smooth\([^)]*\))?\s*(//.*)?$", re.M)
NOISE_DB = -70.0
NOISE_RMS = 0.578  # noise(seed) is uniform in [-1, 1]


def lookup(d, dotted):
    """`d["a"]["b"]` for "a.b", or None where the path stops."""
    for part in dotted.split("."):
        if not isinstance(d, dict) or part not in d:
            return None
        d = d[part]
    return d


def judge(measured, spec):
    """One row per `[expect.<field>]` in the request: its value, the wanted
    `min` / `max`, whether it passes, and how far off it is when it does not."""
    rows = []
    for name, want in spec.get("expect", {}).items():
        v = lookup(measured, name)
        ok = v is not None
        if ok and "min" in want:
            ok = v >= want["min"]
        if ok and "max" in want:
            ok = v <= want["max"]
        row = {"name": name, "value": v, "want": want, "pass": bool(ok)}
        if v is not None and not ok:
            row["off_by"] = round((want["min"] - v) if ("min" in want and v < want["min"]) else (v - want["max"]), 2)
        rows.append(row)
    return rows


def amp(level_db):
    return 10 ** (level_db / 20)


def probe(src, ports, source, score=""):
    """The tone with its input port replaced by `source`."""
    body = HEADER.sub("process main(%s) {\n    in = %s" % (ports, source), LIVE.sub("", src), count=1)
    body = re.sub(r"^\s*tempo\s*=.*$", "", body, flags=re.M)
    return f"tempo = {TEMPO}bpm\n{body}\n{score}\nmain -> out\n"


def render(text, name, seconds):
    OUT.mkdir(parents=True, exist_ok=True)
    patch, wav = OUT / f"{name}.fugue", OUT / f"{name}.wav"
    patch.write_text(text)
    r = subprocess.run([str(PLAY), str(patch), "--render", str(wav), "--duration", f"{int(seconds * 1000)}ms", "--json"],
                       capture_output=True, text=True)
    if r.returncode:
        try:
            report = json.loads(r.stdout)
        except ValueError:
            report = {}
        raise RuntimeError(json.dumps({"code": r.returncode, "diagnostics": report.get("diagnostics", []), "errors": r.stderr.strip()}))
    return wav


def burst_source():
    p = "phasor(0.25Hz)"  # one ramp every 4 s, so it gates once
    a, b = BURST_AT / 4, (BURST_AT + BURST_LEN) / 4
    gate = f"(clamp(({p} - {a:.6f}) * 1000000000.0, 0.0, 1.0) - clamp(({p} - {b:.6f}) * 1000000000.0, 0.0, 1.0))"
    return f"sine({BURST_HZ}Hz) * sine(100Hz) * sine(100Hz) * {gate} * {amp(SINE_LEVELS['firm']):.6f}"


def burst_ref(sr):
    t = np.arange(int(BURST_LEN * sr)) / sr
    return np.sin(2 * np.pi * BURST_HZ * t) * np.sin(2 * np.pi * 100 * t) ** 2 * amp(SINE_LEVELS["firm"])


def jobs(src, full):
    """Every render one tone needs: name -> (patch text, seconds)."""
    j = {f"sine-{k}": (probe(src, "", f"sine({SINE_HZ}Hz) * {amp(v):.6f}"), 3.0) for k, v in SINE_LEVELS.items()}
    j["phrase"] = (probe(src, "note, trig", f"{PLUCK} * 0.3", f"{PHRASE} -> main"), 2 * BAR)
    j["hot-sine"] = (probe(src, "", f"sine({SINE_HZ}Hz) * 1.0"), 2.0)
    j["hot-phrase"] = (probe(src, "note, trig", f"{PLUCK} * 1.0", f"{PHRASE} -> main"), 2 * BAR)
    j["idle"] = (probe(src, "", "sine(1Hz) * 0.0"), 2.0)
    j["burst"] = (probe(src, "", burst_source()), 3.0)
    bars = 6 if full else 2
    held = f'"a2 ~" |> slow({2 * bars})'  # one note held for `bars` bars, then as long a rest
    j["held"] = (probe(src, "note, gate", f"sine({SINE_HZ}Hz) * ar(5ms, 5ms, gate) * {amp(SINE_LEVELS['firm']):.6f}",
                       f"{held} -> main"), bars * BAR + 2.2)
    for k, v in PLUCK_LEVELS.items():
        j[f"pluck-{k}"] = (probe(src, "note, trig", f"{PLUCK} * {v}", '"<a2 ~>" -> main'), 2 * BAR)
    j["noise"] = (probe(src, "", f"noise(7) * {amp(NOISE_DB) / NOISE_RMS:.8f}"), 2.0)
    for f in ALIAS_HZ:
        for lv in ("firm", "hard"):
            j[f"alias-{f:g}-{lv}"] = (probe(src, "", f"sine({f}Hz) * {amp(SINE_LEVELS[lv]):.6f}"), 2.5)
    j["fifth"] = (probe(src, "", f"(sine({FIFTH[0]}Hz) + sine({FIFTH[1]}Hz)) * {amp(SINE_LEVELS['firm']) / 2:.6f}"), 2.0)
    for m in PARAM.finditer(src):
        if not m[6]:
            lo, hi = m[4].strip(), m[5].strip()
            moved = src[:m.start()] + f"{m[1]}{m[2]}{m[3]}{lo} + ({hi} - {lo}) * {CLICK_STEP}" + src[m.end():]
            j[f"click-{m[2]}"] = (probe(moved, "", f"sine({CLICK_HZ}Hz) * {amp(SINE_LEVELS['soft']):.6f}"), CLICK_S)
    return j, bars * BAR


def read(wav):
    x, sr = sf.read(wav, always_2d=True, dtype="float64")
    return x, sr


def sides(x):
    """Left and right; a mono render gives the same channel twice."""
    return {"left": x[:, 0], "right": x[:, -1]}


def sine(wav):
    """Level and harmonics of the tone's answer to a steady sine."""
    x, sr = read(wav)
    mono = x.mean(axis=1)
    x = mono[-sr:]  # the last second: echoes and reverb have settled
    spectrum = np.abs(np.fft.rfft(x * np.hanning(len(x)))) ** 2
    power = lambda k: float(spectrum[k * SINE_HZ - 2:k * SINE_HZ + 3].sum())  # noqa: E731
    harmonics = [power(k) for k in range(2, 21)]
    fundamental = power(1) + 1e-30
    return {
        "out_db": M.db(float(np.sqrt(np.mean(x ** 2)))),
        # Harmonics as a share of the fundamental: 1% is clean, 10% is
        # breaking up, 30% and over is distortion.
        "thd_percent": round(100 * (sum(harmonics) / fundamental) ** 0.5, 2),
        # Even harmonics against odd, in dB. Symmetric clipping makes only
        # odd ones (very negative); asymmetry adds even ones (towards 0).
        "even_vs_odd_db": round(10 * np.log10((sum(harmonics[0::2]) + 1e-30) / (sum(harmonics[1::2]) + 1e-30)), 1),
        "harmonics_dbc": M.harmonics_dbc(x, sr, SINE_HZ),
        "sag": M.sag(mono, sr, SINE_HZ),
    }


def phrase(wav):
    m, (x, sr, mono) = M.measure(str(wav))
    # How long it rings on: from the end of the played bar until the level
    # stays 40 dB under that bar's.
    hop = int(0.02 * sr)
    frames = mono[: len(mono) // hop * hop].reshape(-1, hop)
    level_db = 20 * np.log10(np.sqrt(np.mean(frames ** 2, axis=1)) + 1e-12)
    played = int(BAR * sr / hop)
    loud = 20 * np.log10(np.sqrt(np.mean(mono[: int(BAR * sr)] ** 2)) + 1e-12)
    above = np.nonzero(level_db[played:] > loud - 40)[0]
    m["tail_s"] = round(float((above[-1] + 1) * 0.02), 2) if len(above) else 0.0
    return m


def rms_db(y):
    return round(M.db(float(np.sqrt(np.mean(y ** 2)))), 1)


def measure_tone(src, tag, full=False):
    todo, held_s = jobs(src, full)
    with ThreadPoolExecutor(os.cpu_count() or 4) as pool:
        wavs = dict(zip(todo, pool.map(lambda kv: render(kv[1][0], f"{tag}-{kv[0]}", kv[1][1]), todo.items())))

    s = {name: sine(wavs[f"sine-{name}"]) for name in SINE_LEVELS}
    p = phrase(wavs["phrase"])
    hot_pluck = phrase(wavs["hot-phrase"])
    span = SINE_LEVELS["hard"] - SINE_LEVELS["soft"]
    out = {
        "loudness_lufs": p["lufs_integrated"],
        "true_peak_db": round(p["true_peak_db"], 2),
        "crest_db": p["crest_db"],
        "drive": {name: s[name]["thd_percent"] for name in s},
        "even_vs_odd_db": s["firm"]["even_vs_odd_db"],
        # Of the 24 dB between soft and hard playing, how many the tone
        # takes away. 0 is untouched; 18 means everything comes out as loud.
        "squash_db": round(span - (s["hard"]["out_db"] - s["soft"]["out_db"]), 1),
        "band_db_rel": p["band_db_rel"],
        "centroid_hz": p["centroid_hz"],
        "channels": p["channels"],
        "stereo_correlation": p.get("stereo_correlation"),
        "tail_s": p["tail_s"],
        "hot_peak_db": round(max(M.measure(str(wavs["hot-sine"]))[0]["true_peak_db"], hot_pluck["true_peak_db"]), 2),
        "idle_peak_db": round(M.measure(str(wavs["idle"]))[0]["sample_peak_db"], 1),
        # Harmonics 2 to 7 against the fundamental, in dB, at each level.
        "harmonics_dbc": {name: s[name]["harmonics_dbc"] for name in s},
        # The hard sine's first 400 ms: a dip after the attack, then recovery.
        "sag": s["hard"]["sag"],
    }

    x, sr = read(wavs["burst"])
    ref = burst_ref(sr)
    out["echo"] = {ch: M.echoes(y, sr, ref, int(BURST_AT * sr)) for ch, y in sides(x).items()}

    x, sr = read(wavs["held"])
    out["mod"] = {ch: M.modulation(y, sr, SINE_HZ, 0.6, held_s) for ch, y in sides(x).items()}
    mono = x.mean(axis=1)
    env = M._dbv(M._env(mono, sr, 0.05))  # one per ms
    stop = int(held_s * 1000)
    during = float(env[stop - 500:stop].mean())
    out["release"] = {
        # Level 0.2 to 0.7 s after playing stops, against the last 0.5 s of
        # playing. A plain reverb falls well under; a ducked wash does not.
        "after_vs_during_db": round(float(env[stop + 200:stop + 700].mean()) - during, 1),
        # How far the level climbs after the stop, from 50 ms on: above 0
        # means it swells once the playing stops.
        "swell_db": round(float(env[stop + 50:stop + 2000].max() - env[stop + 50]), 1),
    }

    plucks = {k: read(wavs[f"pluck-{k}"]) for k in PLUCK_LEVELS}
    pm = {k: v[0].mean(axis=1) for k, v in plucks.items()}
    sr = plucks["hard"][1]
    head = {k: y[: int(0.3 * sr)] for k, y in pm.items()}
    peak = {k: float(M._dbv(M._env(y, sr, 0.05).max())) for k, y in pm.items()}
    cs = {k: M.centroid(head[k], sr) for k in pm}
    out["touch"] = {
        "centroid_soft_hz": round(cs["soft"], 1),
        "centroid_hard_hz": round(cs["hard"], 1),
        # Colour of a hard note over a soft one (first 300 ms). Dry is 1.0;
        # an envelope filter, or drive, raises it.
        "centroid_ratio": round(cs["hard"] / cs["soft"], 2) if cs["soft"] > 0 else None,
        "centroid_level_corr": M.centroid_level_corr(pm["hard"], sr),
        "out_soft_db": round(peak["soft"], 1),
        "out_hard_db": round(peak["hard"], 1),
        # Of the 24.1 dB between the soft and the hard pluck, how many the
        # tone takes away.
        "squash_db": round(20 * np.log10(PLUCK_LEVELS["hard"] / PLUCK_LEVELS["soft"]) - (peak["hard"] - peak["soft"]), 1),
    }
    out["onset"] = M.onset_shape(pm["hard"], sr)
    out["sustain"] = M.sustain(pm["hard"], sr)

    x, sr = read(wavs["noise"])
    noise_db = rms_db(x.mean(axis=1)[int(0.5 * sr):])
    note_db = rms_db(pm["soft"][: int(0.5 * sr)])
    out["gate"] = {"noise_out_db": noise_db, "note_out_db": note_db, "margin_db": round(note_db - noise_db, 1)}

    out["alias"] = {}
    for f in ALIAS_HZ:
        for lv in ("firm", "hard"):
            x, sr = read(wavs[f"alias-{f:g}-{lv}"])
            out["alias"][f"{f:g}_{lv}"] = M.alias(x.mean(axis=1), sr, f)
    out["alias"]["worst_db"] = min(v["below_5k_db"] for v in out["alias"].values())

    x, sr = read(wavs["fifth"])
    out["imd"] = M.imd(x.mean(axis=1), sr, *FIFTH)

    out["click"] = {}
    for name in [k[6:] for k in wavs if k.startswith("click-")]:
        x, sr = read(wavs[f"click-{name}"])
        out["click"][name] = M.click(x.mean(axis=1), sr, CLICK_AT)
    heard = [v["dbc"] for v in out["click"].values() if v["over_db"] > 6]
    out["click"]["worst_dbc"] = max(heard) if heard else None
    out["click"]["smoothed"] = [m[2] for m in PARAM.finditer(src) if m[6]]
    out["click"]["unread"] = len(re.findall(r"\bparam\.", re.sub(r"//.*", "", src))) - len(PARAM.findall(src))
    return out


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("patch")
    ap.add_argument("--expect")
    ap.add_argument("--full", action="store_true", help="hold the modulation sine for six bars, not two")
    a = ap.parse_args()
    patch = pathlib.Path(a.patch)
    src = patch.read_text()
    spec = tomllib.loads(pathlib.Path(a.expect).read_text()) if a.expect else {}
    out = {"v": 1, "patch": str(patch)}
    if not HEADER.search(src):
        out.update(compiled=False, errors="a tone is one process of the form `process main(in: audio) { ... }`")
        print(json.dumps(out, indent=1))
        sys.exit(1)
    check = subprocess.run([str(PLAY), str(patch), "--check", "--json"], capture_output=True, text=True)
    if check.returncode:
        out.update(compiled=False, errors=check.stderr.strip())
        print(json.dumps(out, indent=1))
        sys.exit(1)
    try:
        m = measure_tone(src, patch.stem, a.full)
        dry = measure_tone(DRY, "dry", a.full)
    except RuntimeError as e:
        out.update(compiled=False, **json.loads(str(e)))
        print(json.dumps(out, indent=1))
        sys.exit(1)
    # Colour and level against the dry signal: what the tone itself does.
    m["vs_dry"] = {
        "loudness_db": round(m["loudness_lufs"] - dry["loudness_lufs"], 1),
        "centroid_ratio": round(m["centroid_hz"] / dry["centroid_hz"], 2),
        "band_db": {k: round(m["band_db_rel"][k] - dry["band_db_rel"][k], 1) for k in m["band_db_rel"]},
        # Seconds the hard pluck holds within 10 dB of its peak, beyond dry.
        "sustain_s": round(m["sustain"]["sustain_s"] - dry["sustain"]["sustain_s"], 2),
        # How much further the quiet note stands above hiss than it does dry.
        # A gate that shuts on hiss is well above 0; gain with no gate is
        # below 0, because it lifts the hiss more than it lifts the note.
        "gate_margin_db": round(m["gate"]["margin_db"] - dry["gate"]["margin_db"], 1),
        "centroid_level_corr": None if None in (m["touch"]["centroid_level_corr"], dry["touch"]["centroid_level_corr"])
        else round(m["touch"]["centroid_level_corr"] - dry["touch"]["centroid_level_corr"], 2),
        "onset_peak_ms": m["onset"]["peak_ms"] - dry["onset"]["peak_ms"] if m["onset"]["peak_ms"] is not None else None,
    }
    rows = judge(m, spec)
    out["compiled"] = True
    out["pass"] = all(r["pass"] for r in rows)
    out["failing"] = [r for r in rows if not r["pass"]]
    out["passing"] = {r["name"]: r["value"] for r in rows if r["pass"]}
    out["measure"] = m
    print(json.dumps(out, indent=1))
    sys.exit(0 if out["pass"] else 3)
