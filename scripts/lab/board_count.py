# /// script
# requires-python = ">=3.11"
# dependencies = ["unicorn==2.1.4", "capstone>=5"]
# ///
"""Instructions a block of the engine a Cortex-M7 board gets, patch by patch.

    uv run scripts/lab/board_count.py                                   # the working tree, on board/*.fugue
    uv run scripts/lab/board_count.py --at COMMIT patch.fugue...        # a commit, on other patches
    uv run scripts/lab/board_count.py --functions 15 patch.fugue        # and where they go

`device_cost.py` counts an engine built for speed throughout; a board's is built for size but for two
crates (`profile.board`), and is slow in other places. This links that one as a firmware does, so it
needs GCC for Arm: ARM_GCC, or `arm-none-eabi-gcc` on the path. It plays each patch as a firmware
would: 48 samples a block, a random knob set every 11 blocks from block 200 on, a
key down at n % 97 == 0 and up at 40. `sound` is a hash of the output: two commits that sound the same
have the same one. The count is exact, and says nothing of caches or wait states.

`board/` has four patches written for a board: smoothed knobs (echo), a voice with no `gate` (pluck), patterns
(groove), and the hall (kickroom). They are not in `examples/`, whose files must sound by themselves: pluck
waits for a key.
"""
import argparse, bisect, collections, concurrent.futures as cf, hashlib, math, os, random, re, shutil, struct, subprocess as sp, sys, tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from device_cost import ROOT, Elf

BLOCK, STOP, TARGET = 48, 0x07000000, "thumbv7em-none-eabihf"
PATCH, IN, LEFT, RIGHT, OUT = 0x70000000, 0x70080000, 0x70081000, 0x70082000, 0x70090000
LINK = """ENTRY(fugue_process)
SECTIONS {
  .text 0x08000000 : { *(.text*) *(.rodata*) *(.glue*) *(.v4_bx*) }
  .ARM.extab : { *(.ARM.extab*) }
  .ARM.exidx : { __exidx_start = .; *(.ARM.exidx*) __exidx_end = .; }
  .data 0x20000000 : { *(.data*) *(.ram*) }
  .bss (NOLOAD) : { *(.bss*) *(COMMON) }
  end = .;
}"""


def build(src, target, out, patches):
    """The engine of the checkout `src`, linked, and `patches` compiled by its own compiler, in `out`."""
    def cargo(*args, **env):
        sp.run(["cargo", "build", "-q", "--locked", *args], cwd=src, check=True, env={**os.environ, "CARGO_TARGET_DIR": str(target), **env})
    fast = [a for c in ("kernel", "stdlib") for a in ("--config", f"profile.board.package.fugue-{c}.opt-level=3")]  # older commits lack them
    cargo("--profile", "board", "-p", "fugue-c", "--no-default-features", "--target", TARGET, *fast, RUSTFLAGS="-C target-cpu=cortex-m7")
    c = next(d for d in (src / "host/bare-metal", src / "crates/fugue-c") if d.is_dir())  # older commits have the second
    support = next(d for d in (c / "support", c / "host") if d.is_dir())
    keep = {f for f in re.findall(r"\b(fugue_[a-z_]*)\(", (c / "include/fugue.h").read_text()) if "host_" not in f} | {"heap_init", "memcpy"}
    (out / "link.x").write_text(LINK)
    sp.run([os.environ.get("ARM_GCC", "arm-none-eabi-gcc"), "-mcpu=cortex-m7", "-mfpu=fpv5-d16", "-mthumb", "-mfloat-abi=hard", "-Os", "-w", "-ffunction-sections",
            "-nostartfiles", f"-I{c}/include", support / "guard.c", support / "heap.c", "-Wl,--gc-sections,--no-warn-rwx-segments", *(f"-Wl,-u,{f}" for f in sorted(keep)),
            "-T", out / "link.x", "-lc_nano", target / TARGET / "board/libfugue_c.a", "-lc_nano", "-lgcc", "-lnosys", "-o", out / "engine.elf"], check=True)
    cargo("--release", "-p", "fugue-host", "--bin", "fugue-play", "--config", "profile.release.opt-level=1")
    for p in patches:
        sp.run([target / "release/fugue-play", p, "--compile", out / f"{p.stem}.fgm"], check=True, stdout=sp.DEVNULL)


class Board:
    def __init__(self, path):
        import capstone, unicorn as u, unicorn.arm_const as a
        self.a, elf, uc = a, Elf(path), u.Uc(u.UC_ARCH_ARM, u.UC_MODE_THUMB)
        self.uc, self.sym = uc, elf.symbols
        uc.ctl_set_cpu_model(a.UC_CPU_ARM_MAX)  # see device_cost.Machine
        uc.reg_write(a.UC_ARM_REG_C1_C0_2, 0xF << 20)
        for at, mb in ((STOP, 1), (0x08000000, 4), (0x20000000, 1), (0x30000000, 1), (0xC0000000, 32), (PATCH, 1)):
            uc.mem_map(at, mb << 20)
        uc.reg_write(a.UC_ARM_REG_FPEXC, 0x40000000)
        for kind, off, va, _, size, *_ in elf.load:
            if kind == 1 and size:
                uc.mem_write(va, elf.bytes[off:off + size])
        uc.mem_write(STOP, b"\x00\xbf\x00\xbf")
        self.sizes, self.hits = {}, collections.Counter()
        self.dis = capstone.Cs(capstone.CS_ARCH_ARM, capstone.CS_MODE_THUMB | capstone.CS_MODE_MCLASS | capstone.CS_MODE_V8)
        uc.hook_add(u.UC_HOOK_BLOCK, lambda _, at, size, __: self.hits.update([(at, size)]))

    def size(self, k):
        if k not in self.sizes:
            self.sizes[k] = sum(1 for _ in self.dis.disasm_lite(bytes(self.uc.mem_read(*k)), k[0]))
        return self.sizes[k]

    def call(self, name, *args, f=0.0):
        uc, a, sp_ = self.uc, self.a, 0x300FFF00
        uc.mem_write(sp_, struct.pack("<I", (*args, 0, 0, 0, 0, 0)[4]))
        for r, v in zip((a.UC_ARM_REG_R0, a.UC_ARM_REG_R1, a.UC_ARM_REG_R2, a.UC_ARM_REG_R3), args):
            uc.reg_write(r, v)
        uc.reg_write(a.UC_ARM_REG_S0, struct.unpack("<I", struct.pack("<f", f))[0])
        uc.reg_write(a.UC_ARM_REG_SP, sp_)
        uc.reg_write(a.UC_ARM_REG_LR, STOP | 1)
        self.hits.clear()
        uc.emu_start(self.sym[name] | 1, STOP)
        return uc.reg_read(a.UC_ARM_REG_R0)


def count(out, patch, blocks):
    b, r, fgm = Board(out / "engine.elf"), random.Random(7), (out / f"{patch}.fgm").read_bytes()
    b.call("heap_init", 0x20040000, 240 << 10, 0xC0000000, 32 << 20)
    assert b.call("fugue_new", 48000, BLOCK, OUT) == 0
    e, = struct.unpack("<I", b.uc.mem_read(OUT, 4))
    b.uc.mem_write(PATCH, fgm)
    if b.call("fugue_load", e, PATCH, len(fgm), OUT, 120):
        raise SystemExit(f"{patch}: {bytes(b.uc.mem_read(OUT, 120)).split(bytes(1))[0].decode()}")
    knobs, took, sound, total = b.call("fugue_knob_count", e), [], hashlib.sha256(), collections.Counter()
    for n in range(blocks):
        if n >= 200 and n % 11 == 0:
            k, x = r.randrange(knobs) if knobs else 0, r.random()
            knobs and b.call("fugue_turn_knob", e, k, OUT, f=x)
        if n % 97 in (0, 40):
            b.call("fugue_note_on" if n % 97 == 0 else "fugue_note_off", e, 48 + n % 24)
        b.uc.mem_write(IN, struct.pack(f"<{BLOCK}f", *(0.3 * math.sin((n * BLOCK + i) * 0.0576) + 0.05 * r.uniform(-1, 1) for i in range(BLOCK))))
        assert b.call("fugue_process", e, IN, LEFT, RIGHT, BLOCK) == 0
        took.append(sum(b.size(k) * h for k, h in b.hits.items()))
        total.update(b.hits)
        sound.update(b.uc.mem_read(LEFT, 4 * BLOCK) + b.uc.mem_read(RIGHT, 4 * BLOCK))
    names, by = sorted((at & ~1, name) for name, at in b.sym.items() if name and name[0] != "$"), collections.Counter()
    for (at, size), h in total.items():
        by[names[bisect.bisect_right(names, (at, "~")) - 1][1]] += b.size((at, size)) * h / blocks
    return patch, sum(took) / blocks, max(took), sound.hexdigest()[:16], by


def main():
    p = argparse.ArgumentParser()
    p.add_argument("patches", nargs="*", type=lambda p: Path(p).resolve(), default=sorted((ROOT / "scripts/lab/board").glob("*.fugue")))
    p.add_argument("--at", help="a commit, instead of the working tree")
    p.add_argument("--blocks", type=int, default=3000)
    p.add_argument("--functions", type=int, default=0)
    o = p.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        # Cargo knows a crate by its place in the workspace, so a commit has a target folder of its own.
        out, target = Path(tmp), ROOT / f"target/board-count{'-at' if o.at else ''}"
        src = target / "src" if o.at else ROOT
        if o.at:
            shutil.rmtree(src, ignore_errors=True)
            src.mkdir(parents=True)
            sp.run(["tar", "-xmC", src], check=True, input=sp.run(["git", "-C", ROOT, "archive", o.at], check=True, stdout=sp.PIPE).stdout)
        build(src, target, out, o.patches)
        with cf.ProcessPoolExecutor(4) as pool:
            for name, mean, worst, sound, by in pool.map(count, *zip(*((out, p.stem, o.blocks) for p in o.patches))):
                print(f"{name:12} {mean:9.0f} instructions a block, worst {worst:7}, sound {sound}", flush=True)
                for f, n in by.most_common(o.functions):
                    print(f"  {n:9.0f}  {f}")


if __name__ == "__main__":
    main()
