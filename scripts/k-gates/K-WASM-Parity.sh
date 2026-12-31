#!/usr/bin/env bash
# K-WASM-Parity: the wasm engine the browser runs renders the same samples
# as the native engine, bit for bit.
#
# `tests/parity/parity.mjs` loads the playground's wasm-bindgen bundle in
# Node (the same wasm bytes the browser runs), renders each patch in
# 128-frame blocks as the AudioWorklet does, and compares it with
# `fugue-play --render`: every 32-bit sample must have the same bits.
# Patches with an audio input are fed the gates' stimulus
# (`scripts/k-gates/stimulus.py`) on both sides. Exactness holds because
# every transcendental on the audio path comes from `fugue_kernel::math`
# (`+ - * /` and moves of bits in `f32`, and the pure-Rust `libm` crate) on both targets.
#
# `tests/sessions/run.sh` then plays the live sessions (knob moves, hot swaps,
# keys, live input) on both engines and compares the audio and all the tap says
# (manifest, events, playhead, levels, knob values).
#
# The bundle is rebuilt on every run (`build.sh --release`, including
# `wasm-opt` when it is installed, as the deployed site is), so a stale
# bundle can never pass for the current source.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

# `<path>|<seconds>|<live input>` rows: three songs, the four
# drums with their knobs moving, every guitar rig, the conductor and
# `play-along` with the stimulus as their guitar, two tape patches, one of
# them with it too, and a plain synth voice.
PATCH_ROWS=(
  "examples/synths/filtered-saw.fugue|1.0|no"
  "examples/songs/undertow.fugue|4.0|no"
  "examples/songs/stillwater.fugue|4.0|no"
  "examples/songs/slipstream.fugue|4.0|no"
  "examples/songs/funk-break.fugue|4.0|no"
  "examples/live/slicer.fugue|2.0|yes"
  "examples/effects/grains.fugue|2.0|no"
)
for preset in crates/fugue-compiler/library/rig/*.fugue examples/guitar/{conductor,play-along}.fugue; do
  PATCH_ROWS+=("$preset|2.0|yes")
done

command -v node >/dev/null 2>&1 || { echo "K-WASM-Parity: node not on PATH (needs Node 22+)" >&2; exit 1; }

echo "K-WASM-Parity: building the wasm bundle…"
bash host/web/build.sh --release >/dev/null
cargo build --release --quiet -p fugue-host --bin fugue-play

tmp=$(mktemp -d -t fugue-k-wasm-parity.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
python3 scripts/k-gates/stimulus.py "$tmp/stimulus.wav"

failed=0
for row in "${PATCH_ROWS[@]}"; do
  IFS='|' read -r patch secs live <<< "$row"
  if [[ ! -f "$patch" ]]; then
    echo "  ✗  $patch: missing"
    failed=$((failed + 1))
    continue
  fi
  native="$tmp/$(basename "$patch" .fugue).wav"
  in_native=()
  in_wasm=()
  if [[ "$live" == yes ]]; then
    in_native=(--input-file "$tmp/stimulus.wav")
    in_wasm=(--input "$tmp/stimulus.wav")
  fi
  if ! ./target/release/fugue-play "$patch" --render "$native" --duration "${secs}s" \
       ${in_native[@]+"${in_native[@]}"} >/dev/null 2>&1; then
    echo "  ✗  $patch: native render failed"
    failed=$((failed + 1))
    continue
  fi
  node tests/parity/parity.mjs "$patch" "$native" --duration "$secs" \
    ${in_wasm[@]+"${in_wasm[@]}"} || failed=$((failed + 1))
done

bash tests/sessions/run.sh --no-build || failed=$((failed + 1))

if (( failed > 0 )); then
  echo "K-WASM-Parity: $failed comparison(s) differ from native"
  exit 1
fi
echo "K-WASM-Parity: all ${#PATCH_ROWS[@]} patches bit-identical to native, and the sessions agree"
