# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "scipy", "soundfile", "pyloudnorm", "matplotlib", "cma"]
# ///
"""Find the knob values at which a drum of the library comes nearest to each
recording it is fitted to (`NOTICE.md`), and measure
how near that is. Everything goes through `fugue-play --render`.

    uv run scripts/lab/drum_fit.py <refs> check
    uv run scripts/lab/drum_fit.py <refs> fit <item>… [--evals N] [--only id,…] [--set knob=v,…]
    uv run scripts/lab/drum_fit.py <refs> score <item>… [--held]
    uv run scripts/lab/drum_fit.py <refs> alias <item>…

`<refs>` is the folder `drum_refs.py` filled. An item is fitted to the
recordings of its kind: `drums.snare` to the snares. `fit` writes the values to
target/lab/drums/<item>.json and prints them as brace values. `--set` holds a
knob still. `--only shut+open` finds one set of values for two recordings, heard
with the knob `open` at 0 and at 1. `score` reads those files: a row a
recording, a column an item, and beside each distance how far the hit's peak
stands over the RMS of its first 64 ms. `--held` measures against the `held`
recordings instead: look once, when the synth is done. They have no values of
their own; the figure is that of the nearest preset, named at the row's end. `alias` is `library.py`'s
figure for a drum: the drum's `tanh` hears a sine in place of the drum, at the
item's settings, at each preset's in its comment, and with `drive` at its top.

The distance, in dB, between two hits brought to one energy (from `LOW` to
18 kHz) and to one onset (the first sample over 3% of the peak), over their
first second. It is the mean of six parts, the last counted three times (the
least whole number at which `check` passes):

  1 to 3  mean absolute level difference of the spectrograms (windows of 5, 21
          and 85 ms in 12, 24 and 40 bands)
  4       the same of the envelope in 5 ms steps
  5       the RMS of the first 4, 16, 64 and 256 ms: how the hit arrives
  6       how far the peak stands over the RMS in each of those

In 1 to 4 a cell counts if either sound is within 45 dB of the recording's
loudest cell, and counts for more the earlier it is: 1 / (t + 20 ms). The noise
in a synth is another at every strike, so `score` takes the mean of three
strikes, none of them the one `fit` heard.

Parts 5 and 6 are there because 1 to 4 do not hear clipping: without them a hat
clipped until its peak is 6 dB lower is nearer to the recording than a second
stroke of the same hat is, and `fit` drove `drums.hat` flat. `check` measures
the measure: that such a copy is farther than a second stroke, that two strokes
of one drum are nearer than two drums, and that a gain changes nothing.
"""
import argparse
import itertools
import json
import os
import pathlib
import re
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

import cma
import numpy as np
import soundfile as sf
from scipy import signal

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import drum_refs  # noqa: E402
import library as L  # noqa: E402
import measure as M  # noqa: E402
import tone_try as T  # noqa: E402

SR, SECONDS, FLOOR = 48000, 1.0, 45.0
LOW = {"kick": 30, "snare": 80, "clap": 150, "hat": 150}  # Hz, where each drum begins to count
SCALES = [(256, 12), (1024, 24), (4096, 40)]  # window in samples, bands
NEAR = 2.3  # dB: farther apart, a second take is another performance (the group claps)
HEADS = (4, 16, 64, 256)  # ms from the onset
STRIKES = (0.31, 0.53, 0.97)  # s
OUT = L.REPO / "target/lab/drums"


def bank(win, bands, low):
    """Bands even in log(1 + f / corner), the corner in proportion to `low`: for 150 Hz, the mel scale."""
    corner = low * 700 / 150
    edge = corner * (np.exp(np.linspace(np.log1p(low / corner), np.log1p(18000 / corner), bands + 2)) - 1)
    f = np.fft.rfftfreq(win, 1 / SR)
    w = np.array([np.interp(f, edge[i:i + 3], [0, 1, 0], 0, 0) for i in range(bands)])
    for i in np.flatnonzero(w.sum(axis=1) == 0):  # narrower than a bin
        w[i, np.argmin(abs(f - edge[i + 1]))] = 1
    return w


BANKS = {(win, low): bank(win, bands, low) for win, bands in SCALES for low in set(LOW.values())}
SOS = {low: signal.butter(4, [low, 18000], "band", fs=SR, output="sos") for low in set(LOW.values())}

RUMBLE = {low: signal.butter(1, low / 3, "high", fs=SR, output="sos") for low in set(LOW.values())}


def drum_of(item):
    return re.search("|".join(LOW), item)[0]


def hit(x, low):
    """From its onset on, one second of it, at one energy."""
    on = int(np.argmax(np.abs(x) > 0.03 * np.abs(x).max()))
    y = np.zeros(int(SECONDS * SR))
    x = x[on:on + len(y)]
    y[:len(x)] = x
    return y / np.sqrt(np.sum(signal.sosfilt(SOS[low], y) ** 2) + 1e-20)


def views(y, low):
    """Four pictures of a hit, each (power by frame and band, frame times), and then
    the peak and the RMS of its first 4, 16, 64 and 256 ms, in dB."""
    out = []
    for win, _ in SCALES:
        hop = win // 4
        frames = np.lib.stride_tricks.sliding_window_view(np.pad(y, (win // 2, win)), win)[::hop]
        power = np.abs(np.fft.rfft(frames * np.hanning(win), axis=1)) ** 2 / win
        out.append((power @ BANKS[win, low].T, np.arange(len(frames)) * hop / SR))
    n = SR // 200
    band = signal.sosfilt(SOS[low], y)
    out.append(((band[:len(y) // n * n].reshape(-1, n) ** 2).mean(axis=1)[:, None], np.arange(len(y) // n) / 200))
    whole = signal.sosfiltfilt(RUMBLE[low], y)  # both ways, so that a flat top stays flat
    heads = [whole[:ms * SR // 1000] for ms in HEADS]
    out.append(20 * np.log10(np.array([[np.abs(h).max() for h in heads], [np.sqrt(np.mean(h ** 2)) for h in heads]]) + 1e-9))
    return out


def crest(view):
    """How far the peak of the first 64 ms stands over their RMS, in dB."""
    return float(view[-1][0, 2] - view[-1][1, 2])


def terms(ref, got):
    """The six parts of the distance between two results of `views`, the first of them the recording's."""
    each = []
    for (a, t), (b, _) in zip(ref[:-1], got[:-1]):
        floor = a.max() * 10 ** (-FLOOR / 10)
        w = ((a > floor) | (b > floor)) / (t[:, None] + 0.02)
        each.append(np.sum(w * np.abs(10 * np.log10((a + floor) / (b + floor)))) / np.sum(w))
    (peak, rms), (peak_, rms_) = ref[-1], got[-1]
    return each + [np.abs(rms - rms_).mean(), np.abs((peak - rms) - (peak_ - rms_)).mean()]


def distance(ref, got, weights=(1, 1, 1, 1, 1, 3)):
    return float(np.average(terms(ref, got), weights=weights))


def clipped(x, down, low):
    """`x` clipped until its crest is `down` dB less, or 2 dB where that is more."""
    ref = views(hit(x, low), low)
    for ceiling in np.abs(x).max() * np.geomspace(1, 0.01, 100):
        got = views(hit(np.clip(x, -ceiling, ceiling), low), low)
        if crest(got) <= max(crest(ref) - down, 2):
            break
    return got


def load(path):
    x, sr = sf.read(path, always_2d=True, dtype="float64")
    return signal.resample_poly(x[:, 0], SR, sr) if sr != SR else x[:, 0]


def references(folder, drum):
    """{use: {id: (path, views)}} for `fit`, `held` and `take 2`."""
    out = {}
    for name, use, *_ in drum_refs.rows(drum):
        if use != "licence":
            path = pathlib.Path(folder) / name
            out.setdefault(use, {})[path.stem.removeprefix(f"{drum}-")] = path, views(hit(load(path), LOW[drum]), LOW[drum])
    return out


class Drum:
    def __init__(self, bench, item, still):
        self.bench, self.item, self.still, self.low = bench, item, still, LOW[drum_of(item)]
        self.knobs, self.units = [], {}  # name, low, high, step, log
        src = bench.source(item)
        for name, lo, hi, _ in L.KNOB.findall(src):
            taper = re.search(rf"^[ \t]+{name}[ \t]*=[ \t]*param\.(\w+)", src, re.M)[1]
            self.units[name] = "Hz" if "Hz" in hi else "s" if hi[-1] == "s" else ""
            if name != "level" and name not in still:  # `level` changes nothing the distance hears
                self.knobs.append((name, L.number(lo), L.number(hi), taper == "step", taper == "log"))

    def values(self, u):
        """The knobs at `u`, each 0 to 1 along its own taper."""
        out = {}
        for (name, lo, hi, step, log), v in zip(self.knobs, np.clip(u, 0, 1)):
            v = lo * (hi / lo) ** v if log else lo + (hi - lo) * v
            out[name] = float(round(v)) if step else float(f"{v:.2g}")
        return out | self.still

    def braces(self, values):
        return "; ".join(f"{k} = {v:.6f}".rstrip("0").rstrip(".") + self.units[k] for k, v in values.items())

    def play(self, values, at=0.0, seconds=SECONDS + 0.05):
        """One strike at `at` seconds, and what follows."""
        use = f"process x = {self.item}" + (f" {{ {self.braces(values)} }}" if values else "")
        tempo, bar = (f"tempo = {60 / at:.6f}bpm\n", "[~ 1 ~ ~]") if at else ("", "1")
        score = f'"<{bar}{" ~" * 15}>" -> x -> out'
        return self.bench.render(f"{tempo}{use}\n{score}\n", at + seconds).mean(axis=1)

    def heard(self, values, at=0.0):
        return views(hit(self.play(values, at), self.low), self.low)

    def far(self, ref, values):
        """The figures of record, distance and crest: means over the strikes `fit` did not hear."""
        return np.mean([(distance(ref, got), crest(got)) for got in (self.heard(values, at) for at in STRIKES)], axis=0)


def fit(drum, refs, pool, evals, seed):
    """The best values for one recording, or for a pair shut and open."""
    def cost(u):
        v = drum.values(u)
        return np.mean([distance(ref, drum.heard(v | was)) for ref, was in refs])

    # A fifth of the renders looks everywhere; the rest goes on from its two best.
    looks = list(np.random.default_rng(seed).random((evals // 5, len(drum.knobs))))
    seen = sorted(zip(pool.map(cost, looks), map(tuple, looks)))
    best = seen[0]
    for _, start in seen[:2]:
        es = cma.CMAEvolutionStrategy(start, 0.2, {
            "bounds": [0, 1], "seed": seed, "maxfevals": evals * 2 // 5, "popsize": 20, "verbose": -9})
        while not es.stop():
            us = es.ask()
            costs = list(pool.map(cost, us))
            es.tell(us, costs)
            best = min(best, (min(costs), tuple(us[int(np.argmin(costs))])))
    return drum.values(best[1])


def alias(bench, item):
    """Harmonic over inharmonic power below 5 kHz, in dB, by setting: the worst of `library.py`'s four sines."""
    src = bench.source(item)
    bare, clippers = re.subn(r"tanh\(.*, drive\)", "tanh(in, drive)", re.sub(r"process \w+\(trig\)", "process x(in: audio, trig)", src))
    assert clippers == 1, f"{item}: {clippers} lines with a tanh"
    settings = {"as it is": ""} | {m[2]: m[1] for m in re.finditer(r"^//   \S+ \{ (.*) \}  // (.*)$", src, re.M)}
    settings["drive at its top"] = "drive = " + re.search(r"^ *drive *= *param\.\w+\(\S+ (\S+)\)", src, re.M)[1]
    for name, braces in settings.items():
        patch = re.sub(r'^".*$', "", re.sub(r"noise\(\d+\)", "0", bare), flags=re.M)
        for knob, value in (kv.split(" = ") for kv in braces.split("; ") if kv):
            patch, found = re.subn(rf"^( *{knob} *= param\.\w+\(.*?\) +)\S+", rf"\g<1>{value}", patch, flags=re.M)
            assert found == 1, f"{item}: no knob `{knob}`"
        yield name, min(M.alias(bench.render(
            f"process tone() {{ out = sine({hz}Hz) * {T.amp(T.SINE_LEVELS[level]):.6f} }}\n{patch}\n"
            'tone -> x.in\n"1" -> x.trig\nx -> out\n', 2.5).mean(axis=1), SR, hz)["below_5k_db"]
            for hz in T.ALIAS_HZ for level in ("firm", "hard"))


def check(folder):
    """Whether the distance can be trusted, drum by drum. True if not."""
    bad = False
    for drum, low in LOW.items():
        refs = references(folder, drum)
        both, again = refs["fit"] | refs["held"], refs["take 2"]
        takes = {n: distance(both[n][1], again[f"{n}-take2"][1]) for n in both if f"{n}-take2" in again}
        apart = sorted(distance(both[x][1], both[y][1]) for x, y in itertools.permutations(both, 2))
        print(f"{drum}: two drums are {apart[0]:.1f} apart at the nearest, {np.median(apart):.1f} in the middle, {apart[-1]:.1f} at the farthest")
        print(f"  {'':14} {'crest':>5} {'take 2':>7} {'clipped 6 dB':>13}   parts 1 to 4 alone")
        for n, take in takes.items():
            path, ref = both[n]
            flat, old = clipped(load(path), 6, low), (1, 1, 1, 1, 0, 0)
            print(f"  {n:14} {crest(ref):5.1f} {take:7.2f} {distance(ref, flat):13.2f}"
                  f"   {distance(ref, again[f'{n}-take2'][1], old):5.2f} {distance(ref, flat, old):5.2f}")
            # where the second take is another performance, not a near match, clipping may well be nearer
            bad |= take < NEAR and distance(ref, flat) < 1.1 * take
        quiet = distance(ref, views(hit(load(path) * 0.1, low), low))
        bad |= not (np.median(list(takes.values())) < np.median(apart) and quiet < 1e-6)
    return bad


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("refs")
    ap.add_argument("what", choices=["check", "fit", "score", "alias"])
    ap.add_argument("items", nargs="*")
    ap.add_argument("--evals", type=int, default=4000)
    ap.add_argument("--only")
    ap.add_argument("--set", default="")
    ap.add_argument("--held", action="store_true")
    ap.add_argument("--play", default=str(L.REPO / "target/release/fugue-play"))
    a = ap.parse_args()
    if a.what == "check":
        sys.exit(check(a.refs))
    refs = references(a.refs, drum_of(a.items[0]))
    fits, held, again = refs["fit"], refs["held"], refs["take 2"]

    OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor(os.cpu_count()) as pool:
        bench = L.Bench(a.play, tmp)
        if a.what == "alias":
            for item in a.items:
                print(item, *(f"  {db:5.1f}  {name}" for name, db in alias(bench, item)), sep="\n")
            return
        still = {k: float(v) for k, v in (kv.split("=") for kv in a.set.split(",") if kv)}
        drums = [Drum(bench, item, still) for item in a.items]
        if a.what == "fit":
            for drum in drums:
                at = OUT / f"{drum.item}.json"
                got = json.loads(at.read_text()) if at.is_file() and a.only else {}
                for n in a.only.split(",") if a.only else fits:
                    pair = n.split("+")
                    was = [{"open": float(i)} if pair[1:] else {} for i in range(len(pair))]
                    v = fit(drum, [(fits[p][1], w) for p, w in zip(pair, was)], pool, a.evals, 1)
                    got |= {p: v | w for p, w in zip(pair, was)}
                    far = ", ".join("{} {:.2f}, crest {:.0f}".format(p, *drum.far(fits[p][1], got[p])) for p in pair)
                    print(f"{drum.item} {{ {drum.braces(v)} }}  // {far}", flush=True)
                at.write_text(json.dumps(got, indent=1))
            return
        presets = {d.item: json.loads((OUT / f"{d.item}.json").read_text()) for d in drums}
        print(f"{'':14} {'take 2':>7} {'crest':>5}" + "".join(f"  {d.item:>12} {'crest':>5} {'as it is':>8}" for d in drums))
        rows, notes = [], []
        for n, (_, ref) in (held if a.held else fits).items():
            two = again.get(f"{n}-take2")
            row, note = [distance(ref, two[1]) if two else np.nan, crest(ref)], ""
            for d in drums:
                tries = presets[d.item] if a.held else [n]
                near, top, which = min(pool.map(lambda p: (*d.far(ref, presets[d.item][p]), p), tries))
                note += f"  {which}" if a.held else ""
                row += [near, top, d.far(ref, {})[0]]
            rows.append(row)
            notes.append(note)
        for n, row, note in zip([*(held if a.held else fits), "mean"], rows + [np.nanmean(rows, axis=0)], notes + [""]):
            print(f"{n:14} {row[0]:7.2f} {row[1]:5.1f}" + "".join("  {:12.2f} {:5.1f} {:8.2f}".format(*row[i:i + 3]) for i in range(2, len(row), 3)) + note)


if __name__ == "__main__":
    main()
