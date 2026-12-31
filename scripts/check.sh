#!/usr/bin/env bash
# The checks, in groups. `.github/workflows/check.yml` runs one group to a job, and
# this is how to run the same thing here.
#
#   scripts/check.sh test      lint, every crate's tests, the line count, and the
#                              golden notice
#   scripts/check.sh board     the engine and the compiler build without `std`, and
#                              the C interface's tests
#   scripts/check.sh sound     K-Golden and K-RT
#   scripts/check.sh web       K-WASM-Parity with the sessions, then the page in Chromium
#   scripts/check.sh oracle    K-Oracle (needs Faust)
#   scripts/check.sh listen    renders of each piece whose golden row moved, before and after
#   scripts/check.sh all       test, board, sound, web and oracle
#
# Every step of a group runs even after one fails. The table at the end has each
# step's result and seconds; the exit is 0 only if all passed.
#
# The golden notice, `atomics`, `listen` and `oracle-needed` compare with the branch
# a pull request is into: CHECK_BASE, or origin/main. Without that commit here the
# first three fail, and `oracle-needed` says true.
#
# Bash 3.2 compatible (macOS).

set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

BASE="${CHECK_BASE:-origin/main}"
MANIFEST=scripts/k-gates/golden-renders.txt
NAMES=()
RESULTS=()
TOOK=()
bad=0

step() {
  local name="$1" start
  shift
  echo "════ $name ════"
  start=$(date +%s)
  if "$@"; then RESULTS+=("pass"); else RESULTS+=("FAIL"); bad=$((bad + 1)); fi
  NAMES+=("$name")
  TOOK+=("$(( $(date +%s) - start ))")
  echo
}

have_base() { git rev-parse --verify --quiet "$BASE^{commit}" >/dev/null; }

# Says what is compared. A check that needs the base fails without it: skipped is not passed.
need_base() {
  if ! have_base; then
    echo "no commit $BASE here to compare with, so nothing was checked: fetch it, or set CHECK_BASE to a commit"
    return 1
  fi
  echo "compared with $BASE ($(git rev-parse --short "$BASE^{commit}")): $(git rev-list --count "$BASE..HEAD") commits, $(git diff --name-only "$BASE...HEAD" | wc -l | tr -d ' ') files"
}

# The pieces whose golden row is new or changed since the base.
moved() { git diff -U0 "$BASE...HEAD" -- "$MANIFEST" | sed -n 's/^+[0-9a-f]\{64\}  //p'; }

# A golden moves only with a line in the changelog saying what changed the sound.
golden_notice() {
  need_base || return 1
  local n
  n=$(moved | wc -l | tr -d ' ')
  if [[ "$n" == 0 ]]; then echo "no golden row moved"; return 0; fi
  echo "$n golden rows moved:"
  moved | sed 's/^/  /'
  if git diff --quiet "$BASE...HEAD" -- docs/CHANGELOG.md; then
    echo "and docs/CHANGELOG.md did not change. Say there what changed the sound."
    return 1
  fi
  echo "docs/CHANGELOG.md changed with them."
}

# Whether what the Faust oracle checks has changed since the base.
oracle_needed() {
  have_base || return 0
  ! git diff --quiet "$BASE...HEAD" -- crates/fugue-kernel crates/fugue-stdlib \
      crates/fugue-eval crates/fugue-validate crates/fugue-compiler/library/functions.txt
}

# A relaxed atomic added where the audio thread runs says why that is enough, in
# a `// Ordering rationale:` comment beside it.
atomics() {
  local f bad=0
  need_base || return 1
  for f in $(git diff --name-only "$BASE...HEAD" -- crates/fugue-eval host/native crates/fugue-stdlib); do
    git diff -U0 "$BASE...HEAD" -- "$f" | grep -E '^\+[^+]' | grep -q 'Ordering::Relaxed' || continue
    git diff -U3 "$BASE...HEAD" -- "$f" | grep -qE '//.*Ordering rationale:' && continue
    echo "$f: a new Ordering::Relaxed with no \`// Ordering rationale:\` beside it"
    bad=1
  done
  return "$bad"
}

page() {
  local port pid ok=0
  (cd tests/playground && npm ci --silent) || return 1
  port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("", 0)); print(s.getsockname()[1])')
  python3 -m http.server --directory host/web/static "$port" >/dev/null 2>&1 &
  pid=$!
  curl --retry 20 --retry-connrefused --retry-delay 1 -sSf -o /dev/null "http://localhost:$port/" || ok=1
  if (( ok == 0 )); then
    (cd tests/playground && PLAYGROUND_URL="http://localhost:$port" \
      npx playwright test --reporter=list --project=chromium boot audio site hot-swap learn) || ok=1
  fi
  kill "$pid" 2>/dev/null
  return "$ok"
}

# Into LISTEN_OUT (target/listen): `after/` from this tree's player and `before/`
# from the base's, for up to LISTEN_MAX (20) pieces whose golden row moved.
listen() {
  local out="${LISTEN_OUT:-target/listen}" max="${LISTEN_MAX:-20}" root tmp base n
  root=$(pwd)
  rm -rf "$out"
  mkdir -p "$out/before" "$out/after"
  need_base | tee "$out/moved.txt" || return 1
  n=$(moved | wc -l | tr -d ' ')
  if [[ "$n" == 0 ]]; then echo "no golden row moved" | tee "$out/moved.txt"; return 0; fi
  tmp=$(mktemp -d -t fugue-listen.XXXXXX)
  base="$tmp/base"
  git worktree add --detach --quiet "$base" "$(git merge-base "$BASE" HEAD)" || return 1
  python3 scripts/k-gates/stimulus.py "$tmp/stimulus.wav"
  cargo build --release --quiet -p fugue-host --bin fugue-play || return 1
  (cd "$base" && CARGO_TARGET_DIR="$root/target/base" \
    cargo build --release --quiet -p fugue-host --bin fugue-play) \
    || echo "the base's player did not build: no before files"
  echo "$n golden rows moved; rendering the first $max, 4 s each" | tee "$out/moved.txt"
  moved | head -n "$max" | while read -r f; do
    name=$(echo "${f%.fugue}" | tr '/' '-').wav
    render "$root/target/release/fugue-play" "$root/$f" "$out/after/$name" "$tmp/stimulus.wav" || rm -f "$out/after/$name"
    if [[ -f "$base/$f" && -x "$root/target/base/release/fugue-play" ]]; then
      render "$root/target/base/release/fugue-play" "$base/$f" "$out/before/$name" "$tmp/stimulus.wav" || rm -f "$out/before/$name"
    fi
    echo "  $f  after: $([[ -f "$out/after/$name" ]] && echo yes || echo no)  before: $([[ -f "$out/before/$name" ]] && echo yes || echo no)" | tee -a "$out/moved.txt"
  done
  git worktree remove --force "$base"
  rm -rf "$tmp"
}

# As K-Golden renders: the stimulus into the piece, or none if it takes no input.
render() {
  "$1" "$2" --render "$3" --duration 4s --input-file "$4" >/dev/null 2>&1 \
    || "$1" "$2" --render "$3" --duration 4s >/dev/null 2>&1
}

group() {
  case "$1" in
    test)
      step K-LOC bash scripts/k-gates/K-LOC.sh
      step golden-notice golden_notice
      step atomics atomics
      step lint cargo clippy --workspace --all-targets --no-deps -- -D warnings
      # The Faust oracles are `oracle`'s: without Faust they would print SKIPPED and pass.
      step tests cargo test --workspace --exclude fugue-validate --exclude fugue-c --no-fail-fast
      step docs cargo test -p fugue-validate --lib --bins --test manifest_coverage
      ;;
    board)
      step no-std bash scripts/no-std.sh
      step board-size bash scripts/board-size.sh
      # Builds the C library and a C program against it: two minutes, most of them cargo's.
      step C cargo test -p fugue-c
      ;;
    sound)
      step K-Golden bash scripts/k-gates/K-Golden.sh
      step K-RT bash scripts/k-gates/K-RT.sh
      ;;
    web)
      step K-WASM-Parity bash scripts/k-gates/K-WASM-Parity.sh
      step page page
      ;;
    oracle) step K-Oracle bash scripts/k-gates/K-Oracle.sh ;;
    listen) step listen listen ;;
    all) for g in test board sound web oracle; do group "$g"; done ;;
    *) echo "unknown group: $1 (see the top of $0)" >&2; exit 2 ;;
  esac
}

if [[ "${1:-}" == oracle-needed ]]; then
  if oracle_needed; then echo true; else echo false; fi
  exit 0
fi
[[ $# -gt 0 ]] || { sed -n '2,22p' "$0"; exit 2; }
for g in "$@"; do group "$g"; done

table() {
  printf "%-15s %-7s %s\n" "step" "result" "seconds"
  for i in "${!NAMES[@]}"; do
    printf "%-15s %-7s %s\n" "${NAMES[$i]}" "${RESULTS[$i]}" "${TOOK[$i]}"
  done
}
echo "════════════════════════════════"
table
echo "at $(git rev-parse --short HEAD), $(rustc --version)"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  { echo '```'; table; [[ -f "${LISTEN_OUT:-target/listen}/moved.txt" ]] && cat "${LISTEN_OUT:-target/listen}/moved.txt"; echo '```'; } >> "$GITHUB_STEP_SUMMARY"
fi
(( bad == 0 ))
