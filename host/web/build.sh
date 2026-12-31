#!/usr/bin/env bash
# Build the web demo into host/web/static/: the wasm engine,
# its JS bindings, the text for language models, and the songs the pages fetch. Run from
# anywhere; the script works from the workspace root.
#
# Usage:
#   host/web/build.sh [--release | --debug]
#
# --release (the default) is the deployed build; --debug skips optimisation
# for a faster build while working on the JS.
#
# Needs: cargo with the wasm32-unknown-unknown target, and wasm-bindgen-cli
# at the exact version of the wasm-bindgen crate in Cargo.lock (the two must
# match or the bindings fail at runtime). Optional: wasm-opt (binaryen).
# The script stops with the install command when something is missing.

set -euo pipefail
export LC_ALL=C  # a fixed glob order: the manifests come out the same everywhere

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORKSPACE_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
cd "$WORKSPACE_ROOT"

PROFILE="release"
for arg in "$@"; do
  case "$arg" in
    --release) PROFILE="release" ;;
    --debug)   PROFILE="debug" ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
    *) echo "unknown arg: $arg" >&2; exit 1 ;;
  esac
done

fail() { echo "error: $1" >&2; [[ $# -gt 1 ]] && echo "       $2" >&2; exit 1; }

# ── Tools ─────────────────────────────────────────────────────────────────
command -v cargo >/dev/null 2>&1 || fail "cargo not found" "install Rust: https://rustup.rs"
rustup target list --installed 2>/dev/null | grep -qx wasm32-unknown-unknown \
  || fail "the wasm32-unknown-unknown target is not installed" "rustup target add wasm32-unknown-unknown"
BINDGEN_WANT="$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/"/, "", $3); print $3; exit }' Cargo.lock)"
[[ -n "$BINDGEN_WANT" ]] || fail "could not read the wasm-bindgen version from Cargo.lock"
command -v wasm-bindgen >/dev/null 2>&1 \
  || fail "wasm-bindgen not found" "cargo install wasm-bindgen-cli --version $BINDGEN_WANT --locked"
BINDGEN_HAVE="$(wasm-bindgen --version | awk '{ print $2 }')"
[[ "$BINDGEN_HAVE" == "$BINDGEN_WANT" ]] \
  || fail "wasm-bindgen $BINDGEN_HAVE is installed; Cargo.lock needs $BINDGEN_WANT" \
          "cargo install wasm-bindgen-cli --version $BINDGEN_WANT --locked --force"

OUT_DIR="host/web/static"

# ── Reference tables ──────────────────────────────────────────────────────
# static/cheatsheet.html's stage, transform, chord and scale tables are
# generated from the compiler; rewrite them (a no-op when current; it keeps
# docs/CHEATSHEET.md in step too).
echo "regenerating the reference tables (static/cheatsheet.html, docs/CHEATSHEET.md)…"
cargo run -q --locked -p fugue-validate --bin fugue-docgen -- write

# The tables of the writing-fugue skill, and what the Copy as Markdown button copies.
host/web/llm.sh

# ── Engine ────────────────────────────────────────────────────────────────
# The old bindings go first, so a failed step cannot leave a stale engine
# beside the new pages.
rm -f "$OUT_DIR"/fugue_wasm.js "$OUT_DIR"/fugue_wasm.d.ts \
      "$OUT_DIR"/fugue_wasm_bg.wasm "$OUT_DIR"/fugue_wasm_bg.wasm.d.ts
BUILD_FLAGS=(--locked)
[[ "$PROFILE" == "release" ]] && BUILD_FLAGS+=(--release)
echo "building fugue-wasm ($PROFILE) for wasm32-unknown-unknown…"
cargo build "${BUILD_FLAGS[@]}" -p fugue-wasm --target wasm32-unknown-unknown
WASM="target/wasm32-unknown-unknown/$PROFILE/fugue_wasm.wasm"
[[ -f "$WASM" ]] || fail "expected wasm artefact missing: $WASM"

echo "generating the JS bindings into $OUT_DIR/…"
wasm-bindgen "$WASM" --out-dir "$OUT_DIR" --target web

# wasm-bindgen runs no optimiser. `wasm-opt -O3` keeps every render
# bit-identical and makes the module smaller and faster (measured: 2–9 %
# faster renders in node, about a fifth smaller on disk). Release only.
BG_WASM="$OUT_DIR/fugue_wasm_bg.wasm"
if [[ "$PROFILE" == "release" ]]; then
  if command -v wasm-opt >/dev/null 2>&1; then
    echo "optimising $BG_WASM with wasm-opt -O3…"
    wasm-opt -O3 "$BG_WASM" -o "$BG_WASM"
  else
    echo "note: wasm-opt not found; the engine ships unoptimised (brew install binaryen)" >&2
  fi
fi

# ── Songs ─────────────────────────────────────────────────────────────────
# A browser cannot list a directory, so the songs are copied with an
# index.json manifest the page fetches first. patches/ is generated and
# git-ignored, like the bindings.
PATCHES_DST="$OUT_DIR/patches"
rm -rf "$PATCHES_DST"
mkdir -p "$PATCHES_DST"

# The songs the Playground lists, in this order; the first opens on page load.
SONGS=(songs/{undertow,scratch-jam,funk-break,batteries,evenshift,slipstream,stillwater} guitar/play-along live/sing)
# AUDITION=1 lists every other example after them, to hear them all on the page: each under its folder's
# name and its own (sketches/krell.fugue is sketches.krell.fugue), since two folders may hold one name.
listed=${#SONGS[@]}
if [[ -n "${AUDITION:-}" ]]; then
  while IFS= read -r f; do
    f="${f#examples/}"; f="${f%.fugue}"
    [[ " ${SONGS[*]:0:listed} " == *" $f "* ]] || SONGS+=("$f")
  done < <(find examples -name '*.fugue' | LC_ALL=C sort)
fi
names=()
for i in "${!SONGS[@]}"; do
  s="${SONGS[$i]}"
  src="examples/$s.fugue"
  [[ -f "$src" ]] || fail "missing song: $src"
  dst="$(basename "$src")"
  (( i >= listed )) && dst="${s//\//.}.fugue"
  cp "$src" "$PATCHES_DST/$dst"
  names+=("\"$dst\"")
done
(IFS=,; echo "[${names[*]}]") > "$PATCHES_DST/index.json"

# The pieces of the first screen (static/reel.js) that are no songs of the list.
cp examples/sketches/{endless-stair,endless-accelerando}.fugue "$PATCHES_DST/"

echo "copied ${#SONGS[@]} songs into $PATCHES_DST/"

echo ""
echo "✓ build complete. Serve the static directory, for example:"
echo "  python3 -m http.server --directory $OUT_DIR 8765"
