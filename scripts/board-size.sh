#!/usr/bin/env bash
# What the engine adds to a firmware for a Cortex-M7 board, and a cap on it.
#
# Builds the C library as a board does (`--profile board`, no default features),
# links only what the functions in `fugue.h` reach, as a firmware's linker would,
# and counts the bytes that go into program memory. Needs `python3`, and Rust with
# the target below: the linker is the `rust-lld` every toolchain carries.
#
# CAP is this engine's share of a Daisy Patch's 480 KB of program memory: a
# firmware image was 466,060 bytes with an engine that this script measured at
# 371,027, so the rest of that firmware is about 95,000 bytes and about 396,000 of
# the 491,520 are left for the engine. The cap keeps some 6,000 of those spare.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

CAP=390000
TARGET=thumbv7em-none-eabihf
# From clean: a build that reuses earlier work gives a figure that differs by a few hundred bytes from one
# run to the next, and the cap has less room than that.
cargo clean -q --profile board --target "$TARGET" --target-dir target
cargo build -q -p fugue-c --no-default-features --profile board --target "$TARGET" --target-dir target
lld=$(find "$(rustc --print sysroot)" -name rust-lld -type f | head -1)
[[ -n "$lld" ]] || { echo "board-size: no rust-lld in the toolchain" >&2; exit 1; }
tmp=$(mktemp -d -t fugue-board-size.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
keep=()
for f in $(grep -o '\bfugue_[a-z_]*(' host/bare-metal/include/fugue.h | tr -d '(' | sort -u); do keep+=(-u "$f"); done
"$lld" -flavor gnu --gc-sections --unresolved-symbols=ignore-all -e fugue_new "${keep[@]}" \
  "target/$TARGET/board/libfugue_c.a" -o "$tmp/engine.elf"
python3 - "$tmp/engine.elf" "$CAP" <<'PY'
import struct, sys
d = open(sys.argv[1], "rb").read()
cap = int(sys.argv[2])
shoff, = struct.unpack_from("<I", d, 0x20)
shentsize, shnum = struct.unpack_from("<HH", d, 0x2E)
size = 0
for i in range(shnum):
    _, kind, flags, _, _, n = struct.unpack_from("<IIIIII", d, shoff + i * shentsize)
    if flags & 2 and kind != 8:  # kept in memory, and not zero-filled
        size += n
print(f"board-size: the engine is {size:,} bytes of program memory (cap {cap:,})")
sys.exit(size > cap)
PY
