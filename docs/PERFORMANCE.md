# Performance and real-time rules in detail

Subordinate to correctness. Guides for new code, not mandates to refactor old code. `CLAUDE.md` holds the rules every
session needs; this file holds their detail and the ones that do not apply yet. Rule numbers are stable: code comments
and scripts cite them. (`DESIGN.md` §13 has its own P1 to P5, which are different rules; write "§13 P3" for those.)

## Detail of the active rules

- **P1.** Power-of-2 ring buffers with bitmask wrap for runtime-sized (`Vec`-backed) buffers.
- **N1.** No `unsafe` in the kernel, compiler, stdlib or engine (`forbid(unsafe_code)`). `unsafe` speed tricks live in opt-in sibling crates.
- **N4.** `rtsan` via `rtsan-standalone-rs`: wrap audio callbacks with `fugue_host::rt_effect::rt_audio_callback` and turn detection on with
  `RTSAN_ENABLE=1`. It traps allocation, locks, system calls, file I/O and panic-unwind, only on the paths a test drives. RT safety is
  checked at run time, not by the type system. Stable Rust everywhere; nothing uses nightly.
- **N5.** `sin`, `cos`, `tan`, `tanh`, `exp`, `ln`, `log10` and `pow` go through `fugue_kernel::math`: short `f32` formulas, with the pure-Rust
  `libm` crate for the arguments they are not made for and for every other function. Never a std float
  method (`x.tanh()`, `x.powi(n)`): platform maths libraries differ in the last bit, and then browser, native and each operating system stop
  matching. `clippy.toml` refuses the std methods workspace-wide (`fugue-validate` opts out; non-audio code uses a local `#[allow]` with a reason).
  K-WASM-Parity checks the result bit for bit.
- **N6.** A core with a single-precision FPU does `f64` in software: a few dozen instructions a sample become over a thousand. The measured figures
  are in `host/native/src/device_cost.json` (`op cos` and `lpf`, `m7-3` against `m33-3`). `f64` that is there today and stays, because goldens
  and oracles rest on it: the LFO's phase (`coef.rs`: `tremolo`, `vibrato`, `chorus`, `flanger`, `phaser`, `delay_mod`; its sine is `f32`), `tape`'s read
  position and `bar`'s glide. `math::tan` is in `f64` only past the range a cutoff has.
- **N7.** Engine crates and the compiler name `core::` and `alloc::`; clippy warns on `std::`, and `scripts/no-std.sh` builds them
  without it. A stage holds no global or shared state. A buffer of 1 KB or more is allocated through `registry::boxed`, which can refuse. `Module`
  stays plain data that `to_bytes` can write. See `DESIGN.md` §22.
- **N9.** The `phasor` stage meets the rule; the oscillators still sum in 32-bit floats.

## Not applying yet (once the named type exists; none does)

- **P2.** 32-byte alignment and an `AlignedBuf<N>` newtype in `fugue-host`, once the Block adapter lands.
- **P3.** `f32` in the sample loop; `f64` only for rate-class-hoisted coefficients.
- **N2.** No lookup-table transcendentals by default: it cuts against the speed strategy and risks the oracle. The intended answer is rate-class
  hoisting, which is not built.
- **N3.** No per-sample `tan`, `exp` or `sqrt` for a coefficient where a control rate would do. The stages have none yet: a coefficient is
  worked out again when its setting moves, at every sample if need be. A control rate is a named fixed divisor, never the host's
  block size.

## Ideas, evidence-gated (a criterion benchmark and an oracle pass before adoption)

- **F1.** Workspace `[profile.release]`: `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `overflow-checks = false`.
- **F4.** A delay-line prefetch shim in a `fugue-prefetch` sibling crate, if long delays bottleneck on L1.
- **K-Perf.** The instructions a block that a board patch takes (`scripts/lab/board_count.py`); not a gate yet. An instruction count is not time on a
  board: where a buffer sits in memory can matter more. N8 gets its number when it becomes one.
