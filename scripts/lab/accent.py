# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "soundfile"]
# ///
"""How late an accent is. One hit of an instrument, on the step where the score
moves its `level`, against the same hit with `level` there from the start: the
difference in dB of the first 3 ms that sound, and of the peak.

    uv run scripts/lab/accent.py [--play PATH]

`voices 1` for the synths, so that the voice has the old level before the hit.
`crates/fugue-compiler/tests/library.rs` holds the same for `vel`, the port that an
accent in a score goes to.
"""
import argparse
import pathlib
import subprocess
import tempfile

import numpy as np
import soundfile as sf

SR = 48000
LEVELS = {
    "drums.kick": (0.06, 0.2), "drums.snare": (0.06, 0.2), "drums.clap": (0.1, 0.38), "drums.hat": (0.03, 0.12),
    "synth.acid_bass": (0.1, 0.42), "synth.keys": (0.1, 0.4), "synth.pad": (0.1, 0.4), "synth.pluck": (0.1, 0.45),
    "synth.supersaw": (0.08, 0.29), "synth.analog_poly": (0.1, 0.5),
}

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument("--play", default=str(pathlib.Path(__file__).resolve().parents[2] / "target/release/fugue-play"))
play = ap.parse_args().play


def hit(item, start, route):
    synth = item.startswith("synth")
    with tempfile.TemporaryDirectory() as d:
        patch, wav = pathlib.Path(d, "a.fugue"), pathlib.Path(d, "a.wav")
        patch.write_text(f"tempo = 120bpm\nprocess x = {item}{' voices 1' if synth else ''} {{ level = {start} }}\n"
                         f'"~ {"a3" if synth else "1"}" -> x -> out\n{route}\n')
        subprocess.run([play, patch, "--render", wav, "--duration", "1900ms"], check=True, capture_output=True)
        return sf.read(wav, always_2d=True)[0][SR:]  # the hit is at 1 s


print(f"{'item':18} {'level':>12}  first 3 ms    peak")
for item, (lo, hi) in LEVELS.items():
    for a, b in ((lo, hi), (hi, lo)):
        got, want = hit(item, a, f'"{a} {b}" -> x.level'), hit(item, b, "")
        on = np.nonzero(np.abs(want).max(axis=1) > 1e-4)[0][0]
        first, top = (20 * np.log10(f(got) / f(want)) for f in (
            lambda x: np.sqrt((x[on:on + 144] ** 2).mean()), lambda x: np.abs(x).max()))
        print(f"{item:18} {a:4} to {b:4}  {first:+10.1f} {top:+7.1f}")
