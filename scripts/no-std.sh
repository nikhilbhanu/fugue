#!/usr/bin/env bash
# The engine and the compiler build with `core` and `alloc` alone
# (docs/DESIGN.md §22): each crate by itself for a Cortex-M7 and a Cortex-M33,
# targets that have no `std` to fall back on, with the C library around them, and
# then the tests of the crates with a sound in them on this machine, without the
# feature.
#
# A Cortex-M0+ (thumbv6m) is not covered: it cannot swap an atomic, so
# `alloc::sync::Arc`, which holds patterns and the knobs' manifest, is not there.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

for target in thumbv7em-none-eabihf thumbv8m.main-none-eabihf; do
  if ! rustc --print target-libdir --target "$target" | xargs test -d; then
    echo "no-std: rustup target add $target" >&2
    exit 1
  fi
  for crate in fugue-kernel fugue-module fugue-tonal fugue-pattern fugue-stdlib fugue-eval fugue-compiler fugue-midi; do
    cargo check -q -p "$crate" --no-default-features --target "$target"
  done
  cargo check -q -p fugue-eval --no-default-features --features hot-swap --target "$target"
  # A static library, so what is missing is an error here and not in a firmware.
  cargo build -q -p fugue-c --no-default-features --profile board --target "$target"
  echo "no-std: eight crates build for $target, the engine with hot swap and without, and the library for C"
done
# One at a time: together, one crate's `std` would be every crate's.
for crate in fugue-kernel fugue-module fugue-tonal fugue-pattern fugue-stdlib; do
  cargo test -q -p "$crate" --no-default-features
done
cargo test -q -p fugue-eval --no-default-features --features hot-swap
