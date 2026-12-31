#!/usr/bin/env bash
# K-Golden: every .fugue under `examples/` and the library
# (`crates/fugue-compiler/library/`) renders byte-identically to its recorded golden hash.
#
# Each file is rendered for 4 s at 48 kHz with `fugue-play --render`, its
# audio input fed from `scripts/k-gates/stimulus.py` (a few decaying
# triangle notes, built without the platform maths library, so the same bytes on every machine). A patch with no audio input does not
# take it (fugue-play refuses an input file for such a patch, and the gate renders
# it without one). The sha256 of each render is compared with its row in
# `scripts/k-gates/golden-renders.txt`.
#
# The gate fails when:
#   - a render's hash differs from its row (a change moved the sound: audit
#     it, or, if the change is deliberate, refresh and say why in
#     docs/CHANGELOG.md);
#   - a render is silent (RMS below 1e-4, -80 dBFS) or holds a NaN or inf:
#     a hash of silence would pass every later change;
#   - a .fugue file has no row, or a row names a file that is gone;
#   - a render depends on the block size: `crates/fugue-eval/tests/block_exactness.rs`
#     renders every example at several block sizes, and the showcase songs under
#     a block size that changes every block, and requires the same samples.
#
# A render that repeats is what a matching row shows: the hash was written by
# another run. Every random source is seeded from the
# source text, and gates come from the in-engine scheduler, not the wall clock.
#
# Refresh (only with a CHANGELOG row naming which patches moved and why):
#   ./scripts/k-gates/K-Golden.sh --refresh

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

MANIFEST="scripts/k-gates/golden-renders.txt"
REFRESH=false
for arg in "$@"; do
  case "$arg" in
    --refresh) REFRESH=true ;;
    *) echo "K-Golden: unknown arg \`$arg\`" >&2; exit 2 ;;
  esac
done

cargo build --release --quiet -p fugue-host --bin fugue-play
PLAY=./target/release/fugue-play

tmpdir=$(mktemp -d -t fugue-k-golden.XXXXXX)
trap 'rm -rf "$tmpdir"' EXIT
STIM="$tmpdir/stimulus.wav"

python3 scripts/k-gates/stimulus.py "$STIM"

# "ok", "nonfinite" or "silent <rms>" for a 32-bit float WAV.
judge() {
  python3 - "$1" <<'PY'
import array, math, struct, sys
d = open(sys.argv[1], "rb").read()
i = 12
while i + 8 <= len(d):
    cid, n = d[i:i + 4], struct.unpack("<I", d[i + 4:i + 8])[0]
    if cid == b"data":
        a = array.array("f")
        a.frombytes(d[i + 8:i + 8 + n])
        if not all(map(math.isfinite, a)):
            print("nonfinite")
        else:
            rms = math.sqrt(sum(x * x for x in a) / max(len(a), 1))
            print("ok" if rms >= 1e-4 else f"silent {rms:.2e}")
        sys.exit(0)
    i += 8 + n + (n & 1)
print("nodata")
PY
}

# Render one file; print its hash, or a reason it has none.
render() {
  local f="$1" out="$tmpdir/render.wav" verdict
  local args=(--render "$out" --duration 4s)
  # Feed the stimulus to a patch with an audio input; one without refuses it.
  if ! "$PLAY" "$f" "${args[@]}" --input-file "$STIM" >/dev/null 2>"$tmpdir/err"; then
    if ! grep -q 'has no audio input' "$tmpdir/err" \
       || ! "$PLAY" "$f" "${args[@]}" >/dev/null 2>&1; then
      echo "render-failed"
      return
    fi
  fi
  verdict=$(judge "$out")
  if [[ "$verdict" != ok ]]; then
    echo "$verdict"
    return
  fi
  shasum -a 256 "$out" | awk '{print $1}'
}

files=$(find examples crates/fugue-compiler/library -name '*.fugue' -type f | LC_ALL=C sort)

if [[ "$REFRESH" == "true" ]]; then
  new="$tmpdir/manifest"
  : > "$new"
  bad=0
  for f in $files; do
    h=$(render "$f")
    if [[ ${#h} -ne 64 ]]; then
      echo "  ✗  $f: $h" >&2
      bad=$((bad + 1))
      continue
    fi
    printf '%s  %s\n' "$h" "$f" >> "$new"
  done
  if (( bad > 0 )); then
    echo "K-Golden: $bad file(s) cannot have a golden row; manifest not written" >&2
    exit 1
  fi
  mv "$new" "$MANIFEST"
  echo "K-Golden: wrote $(wc -l < "$MANIFEST" | tr -d ' ') rows"
  exit 0
fi

[[ -f "$MANIFEST" ]] || { echo "K-Golden: $MANIFEST missing (run with --refresh)" >&2; exit 1; }

ok=0
failed=0
for f in $files; do
  expected=$(awk -v p="$f" '$2 == p { print $1 }' "$MANIFEST")
  if [[ -z "$expected" ]]; then
    echo "  ✗  $f: no golden row"
    failed=$((failed + 1))
    continue
  fi
  h=$(render "$f")
  if [[ "$h" == "$expected" ]]; then
    ok=$((ok + 1))
  elif [[ ${#h} -eq 64 ]]; then
    echo "  ✗  $f: hash moved (expected $expected, got $h)"
    failed=$((failed + 1))
  else
    echo "  ✗  $f: $h"
    failed=$((failed + 1))
  fi
done

while read -r _ path; do
  [[ -z "$path" ]] && continue
  if [[ ! -f "$path" ]]; then
    echo "  ✗  $path: row for a file that is gone"
    failed=$((failed + 1))
  fi
done < "$MANIFEST"

if ! cargo test --release --quiet -p fugue-eval --test block_exactness >/dev/null 2>&1; then
  echo "  ✗  block_exactness: a render depends on the block size"
  failed=$((failed + 1))
fi

echo "K-Golden: $ok byte-identical, $failed failed"
(( failed == 0 ))
