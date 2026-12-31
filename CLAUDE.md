# Notes for Claude

fugue is a live-coded music language in Rust; one engine runs natively, in the browser and on microcontrollers.

## Principles
1. **Correctness first; speed never overrides it.** Stages match a Faust reference (100 dB SNR, 120 dB declared-LTI, under 0.1 dB in audible magnitude).
2. **The patch text is the whole truth.** Nothing happens that the text does not say: no implicit default, no processing the reader cannot see.
3. **`Module` is the value.** `.fugue` is the surface and `fugue_module::Module` the contract; the AST lowers straight to it. `fugue-eval` is the one engine.
4. **The kernel stays small** (`crates/fugue-kernel`); speed work goes to sibling crates. The stdlib has one sample type, `f32`, and nothing is
   generic over it; fitting goes through forward renders, not through the stages.
5. **Gates hold releases:** K-Oracle, K-RT, K-WASM-Parity, K-Golden, K-LOC (a cap on the engine's lines) and the board analysis, which holds
   the engine's size on a board (its speed there is measured, and not yet a gate). Fix a failing gate, or amend it and record why.
6. **Every release ends in a playable demo** (`undertow` is the flagship). Work no demo motivates is probably scope creep.
7. **Subtract more than you add.** Look for what a feature replaces; growth pairs with a row in `docs/SPEC.md` §9 moving something out. Nothing "in case".
8. **A transitional surface never gets a second user.** If the better surface is already designed, go straight to it.

## Real-time rules
- **N4.** The audio thread never allocates, locks, makes a system call or panics: a fault is refused at build, or plays silence. The browser
  is the exception: it builds an engine, plans the swap and drops the old engine there, between blocks (`docs/DESIGN.md`, "In the browser"). rtsan sees
  only what a test drives, so someone who did not write audio-thread code reads it before it merges.
- **N8.** A patch pays nothing for what it does not use: a feature's cost falls only on the patches that use it.
- **N9.** What is summed for minutes (a clock, a position, `phasor`'s phase) is a whole number that wraps, because a float sum drifts.
  The oscillators sum in floats, as Faust's do.
- **N5.** Transcendentals on the audio path come from `fugue_kernel::math` (short `f32` formulas), so every platform renders the same bits.
  No lookup tables by default (N2): they risk the oracle.
- **N6.** No new `f64` in the sample loop without a stated reason: a single-precision chip does it in software, many times slower.
- **N7.** The engine runs without an OS (`docs/DESIGN.md` §22): `core::`/`alloc::`, not `std::`; no global state in a stage; a buffer of 1 KB or
  more goes on the heap through `registry::boxed`, which can refuse. `fugue-eval` never depends on the compiler crate `fugue-compiler`.
- **N1, P1.** No `unsafe` in the engine or compiler (a trick that needs it goes in an opt-in sibling crate). Runtime-sized ring buffers are a
  power of two with a mask.

## Verification (agents optimise the metric they are handed)
- **V1.** The author does not grade itself: a DSP change does not pick its own test signal or loosen a threshold. Stimuli, thresholds and goldens move
  only with provenance (a line in `CHANGELOG.md` or `DIVERGENCES.md` saying what changed).
- **V2.** Show a new test failing on a known-bad twin first, and check that the stimulus can see the fault.
- **V3.** A number in a comment names its measurement, or goes. Do not audit a comment; measure the signal.
- **V4.** Skipped is not passed. Without Faust the oracle tests print SKIPPED and pass; report SKIPPED and the missing tool.
- **V5.** A failed measurement is a defect, a logged trade-off or unresolved. "Subtle" and "musical" are verdicts for the listener, not the author.
- **V6.** Matching Faust is not alias-free: a nonlinear block, measured alone, also needs `alias.worst_db` of 60 or more.
- **V7.** An unsmoothed param on a gain or coefficient clicks: `click.worst_dbc` must be null. `over_db` near 0 hid the probe; rerun with drive off.
- **V8.** Level-match before judging by ear. `--render` is the played level, before the limiter that only the web page and `fugue-play` have.
- **V9.** While work is in progress, run the fast checks your change touches. The whole suite runs once, by whoever merges, so that everything
  that broke is found together and nobody waits on tests unrelated to their change.

## References and records
- TidalCycles is canonical for patterns (held exactly, by frozen traces) and for note, scale and chord names.
- A deliberate difference from Faust or Tidal is a row in `docs/DIVERGENCES.md`.
- Docs and comments carry no version or milestone names; say what is true now. `docs/CHANGELOG.md` is the only version record.
- A comment says why, briefly, where the code cannot. One that restates the code or tells its history goes: a stale comment misleads, which is
  worse than none.
- Every ```` ```fugue ```` block in a doc is compiled by a test, so write only fugue that compiles.
- `docs/DESIGN.md` section numbers are cited from code, so never renumber them.
- Pre-alpha: nothing is held still. GPL-3.0-only, so dependencies must be compatible.

## Working here
- `scripts/k-gates/<gate>.sh` runs one gate; `scripts/no-std.sh` and `scripts/board-size.sh` are the checks for boards.
  Accept snapshots with `INSTA_UPDATE=always cargo test --workspace`.
- Do not run `cargo fmt`: the tree is not rustfmt-formatted. `.fugue` files are formatted with `fugue-play --fmt`.
- Hear a patch: `cargo run --release -p fugue-host --bin fugue-play -- <file.fugue>`.
- Read first: `docs/PERFORMANCE.md` before speed work (it holds N2, N3, P2, P3, F1 and F4),
  `docs/CHEATSHEET.md` before writing `.fugue`. Its tables are generated, so change their source, not the table.
