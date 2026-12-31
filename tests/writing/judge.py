# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy", "scipy", "soundfile", "pyloudnorm", "matplotlib"]
# ///
"""Judge a folder of written pieces, with no model and no ear: the same files
give the same table.

    uv run tests/writing/judge.py FOLDER [--play PATH] [--seconds N]

A piece is `<prompt id>.<round>.fugue`: round 0 is the first try, 1 and 2 are
what the writer sent back after the compiler's message. For each piece:

  compiles   `fugue-play --check`; a refusal is kept beside it as `.err`
  layout     `fugue-play --fmt --check`
  level      `scripts/lab/levels.py` over a render (20 s): silent, over the peak
             limit, or away from -20 LUFS
  idle       a pattern or a knob's line that can be taken away and the
             render (64 s) stays the same, byte for byte
  range      a signal that leaves the range of the knob it is routed to, where
             the engine drops it
  parts      fewer parts heard than the prompt's `voices`
  miscount   a bar of 15 or 17 steps (31, 33), or a voice whose notes and strikes
             are in bars of different lengths: a sixteenth lost or gained
  unread     what compiles and does nothing: a number other than 0 and 1 on a voice
             with no `note` or on `.trig` (every one is the same hit), and a
             top-level binding nothing reads

`accents` counts the pieces with a quote on a `level` knob; it is no fault.

It writes `FOLDER/judged.json`, prints one line a piece, then the rates.
"""
import argparse
import collections
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import tomllib
from concurrent.futures import ThreadPoolExecutor

import numpy as np
import soundfile as sf

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(REPO / "scripts/lab"))
import levels as L  # noqa: E402

IDLE_SECONDS = 64
NO_INPUT = "has no audio input"
GOES_ON = re.compile(r"\s*(\|>|->|[+*/]|[<>]=?)")


def play(player, *args):
    return subprocess.run([player, *map(str, args)], capture_output=True, text=True)


def render(player, patch, wav, stimulus, seconds):
    """`levels.render`, with the stimulus for every patch that takes an input."""
    cmd = [patch, "--render", wav, "--duration", f"{seconds}s"]
    r = play(player, *cmd, "--input-file", stimulus)
    if NO_INPUT in r.stderr:
        r = play(player, *cmd)
    if r.returncode:
        raise RuntimeError(next((x for x in r.stderr.splitlines() if "error" in x), r.stderr[-200:]))


L.render = render


def statements(src):
    """The top-level statements of a source, comments out: `(start, end)`."""
    src = re.sub(r"//[^\n]*", lambda m: " " * len(m[0]), src)
    out, start, depth, quoted = [], 0, 0, False
    for i, c in enumerate(src):
        quoted ^= c == '"'
        if quoted:
            continue
        depth += (c in "([{") - (c in ")]}")
        ends = depth == 0 and (c == ";" or c == "\n" and not GOES_ON.match(src, i + 1))
        if ends or i == len(src) - 1:
            if src[start:i].strip():
                out.append((start, i + (i == len(src) - 1)))
            start = i + 1
    return src, out


def source_of(stmt):
    """`(source, target, rest)` of a routing line, else None."""
    parts = [p.strip() for p in stmt.split("->")]
    return (parts[0], parts[1], parts[2:]) if len(parts) > 1 else None


def bars(quote):
    """How many steps each bar of a quote has: the steps at the top, or those of
    each `[…]` in a `<…>`."""
    def split(text):
        steps, depth = [""], 0
        for c in text:
            depth += (c in "[<") - (c in "]>")
            if c.isspace() and depth == 0:
                steps.append("")
            else:
                steps[-1] += c
        return [t for t in steps if t]
    steps = split(quote)
    if len(steps) == 1 and steps[0].startswith("<") and steps[0].endswith(">"):
        return [len(split(t[1:-1])) if t[0] == "[" and t[-1] == "]" else 1 for t in split(steps[0][1:-1])]
    return [len(steps)]


def miscounted(texts):
    out, wires = [], collections.defaultdict(dict)
    for route in filter(None, map(source_of, texts)):
        quote = re.match(r'"([^"]*)"$', route[0].split("|>")[0].strip())
        if not quote:
            continue
        n = bars(quote[1])
        out += [f'a bar of {k} steps: "{quote[1][:50]}…"' for k in n if k in (15, 17, 31, 33)]
        voice, _, port = route[1].partition(".")
        if port in ("", "note", "trig") and "|>" not in route[0]:
            wires[voice]["trig" if port == "trig" else "note"] = n
    for voice, w in wires.items():
        a, b = w.get("note"), w.get("trig")
        if a and b and len(a) == len(b) == 1 and max(a + b) % min(a + b):
            out.append(f"`{voice}` has {a[0]} notes a bar and {b[0]} strikes")
    return out


def unread(clean, texts, ports):
    """Lines that compile and are ignored."""
    out = []
    for text in texts:
        route, bound = source_of(text), re.match(r"\s*(\w+)\s*=", text)
        if route:
            voice, _, port = route[1].partition(".")
            quote = re.match(r'"([^"]*)"', route[0])
            rhythm = port == "trig" or not port and voice != "out" and f"{voice}.note" not in ports
            odd = quote and rhythm and [a for a in re.findall(r"(?<![\w*.?])\d+(?:\.\d+)?", quote[1]) if float(a) not in (0, 1)]
            if odd:
                out.append(f"`{route[1]}` is struck by {', '.join(dict.fromkeys(odd))}: numbers on a rhythm are ignored")
        elif bound and bound[1] != "tempo" and len(re.findall(rf"\b{bound[1]}\b", clean)) == 1:
            out.append(f"nothing reads `{bound[1]}`")
    return out


def digest(player, src, tmp, name, stimulus):
    patch, wav = f"{tmp}/{name}.fugue", f"{tmp}/{name}.wav"
    pathlib.Path(patch).write_text(src)
    try:
        render(player, patch, wav, stimulus, IDLE_SECONDS)
        return hashlib.sha256(pathlib.Path(wav).read_bytes()).hexdigest()
    except RuntimeError:
        return None
    finally:
        pathlib.Path(wav).unlink(missing_ok=True)


def idle_and_range(player, patch, params, tmp, stimulus):
    src = pathlib.Path(patch).read_text()
    knobs = {k: p for k, p in params.items() if k.split(".")[-1] not in ("note", "gate", "trig")}
    clean, spans = statements(src)
    texts = [clean[a:b] for a, b in spans]
    whole = digest(player, src, tmp, "whole", stimulus)
    bindings = "\n".join(t for t in texts if source_of(t) is None and not t.strip().startswith("process"))
    idle, away, heard, played = [], [], set(), set()
    for n, ((a, b), text) in enumerate(zip(spans, texts)):
        route = source_of(text)
        if route is None or route[1] == "out":
            continue
        source, target, _ = route
        line = src[:a + len(text) - len(text.lstrip())].count("\n") + 1
        if target in knobs:
            without = src[:a] + src[b:]
        elif '"' in source or re.search(rf"^\s*{re.escape(source.split('|>')[0].strip())}\s*=\s*\"", clean, re.M):
            at = text.index(source)
            without = src[:a + at] + '"~"' + src[a + at + len(source):]
            played.add(target.split(".")[0])
        else:
            continue
        same = digest(player, without, tmp, f"w{n}", stimulus)
        if same == whole:
            idle.append(f"line {line} `{' '.join(text.split())[:70]}` changes nothing in {IDLE_SECONDS} s")
        elif target not in knobs:
            heard.add(target.split(".")[0])
        if target in knobs and '"' not in source:
            k = knobs[target]
            unit = k.get("unit", "")
            probe = (f"{bindings}\nprocess zz() {{\n    k = param.lin(-100000{unit}, 100000{unit}) 0{unit}\n"
                     f"    out = k / 100000{unit}\n}}\n{source} -> zz.k\nzz -> out\n")
            wav = f"{tmp}/p{n}.wav"
            pathlib.Path(f"{tmp}/p{n}.fugue").write_text(probe)
            try:
                render(player, f"{tmp}/p{n}.fugue", wav, stimulus, IDLE_SECONDS)
            except RuntimeError as e:
                away.append(f"line {line}: could not be probed: {e}")
                continue
            x = sf.read(wav, dtype="float64")[0][4800:] * 100000
            lo, hi = k["range"]
            slack = 1e-3 * (hi - lo)
            if x.min() < lo - slack or x.max() > hi + slack:
                out = np.mean((x < lo - slack) | (x > hi + slack))
                away.append(f"line {line}: `{target}` takes {lo:g} to {hi:g} and is sent {x.min():.4g} to "
                            f"{x.max():.4g}: dropped {out:.0%} of the time")
    free = {m[1] for m in re.finditer(r"^\s*process\s+(\w+)\s*\(\s*\)", clean, re.M)}
    return idle, away, len(heard | free), len(played | free), miscounted(texts) + unread(clean, texts, params)


def judge(player, patch, voices, stimulus, seconds):
    name = re.match(r"(.+)\.(\d+)\.fugue$", patch.name)
    row = {"id": name[1], "round": int(name[2])}
    r = play(player, patch, "--check", "--json")
    said = json.loads(r.stdout) if r.stdout.strip() else {"ok": False, "diagnostics": [{"message": r.stderr}]}
    row["compiles"] = said["ok"]
    err = patch.with_suffix(".err")
    if not said["ok"]:
        err.write_text(r.stderr.replace(f"fugue-play: {patch}: ", "").replace(str(patch.parent) + "/", ""))
        row["errors"] = [d["message"] for d in said.get("diagnostics") or [{"message": r.stderr.strip()}]]
        return row
    err.unlink(missing_ok=True)
    params = {p["name"]: p for p in said["params"]}
    row["layout"] = play(player, "--fmt", "--check", patch).returncode == 0
    level = L.level(player, str(patch), stimulus, seconds)
    row["lufs"], row["true_peak"] = level.get("lufs"), level.get("true_peak")
    row["level"] = L.broken(level)
    with tempfile.TemporaryDirectory() as tmp:
        row["idle"], row["range"], row["parts"], written, row["miscount"] = idle_and_range(player, patch, params, tmp, stimulus)
    row["accents"] = bool(re.search(r'^\s*"[^"]*"[^-]*->\s*\w+\.level\b', patch.read_text(), re.M))
    takes_live = re.search(r"^\s*live\b", patch.read_text(), re.M)
    if row["parts"] + bool(takes_live) < voices:
        row["few"] = f"{row['parts']} parts heard ({written} written), {voices} asked for"
    return row


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("folder", type=pathlib.Path)
    ap.add_argument("--play", default=str(REPO / "target/release/fugue-play"))
    ap.add_argument("--seconds", type=int, default=20)
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    a = ap.parse_args()
    voices = {p["id"]: p["voices"] for p in tomllib.loads((HERE / "prompts.toml").read_text())["prompt"]}
    patches = [p for p in sorted(a.folder.glob("*.fugue")) if re.match(r".+\.\d+\.fugue$", p.name)]
    if not patches:
        sys.exit(f"judge: no <id>.<round>.fugue in {a.folder}")
    with tempfile.TemporaryDirectory() as tmp:
        stimulus = f"{tmp}/stimulus.wav"
        subprocess.run([sys.executable, REPO / "scripts/k-gates/stimulus.py", stimulus], check=True)
        x, sr = sf.read(stimulus, dtype="float32")
        sf.write(stimulus, np.tile(x, max(a.seconds, IDLE_SECONDS)), sr, subtype="FLOAT")
        with ThreadPoolExecutor(a.jobs) as pool:
            rows = list(pool.map(
                lambda p: judge(a.play, p, voices.get(p.name.split(".")[0], 1), stimulus, a.seconds), patches))
    (a.folder / "judged.json").write_text(json.dumps(rows, indent=1) + "\n")

    for r in rows:
        if not r["compiles"]:
            print(f"{r['id']}.{r['round']}  REFUSED  " + "\n    ".join(r["errors"]))
            continue
        notes = r["level"] + r["idle"] + r["range"] + r["miscount"] + ([r["few"]] if "few" in r else [])
        lufs = "-" if r["lufs"] is None else f"{r['lufs']:.1f}"
        print(f"{r['id']}.{r['round']}  ok  {lufs} LUFS  {r['true_peak']:.1f} dBTP  {r['parts']} parts"
              f"{'' if r['layout'] else '  not laid out'}" + "".join(f"\n    {n}" for n in notes))

    by = collections.defaultdict(dict)
    for r in rows:
        by[r["id"]][r["round"]] = r
    first = sum(rounds.get(0, {}).get("compiles", False) for rounds in by.values())
    two = sum(any(r["compiles"] for k, r in rounds.items() if k <= 2) for rounds in by.values())
    last = [rounds[max(rounds)] for rounds in by.values() if rounds[max(rounds)]["compiles"]]
    silent = sum(any("silent" in s for s in r["level"]) for r in last)
    hot = sum(any("true peak" in s for s in r["level"]) for r in last)
    accents = sum(r["accents"] for r in last)
    odd = sum(bool(r["idle"] or r["range"] or r["miscount"] or "few" in r) for r in last)
    print(f"\njudge: {len(by)} pieces: {first} compile at the first try, {two} within two rounds, {len(by) - two} never; "
          f"of the {len(last)} that compile {silent} silent, {hot} over the peak limit, "
          f"{sum(any('loudness' in s for s in r['level']) for r in last)} away from -20 LUFS, "
          f"{odd} with an idle line, a knob out of range, a miscounted bar, an ignored line or too few parts, {sum(r['layout'] for r in last)} laid out, "
          f"{accents} with accents on a level")


if __name__ == "__main__":
    main()
