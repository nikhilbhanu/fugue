# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "scipy", "soundfile", "pyloudnorm", "matplotlib"]
# ///
"""Every library item against four limits. Prints a row an item, then a line
per limit broken, and exits 1 if there is any.

    uv run scripts/lab/library.py [item]…       (default: all of them)

    --play PATH   the player, built by
                  `cargo build --release -p fugue-host --bin fugue-play`.
                  The library is the one built into it, so an older player
                  shows an older library.

  alias   harmonic over inharmonic power below 5 kHz, in dB, the worst of
          `tone_try.py`'s four sines, for the items that clip. Echoes, reverbs
          and LFOs read as aliasing, so they are turned to nothing first
          (`CLIPS`): what is left is the clippers and the filters round them.
          The other knobs are at their defaults; a rig turned up aliases more.
  click   each knob jumped from one end to the other and back by the score.
          An effect hears a soft 440 Hz sine and is read with `measure.click`,
          with its `drive` at the default and at the bottom. An instrument is
          rendered twice, with the jump and without: the step is the largest
          one-sample move of the difference where they part, against the peak.
  peak    true peak with one knob at an end and the others at their defaults,
          and again from each preset in the item's comment.
          An effect hears a picked phrase and strums that peak at 0.4, and the
          gate's stimulus; an instrument plays its own score, then chords and
          a scale over four octaves, or four strikes a bar.
  dc      the mean of 10 s, the knobs at their defaults: an instrument's own
          score, the picked phrase through an effect.
"""
import argparse
import os
import pathlib
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

import numpy as np
import soundfile as sf
from scipy import signal

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import measure as M  # noqa: E402
import tone_try as T  # noqa: E402

REPO = pathlib.Path(__file__).resolve().parents[2]
SR = 48000

# The limits. Changing one needs a CHANGELOG row that says why.
MIN_ALIAS = 60.0     # dB
MAX_PEAK = 0.0       # dBTP
CLICK_OVER = 6.0     # dB over the settled sound: under it a jump is not heard
MAX_GLIDE = -20.0    # dBc, for a knob with a `smooth`. A bare switch reads -12 to -3.
MAX_DC = 0.005       # of full scale
MAX_STEP = -38.0     # dB, an instrument. The smoothed knobs read -38.2 and under.

# What to turn off to hear the clippers alone.
CLIPS = {
    "fx.compressor": "", "fx.lush": "depth = 0; echo = 0; reverb = 0",
    "rig.texas_blues": "", "rig.op_amp_distortion": "", "rig.modern_metal": "", "rig.funk_quack": "",
    "rig.chime_echo": "echo = 0", "rig.fuzz_and_vibe": "vibe = 0",
    "rig.sustain_lead": "echo = 0; reverb = 0", "rig.shoegaze": "glide = 0; reverse = 0; reverb = 0",
    "rig.triplet_haze": "echo = 0; reverb = 0", "rig.barberpole": "wet = 0", "rig.grain_cloud": "wet = 0",
    "rig.chord_strings": "wet = 0", "rig.one_world": "",
}
# No knob takes its pitch shifter, its hall and its chorus away.
ALONE = {"rig.one_world": [("x + octup * 0.5", "x"), ("hall   = shim |>", "hall   = shim * 0.0 |>"),
                           ("x * 0.6 + chl * 0.4", "x"), ("x * 0.6 + chr * 0.4", "x")]}
# Known failures: short of the limit, counted apart from the passes, and held
# where they are so they cannot get worse.
SHORT = {"rig.fuzz_and_vibe": 42.0, "rig.op_amp_distortion": 41.5}
# Smoothed knobs whose move is loud in itself: an echo's time bends its pitch,
# and what drives an amp or an envelope filter changes its tone.
MOVES = {
    "fx.space.time", "fx.tape_echo.time", "rig.barberpole.time", "rig.funk_quack.trim", "rig.funk_quack.squeeze",
    "rig.funk_quack.sens", "rig.sustain_lead.trim",
    "rig.sustain_lead.squeeze",
}

KNOB = re.compile(r"^[ \t]+(\w+)[ \t]*=[ \t]*param\.\w+\(([^,]+),[ \t]*([^)]+)\)[ \t]*\S+[ \t]*(\|>[ \t]*smooth\()?", re.M)
PRESET = re.compile(r"^//   \S+ \{ (.*) \}  // (.*)$", re.M)
STRUM = 'process s%d(note, trig) { out = karplus(note, 0.996, trig) }\n"<[%s] [~ %s ~ %s]>" -> s%d -> out'
STRINGS = [("e2 ~ ~ ~ ~ ~ ~ ~", "e2"), ("~ a2 ~ ~ ~ ~ ~ ~", "b2"), ("~ ~ d3 ~ ~ ~ ~ d3", "e3"),
           ("~ ~ ~ g3 ~ ~ g3 ~", "g3"), ("~ ~ ~ ~ b3 ~ ~ ~", "b3"), ("~ ~ ~ ~ ~ e4 ~ ~", "e4")]


def number(text):
    m = re.fullmatch(r"(-?[\d.]+)(kHz|Hz|ms|s)?", text.strip())
    return float(m[1]) * {"kHz": 1e3, "ms": 1e-3}.get(m[2], 1)


class Bench:
    def __init__(self, play, tmp):
        self.play, self.tmp, self.count = play, pathlib.Path(tmp), iter(range(10 ** 9))

    def source(self, item):
        return subprocess.run([self.play, "--library", item], capture_output=True, text=True, check=True).stdout

    def render(self, text, seconds, hears=None):
        at = self.tmp / f"{next(self.count)}"
        patch, wav = at.with_suffix(".fugue"), at.with_suffix(".wav")
        patch.write_text(text)
        cmd = [self.play, patch, "--render", wav, "--duration", f"{round(seconds * 1000)}ms"]
        r = subprocess.run(cmd + (["--input-file", hears] if hears else []), capture_output=True, text=True)
        if r.returncode:
            raise RuntimeError(f"{r.stderr.strip()}\n{text}")
        x, _ = sf.read(wav, always_2d=True, dtype="float64")
        patch.unlink()
        wav.unlink()
        return x

    def alias(self, item, src, hz, level):
        use = f"process x = {item} {{ {CLIPS[item]} }}" if CLIPS[item] else f"process x = {item}"
        if item in ALONE:
            for a, b in ALONE[item]:
                assert a in src, f"{item} has no `{a}`"
                src = src.replace(a, b)
            use = re.sub(r"process \w+\(", "process x(", re.sub(r"^live.*$", "", src, flags=re.M), count=1)
        tone = f"process tone() {{ out = sine({hz}Hz) * {T.amp(level):.6f} }}\n{use}\ntone -> x -> out\n"
        return M.alias(self.render(tone, 2.5).mean(axis=1), SR, hz)["below_5k_db"]

    def glide(self, item, knob, lo, hi, braces):
        """An effect's knob jumps up and down at a crest of the sine; the louder of the two."""
        t = 1 + 0.25 / 440  # a bar: 1 and 3 of them end on a crest
        y = self.render(f'tempo = {240 / t:.6f}bpm\nprocess tone() {{ out = sine(440Hz) * {T.amp(-30):.6f} }}\n'
                        f'process x = {item}{braces}\ntone -> x -> out\n"<{lo:g} {hi:g} {hi:g} {lo:g}>" -> x.{knob}\n',
                        4 * t - 0.01).mean(axis=1)
        moves = M.click(y[:int((3 * t - 0.05) * SR)], SR, t), M.click(y, SR, 3 * t)
        return max(moves, key=lambda c: (c["over_db"] > CLICK_OVER, c["dbc"]))

    def step(self, item, knob, lo, hi, note):
        worst = -200.0
        for t in (0.5, 0.7131, 0.9117) if note else (0.2503, 0.3007, 0.3511):
            # the drum's knob moves inside its first bar, while it still sounds
            bar, steps = (t, 1) if note else (t, 6)
            braces = " { f_atk = 1ms; f_dec = 20ms; a_atk = 1ms; a_dec = 20ms }" if item == "synth.analog_poly" else ""
            for a, b in ((lo, hi), (hi, lo)):
                y = []
                for to in (a, b):
                    first = f"[{a:g} {' '.join([f'{to:g}'] * (steps - 1))}]" if steps > 1 else f"{a:g}"
                    y.append(self.render(f'tempo = {240 / bar:.5f}bpm\nprocess x = {item}{braces}\n'
                                         f'"{"a3" if note else "1"}" |> slow(64) -> x -> out\n'
                                         f'"<{first} {" ".join([f"{to:g}"] * 7)}>" -> x.{knob}\n', bar + 0.12).mean(axis=1))
                at = int(bar / steps * SR)
                moved = np.abs(np.diff(y[1] - y[0]))[at - 3:at + 4].max()
                worst = max(worst, M.db(moved / max(np.abs(y).max(), 1e-9), -200.0))
        return worst

    def peak(self, item, src, braces, ears):
        name, tempo = item.split(".")[1], re.search(r"^tempo.*$", src, re.M)
        head = f"{tempo[0] if tempo else 'tempo = 120bpm'}\nprocess {name} = {item}{braces}\n"
        if "in: audio" in src:
            plays = [(f"live -> {name} -> out", 7.2, ear) for ear in ears]
        else:
            plays = [("\n".join(re.findall(r'^".*$', src, re.M)), 8, None)]
            if "(note" in src:
                plays.append((f'"<[c2 g2 c3 e3] [c4 g4 c5 e4]>" -> {name} -> out', 6, None))
                if re.search(r"\) voices", src):
                    plays.append((f'"<Cm9 Abmaj9>" |> voicing |> octave(-1) |> slow(2) -> {name} -> out', 8, None))
            else:
                plays.append((f'"1*4" -> {name} -> out', 4, None))
        worst = -120.0
        for score, seconds, ear in plays:
            x = self.render(head + score + "\n", seconds, ear)
            worst = max(worst, M.db(np.abs(signal.resample_poly(x, 4, 1, axis=0)).max()), M.db(np.abs(x).max()))
        return worst

    def dc(self, item, src, ear):
        effect = "in: audio" in src
        text = f"process x = {item}\nlive -> x -> out\n" if effect else src
        return float(np.abs(self.render(text, 10, ear if effect else None).mean(axis=0)).max())


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("items", nargs="*")
    ap.add_argument("--play", default=str(REPO / "target/release/fugue-play"))
    a = ap.parse_args()
    if not pathlib.Path(a.play).is_file():
        sys.exit(f"library: no player at {a.play}: cargo build --release -p fugue-host --bin fugue-play")
    items = a.items or sorted(f"{f.parent.name}.{f.stem}" for f in (REPO / "crates/fugue-compiler/library").glob("*/*.fugue"))

    bad, rows = [], []
    with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor(os.cpu_count()) as pool:
        bench = Bench(a.play, tmp)
        picked, gate = f"{tmp}/picked-in.wav", f"{tmp}/gate-in.wav"
        g = bench.render("tempo = 100bpm\n" + "\n".join(STRUM % (i, p, s, s, i) for i, (p, s) in enumerate(STRINGS)), 7.2).mean(axis=1)
        sf.write(picked, g * 0.4 / np.abs(g).max(), SR, subtype="FLOAT")
        subprocess.run([sys.executable, REPO / "scripts/k-gates/stimulus.py", gate], check=True)
        sf.write(gate, np.tile(sf.read(gate, dtype="float32")[0], 6), SR, subtype="FLOAT")

        todo = {}
        for item in items:
            src = bench.source(item)
            knobs = KNOB.findall(src)
            assert len(knobs) == len(re.findall(r"\bparam\.\w+\(", re.sub(r"//.*", "", src))), f"{item}: a knob was not read"
            effect, jobs = "in: audio" in src, {
                "": pool.submit(bench.peak, item, src, "", (picked, gate)), "dc": pool.submit(bench.dc, item, src, picked)}
            if item in CLIPS:
                for hz in T.ALIAS_HZ:
                    for level in ("firm", "hard"):
                        jobs["alias", hz, level] = pool.submit(bench.alias, item, src, hz, T.SINE_LEVELS[level])
            starts = [("", {})] + [(f", {name}", dict(kv.split(" = ") for kv in braces.split("; "))) for braces, name in PRESET.findall(src)]
            for knob, lo, hi, smooth in knobs:
                for start, values in starts:
                    for end in (lo, hi):
                        braces = "; ".join(f"{k} = {v}" for k, v in (values | {knob: end}).items())
                        jobs["peak", knob, end, start] = pool.submit(bench.peak, item, src, f" {{ {braces} }}", (picked, gate))
                if effect:
                    clean = next((f" {{ drive = {k[1]} }}" for k in knobs if k[0] == "drive" != knob), None)
                    for braces in ("", clean) if clean else ("",):
                        jobs["glide", knob, braces, bool(smooth)] = pool.submit(bench.glide, item, knob, number(lo), number(hi), braces)
                elif not re.search(r"\ds$", hi):  # a jump to an attack of 1 ms is an attack of 1 ms
                    jobs["step", knob] = pool.submit(bench.step, item, knob, number(lo), number(hi), "(note" in src)
            todo[item] = jobs

        for item, jobs in todo.items():
            got = {k: j.result() for k, j in jobs.items()}
            alias = min((v for k, v in got.items() if k and k[0] == "alias"), default=None)
            if alias is not None and alias < SHORT.get(item, MIN_ALIAS):
                bad.append(f"{item}: aliasing {alias:.1f} dB down ({SHORT.get(item, MIN_ALIAS):.0f} wanted)")
            peak, at = max((v, f"{k[1]} = {k[2]}{k[3]}") for k, v in got.items() if k and k[0] == "peak")
            for k, v in got.items():
                if k and k[0] == "peak" and v > MAX_PEAK:
                    bad.append(f"{item}: {v:+.1f} dBTP at {k[1]} = {k[2]}{k[3]}")
            if got["dc"] > MAX_DC:
                bad.append(f"{item}: DC offset {got['dc']:.3f} ({MAX_DC} at most)")
            bare, slid = [], []
            for k, v in got.items():
                if k and k[0] == "glide" and v["over_db"] > CLICK_OVER:
                    (slid if k[3] else bare).append((v["dbc"], k[1]))
                    if not k[3] or (v["dbc"] > MAX_GLIDE and f"{item}.{k[1]}" not in MOVES):
                        bad.append(f"{item}: {k[1]} clicks, {v['dbc']:.1f} dBc{', drive down' if k[2] else ''}")
                if k and k[0] == "step":
                    slid.append((v, k[1]))
                    if v > MAX_STEP:
                        bad.append(f"{item}: {k[1]} steps, {v:.1f} dB")
            show = lambda c: "{0:6.1f} {1:9}".format(*max(c)) if c else f"{'-':>6} {'':9}"  # noqa: E731
            rows.append(f"{item:22} {'-' if alias is None else f'{alias:.1f}':>6}{'*' if item in SHORT else ' '} "
                        f"{show(bare)} {show(slid)} {got['dc']:7.4f} {got['']:6.1f} {peak:6.1f} {at}")
    print(f"{'item':22} {'alias':>6}  {'bare knob':16} {'loudest move':16} {'dc':>7} {'peak':>6} {'at worst':>6}")
    print("\n".join(rows))
    print("* held at its own limit, short of 60\n" if any("*" in r for r in rows) else "")
    for line in bad:
        print("FAIL", line)
    broken = {line.split(":")[0] for line in bad}
    short = (set(SHORT) & set(items)) - broken
    print(f"library: {len(items) - len(broken) - len(short)} of {len(items)} pass, {len(short)} known short of {MIN_ALIAS:.0f} dB and held")
    sys.exit(bool(bad))


if __name__ == "__main__":
    main()
