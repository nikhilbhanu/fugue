#!/usr/bin/env bash
# Play sessions on the native engine and on the wasm bundle, and compare the
# two traces line for line. Then the page's own logic (page.test.mjs) and what
# the audio thread pays for engines (worklet.test.mjs).
#
# Usage: tests/sessions/run.sh [--no-build] [file.session…]   (default: all)
#
# --no-build takes the bundle in host/web/static as it is.

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

if [[ "${1:-}" == --no-build ]]; then shift; else
  echo "sessions: building the wasm bundle…"
  bash host/web/build.sh --release >/dev/null
fi
cargo build --release --quiet -p fugue-wasm --example session
[[ $# -gt 0 ]] || set -- tests/sessions/*.session

tmp=$(mktemp -d -t fugue-sessions.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
bad=0
echo "sessions: native"
./target/release/examples/session --trace "$@" > "$tmp/native" || bad=1
echo "sessions: wasm"
node tests/sessions/run.mjs --trace "$@" > "$tmp/wasm" || bad=1
if ! cmp -s "$tmp/native" "$tmp/wasm"; then
  bad=1
  # `|| true`: `diff` says 1 when it finds what it is asked for.
  echo "FAIL the wasm trace is not the native one; the first differences (< native, > wasm):" >&2
  { diff "$tmp/native" "$tmp/wasm" || true; } | sed -n 1,8p | cut -c1-400 >&2
fi
# One after the other: worklet.test.mjs times builds.
for t in page worklet; do
  node --test "tests/sessions/$t.test.mjs" > "$tmp/$t" || { bad=1; cat "$tmp/$t" >&2; }
done
(( bad == 0 )) && echo "sessions: all $# pass, and $(wc -l < "$tmp/native" | tr -d ' ') trace lines are identical"
exit "$bad"
