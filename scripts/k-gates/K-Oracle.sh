#!/usr/bin/env bash
# K-Oracle: the stdlib stages match their Faust references at >= 100 dB SNR
# (general) / >= 120 dB (declared LTI), except where a docs/DIVERGENCES.md
# row measures a lower figure. See CLAUDE.md principle 1.
#
# Runs every `fugue-validate` test, the doc generator's too. The oracle
# tests render each reference through `faust2sndfile`; `FUGUE_REQUIRE_FAUST=1` turns a missing Faust
# into a failure instead of a skip. `tests/manifest_coverage.rs` lists which
# stages are checked and why the rest have no Faust reference.
#
# Needs Faust: `brew install faust libsndfile lame` on macOS, or the
# `faust libsndfile1-dev lame` packages on Debian/Ubuntu. The references were
# measured against Faust 2.85.5: Ubuntu's own is older, and with it three tests of
# delays and a reverb fall short (scripts/ci-tools.sh builds the right one).

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

if ! command -v faust2sndfile >/dev/null 2>&1; then
  echo "K-Oracle: faust2sndfile not on PATH (brew install faust libsndfile lame)" >&2
  exit 1
fi

FUGUE_REQUIRE_FAUST=1 cargo test -p fugue-validate --release --no-fail-fast -- --nocapture
