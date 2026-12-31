# Divergences from Faust and Tidal

fugue checks its stages against Faust (`crates/fugue-validate`) and its
pattern engine against TidalCycles (`crates/fugue-pattern/tests/oracle_tidal.rs`).
Where fugue deliberately does something else, the difference is written down
here, with the reason and the test that pins fugue's behaviour. A difference
an oracle finds that is not listed here is a bug.

A new row is added in the same change that introduces the difference. Each
row says:

- **What fugue does**, in a sentence.
- **What Faust (or Tidal) does**, or that it has no counterpart.
- **Why** fugue differs: the design reason.
- **Test**: where fugue's behaviour is pinned, and what the oracle or the
  Faust translator (`crates/fugue-validate/src/to_faust`) does about it.

---

## Faust: the language

### Units are types

- **What fugue does.** A unit suffix (`Hz`, `kHz`, `s`, `ms`, `us`, `dB`,
  `bpm`) gives a value a dimension that the checker carries through
  arithmetic; `delay(0.25)` and `lpf(x, 800, q)` are compile errors.
- **What Faust does.** Signals are dimensionless floats; frequency against Q
  is a matter of documentation.
- **Why.** Swapping a cutoff and a Q is a common way for a filter to sound
  wrong; here it does not compile.
- **Test.** `crates/fugue-compiler/src/units.rs` (unit arithmetic) and
  `crates/fugue-compiler/tests/refusals.rs` (`sine(220)` asks for a unit). The
  translator emits the plain number.

### Remainders, halves and strikes

- **What fugue does.** `mod(a, b)` is `a - b * floor(a / b)`, or 0 where rounding puts that outside `[0, b)`, so
  `mod(-1, 12)` is 11. `round(x)` takes a half away from 0. `latch(x, t)` strikes when `t` rises past 0.5, as every slot that waits for a strike does.
- **What Faust does.** `%` keeps the sign of `a` (`-1 % 12.0` is -1), `rint` takes a half to the even side
  (2.5 is 2), and `ba.latch(t, x)` strikes when `t` rises past 0. `ma.modulo`, `round` and `ba.latch(t > 0.5, x)`
  are fugue's three. `ba.sAndH` is not `latch`: it follows `x` for as long as its trigger is up. `ma.modulo` adds
  `b` before its second remainder, which rounds: on the float below a multiple of `b` it can give 0 where fugue gives
  what is left. For the float below 1.5, `mod(a, 1.5)` is `a`, and `ma.modulo` gives 0.
- **Why.** A note or a step below 0 wraps into its octave or its row, and 0.5 is the middle of a 0 or 1 gate.
- **Test.** `where_faust_differs_fugue_does_this` in `crates/fugue-validate/tests/oracle_functions.rs`. The oracle
  cases there compare with the three that match, and `mod`'s leaves out the float below each multiple of `b`.

### `min` / `max` with a NaN operand

- **What fugue does.** `min(a, b)` and `max(a, b)` select an operand; a NaN
  operand yields the other one (IEEE 754 minNum/maxNum, as Rust's
  `f32::min`/`f32::max`).
- **What Faust does.** `std::min`/`std::max`: the same on finite operands, but
  `max(NaN, b)` is NaN while `max(a, NaN)` is `a`.
- **Why.** A guard written `min(1.0, gain)` must not pass a NaN through, on
  whichever side the guarded value is written.
- **Test.** `min_max_select_an_operand` in
  `crates/fugue-eval/tests/interpreter_parity.rs`. The translator emits Faust's
  `min`/`max`; oracle inputs are finite, where the two agree bit for bit.

---

## Faust: stages

### Parameter clamps on recursive and dividing stages

- **What fugue does.** Every parameter that could push a recursive stage past
  stability, or divide by zero, is clamped inside the stage, and a NaN
  parameter reads as a fixed value instead of entering the state:
  - `lpf` / `hpf` / `bpf`: `fc` soft-clamped to
    `[20 Hz, 0.49 · fs]`, `q` to `[0.5, 10]` (a smooth clamp, the identity well
    inside the range). `ladder`: the same `fc` clamp, `q` to `[0, 1]`, and each
    integrator state soft-limited past ±4 so a self-oscillating loop settles (no
    patch in `examples/` reaches the knee).
  - `peak`: `fc` to `[20 Hz, 0.49 · fs]`, `q ≥ 0.01`, gain to ±40 dB.
    `allpass_fc`: `fc` to `[0, 0.49 · fs]`. `karplus`: `freq` to `[20 Hz, fs/3]`,
    `decay` to `[0, 0.999]`.
  - Feedback: `delay_fb` and `allpass_1` coefficient to ±0.999, `fdn8` `fb` to
    ±0.999 (and `damp` ≥ 0), `flanger` `fb` to ±0.99, `onepole_lp` `c` to
    `[0, 1]`. (`comb_ff` ships as fugue text and holds its coefficient to `[−1, 1]`.) A *number* of 1 or more written
    for `fdn8`, `delay_fb` or `flanger` `fb`, or `karplus` `decay`, does not
    compile (`crates/fugue-compiler/tests/refusals.rs`).
  - A delay time past a stage's buffer reads the buffer's far end.
- **What Faust does.** No clamps; the interface is expected to bound the
  controls.
- **Why.** A live-coded parameter can be anything, and a filter or loop that
  goes non-finite never recovers.
- **Test.** `crates/fugue-stdlib/tests/stage_extremes.rs` pushes every
  parameter of every registered stage to its extremes (0, negative, NaN, ±∞,
  past Nyquist, 1e30) at 44.1 and 48 kHz and holds the output finite and
  bounded. The translator does not emit the clamps; every oracle stimulus sits
  inside the ranges, where a hard clamp does nothing and the soft clamp moves a
  cutoff by a rounding error at most.

### `allpass_1` below one sample of delay

- **What fugue does.** `allpass_1(in, time, coef)` reads its delay with
  Lagrange-2 interpolation. From one sample of delay up it is exactly the
  allpass `H(z) = (−c + z^{−D−1}) / (1 − c · z^{−D−1})`; below one sample the
  read collapses onto the interpolator's shortest tap and the magnitude is no
  longer flat.
- **What Faust does.** `fi.allpass_fcomb` (linear) and `fi.allpass_fcomb5`
  (fifth-order Lagrange) also stop being exact there, with other stencils.
- **Why.** The single-buffer form is cheap wherever the delay is a sample or
  more, which is every use in the examples.
- **Test.** `allpass_1_matches_faust_oracle` in
  `crates/fugue-validate/tests/oracle_delay_family.rs`. The translator emits the
  same Lagrange-2 read through `de.fdelay2`, so the two match at every delay
  of half a sample or more.

### `ar` snaps its release tail to zero

- **What fugue does.** `ar` (`crates/fugue-stdlib/src/env.rs`) sets its state to
  exactly 0 once the release falls below `1e-12` (−240 dB), so a released voice
  stops computing with subnormal numbers. `adsr` ends its release at `1e-4` and
  snaps to 0 too.
- **What Faust does.** No per-stage flush; the tail decays through the
  subnormal range unless the host sets flush-to-zero.
- **Why.** WebAssembly cannot flush subnormals in hardware, and the native
  player does (`fugue_host::rt_effect::FtzGuard`), so without an explicit snap
  the browser and native builds would part at the subnormal boundary.
  Subnormal arithmetic can also be slow on x86 (not measured here). The snap
  is plain arithmetic, identical on both, at a level far below hearing. The
  other recursive stages are not flushed this way.
- **Test.** `release_decays_toward_zero` in `env.rs`. The snap sits about 140 dB
  below the oracle's tiers, so the oracle compares like with like.

### `adsr` takes a `trig` input, and its segments are exponential

- **What fugue does.** `adsr(attack, decay, sustain, release, gate, trig)` reads
  **two** event wires. `gate` is a held level, exactly
  as in Faust. `trig` is a one-frame impulse the scheduler emits at each pattern
  onset. The envelope enters `Attack` on a **gate rise OR a trig edge**, and
  releases when the gate falls, in the attack too. Struck by `trig` with the gate low, it
  finishes its attack and then releases: `adsr(1ms, 20ms, 0.5, 10ms, 0, trig)` peaks at 1.
  A trig arriving under a still-high gate
  therefore re-strikes the envelope — ramping from the *current* env value, not
  resetting to zero, so the re-attack is continuous.
- **What Faust does.** `en.adsr(a, d, s, r, t)` takes a single gate `t`. There is
  no retrigger input: two touching notes under one continuous gate produce one
  envelope gesture. Faust's idiom for a re-strike is to fabricate a gate
  discontinuity upstream.
- **Why.** fugue's scheduler holds the gate from each onset to its note's
  end, so `"1 1"` — two touching sixteenths — presents one unbroken
  gate. Without a separate onset wire the second note is inaudible. The
  alternative (notch the gate low for one frame at each onset) corrupts the level:
  it clicks a directly-driven VCA, breaks smoothing and scoping, and forces
  fragile edge-detection on an f32 wire. A MIDI key-press is natively
  `(note, gate-high, trig-pulse)`, so the three-wire form is also what the live
  keyboard seam wants. The *event logic* is strictly additive: with `trig` held
  at 0 the envelope starts and releases on the same gate edges as `en.adsr`.
  The *curve* is not Faust's: fugue's segments are one-pole exponentials timed
  to 99 % (attack aimed at 1/0.99 so it lands on 1.0 at `attack`), where
  `en.adsr` ramps linearly.
- **Test.** `fugue_validate::to_faust` does not emit `adsr`, and
  `adsr` has no Faust oracle: against a gate train with `trig` at 0 it measures
  11.3 dB SNR against `en.adsr` and 27.4 dB against the exponential `en.adsre`
  (`tests/oracle_stages.rs` stimulus, times converted from 99 % to T60). It is
  listed with that reason in `manifest_coverage.rs`'s `NO_FAUST_REFERENCE`; its
  analytic tests live in `crates/fugue-stdlib/src/adsr.rs`.

### Drum voices take `trig`, not `gate`

- **What fugue does.** `karplus` and the library's drums
  read the rising edge of a one-sample `trig` impulse.
- **What Faust does.** No counterpart for these voices.
- **Why.** They only ever used the edge, so the port says so, and a drum
  process declares `process kick(trig)` with no gate.
- **Test.** `gate_and_trig_are_not_interchangeable` in `crates/fugue-compiler/tests/refusals.rs`. The translator
  does not emit `karplus`; `manifest_coverage.rs` lists it under
  `NO_FAUST_REFERENCE`.

### `tape` has no Faust reference

- **What fugue does.** `tape(in, rec, len, pos, speed, trig)` is a
  2,097,152-sample record-and-replay loop: one write head that crossfades new
  audio over old (`buf[w] = in·r + buf[w]·(1 − r)`), one `f64` play head read
  with a four-point cubic, jumped to `pos` on a rising `trig`.
- **What Faust does.** The nearest is `rwtable`, but a read-modify-write table
  with four interpolated reads at an `f64` position wrapped by a variable
  length has no short Faust form; writing one would be a second implementation.
- **Why.** The behaviour is checked analytically instead.
- **Test.** `crates/fugue-stdlib/src/tape.rs`: a recording replays a loop
  later, `rec = 0` leaves the tape bit-identical, `speed = 0.5` halves the
  frequency, `speed = -1` reverses, `trig` jumps to `pos`, interpolation is
  exact at whole positions, the heads stay in bounds.

---

## Faust: oracle precision

Where a stage's oracle (`crates/fugue-validate/tests/oracle_stages.rs`) holds
it to less than its tier, or compares it with a shifted reference, the
measurement and the reason are here. Figures are SNR against Faust 2.85 at
48 kHz in single precision, on the stimulus the test names.

### Transcendentals are short formulas, not the platform's maths library

- **What fugue does.** Every `sin`, `cos`, `tan`, `tanh`, `exp`, `ln`, `log10` and `pow`
  on the audio path calls `fugue_kernel::math`: short formulas in `f32`, and the
  pure-Rust `libm` crate for the arguments they are not made for, on every target.
- **What Faust does.** The compiled C++ calls the platform's `sinf`, `expf`,
  `tanhf` (Apple's here).
- **Why.** The formulas cost a fifth to two thirds of the instructions, and what they are out by cannot be
  heard. And the platform libraries differ from each other and from the
  WebAssembly build in the last bit, which gain or feedback magnifies: the
  guitar presets differed between browser and native by up to 2.3·10⁻⁶
  (94 dB below the signal) when they were used. With one set of formulas the
  browser and native builds render the same bits. Against Faust the
  difference is a few last bits: `sine` reads 148.7 to 149.1 dB (163.0 to 180.6 on `libm`), `sin` and `cos`
  148.7 (163.6 and 164.8), `exp` 143.6 (152.2), `tape_sat` 141.3 (150.0), `tanh` 143.9 (149.2), `comp_gain`
  119.9 and 120.8 (147.4 and 150.1), `binaural_ear` 128.6 at worst (128.6), all above their tiers.
- **A reference changed.** `comp_gain` is checked against `an.amp_follower_ar` and the hard-knee curve written out
  (`to_faust`), no longer against `co.peak_compression_gain_mono(…, 0, 0)` (Bart Brouns, `compressors.lib`), which the stage was
  written from and which is the same arithmetic. The stage, its stimulus and its tier are as they were.
- **A tier amended.** `lpf(1200Hz, 1.5)` on an impulse reads **116.5 dB, under the 120 dB tier, and is held to 110 dB** (`F32_TAN_DB`, `crates/fugue-validate/tests/common/mod.rs`; chosen over a `tan` in `f64`) (126.6 on `libm`'s
  `f64` `tan`): `tan` is one last bit from the reference's at that one cutoff, as `libm::tanf` is. Of 16 cutoffs from 55 Hz to 16 kHz it is
  under 120 at two, 110 and 1200 Hz, where the `f64` `tan` is at one, 110 Hz, with 117.0.
- **Test.** `crates/fugue-kernel/tests/math.rs` (the error of each, and the bits); `scripts/k-gates/K-WASM-Parity.sh`
  (bit for bit); the oracle cases named above.

### Same transfer function, another realization (`peak`, `ladder`)

- **What fugue does.** `peak` (RBJ peaking EQ) runs a transposed direct-form II
  state space; `ladder` resolves the linear Moog ladder in closed form (`va::ZdfSolve`). All in f32.
- **What Faust does.** The library filters with the same transfer functions are
  built differently: `fi.svf.bell` (Simper SVF), `ve.lowpassLadder4` (per-stage TPT).
- **Why.** They are different, equally valid realizations; the f32
  rounding differs. On a 4096-sample impulse: `peak` 107.4 dB,
  `ladder` 116.8 dB, under the 120 dB LTI tier. Rendering Faust in double
  precision leaves them where they are (107.4, 117.0 dB), so the
  floor is fugue's f32 arithmetic, not Faust's.
- **Test.** None (hand-written references). The two cases
  assert the 100 dB general tier.

### `rc_low` at a low corner

- **What fugue does.** `rc_low(x, fc)` is half the sum of `x` and `x |> allpass_fc(fc)`
  (`crates/fugue-compiler/library/functions.txt`), in f32.
- **What Faust does.** `fi.lowpass(1, fc)` is the same first-order Butterworth, as one
  pole and one zero.
- **Why.** At a low corner the output is a small sum of two large numbers, which keeps
  fewer digits. On a 4096-sample impulse at 100 Hz: 112.8 dB, under the 120 dB LTI tier
  (macOS, Apple silicon, Faust 2.85.5); at 720 Hz 130.8 dB and at 4000 Hz 141.6 dB.
- **Test.** `rc_low_and_rc_high_match_first_order_butterworths` in
  `crates/fugue-validate/tests/oracle_functions.rs` asserts the 100 dB general tier at
  100 Hz, and 120 dB at the other two corners and for `rc_high` at all three.

### Modulated delay read position on broadband input (`delay_mod`, `vibrato`, `chorus`)

- **What fugue does.** The read position `SR·(base + depth·lfo)` is an f32
  number of samples (about 240 at 5 ms), interpolated with Lagrange-2.
- **What Faust does.** The same formula and interpolator (`de.fdelay2`), but its
  f32 LFO and product round at different points.
- **Why.** An f32 position near 240 samples resolves to about
  1.5·10⁻⁵ of a sample, and white noise turns that into an error at every
  sample. On half a second of full-scale white noise: `delay_mod` 92.6 dB,
  `vibrato` 92.6 dB, `chorus` 95.4 dB (`flanger`, at a 2 ms base, 102.3 dB). In
  double precision Faust moves `vibrato` only to 98.2 dB. On an impulse, which
  reads the moving tap at a handful of instants, `delay_mod` clears 140 dB
  (`oracle_delay_mod.rs`).
- **Test.** None. The noise cases for `delay_mod`, `vibrato` and
  `chorus` assert 90 dB; `flanger` asserts 100 dB.

### `smooth(t)` is the time to 99 %

- **What fugue does.** After `t` the value has gone 99 % of the way, on a knob and on a wire, as `ar`, `adsr` and `env_follow` count. The pole is
  `exp(-ln 100 / (t · sr))`, and `smooth(0s)` follows at once.
- **What Faust does.** `si.smooth(s)` takes the pole itself, so its time follows the sample rate. `ba.tau2pole(t)` gives it for a time
  to 63 %: `si.smooth(ba.tau2pole(t / log(100)))` is fugue's `smooth(t)`. `si.smoo` is `smooth(104ms)`.
- **What SuperCollider does.** `Lag` counts to 99.9 %: its `lagTime` of `t` is `smooth(t * 2/3)`, and its default, 0.1, is `smooth(67ms)`.
- **Why.** A time that is read off a clock should say when the thing is done. It meant 63 % on a knob and 99 % on a wire until the two were made one.
- **Test.** `smooth_matches_si_smooth` in `crates/fugue-validate/tests/oracle_stages.rs`, `a_knob_and_a_wire_glide_alike` in
  `crates/fugue-eval/tests/interpreter_parity.rs`.

### `phasor` starts one increment in

- **What fugue does.** `phasor(f)` outputs the phase after it advances: its
  first sample is `f/SR`, like the phase inside `sine`.
- **What Faust does.** `os.lf_sawpos` in Faust 2.85 outputs the phase before it
  advances: its first sample is 0. (fugue's `saw_naive` matches that.)
- **Why.** A one-sample start offset, inaudible; changing it would
  move every patch built on `phasor`. Against `os.lf_sawpos` the offset reads
  as 18.6 dB; the oracle compares with `ma.decimal ~ +(f/SR)`, the accumulator
  that starts one increment in.
- **Test.** None (hand-written reference).

### `phasor` keeps time

- **What fugue does.** The phase of `phasor` is a 64-bit whole number that wraps by
  overflow, so adding to it rounds nothing. The output is `f32`. A rate made of numbers,
  `sr` and `bar` is worked out by the compiler in `f64` and reaches the stage as two `f32`,
  the second what the first rounds away, so `1 / bar` is on the bar lines to the sample
  after an hour at any tempo; a rate that moves is one `f32`. Every turn of an hour ends
  within a sample of where the rate says, and on it where a turn is a whole number of
  samples.
- **What Faust does.** `os.phasor` and `os.lf_sawpos` sum in the precision of the
  build, single by default. That sum, which `phasor` had too, puts a ramp of `1 / bar`
  at 100 bpm 664 ms off the bar lines after ten minutes.
- **Why.** `steps[phasor(1 / bar) * 8]` is a step sequencer beside the patterns, and a
  clock must not lose time.
- **Test.** `phasor_ends_every_turn_of_an_hour_on_its_sample` and `phasor_takes_what_its_rate_lost`
  in `crates/fugue-stdlib/tests/new_stages.rs`, `a_constant_rate_reaches_phasor_exact` in
  `crates/fugue-compiler/tests/lower.rs`. The oracle compiles
  this one reference with `-double`: half a second of 220 Hz reads 152.4 dB against `ma.decimal ~ +(220 / ma.SR)`, and the
  sum in `f32` 71.4 dB.

### `square` starts high

- **What fugue does.** `square(f)` is +1 for the first half of each cycle.
- **What Faust does.** `os.polyblep_square(f)` is −1 for the first half.
- **Why.** A polarity convention, inaudible on its own. With the
  same PolyBLEP corrections the two are exact negatives (−6.0 dB as is); the
  oracle compares with `0 - os.polyblep_square(f)`.
- **Test.** None (hand-written reference).

### `tri` keeps its level

- **What fugue does.** `tri(f)` is the triangle of its phase with a two-sample polyBLAMP
  at each corner. Its highest point is `1 - 4f/(3 sr)` at every rate: 1 for a slow
  control signal. It starts at 0 going up, and a negative `f` runs it backwards. Its
  phase is summed as `saw`'s is, and below `sr/4096` also carries what a sum rounds off, so
  a slow one keeps its period.
- **What Faust does.** `os.triangle` puts a polyBLEP square through an integrator that
  leaks (`fi.pole(0.999)`, a corner near 7.6 Hz at 48 kHz), which takes a slow
  triangle's level and shifts its phase. Its highest point at 48 kHz:

  | Hz | 0.1 | 1 | 5 | 10 | 20 | 40 | 110 | 440 | 2,000 | 8,900 |
  |---|---|---|---|---|---|---|---|---|---|---|
  | `os.triangle` | 0.004 | 0.039 | 0.196 | 0.393 | 0.786 | 0.971 | 0.997 | 1.000 | 0.999 | 0.971 |
  | `tri` | 1.000 | 1.000 | 1.000 | 1.000 | 0.999 | 0.999 | 0.997 | 0.988 | 0.945 | 0.752 |

  At the high end it is the other way: the two-sample correction rounds the corners more,
  harmonic `k` being `sinc^2(k f / sr)` of the mathematical one (0.3 dB low at 5 kHz)
  where the integrated square's is near `sinc`.
- **Why.** A triangle is used to move things as well as to be heard, and its level there
  has to be 1. fugue's own `tri` was the same construction with a corner at 5 Hz.
- **Test.** The
  oracle compares with the same two-sample form written out in Faust: with `-double` at
  rates where no sum rounds (149.8 dB and up), and in single precision at 1234 Hz with the
  phase summed on both sides (157.7 dB; in double the same rate reads about 84 dB, the
  32-bit phase's own rounding), both in `crates/fugue-validate/tests/oracle_stages.rs`.

---

## Notes on the Faust translation

These are not differences in sound; they record why the translator writes
what it writes.

- **`delay` is emitted in pipe form,** `audio : de.fdelay2(65536, time*ma.SR)`,
  not as `de.fdelay2(N, d, audio)`: in the Faust release the oracle was built
  on, the positional form wired only the first of the interpolator's three taps
  to the audio. The pipe form matches sample for sample
  (`crates/fugue-validate/tests/oracle_delay.rs`).
- **`delay_fb` and `allpass_1` split their input with `<:`.** A
  fugue argument is a named signal that may be read twice; a Faust `_` is a
  fresh input each time. The feedback wire comes first
  in the forward block, as Faust's `~` binds it
  (`oracle_delay_family.rs`, above 100 dB).

---

## Tidal

The pattern engine follows TidalCycles 1.9.5 and is checked against it event
for event. Mini-notation fugue does not parse (`|`, `/`, `!`, `@`, `{}`, `%`,
`,` outside `[…]`, a pattern in `(k,n)`, more strikes than steps or none)
is a compile error, not a difference. A range (`0..7`) is
one word, and an error too.

### `?` and `degrade` draw from a different hash

- **What fugue does.** `?`, `degrade` and `degrade_by` keep or drop each event
  by a splitmix64 hash of the event's rational onset and the atom's place among
  the atoms of its quote, rests counted (`combinators::hash_time_site`).
- **What Tidal does.** `timeToRand`, a float hash of the query time.
- **Why.** A rational, deterministic draw with no threaded random state, so
  neither an edit elsewhere in the file nor the spacing inside the quote changes
  which events drop. (Tidal too keys each `?` by its order in the string, not by
  where it stands.) The drop *rate*
  matches Tidal; *which* events drop differs. Tidal's draw depends on time alone, so
  what starts together drops together; here that holds for a chord (`"[c4,e4]?"`, or `voicing`),
  while two notes that `off` lays over each other draw apart. Drops over one another
  each make their own draw, so their probabilities multiply: `"[1? 2]?"` plays its `1` a quarter of the time.
- **Test.** `degrade_question_suffix_drops_cycle_stably` and
  `spacing_and_spelling_do_not_change_what_a_degrade_drops` and
  `a_dropped_chord_is_dropped_whole` in
  `crates/fugue-pattern/src/mininotation.rs` and the `degrade_by` tests in
  `combinators.rs`. Degraded patterns are left out of the Tidal goldens.

### `legato` is a transform

- **What fugue does.** `p |> legato(x)` holds each note for `x` times its step, and two of them multiply. It takes a
  fraction, `legato(1/2)`. On a knob, a mask, a `.trig` route or a process with no `gate`, which hold no note, it is an error.
- **What Tidal does.** `legato` is a control, `# legato 0.5`, that the synth multiplies the event's length by. A second
  one replaces the first, and there is no function of patterns by that name.
- **Why.** fugue has no control patterns: what goes to a note is a transform or a knob.
- **Test.** `lengths_multiply` in `host/native/tests/laws.rs`, against the notes written out, and
  `legato_goes_where_there_are_notes` in `crates/fugue-compiler/tests/refusals.rs`. Tidal has nothing to
  compare it with, so it is not in the Tidal goldens.

### `vel` is read at the strike, and a chord has one

- **What fugue does.** `"1 0.5" -> keys.vel` is a line of its own, from 0 to 1, that the instrument multiplies its sound by.
  A strike takes the step that is current. A rest in it leaves the value as it was, the notes of a chord all take one value (the
  first of a chord of them), and a second line into it is an error.
- **What Tidal does.** `# gain "1 0.5"` and `# velocity "1 0.5"` are controls joined to each event, and the step under the
  event's start is the one it is played with. That is the same. A rest there takes the event away:
  `s "bd*2" # gain "1 ~"` is one hit. A chord of values plays each note with each: `note "[0,4]" # gain "[1,0.5]"`
  is four events. A second `# gain` replaces the first (1.9.4 run; 1.9.5's `Pattern.hs` read). SuperDirt raises
  `gain` to the fourth power, up to 2.
- **Why.** A line into a port says a value and plays nothing; what strikes is another line. A linear `vel` is a gain that can be
  read off the page, and a body may shape it: `* vel * vel`.
- **Test.** `a_strike_takes_its_vel_and_holds_it` in `crates/fugue-eval/src/arrangement/tests.rs`.

### In one voice the next note ends the one before it

- **What fugue does.** A process has as many voices as it says, one if it says nothing. In one voice `"[c4 _ _ ~, ~ e4 ~ ~]"` is `"c4 e4 ~ ~"`:
  a strike takes the voice, and its own end closes the gate. Of two notes struck at one instant the one written last is the note.
- **What Tidal does.** Each event starts a synth of its own, which lasts as long as it says (`classes/DirtEvent.sc` of SuperDirt 1.7.4, read):
  both notes ring, however many there are. The nearest to one voice is `# cut 1`.
- **Why.** A bass or a lead is one voice that glides and keeps its filter from note to note. With `voices N` notes overlap here too.
- **Test.** `in_one_voice_the_next_strike_takes_over` in `host/native/tests/laws.rs`. Faust's allocator with one voice does the same.

### A smoothed knob jumps at a strike on a silent voice only

- **What fugue does.** `"200 4000" -> v.cut` with `cut` under `smooth(20ms)`: a step on the instant of a strike is there on the note's first
  sample if the voice was silent, and glides if it still sounds. A step with no strike always glides.
- **What Tidal does.** Each event starts a synth of its own with its own values (`classes/DirtEvent.sc` of SuperDirt 1.7.4, read),
  so a value is never late, and the note before rings out with the old one. In Faust, `si.smooth` glides at a strike and
  `si.polySmooth` jumps at each one, over a sound too.
- **Why.** A voice here is played again while it still sounds, and there a level that jumps is a click: −9.8 dBc where the glide has −60.3.
- **Test.** `tests/sessions/strike-knob.session`.

### A mask is a gain on the sound, not a filter of events

- **What fugue does.** `v * "1 0" -> out` multiplies what `v` sounds like. The notes go on behind it: a tail is cut where the mask shuts,
  and comes back where it opens. The gain is there on the step, by a ramp in the 2 ms before it.
- **What Tidal does.** `mask` keeps the parts of the events that lie under a true step (`mask b p = const <$> p <* (filterValues id b)`,
  1.9.5's `UI.hs`, read), and SuperDirt starts a synth for each event that begins there, so a note is whole or absent and a tail rings out.
  Its fades are `fadeTime`, 1 ms: at an event's end the fade ends with the event (`~sustain = sustain - (~fadeTime + ~fadeInTime)`), and one that
  begins at the start of its sample has none (`~fadeInTime = if(~begin != 0) { ~fadeTime } { 0.0 }`; `classes/DirtEvent.sc`, read).
- **Why.** One send can be taken out and leave the others, and a sound no pattern plays, a drone or a guitar, can be masked. The ramp is where Tidal's
  fades are: the attack has none, and the end is reached on time.
- **Test.** `a_mask_is_there_on_its_step_and_never_jumps` in `crates/fugue-eval/src/arrangement/tests.rs`.

### A comma stands inside square brackets only

- **What fugue does.** `"[c4,e4]"` plays both notes at once. `"<a, b>"` and `"c4, e4"` are compile errors that say to
  write `[c4,e4]`.
- **What Tidal does.** `<a, b>` stacks its sides, each of them one step a cycle: `<1 2, 3>` plays `1` and `3`, then `2`
  and `3`. With no brackets at all a comma is a syntax error there too (1.9.4 run, and 1.9.5's parser read).
- **Why.** One way to write a chord. `<1 2, 3>` is `[<1 2>,3]`.
- **Test.** `a_comma_plays_steps_at_once_inside_brackets` in `crates/fugue-compiler/tests/refusals.rs`.

### A turned rhythm plays one cycle's step throughout

- **What fugue does.** `<1 2>(3,8,2)` turns the row of steps, two to the left, inside the cycle: the first cycle plays
  `1` on each of its strikes, and the second plays `2`. The turn is taken modulo the steps, so `(3,8,10)` is `(3,8,2)`.
- **What Tidal does.** `euclidOff` shifts the pattern in time, `2/8` of a cycle early, so a strike that went past the
  front is the next cycle's: `<1 2>(3,8,2)` plays `1 1 2` and then `2 2 1`. A step that is the same in every cycle plays alike in both.
- **Why.** The compiler writes a rhythm out as plain steps, and `<a b>` is one a cycle. `|> early(2/8)` on a quote of its own is Tidal's shift.
- **Test.** `a_third_number_turns_the_rhythm_to_the_left` in `crates/fugue-compiler/src/euclid.rs`.

### `*N` takes a whole number

- **What fugue does.** `"a2*1.5 c3"` is a compile error that points at `|> fast(3/2)`.
- **What Tidal does.** `a2*1.5` is `fast 1.5` of that step: it plays one and a half times in its slot.
- **Why.** A step cut off half way through its second playing is rarely what was meant; the
  whole-pattern form is one word away.
- **Test.** `crates/fugue-compiler/tests/refusals.rs`, the `"a2*1.5 c3"` case.

### A pattern has a largest size

- **What fugue does.** A pattern that may play more than 65,536 steps in one block of audio is refused
  when the patch is built (`MAX_EVENTS`, `crates/fugue-eval/src/pattern_build.rs`). The count is of what
  the engine reads, so under a `rev` it is of whole cycles, and it may be over what is in fact played.
- **What Tidal does.** No limit: it queries whatever it is given.
- **Why.** The engine queries on the audio thread and must never run out of memory or time there.
- **Test.** `what_cannot_run_is_refused_when_it_is_built` in `crates/fugue-eval/tests/never_panics.rs`, and
  `a_pattern_is_refused_past_the_limit_and_says_so` in `crates/fugue-eval/tests/event_bound.rs`.

### A strike fires on an event that is not zero

- **What fugue does.** At a drum or a `.trig` route `1` is a strike and `0` (or `0.0`) is none, so `"1 0 1 0" -> kick`
  plays as `"1 ~ 1 ~"` does. Any other number there is an error that points at a `level` knob, and a word or a
  note name is one that says to write `1`. Everywhere else `0` is
  the number 0: a knob, a mask, a `scale` degree, a chord-tone index. So in a melody, where a number is a
  frequency, it is an error (`a_rest_in_a_melody_is_a_tilde`): a rest there is `~`.
- **What Tidal does.** `0` is a value everywhere; rests in a boolean pattern
  are `f` (`struct "t f t f"`).
- **Why.** One named row, `"1 0 1 1"`, then serves a drum, a mask and a knob, and only a `0` brings a knob down: a rest
  leaves it where it was. `f` is the note F, not a rest.
- **Test.** `a_strike_fires_on_an_event_that_is_not_zero` in `crates/fugue-eval/src/pattern_build.rs`,
  `a_zero_is_said_and_a_rest_is_not` in `host/native/tests/laws.rs` and `a_strike_is_one_or_nothing` in
  `crates/fugue-compiler/tests/refusals.rs`. The rule sits above the parser, so the Tidal goldens are unaffected.

### Note names count octaves from scientific pitch, not from Tidal's `c5`

- **What fugue does.** `c4` is middle C (MIDI 60, 261.6 Hz), and a note with no
  octave is in octave 3 (`"c"` is MIDI 48). `#`/`s` sharpen, `b`/`f` flatten;
  letters are case-insensitive (`crates/fugue-tonal/src/lib.rs`).
- **What Tidal does.** `parseNote` counts middle C as `c5` with a default
  octave of 5, takes only lower-case letters, and also takes `n` (natural). So
  Tidal's `"c"` is fugue's `"c4"`, and fugue's `"c5"` is an octave above
  Tidal's.
- **Why.** Scientific pitch is what musicians read (A4 = 440 Hz). Every patch
  in `examples/` is written against it.
- **Test.** `note_to_midi_matches_12edo_convention` in `fugue-tonal`. The scale
  and chord interval tables match Tidal's `scaleTable` / `chordTable` entry for
  entry; only the octave of a named note or tonic differs.
