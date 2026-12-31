#!/usr/bin/env bash
# K-RT: every example and library item plays under rtsan with no
# `RealtimeSanitizer:` violation. See CLAUDE.md N4.
#
# Implementation: runs the rtsan smoke test
# (`host/native/tests/rtsan_smoke.rs`) and the host's own unit tests with
# RTSAN_ENABLE=1 so the runtime interceptor library compiles in. The unit tests
# are there for what is private to the host: the recording's push in the callback. The test plays each of them, and
# patches of its own, inside `fugue_host::rt_effect::rt_audio_callback`;
# any alloc/lock/syscall on the audio thread aborts with exit 134
# (SIGABRT) and a `RealtimeSanitizer:` tag in stderr. One test there is the
# gate's own proof: a child process allocates in the callback and must die, so
# a build without the sanitizer turns this red.
#
# macOS rtsan-standalone-sys note: the runtime dylib's rpath isn't
# embedded; if test execution fails with a dylib-not-found error, set
# DYLD_LIBRARY_PATH to the prebuilt-lib path (the build script for
# rtsan-standalone-sys produces it under target/release/build/).

set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

# Locate the rtsan runtime dylib on macOS so we can preload it if needed. The
# build makes it, so it comes first.
RTSAN_ENABLE=1 cargo test --release -p fugue-host --lib --test rtsan_smoke --no-run
if [[ "$(uname -s)" == "Darwin" ]]; then
  rtsan_dir=$(find target -name libclang_rt.rtsan_osx_dynamic.dylib \
    -print -quit 2>/dev/null | xargs -I{} dirname {} 2>/dev/null || true)
  if [[ -n "${rtsan_dir:-}" ]]; then
    export DYLD_LIBRARY_PATH="${rtsan_dir}:${DYLD_LIBRARY_PATH:-}"
  fi
fi

RTSAN_ENABLE=1 cargo test --release -p fugue-host --lib --test rtsan_smoke -- --nocapture
