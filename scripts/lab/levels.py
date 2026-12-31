# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "scipy", "soundfile", "pyloudnorm", "matplotlib"]
# ///
"""The level of every example, before the page's limiter: unity gain, 48 kHz.
Prints a table, loudest peak first, then one line per limit broken, and exits
1 if there is any.

    uv run scripts/lab/levels.py [file.fugue | folder]…     (default: examples)

    --play PATH   the player, built by
                  `cargo build --release -p fugue-host --bin fugue-play`
    --seconds N   render length (default 60)
    --jobs N      renders at once (default: every core)

An effect with nothing of its own to play (`live -> main`, `live -> amp`: the guitar rigs)
hears `scripts/k-gates/stimulus.py`, repeated. The other patches that take an
input play by themselves and are measured so. Knobs are at their defaults, and nothing after
--seconds is seen.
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

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import measure as M  # noqa: E402

REPO = pathlib.Path(__file__).resolve().parents[2]
EFFECT = re.compile(r"^live\s*->\s*(main|amp)\b", re.M)

# Held to every limit but loudness.
ANY_LOUDNESS = [
    # The lesson's grid brings in parts of a file at will, and its level is
    # the room for that.
    REPO / "examples/learn/curriculum",
]

# The limits. Changing one needs a CHANGELOG row that says why.
MAX_TRUE_PEAK = -1.0       # dBTP
# At -20 every example held to it is within 3 LU with its peaks under
# the limit (120 s). At -18, `sketches/necklaces` would have to
# peak at +2.2 dBTP to be level with the rest.
LUFS_TARGET, LUFS_WITHIN = -20.0, 3.0
MAX_DC = 0.01              # of full scale, mean over the render
SILENT_RMS = -80.0         # dBFS, K-Golden's floor


def render(play, patch, wav, stimulus, seconds):
    cmd = [play, patch, "--render", wav, "--duration", f"{seconds}s"]
    if EFFECT.search(pathlib.Path(patch).read_text()):
        cmd += ["--input-file", stimulus]
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode:
        said = r.stderr.strip().splitlines()
        raise RuntimeError(next((line for line in said if "error" in line), said[-1]))


def level(play, patch, stimulus, seconds):
    with tempfile.TemporaryDirectory() as tmp:
        wav = f"{tmp}/out.wav"
        try:
            render(play, patch, wav, stimulus, seconds)
        except RuntimeError as e:
            return {"patch": patch, "error": str(e)}
        m, (x, _, _) = M.measure(wav)
    quarter = len(x) // 4
    # A mono patch plays on both speakers, which BS.1770 counts as +3 dB.
    lufs = m["lufs_integrated"]
    return {
        "patch": patch, "peak": m["sample_peak_db"], "true_peak": m["true_peak_db"],
        "at": m["true_peak_at_s"], "over": int((np.abs(x).max(axis=1) >= 1.0).sum()),
        "rms": M.db(np.sqrt(np.mean(x ** 2))), "dc": float(np.abs(x.mean(axis=0)).max()),
        "lufs": None if lufs is None else lufs + (3.01 if x.shape[1] == 1 else 0.0),
        "grows": M.db(x[-quarter:].std()) - M.db(x[:quarter].std()),
    }


def broken(r):
    """What is wrong with one patch, in words."""
    if "error" in r:
        return [f"did not render: {r['error']}"]
    if r["rms"] < SILENT_RMS:
        return [f"silent (RMS {r['rms']:.0f} dBFS)"]
    out = []
    if r["true_peak"] > MAX_TRUE_PEAK:
        clips = f", {r['over']} clipped samples" if r["over"] else ""
        out.append(f"true peak {r['true_peak']:+.1f} dBFS at {r['at']:.1f} s{clips} (limit {MAX_TRUE_PEAK:+.1f}); "
                   f"last quarter {r['grows']:+.1f} dB on the first")
    if r["lufs"] is None:
        out.append("the two channels cancel in mono")
    elif abs(r["lufs"] - LUFS_TARGET) > LUFS_WITHIN and not any(
            pathlib.Path(r["patch"]).resolve().is_relative_to(p) for p in ANY_LOUDNESS):
        out.append(f"loudness {r['lufs']:.1f} LUFS ({LUFS_TARGET:.0f} ±{LUFS_WITHIN:.0f} wanted)")
    if r["dc"] > MAX_DC:
        out.append(f"DC offset {r['dc']:.3f} (limit {MAX_DC})")
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("paths", nargs="*", default=[str(REPO / "examples")])
    ap.add_argument("--play", default=str(REPO / "target/release/fugue-play"))
    ap.add_argument("--seconds", type=int, default=60)
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    a = ap.parse_args()
    if not pathlib.Path(a.play).is_file():
        sys.exit(f"levels: no player at {a.play}: cargo build --release -p fugue-host --bin fugue-play")
    patches = [str(f) for p in map(pathlib.Path, a.paths) for f in (sorted(p.rglob("*.fugue")) if p.is_dir() else [p])]
    if not patches:
        sys.exit("levels: no .fugue files there")

    with tempfile.TemporaryDirectory() as tmp:
        stimulus = f"{tmp}/stimulus.wav"
        subprocess.run([sys.executable, REPO / "scripts/k-gates/stimulus.py", stimulus], check=True)
        x, sr = sf.read(stimulus, dtype="float32")
        sf.write(stimulus, np.tile(x, a.seconds), sr, subtype="FLOAT")
        with ThreadPoolExecutor(a.jobs) as pool:
            rows = list(pool.map(lambda p: level(a.play, p, stimulus, a.seconds), patches))

    def name(r):
        return os.path.relpath(r["patch"], REPO) if r["patch"].startswith(str(REPO)) else r["patch"]

    print(f"{'true pk':>7} {'peak':>6} {'at s':>6} {'clipped':>7} {'LUFS':>6} {'RMS':>6} {'DC':>7} {'grows':>6}  patch")
    for r in sorted((r for r in rows if "error" not in r), key=lambda r: -r["true_peak"]):
        lufs = "-" if r["lufs"] is None else f"{r['lufs']:.1f}"
        print(f"{r['true_peak']:7.1f} {r['peak']:6.1f} {r['at']:6.1f} {r['over']:7d} {lufs:>6} {r['rms']:6.1f} "
              f"{r['dc']:7.4f} {r['grows']:+6.1f}  {name(r)}")

    bad = [(r, b) for r in rows if (b := broken(r))]
    print()
    for r, reasons in bad:
        for reason in reasons:
            print(f"FAIL {name(r)}: {reason}")
    print(f"levels: {len(rows) - len(bad)} of {len(rows)} pass ({a.seconds} s each)")
    sys.exit(bool(bad))


if __name__ == "__main__":
    main()
