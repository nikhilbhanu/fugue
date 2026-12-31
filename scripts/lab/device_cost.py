# /// script
# requires-python = ">=3.11"
# dependencies = ["unicorn==2.1.4", "capstone>=5"]
# ///
"""What the engine costs a microcontroller, counted in an emulator.

    uv run scripts/lab/device_cost.py [--only m7-3]   # writes host/native/src/device_cost.json
    uv run scripts/lab/device_cost.py --stage lpf         # one row on every build, for a stage that is new or changed
    uv run scripts/lab/device_cost.py --run m7-3 patch.fgm [--block 48] [--seconds 2]

The engine is built for each core as `device/` (no std, no compiler) and runs
under Unicorn, which executes the real instructions. Every instruction is
counted; none is timed, because the emulator has no pipeline, cache or memory.
`fugue-play --fits` turns instructions into load, with the range that takes.

A stage's cost is eight of it in a graph, less the same graph without them
(`host/native/examples/device_probe.rs`), at blocks of 16 and 32 samples:
the engine works in runs of up to 32, so a node costs so much a run and so
much a sample. `loop` is a sample of it where the engine goes one at a time. The rest
of the engine is measured at 64 samples too, for what goes by the block.

Then the estimate is held against the truth: whole patches run
in the emulator for twelve seconds, 10 ms of every quarter of a second counted.
A dozen (`PIECES`) on `m7-3` and `m33-3`, eight of them on the other builds; with `--check all` every example on `m7-3`
and every fifth on the others. `checked` is what `--fits` says as a percentage of what was
counted: of the instructions in the busiest of those stretches, of the most memory
that is out at once and of the stack. `heap` is the smallest heap that a patch was built in as a
percentage of the memory that `--fits` says it needs, the largest over every example and library item on `m7-3`. `busiest` is the worst block as a percentage of
that stretch. `stack` is bytes, of a build and a block on top of it: what the patches
took at most (`none` have no pattern), and what a
transform and a bracket add. The table was not made from these patches but for those three.

Needs the targets thumbv7em-none-eabihf and thumbv8m.main-none-eabihf
(`rustup target add`). With four workers the table takes about an hour, and `--check` half of one.
"""
import argparse, collections, concurrent.futures, json, math, os, re, shutil, struct, subprocess, sys, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEVICE = ROOT / "scripts/lab/device"
TABLE = ROOT / "host/native/src/device_cost.json"
CORES = {"m7": ("thumbv7em-none-eabihf", "cortex-m7", "double"),
         "m4": ("thumbv7em-none-eabihf", "cortex-m4", "single"),
         "m33": ("thumbv8m.main-none-eabihf", "cortex-m33", "single")}
PROFILES = {"3": "release", "s": "small"}
BUILDS = [f"{c}-{o}" for c in CORES for o in PROFILES]
SETTLE = 9600  # samples before counting: knobs land, delays fill
HEAP = 88 << 20  # the largest probe holds eight `tape` with a `len` that moves: 64 MB


def build(name, swap=False):
    """The engine's ELF for a build such as `m7-3`."""
    core, opt = name.split("-")
    target, cpu, _ = CORES[core]
    out = DEVICE / "target" / f"{name}{'-swap' if swap else ''}"
    flags = f"-C target-cpu={cpu} -C link-arg=-T{DEVICE}/link.x"
    subprocess.run(["cargo", "build", "-q", "--profile", PROFILES[opt], "--target", target, "--target-dir", out,
                    *(["--features", "hot-swap"] if swap else [])],
                   cwd=DEVICE, env={**os.environ, "RUSTFLAGS": flags}, check=True)
    return out / target / PROFILES[opt] / "fugue-device-probe"


class Elf:
    def __init__(self, path):
        b = self.bytes = Path(path).read_bytes()
        phoff, shoff = struct.unpack_from("<II", b, 28)
        phes, phn, shes, shn = struct.unpack_from("<HHHH", b, 42)
        self.load = [struct.unpack_from("<8I", b, phoff + i * phes) for i in range(phn)]
        self.sections = [struct.unpack_from("<10I", b, shoff + i * shes) for i in range(shn)]
        self.symbols = {}
        for s in self.sections:
            if s[1] == 2:
                names = self.sections[s[6]][4]
                for o in range(s[4], s[4] + s[5], 16):
                    n, value = struct.unpack_from("<II", b, o)
                    self.symbols[b[names + n:b.index(b"\0", names + n)].decode()] = value

    def program_bytes(self):
        """What the program puts in program memory: its sections with contents."""
        return sum(s[5] for s in self.sections if s[1] in (1, 0x70000001) and s[2] & 2)


class Machine:
    PATCH, LIVE, OUT, STACK, STOP = 0x70000000, 0x70180000, 0x70190000, 0x300FFFF0, 0x08700000

    def __init__(self, elf, heap=HEAP):
        import unicorn as u, unicorn.arm_const as a
        self.u, self.a, self.sym = u, a, elf.symbols
        # Unicorn's M cores have no double precision. The `max` core runs the same
        # Thumb-2 and FPv5 encodings, and the engine uses no instruction only M has.
        uc = self.uc = u.Uc(u.UC_ARCH_ARM, u.UC_MODE_THUMB)
        uc.ctl_set_cpu_model(a.UC_CPU_ARM_MAX)
        uc.reg_write(a.UC_ARM_REG_C1_C0_2, 0xF << 20)
        for at, size in ((0x08000000, 8), (0x20000000, 1), (0x30000000, 1), (0x60000000, HEAP >> 20), (0x70000000, 2)):
            uc.mem_map(at, size << 20)
        for t, off, va, _, size, *_ in elf.load:
            if t == 1 and size:
                uc.mem_write(va, elf.bytes[off:off + size])
        uc.mem_write(self.STOP, b"\x00\xbf\x00\xbf")
        uc.reg_write(a.UC_ARM_REG_FPEXC, 0x40000000)
        uc.hook_add(u.UC_HOOK_CODE, self._trap, begin=self.sym["trap"] & ~1, end=self.sym["trap"] & ~1)
        self.sizes, self.calls = {}, collections.Counter()
        self.call("fw_heap", 0x60000000, heap)

    def _trap(self, *_):
        raise SystemExit("the engine panicked in the emulator")

    def call(self, name, *args):
        a, uc = self.a, self.uc
        sp = self.STACK
        if len(args) > 4:
            sp -= 8
            uc.mem_write(sp, struct.pack("<I", args[4]))
        uc.reg_write(a.UC_ARM_REG_SP, sp)
        uc.reg_write(a.UC_ARM_REG_LR, self.STOP | 1)
        for r, v in zip((a.UC_ARM_REG_R0, a.UC_ARM_REG_R1, a.UC_ARM_REG_R2, a.UC_ARM_REG_R3), args):
            uc.reg_write(r, v)
        uc.emu_start(self.sym[name] | 1, self.STOP)
        return uc.reg_read(a.UC_ARM_REG_R0)

    def paint(self):
        self.uc.mem_write(0x30000000, b"\xa5" * 0x100000)

    def stack_used(self):
        m = self.uc.mem_read(0x30000000, 0x100000)
        return next((0x100000 - i for i in range(0, 0x100000, 4) if m[i:i + 4] != b"\xa5\xa5\xa5\xa5"), 0)

    def heap(self):
        _, live, peak, allocs, asked = struct.unpack("<5I", self.uc.mem_read(self.sym["STATS"], 20))
        return {"live": live, "peak": peak, "allocs": allocs, "asked": asked}

    def load(self, patch, block):
        self.uc.mem_write(self.PATCH, patch)
        self.paint()
        module = self.call("fw_module", self.PATCH, len(patch))
        info = {"module": self.heap()}
        engine = module and self.call("fw_build", module, block)
        if not engine:
            raise SystemExit("the engine refuses the patch")
        info |= {"built": self.heap(), "build_stack": self.stack_used()}
        self.engine, self.block, self.arity = engine, block, self.call("fw_arity", engine)
        self.n = 0
        return info

    def step(self):
        live = [0.3 * math.sin((self.n + i) * 0.0576) + 0.05 * math.sin((self.n + i) * 0.31) for i in range(self.block)]
        self.n += self.block
        self.uc.mem_write(self.LIVE, struct.pack(f"<{self.block}f", *live))
        self.call("fw_block", self.engine, self.LIVE, self.block, self.OUT, self.block * self.arity)

    def count(self, blocks):
        """Instructions in each of the next `blocks` blocks."""
        from capstone import CS_ARCH_ARM, CS_MODE_MCLASS, CS_MODE_THUMB, CS_MODE_V8, Cs
        disasm = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS | CS_MODE_V8)

        def on_block(uc, at, size, _):
            if at not in self.sizes:
                self.sizes[at] = sum(1 for _ in disasm.disasm_lite(bytes(uc.mem_read(at, size)), at))
            self.calls[at] += 1
        hook = self.uc.hook_add(self.u.UC_HOOK_BLOCK, on_block)
        self.uc.ctl_flush_tb()
        took = []
        for _ in range(blocks):
            self.step()
            took.append(sum(self.sizes[at] * k for at, k in self.calls.items()))
            self.calls.clear()
        self.uc.hook_del(hook)
        self.uc.ctl_flush_tb()
        return took


def run(elf, patch, block, settle=SETTLE, samples=960):
    m = Machine(elf)
    info = m.load(patch, block)
    allocs = m.heap()["allocs"]
    for _ in range(settle // block):
        m.step()
    m.paint()
    took = m.count(max(1, samples // block))
    return info | {"mean": sum(took) / len(took), "max": max(took), "block_stack": m.stack_used(), "allocs_playing": m.heap()["allocs"] - allocs}


def stretches(m, seconds=12, every=0.25, blocks=10):
    """The instructions of each of `blocks` blocks in every `every` seconds of the next `seconds`."""
    took, rest = [], round(every * 48000 / m.block) - blocks
    for _ in range(round(seconds / every)):
        for _ in range(rest):
            m.step()
        took.append(m.count(blocks))
    return took


def truth(elf, patch, block=48, heap=HEAP, seconds=12):
    """What a patch takes in the emulator: `peak`, the most memory that is out at once from the
    compiled bytes to the engine; `held`, what is out once it is built and the module is let go;
    the stack of the build and of a block; and the instructions a sample in the busiest of the
    `stretches`, over all of them, and in the one busiest block."""
    m = Machine(elf, heap)
    info = m.load(patch, block)
    m.paint()
    took = stretches(m, seconds)
    means = [sum(t) / len(t) / block for t in took]
    return {"peak": info["built"]["peak"], "held": info["built"]["live"] - info["module"]["live"], "build_stack": info["build_stack"],
            "block_stack": m.stack_used(), "busiest": max(means), "mean": sum(means) / len(means), "block": max(map(max, took)) / block}


def least(elf, patch, low, high):
    """The smallest heap a patch is read and built in, to a thousandth, from `low`, which may be too
    small, up. A build that ends in a panic, and is not refused, ends this too."""
    def builds(size):
        m = Machine(elf, size // 16 * 16)
        m.uc.mem_write(m.PATCH, patch)
        module = m.call("fw_module", m.PATCH, len(patch))
        return bool(module and m.call("fw_build", module, 48))
    if builds(low):
        return low
    while not builds(high):
        low, high = high, high + high // 8
    while high - low > high // 1000 + 16:
        mid = (low + high) // 2
        low, high = (low, mid) if builds(mid) else (mid, high)
    return high


def cost(job):
    """Instructions a block, with less without, for one probe at one block size."""
    elf, with_, without, block = job
    elf = Elf(elf)
    a = run(elf, Path(with_).read_bytes(), block)["mean"]
    return a - (run(elf, Path(without).read_bytes(), block)["mean"] if Path(without).exists() else 0)


def measure(name, elf, probes, pool, stage):
    things = {p.name.rsplit(".", 2)[0] for one in (stage or "*").split(",") for p in probes.glob(f"{one}.*.fgm")}
    # Eight of a node; of the engine's own, as many as the two sources differ by.
    copies = {"knob": 8, "smooth knob": 8, "voice": 7, "step": 60, "transform": 8}
    jobs = {}
    for t in sorted(things - {"bracket.engine"}):  # what it takes of the stack is all that is wanted
        for b in ([1] if ".loop" in t else [16, 32, 64] if t.endswith(".engine") else [16, 32]):
            jobs[t, b] = pool.submit(cost, (elf, probes / f"{t}.with.fgm", probes / f"{t}.without.fgm", b))
    deep = {t: pool.submit(depth, (elf, probes / f"{t}.engine.with.fgm", probes / f"{t}.engine.without.fgm")) for t in ("transform", "bracket") if f"{t}.engine" in things}
    got = {k: j.result() for k, j in jobs.items()}
    nodes, engine = collections.defaultdict(dict), {}
    for t in sorted(things - {"bracket.engine"}):
        what, how = t.rsplit(".", 1)
        n = copies.get(what, 1) if how == "engine" else 8
        if how.startswith("loop"):
            nodes[what][how] = round(got[t, 1] / n, 1)
            continue
        sample = (got[t, 32] - got[t, 16]) / 16 / n
        run_ = got[t, 32] / n - 32 * sample
        if how == "engine":
            per_run = got[t, 64] / n - got[t, 32] / n - 32 * sample
            engine[what] = [round(run_ - per_run), round(per_run), round(sample, 1)]
        else:
            nodes[what][how] = [round(run_, 1), round(sample, 1)]
    return {"stack": {t: math.ceil(j.result() / 8) for t, j in deep.items()}, "nodes": dict(sorted(("/" if k == "div" else k, v) for k, v in nodes.items())), "engine": engine}


def depth(job):
    """Bytes of stack, of the build and of a block added, with less without."""
    elf, *patches = job
    with_, without = (truth(Elf(elf), Path(p).read_bytes(), seconds=5) for p in patches)
    return with_["build_stack"] + with_["block_stack"] - without["build_stack"] - without["block_stack"]


def said(play, path, name, more=""):
    """What `play --fits` says of a source file on the core of a build, and what it compiles it to."""
    core, opt = name.split("-")
    with tempfile.TemporaryDirectory() as d:
        made = subprocess.run([play, path, "--compile", f"{d}/patch.fgm"], capture_output=True, text=True)
        if made.returncode:
            raise SystemExit(f"{path} does not compile: {made.stderr}")
        patch = Path(d, "patch.fgm").read_bytes()
    machine = f"core={core}, opt-level={opt}, clock=1GHz, ram=64MB, program=64MB{more}"
    fits = json.loads(subprocess.run([play, path, "--json", "--fits", machine], capture_output=True, text=True).stdout)
    ram = fits["uses"][1]
    stack = round(sum(p["needs"] for p in ram["parts"] if p["what"] == "the stack"))
    return patch, {"peak": ram["needs"][0] - stack, "sure": ram["needs"][2] - stack, "stack": stack, "count": fits["instructions_per_sample"], "parts": ram["parts"], "when": ram.get("when", [])}


def builds(job):
    """What a build alone tells of a patch, which takes a second or two and not minutes: the least heap it
    is built in as a percentage of what `--fits` says, and its stack with half a second of blocks on it."""
    name, elf, path, play = job
    patch, says = said(play, path, name)
    m = Machine(Elf(elf))
    info = m.load(patch, 48)
    m.paint()
    for _ in range(500):
        m.step()
    heap = least(Elf(elf), patch, int(says["peak"]), int(says["peak"]) * 9 // 8)
    return {"patch": str(path.relative_to(ROOT)), "heap": 100 * heap / says["peak"], "ram": 100 * says["peak"] / info["built"]["peak"],
            "stack": info["build_stack"] + m.stack_used(), "said": says["stack"]}


def check(job):
    """One patch: `--fits` over the emulator's count, for time and memory."""
    name, elf, path, play = job
    patch, says = said(play, path, name)
    true = truth(Elf(elf), patch)
    return {"patch": str(path.relative_to(ROOT)), "cpu": 100 * says["count"] / true["busiest"], "mean": 100 * says["count"] / true["mean"], "ram": 100 * says["peak"] / true["peak"],
            "stack": true["build_stack"] + true["block_stack"], "said": says["stack"], "count": true["busiest"], "busiest": 100 * true["block"] / true["busiest"]}


BASES = {"none": 1 << 24, "quote": 2 << 24}


# Small to large, a pattern or none, deep brackets, strings, the one with most delays, a moving filter in
# double precision, and the two that the estimate was furthest from. The first eight are cheap to run.
PIECES = ["examples/learn/variations/theme", "examples/learn/variations/euclid", "examples/learn/variations/scan", "examples/learn/variations/wavetable",
          "examples/effects/comb-filter", "examples/synths/acid-bass", "examples/sketches/endless-accelerando", "crates/fugue-compiler/library/synth/pluck",
          "examples/live/sympathy", "examples/effects/grains", "examples/sketches/plain-hunt", "examples/songs/undertow"]


def check_all(table, names, pool, play, whole):
    # So that what `--fits` says of a stack tells which of its two bases it took, and the rest is the depth of the patterns.
    for n in names:
        table["builds"][n]["stack"] |= BASES
        table["builds"][n].setdefault("checked", {"patches": 0, "cpu": [100, 100]})
    save(table)
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "fugue-host", "--bin", "fugue-play"], cwd=ROOT, check=True)
    # A copy: this takes long, and another build may put its own player there.
    shutil.copy(ROOT / "target/release/fugue-play", play)
    patches = sorted((ROOT / "examples").rglob("*.fugue")) if whole else [ROOT / f"{p}.fugue" for p in PIECES]
    # Every fifth, and the largest; or the cheap ones.
    some = sorted({*patches[::5], ROOT / "examples/songs/undertow.fugue"}) if whole else patches[:8]
    jobs = [(n, build(n), p, play) for n in names for p in (patches if n == "m7-3" or n == "m33-3" and not whole else some)]
    jobs.sort(key=lambda j: j[2].stem != "undertow")  # ten times the others' work, so first
    done = [(name, r) for (name, *_), r in zip(jobs, pool.map(check, jobs))]
    # The 32-bit builds lay memory out alike, so one build stands for all; the stack is each its own.
    every = sorted([*(ROOT / "examples").rglob("*.fugue"), *(ROOT / "crates/fugue-compiler/library").rglob("*.fugue")])
    built = list(pool.map(builds, [("m7-3", build("m7-3"), p, play) for p in every]))
    (DEVICE / "target/checked.json").write_text(json.dumps([done, built]))  # half an hour's work
    sum_up(table, names, done, built)


def sum_up(table, names, done, built):
    """`stack` and `checked` of each build, from what `check` gave for its patches and `builds` for all of them."""
    worst = max(built, key=lambda r: r["heap"])
    print(f"the least heap is at most {worst['heap']:.1f}% of what --fits says, over {len(built)} pieces: {worst['patch']}", file=sys.stderr)
    for n in names:
        rows = [r for name, r in done if name == n]
        deep = rows + (built if n == "m7-3" else [])
        deeper = {b: [r["stack"] - r["said"] % (1 << 24) for r in deep if r["said"] >> 24 == at >> 24] for b, at in BASES.items()}
        # The most that any took without its patterns' depth.
        table["builds"][n]["stack"] |= {b: 256 * math.ceil(max(rest) / 256) for b, rest in deeper.items()}
        for r in sorted(rows, key=lambda r: r["cpu"]):
            stack = r["said"] % (1 << 24) + next(table["builds"][n]["stack"][b] for b, at in BASES.items() if r["said"] >> 24 == at >> 24)
            r["stacks"] = 100 * stack / r["stack"]
            print(f"{n} {r['patch']:44} {r['count']:7.0f} a sample at its busiest, estimate {r['cpu']:4.0f}% ({r['mean']:4.0f}% of its mean), RAM {r['ram']:4.0f}%, "
                  f"stack {r['stacks']:4.0f}%, busiest block {r['busiest']:4.0f}%", file=sys.stderr)
        span = lambda k: [math.floor(min(r[k] for r in rows)), math.ceil(max(r[k] for r in rows))]
        table["builds"][n]["checked"] = {"patches": len(rows), "cpu": span("cpu"), "ram": span("ram"), "heap": math.ceil(worst["heap"]), "stack": span("stacks"), "busiest": span("busiest")[1]}


def save(table):
    text = json.dumps(table, indent=1)
    # A row a line.
    text = re.sub(r"\[\s+([^\[\]]*?)\s+\]", lambda m: "[" + re.sub(r"\s+", " ", m[1]) + "]", text)
    text = re.sub(r"\{\s+(\"(?:loop|patches|bracket|transform)\"[^{}]*?)\s+\}", lambda m: "{" + re.sub(r"\s+", " ", m[1]) + "}", text)
    TABLE.write_text(text + "\n")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--only", choices=BUILDS)
    p.add_argument("--stage", help="measure this one, or several with commas between, and leave the rest of the table")
    p.add_argument("--check", choices=["some", "all"], nargs="?", const="some", help="hold the table there is against a dozen pieces, or against every example (over an hour)")
    p.add_argument("--workers", type=int, default=4)
    p.add_argument("--run", nargs=2, metavar=("BUILD", "PATCH"))
    p.add_argument("--block", type=int, default=48)
    p.add_argument("--seconds", type=float, default=0.2)
    p.add_argument("--settle", type=float, default=SETTLE / 48000)
    a = p.parse_args()
    if a.run:
        r = run(Elf(build(a.run[0])), Path(a.run[1]).read_bytes(), a.block, int(a.settle * 48000), int(a.seconds * 48000))
        print(json.dumps(r | {"mean_per_sample": round(r["mean"] / a.block), "max_per_sample": round(r["max"] / a.block)}))
        return
    table = json.loads(TABLE.read_text()) if (a.only or a.check or a.stage) and TABLE.exists() else {"builds": {}}
    rust = subprocess.run(["rustc", "--version"], capture_output=True, text=True).stdout.split()[1]
    table |= {"made_by": "uv run scripts/lab/device_cost.py", "rust": rust,
              "unit": "instructions: a node is [a run of up to 32 samples, a sample], in a loop a sample; the engine's own are [a block, a run, a sample]; program is bytes"}
    with tempfile.TemporaryDirectory() as probes, concurrent.futures.ProcessPoolExecutor(a.workers) as pool:
        subprocess.run(["cargo", "run", "-q", "--release", "-p", "fugue-host", "--example", "device_probe", probes], cwd=ROOT, check=True)
        names = [a.only] if a.only else BUILDS
        for name in [] if a.check else names:
            elf = build(name)
            entry = measure(name, elf, Path(probes), pool, a.stage)
            if a.stage:
                nodes = table["builds"][name]["nodes"] | entry["nodes"]
                table["builds"][name]["nodes"] = dict(sorted(nodes.items()))
                for own in ("engine", "stack"):
                    table["builds"][name][own] |= entry[own]
                print(name, entry, file=sys.stderr)
                continue
            entry["program"] = {"without_hot_swap": Elf(elf).program_bytes(), "with_hot_swap": Elf(build(name, True)).program_bytes()}
            table["builds"][name] = entry
            print(name, entry["program"], file=sys.stderr)
        save(table)
        if not a.stage:
            check_all(table, names, pool, Path(probes, "fugue-play"), a.check == "all")
            save(table)


if __name__ == "__main__":
    main()
