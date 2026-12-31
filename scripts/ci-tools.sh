#!/usr/bin/env bash
# What a group of `scripts/check.sh` needs on a GitHub Linux runner, beyond Rust.
# Usage: scripts/ci-tools.sh <group>

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

apt() { sudo apt-get update -qq && sudo apt-get install -y -qq --no-install-recommends "$@"; }

case "$1" in
  test)
    apt libasound2-dev
    rustup component add clippy
    ;;
  board)
    apt libasound2-dev
    rustup target add thumbv7em-none-eabihf thumbv8m.main-none-eabihf
    ;;
  sound|listen)
    apt libasound2-dev
    ;;
  web)
    apt libasound2-dev
    rustup target add wasm32-unknown-unknown
    # The ready-built wasm-bindgen, at the version of the crate in Cargo.lock.
    v=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/"/, "", $3); print $3; exit }' Cargo.lock)
    curl -sSfL "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$v/wasm-bindgen-$v-x86_64-unknown-linux-musl.tar.gz" \
      | tar -xz -C "$RUNNER_TEMP"
    echo "$RUNNER_TEMP/wasm-bindgen-$v-x86_64-unknown-linux-musl" >> "$GITHUB_PATH"
    curl -sSfL https://github.com/WebAssembly/binaryen/releases/download/version_130/binaryen-version_130-x86_64-linux.tar.gz \
      | tar -xz -C "$RUNNER_TEMP"
    echo "$RUNNER_TEMP/binaryen-version_130/bin" >> "$GITHUB_PATH"
    (cd tests/playground && npm ci --silent && npx playwright install --with-deps chromium)
    ;;
  oracle)
    # Faust at the version the references were measured against, built once and kept
    # by the workflow's cache: with Ubuntu's own, older, three tests of delays and a
    # reverb fall short.
    apt libasound2-dev libsndfile1-dev libmp3lame-dev libmicrohttpd-dev g++ cmake
    FAUST="$HOME/faust-$FAUST_VERSION"
    if [[ ! -x "$FAUST/bin/faust" ]]; then
      git clone --quiet --depth 1 --branch "$FAUST_VERSION" --recurse-submodules --shallow-submodules \
        https://github.com/grame-cncm/faust.git "$RUNNER_TEMP/faust"
      make -C "$RUNNER_TEMP/faust" -j4 >/dev/null
      make -C "$RUNNER_TEMP/faust" install PREFIX="$FAUST" >/dev/null
    fi
    echo "$FAUST/bin" >> "$GITHUB_PATH"
    "$FAUST/bin/faust" --version | head -1
    ;;
  *) echo "unknown group: $1" >&2; exit 2 ;;
esac
