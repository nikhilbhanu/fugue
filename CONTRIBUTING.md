# Contributing

Thanks for looking. fugue is a hobby project, so this page is short.

## What to send

Bug fixes, clearer error messages, documentation, examples and tests are very
welcome. For new syntax, a new stage or a new pattern transform, open an issue
first, with a patch that shows what you could not write; [`docs/SPEC.md`](docs/SPEC.md#9-what-is-not-here) lists what is
deliberately out and what might come later.

## Build and test

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
```

Linux needs `libasound2-dev` for the native player. The Faust comparisons
(`crates/fugue-validate`) need Faust, libsndfile and lame
(`brew install faust libsndfile lame`); without them those tests print
SKIPPED and pass, so a green run without Faust says nothing about them. The
web demo's build and its browser tests are in the [README](README.md#quick-start).

The release gates are the Faust oracle, real-time
safety under RealtimeSanitizer, browser/native parity, the
render hashes of every example at any block size, and a cap on the engine's lines. Each has its script,
`scripts/k-gates/<gate>.sh`. `scripts/no-std.sh` builds the engine without an operating system, and
`scripts/board-size.sh` caps its bytes on a board. There are no git hooks.

## Style

- **`.fugue` files are formatted**, and so are the patches in the docs and the
  sessions. `cargo run --release -p fugue-host --bin fugue-play --
  --fmt <file>…` does it (`--check` only names the files that are not).
- **Do not run `cargo fmt`.** There is no `rustfmt.toml`, the tree is not
  rustfmt-clean, and nothing checks Rust formatting; a format pass would rewrite
  thousands of lines and bury the real change. Match the style of the code
  around your edit.
- No `unsafe` in `fugue-kernel`, `fugue-compiler`, `fugue-module`, `fugue-stdlib` or
  `fugue-eval` (the compiler refuses it).
- Transcendental maths on the audio path (`sin`, `tan`, `tanh`, `exp`, `pow`,
  …) goes through `fugue_kernel::math`, never `x.sin()` or `x.powi(n)`: the
  std methods call the platform's maths library, which differs in the last
  bit between macOS, Linux, Windows and WebAssembly, and the browser would no
  longer play the same samples as the native player. `cargo clippy` refuses
  them (`clippy.toml`).
- Nothing on the audio thread may allocate, lock or make a system call. Wrap
  a new audio callback in `fugue_host::rt_effect::rt_audio_callback` and run
  `RTSAN_ENABLE=1 cargo test --release -p fugue-host --test rtsan_smoke`.
- Comments say what is true now. No version numbers or milestone names in
  docs or comments; `docs/CHANGELOG.md` is the only place for versions. A
  number in a comment says how it was measured.

## Checking live behaviour without a browser

A **session** (`tests/sessions/*.session`) is a timeline: play, turn a knob,
swap in an edit, hold a key, and say what should be so.
`tests/sessions/run.sh [file…]` plays them on the native engine and on the
wasm bundle in Node, and compares everything the two say; K-WASM-Parity runs
it. While working on the engine, the native half alone takes seconds:
`cargo run --release -p fugue-wasm --example session -- [--trace] <file…>`
(`--trace` prints every observation).

```text
source a                        # or: source a path/to/file.fugue
| process v(note, gate) { out = saw(note) * ar(5ms, 300ms, gate) * 0.5 }
| "c3 ~ e3 ~" -> v -> out
edit b a 0.5 => 0.25            # `a` with one thing replaced; `|` lines add to it
start a
twin b                          # a second engine that takes everything but the swaps
play 20000                      # samples; 6b is 6 blocks of 128, 1.5c cycles; `to 2c` is absolute
swap b                          # `swap b fade`: the old engine plays one block more, as on the page
expect structural = 1           # every node carried
play 1c
expect same                     # bit for bit the twin's audio
expect step v.note = c3
```

- **Do:** `knob v.cut 0.5`, `gain v 0.5`, `mute|solo v on|off`,
  `arm v [only]|off`, `note 60 on|off`, `notes off`, `midi 37 90 3c 7f` (a MIDI
  message, in hex, so many samples on; it plays the first process that takes keys,
  and controllers from 0 up turn its knobs), `input <seed>|off`
  (noise in ±0.5 on `live`), `limit` (what plays from here also goes through the page's
  limiter), `refuse b <text of the message>`,
  `refuse-knob v.cut 0.5 <text of the message>`, `seek <time>`.
- **Expect** `=`, `>`, `<` or `~ <value> <tolerance>` of: `knob v.cut`,
  `peak|rms v` or `out`, `keys v` (the keyboard has it), `playhead`, `cycle`,
  `structural`, `live` (the file takes an input), `heard` (a line sends to `out`), and of the last `play` `last` (sample), `loudest`, `hash`,
  and after a `limit` `speakers` (the peak it let out) and `reduction` (dB).
  Also `same`, `differs`, `step <route> = <text>` (`~` for none) and `onsets
  <route>` (the audio moves on its steps' samples and nowhere else).
- `blocks 128 32 1` plays the file at each size and wants the same of all.
  `broken expect …` is a known failure, and fails once it holds.
- `run.sh` also runs `tests/sessions/page.test.mjs` (`node --test`): what the page
  lights and when, the inline knobs, the WAV bounce's limiter, and what ⇧⌥F does
  to the editor. Then `worklet.test.mjs`: that `processor.js` frees every engine
  it makes, the size of wasm memory, and that a song or an edit is built between blocks. `edit_cost.mjs`, by hand, has the milliseconds.
- Break the engine on purpose and see the session fail before you trust it.

## Changing how something sounds

- A change that moves an example's render must update its hash in
  `scripts/k-gates/golden-renders.txt` (`K-Golden.sh --refresh`) and add a line to the Unreleased
  section of [`docs/CHANGELOG.md`](docs/CHANGELOG.md) naming the files that
  moved and why. A hash that moves when you did not mean to change the sound is
  a bug in the change.
- Do not loosen an oracle threshold or change an oracle's test signal to make
  a test pass. A deliberate difference from Faust or Tidal is a row in
  [`docs/DIVERGENCES.md`](docs/DIVERGENCES.md).
- A new test should be shown to fail first, on the old code or on a
  deliberately broken twin.
- [`CLAUDE.md`](CLAUDE.md) has the full set of rules (V1 to V9) used when
  working on the DSP.

## Adding an example

Put a `.fugue` file in the matching folder of `examples/` and add a line for
it to [`examples/README.md`](examples/README.md). Start the file with a comment
saying what it is and which knobs matter. Every file there is compiled,
rendered and checked for sound by `host/native/tests/loose_examples.rs`,
and needs a render hash: run `scripts/k-gates/K-Golden.sh --refresh` and
check that the diff of `scripts/k-gates/golden-renders.txt` touches only
your file's line.

A header may credit the person or paper an idea comes from, and each such credit is
also a row in [`NOTICE.md`](NOTICE.md). A product, brand or artist name used as a label,
or to describe a sound, is not used. The name a published design goes by (a Moog ladder, a
Butterworth filter) is fine.

## Crediting what you followed

If you followed someone's work (a paper, a circuit, code, a recording, a table of
numbers), add a row to [`NOTICE.md`](NOTICE.md) in the same commit: who, what, where, its
licence, and whether you copied, translated, fitted or only read it. If you do not know
where a number came from, say so there. Your own work is credited by your name on your
commits, and you may add yourself to [`CREDITS.md`](CREDITS.md) in the same change.

## Docs

`docs/CHEATSHEET.md` is partly generated: edit the prose around the
`<!-- docgen:… -->` markers, never inside them, and regenerate with
`cargo run -p fugue-validate --bin fugue-docgen -- write`. Every
```` ```fugue ```` block in the Markdown docs must be a whole patch that
compiles (`crates/fugue-compiler/tests/doc_blocks.rs` checks); fence fragments as
```` ```text ````. `docs/DESIGN.md`'s section numbers are cited from code
comments, so never renumber them.

## Running a patch

`cargo run --release -p fugue-host --bin fugue-play -- examples/songs/undertow.fugue`, with `--render out.wav`,
`--check`, `--fmt`, `--compile`, `--fits` or `--midi`; `--help` has the rest.

## Snapshot tests

`cargo-insta` is not assumed. Accept pending snapshots with `INSTA_UPDATE=always cargo test --workspace`
(other values: `auto`, `new`, `no`).

## Faust oracle on macOS

The harness puts `/opt/homebrew/opt/lame/lib` in front of `LIBRARY_PATH` itself. `FUGUE_REQUIRE_FAUST=1` turns
SKIPPED into a failure, as the K-Oracle gate does. Stages with no oracle are listed, with the reason, in
`crates/fugue-validate/tests/manifest_coverage.rs`.

## Tidal pattern oracle

`fugue-pattern` implements TidalCycles' pattern model, and `crates/fugue-pattern/tests/oracle_tidal.rs` holds it
rational-exact against traces frozen in `tests/goldens/pattern_tidal.txt`, made once with TidalCycles 1.9.5, so tests
need no Haskell. To regenerate when the corpus changes (GHC and the `tidal` package):

```sh
(cd crates/fugue-pattern/oracle/tidal && cabal build)
TIDAL_ORACLE_BIN=$(cd crates/fugue-pattern/oracle/tidal && cabal list-bin tidal-oracle) \
  cargo test -p fugue-pattern --test oracle_tidal -- --ignored generate_goldens
```

## Choosing a test signal

A check must be shown to fail on a known-bad twin. Two stimuli that hide a fault:
a delay step of a whole number of probe cycles reads clean, and so does a gain step at a zero crossing.

## Licence

fugue is licensed under GPL-3.0-only. By sending a contribution you agree
that it is licensed under GPL-3.0-or-later, which lets the project keep it under version 3
and move with it to a later version one day, and you certify the
[Developer Certificate of Origin](https://developercertificate.org/): that you
wrote it or otherwise have the right to submit it under this licence. Add a
`Signed-off-by:` line to your commits (`git commit -s`). Dependencies must be
compatible with the GPL.
