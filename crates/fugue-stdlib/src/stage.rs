//! Runtime side of the stage registry.
//!
//! The interpreter (`fugue-eval`) consumes stages via the [`Stage`] trait
//! object, which a stage's registry row builds
//! ([`StageMeta::build`](crate::registry::StageMeta::build)).
//!
//! The trait erases the diverging port semantics (e.g.
//! [`PortKind::TimeToSamples`]) into a per-stage `step(ports, sr)` call,
//! which the interpreter makes a run of samples at a time ([`Stage::run`]).
//! Each concrete `Stage` impl honours the port semantics declared in
//! [`crate::registry::StageMeta`] for its name.
//!
//! # Adding a new stage
//!
//! 1. The stage's own struct + `impl Sf<IN, OUT>` lives in its own
//!    module file (`crate::adsr`, `crate::ladder`, …).
//! 2. An `impl Stage for X` block in this file — the runtime dispatch
//!    that bridges `[f32]`-ports to the `Sf::step` call.
//! 3. A `name => ports, constructor` row in [`crate::stages`]'s `declare_stages!`
//!    invocation: its ports and its constructor.
//! 4. A `StageSig` row in `fugue_compiler::stdlib_sigs::registry()` — the type
//!    checker's source of truth for argument names and types and the result type.
//! 5. A row in `tests/stage_extremes.rs` saying what each port carries; the
//!    test fails until it has one, then holds the stage finite and bounded
//!    at every parameter extreme.
//! 6. (Cross-crate consumer) The lowerer in `fugue_compiler::lower` reads the
//!    registry directly via `fugue_stdlib::registry::lookup`, so it
//!    needs no per-stage editing.
//!
//! Cross-crate parity between [`crate::registry::STAGES`] and
//! `fugue_compiler::stdlib_sigs::registry()` still lives in
//! `crates/fugue-compiler/tests/stdlib_registry_parity.rs`.
//!
//! [`PortKind::TimeToSamples`]: crate::registry::PortKind::TimeToSamples

use fugue_kernel::math;
use fugue_kernel::Sf;
use fugue_kernel::svf::{FC_NYQUIST_FRACTION, Svf};
use fugue_kernel::{Allpass1, DelayFb, DelayFractional, Ring};

use crate::coef::clamp_or;

// ── The fc/q range of the filter stages ────────────────────────────────
//
// The fc/q filter stages (`lpf`, `hpf`, `bpf`, and `ladder`'s fc)
// soft-clamp their raw ports into these ranges before the filter body sees
// them: at fc ≥ Nyquist its output would go non-finite.
const FILTER_FC_MIN: f32 = 20.0;
const FILTER_Q_MIN: f32 = 0.5;
const FILTER_Q_MAX: f32 = 10.0;

/// Softness of [`soft_clamp`]: higher is a sharper corner. At 100, a value
/// 1 Hz (or 1 Q unit) inside a bound comes back within 1e-4 of itself.
const SOFT_CLAMP_ALPHA: f32 = 100.0;

/// From here up `softplus(z)` is exactly `z`: the `ln` term is at most half
/// an ulp of `z`. The next `f32` down is not exact (compared bit for bit with
/// the full formula at every `f32`, on `fugue_kernel::math`'s `exp` and `ln`).
const SOFTPLUS_IS_Z: f32 = 14.438308;
/// From here down `softplus(z)` is exactly `+0`: `1 + eᶻ` rounds to 1. The
/// next `f32` up is not zero (measured the same way).
const SOFTPLUS_IS_ZERO: f32 = -16.635532;

/// Numerically stable `ln(1 + eᶻ)`; the branch keeps `exp` from overflowing.
#[inline]
fn softplus(z: f32) -> f32 {
    if z >= SOFTPLUS_IS_Z {
        z
    } else if z <= SOFTPLUS_IS_ZERO {
        0.0
    } else if z > 0.0 {
        z + math::ln(1.0 + math::exp(-z))
    } else {
        math::ln(1.0 + math::exp(z))
    }
}

/// Smoothly clamp `x` into `[lo, hi]`:
/// `hi − softplus(α·(hi − m))/α` with `m = lo + softplus(α·(x − lo))/α`
/// (DDSP-style softplus bounds, Engel et al. 2020). A NaN `x` reads as `lo`.
#[inline]
fn soft_clamp(x: f32, lo: f32, hi: f32) -> f32 {
    if x.is_nan() {
        return lo;
    }
    let a = SOFT_CLAMP_ALPHA;
    let m = lo + softplus(a * (x - lo)) / a;
    hi - softplus(a * (hi - m)) / a
}

/// Raw fc port → fc in `[20 Hz, 0.49 · sr]`.
#[inline]
fn bounded_fc(fc: f32, sr: f32) -> f32 {
    soft_clamp(fc, FILTER_FC_MIN, FC_NYQUIST_FRACTION * sr)
}

/// A feedback coefficient held inside the unit circle: `|c| ≤ 0.999`, the
/// same ceiling as `fdn8`. NaN reads as 0.
#[inline]
fn feedback_coef(c: f32) -> f32 {
    clamp_or(c, -0.999, 0.999, 0.0)
}

/// Per-filter coefficient-recompute guard for the four fc/q filter
/// stages (low/high/band-pass, ladder).
///
/// The coefficients are a pure function of `(fc, q, sr)`, so they are worked
/// out again only when one moves: `bounded_fc_q` (up to 4×`exp` + 4×`ln`) plus
/// the filter body's `set_params` (`tan` + the coefficient algebra). A cutoff
/// modulated at audio rate misses every sample and pays for the compare.
///
/// Keyed on the *raw* ports (pre-`bounded_fc_q`) plus `sr` so the whole
/// recompute — soft clamp included — is elided in the common case. A
/// `NaN` sentinel forces a recompute on the first sample (and on any `NaN`
/// input, which then simply never caches).
#[derive(Clone, Copy)]
struct FcQGuard {
    /// The `fc`, `q` and `sr` the coefficients are for.
    last: [f32; 3],
    /// The clamped q, kept while the raw q holds still under a moving fc.
    q_for: f32,
    q_bounded: f32,
}

impl FcQGuard {
    #[inline]
    fn new() -> Self {
        Self {
            last: [f32::NAN; 3],
            q_for: f32::NAN,
            q_bounded: FILTER_Q_MIN,
        }
    }

    /// Raw `(fc, q)` ports → the values handed to a filter body's
    /// `set_params`: fc as [`bounded_fc`], q in `[0.5, 10]`.
    #[inline]
    fn bounded_fc_q(&mut self, fc: f32, q: f32, sr: f32) -> (f32, f32) {
        if q != self.q_for {
            self.q_for = q;
            self.q_bounded = soft_clamp(q, FILTER_Q_MIN, FILTER_Q_MAX);
        }
        (bounded_fc(fc, sr), self.q_bounded)
    }

    /// Update the cached `(fc, q, sr)` and report whether they changed.
    #[inline]
    fn changed(&mut self, fc: f32, q: f32, sr: f32) -> bool {
        let moved = [fc, q, sr] != self.last;
        self.last = [fc, q, sr];
        moved
    }
}

use crate::{
    Adsr, AllpassFc, Ar, DcBlock, Fdn8, Ladder, ModulatedDelay,
    NoiseWhite, OnePoleLp, Sine, PinkNoise, SawBlep, SawNaive, SquareBlep,
    Tape, TanhDrive, ThiranDelay,
};

/// The most samples the interpreter computes a node for in one go. The render
/// does not depend on it.
pub const RUN: usize = 32;

/// One node's values over a run.
pub type Lane = [f32; RUN];

/// More ports than any stage has; the engine refuses a stage with more.
pub const MAX_PORTS: usize = 16;

/// Per-step dispatch for stdlib stages in the interpreter.
///
/// `ports[i]` is the raw value at input port `i` after any upstream
/// computation but *before* port-kind transforms; the impl applies its own
/// transforms (e.g. `time * sr → samples`) inside `step`. `sr` is the
/// current sample rate. Output is the single audio-rate value the stage
/// produces.
///
/// `Send` is part of the contract: hosts construct an `Engine` on the
/// control thread and move it onto the audio callback via cpal's
/// `build_output_stream`, which requires `Send` on captured state. Every
/// stdlib stage owns its data, so `Send` holds.
pub trait Stage: Send {
    /// How many ports `step` reads, from the first (none, for a stage whose one
    /// port is a seed). A constant in every impl, so that `run`'s loop over the
    /// ports is unrolled when it compiles.
    fn arity(&self) -> usize;

    fn step(&mut self, ports: &[f32], sr: f32) -> f32;

    /// The buffers whose length is what the patch can ask for
    /// ([`crate::stages::hold`]). A hot swap that changes the length keeps
    /// what is in them.
    fn rings(&mut self) -> &mut [Ring] {
        &mut []
    }

    /// `step` for `out.len()` samples: port `p` reads lane `sources[p]`, from
    /// sample `at` on. The loop is compiled for each stage with its `step`
    /// inlined, so a run is one dynamic call.
    #[allow(clippy::indexing_slicing, reason = "`n` is checked against `MAX_PORTS`, and each of the first `n` lanes is `out` long")]
    fn run(&mut self, lanes: &[Lane], sources: &[usize], at: usize, out: &mut [f32], sr: f32) {
        // The engine refuses, when it builds, a stage whose ports it cannot
        // fill; were one to get here all the same, it is silent. Nothing on
        // this path may panic.
        let n = self.arity();
        let (Some(sources), true) = (sources.get(..n), n <= MAX_PORTS) else {
            return out.fill(0.0);
        };
        let mut from: [&[f32]; MAX_PORTS] = [&[]; MAX_PORTS];
        for (lane, &s) in from.iter_mut().zip(sources) {
            let Some(l) = lanes.get(s).and_then(|l| l.get(at..at + out.len())) else {
                return out.fill(0.0);
            };
            *lane = l;
        }
        let mut ports = [0.0_f32; MAX_PORTS];
        for (f, v) in out.iter_mut().enumerate() {
            for (p, lane) in ports.iter_mut().zip(&from[..n]) {
                *p = lane[f];
            }
            *v = self.step(&ports[..n], sr);
        }
    }
}

// ── Boilerplate elimination ────────────────────────────────────────────
//
// Most stdlib stages bridge to their `Sf::step` exactly the
// same way: collect the first N ports into an array, call step, project
// onto output 0. `simple_stage!(T, N)` emits one impl per type. Stages
// that need extra coefficient maintenance (LowPass / HighPass / BandPass
// with `bounded_fc_q`, multi-output SVF projection) stay hand-rolled.
macro_rules! simple_stage {
    ($ty:path, $n:literal $(, $rings:expr)?) => {
        impl Stage for $ty {
            fn arity(&self) -> usize { $n }
            $(fn rings(&mut self) -> &mut [Ring] { let rings: fn(&mut Self) -> &mut [Ring] = $rings; rings(self) })?

            #[inline]
            fn step(&mut self, ports: &[f32], _sr: f32) -> f32 {
                ports.first_chunk().map_or(0.0, |x| Sf::<$n, 1>::step(self, *x)[0])
            }
        }
    };
}

/// A stage with one ring whose times come in seconds: `$x` makes what it is
/// stepped with from its ports and the sample rate.
macro_rules! delay_stage {
    ($ty:path, $n:literal, $ring:expr, $x:expr) => {
        impl Stage for $ty {
            fn arity(&self) -> usize { $n }
            fn rings(&mut self) -> &mut [Ring] {
                let ring: fn(&mut Self) -> &mut Ring = $ring;
                core::slice::from_mut(ring(self))
            }

            #[inline]
            fn step(&mut self, ports: &[f32], sr: f32) -> f32 {
                let x: fn(&[f32; $n], f32) -> [f32; $n] = $x;
                ports.first_chunk().map_or(0.0, |ports| Sf::<$n, 1>::step(self, x(ports, sr))[0])
            }
        }
    };
}

// ─────────────────────────────────────────────────────────────────────────────
// Stage impls for stdlib structs.
// ─────────────────────────────────────────────────────────────────────────────

simple_stage!(SawNaive, 1);

/// One output of the SVF's `[lp, bp, hp]`, with its cutoff and Q as ports.
pub struct SvfTap<const OUT: usize>(Svf, FcQGuard);
pub type LowPass = SvfTap<0>;
pub type BandPass = SvfTap<1>;
pub type HighPass = SvfTap<2>;

impl<const OUT: usize> SvfTap<OUT> {
    pub fn new(sr: f32) -> Self {
        Self(Svf::new(1000.0, 0.707, sr), FcQGuard::new())
    }
}
impl<const OUT: usize> Stage for SvfTap<OUT> {
    fn arity(&self) -> usize { 3 }

    #[inline]
    fn step(&mut self, ports: &[f32], sr: f32) -> f32 {
        let Some(&[x, fc, q]) = ports.first_chunk() else { return 0.0 };
        // Soft-clamp fc/q. Skipped when the raw (fc, q)
        // ports are unchanged — bit-identical, see `FcQGuard`.
        if self.1.changed(fc, q, sr) {
            let (fc, q) = self.1.bounded_fc_q(fc, q, sr);
            self.0.set_params(fc, q, sr);
        }
        Sf::<1, 3>::step(&mut self.0, [x]).get(OUT).copied().unwrap_or(0.0)
    }
}

simple_stage!(TanhDrive, 2);

simple_stage!(Ar, 3);

simple_stage!(NoiseWhite, 0);

simple_stage!(OnePoleLp, 2);
simple_stage!(crate::BinauralEar, 4);

delay_stage!(DelayFractional, 2, |s| &mut s.ring, |x, sr| [x[0], x[1] * sr]);
delay_stage!(ThiranDelay, 2, |s| &mut s.ring, |x, sr| [x[0], x[1] * sr]);
// The feedback coefficient is held to `|c| ≤ 0.999`; at 1 the comb rings
// forever and past it the loop grows without bound.
delay_stage!(DelayFb, 3, |s| &mut s.inner.ring, |x, sr| [x[0], x[1] * sr, feedback_coef(x[2])]);
// The lattice is an allpass only for `|c| < 1`; held to 0.999.
delay_stage!(Allpass1, 3, |s| &mut s.inner.ring, |x, sr| [x[0], x[1] * sr, feedback_coef(x[2])]);
// [audio, rec, len, pos, speed, trig]; len and pos are times.
delay_stage!(Tape, 6, |s| &mut s.ring, |x, sr| [x[0], x[1], x[2] * sr, x[3] * sr, x[4], x[5]]);
// [audio, rec, len, pos]; len and pos are times.
delay_stage!(crate::Scan, 4, |s| &mut s.ring, |x, sr| [x[0], x[1], x[2] * sr, x[3] * sr]);

simple_stage!(AllpassFc, 2);

simple_stage!(ModulatedDelay, 5, |s| core::slice::from_mut(&mut s.ring));

simple_stage!(Fdn8, 4, |s| &mut s.lines);

/// Moog ZDF ladder LP: per-step fc/q retune + audio-only step (same shape as
/// [`LowPass`]). q ∈ [0, 1] surface, mapped internally to topology k.
pub struct LadderStage(pub Ladder, FcQGuard);
impl LadderStage {
    pub fn new(sr: f32) -> Self {
        Self(Ladder::new(1000.0, 0.5, sr), FcQGuard::new())
    }
}
impl Stage for LadderStage {
    fn arity(&self) -> usize { 3 }

    #[inline]
    fn step(&mut self, ports: &[f32], sr: f32) -> f32 {
        let Some(&[x, fc, q]) = ports.first_chunk() else { return 0.0 };
        // Clamp and retune, skipped when
        // the raw (fc, q) ports are unchanged — bit-identical, see `FcQGuard`.
        if self.1.changed(fc, q, sr) {
            // Only fc takes the shared clamp. The ladder's resonance runs
            // 0..1 and `Ladder::set_params` clamps it there; the shared Q
            // floor of 0.5 would make every setting below 0.5 sound alike.
            self.0.set_params(bounded_fc(fc, sr), q, sr);
        }
        Sf::<1, 1>::step(&mut self.0, [x])[0]
    }
}

simple_stage!(SawBlep, 1);

simple_stage!(SquareBlep, 1);

simple_stage!(Adsr, 6);

simple_stage!(DcBlock, 1);

simple_stage!(PinkNoise, 0);

simple_stage!(crate::CompGain, 5);

// ─── sine + delay ───────────────────────────────────────────────────────

simple_stage!(Sine, 1);

/// The residue is a constant of the graph, so it is read once a run: a sample costs what
/// it would without.
impl Stage for crate::Phasor {
    fn arity(&self) -> usize { 2 }

    #[inline]
    fn step(&mut self, ports: &[f32], _sr: f32) -> f32 {
        let Some(&[freq, residue]) = ports.first_chunk() else { return 0.0 };
        self.refine(residue);
        Sf::<1, 1>::step(self, [freq])[0]
    }

    fn run(&mut self, lanes: &[Lane], sources: &[usize], at: usize, out: &mut [f32], _sr: f32) {
        let lane = |port: usize| lanes.get(*sources.get(port)?)?.get(at..at + out.len());
        let (Some(freq), Some(&[residue, ..])) = (lane(0), lane(1)) else { return out.fill(0.0) };
        self.refine(residue);
        for (v, freq) in out.iter_mut().zip(freq) {
            *v = Sf::<1, 1>::step(self, [*freq])[0];
        }
    }
}

simple_stage!(crate::Sin, 1);

simple_stage!(crate::Cos, 1);

simple_stage!(crate::Exp, 1);

simple_stage!(crate::EnvFollow, 2);

simple_stage!(crate::Pulse, 2);

simple_stage!(crate::Tri, 1);

simple_stage!(crate::Tremolo, 4);

simple_stage!(crate::Smooth, 2);


simple_stage!(crate::TapeSat, 3);

simple_stage!(crate::Karplus, 3);

simple_stage!(crate::PeakEq, 4);

simple_stage!(crate::Vibrato, 4);
simple_stage!(crate::Chorus, 4);
simple_stage!(crate::Flanger, 5);
simple_stage!(crate::Phaser, 5);

#[cfg(test)]
mod tests {
    /// A stage that claims more ports than it is handed, or than a run carries.
    struct Greedy(usize);
    impl super::Stage for Greedy {
        fn arity(&self) -> usize { self.0 }
        fn step(&mut self, _ports: &[f32], _sr: f32) -> f32 { 1.0 }
    }

    #[test]
    fn a_run_that_cannot_be_filled_is_silent_and_never_panics() {
        use super::Stage;
        let lanes = [[0.5_f32; super::RUN]; 2];
        let mut out = [9.0_f32; 8];
        Greedy(2).run(&lanes, &[0, 1], 0, &mut out, 48_000.0);
        assert_eq!(out, [1.0; 8], "a run that can be filled is run");
        for (reads, sources, at) in [(3, &[0, 1][..], 0), (super::MAX_PORTS + 1, &[0; 32][..], 0), (2, &[0, 7][..], 0), (2, &[0, 1][..], super::RUN - 4)] {
            let mut out = [9.0_f32; 8];
            Greedy(reads).run(&lanes, sources, at, &mut out, 48_000.0);
            assert_eq!(out, [0.0; 8], "reads {reads}, wired {}, from {at}", sources.len());
        }
    }

    use super::*;

    #[test]
    fn build_stage_rejects_unknown() {
        use crate::registry::build_stage;
        assert!(build_stage("nonexistent_stage_xyz", 48_000.0, None).is_none());
        assert!(build_stage("noise", 48_000.0, None).is_none(), "no seed");
    }

    /// The fc/q soft clamp: the identity well inside the range, the bound
    /// just past it, finite everywhere, NaN to the lower bound.
    #[test]
    fn bounded_fc_q_clamps_softly_and_stays_finite() {
        let sr = 48_000.0_f32;
        let bounded_fc_q = |fc, q, sr| FcQGuard::new().bounded_fc_q(fc, q, sr);
        let (fc, q) = bounded_fc_q(1_000.0, 0.707, sr);
        assert!((fc - 1_000.0).abs() < 0.01 && (q - 0.707).abs() < 1e-4, "({fc}, {q})");
        let (fc, q) = bounded_fc_q(50_000.0, 0.0, sr);
        assert!((0.49 * sr - 1.0..=0.49 * sr).contains(&fc), "fc {fc}");
        assert!((0.49..0.51).contains(&q), "q {q}");
        let (fc, _) = bounded_fc_q(-100.0, 1.0, sr);
        assert!((19.0..21.0).contains(&fc), "fc {fc}");
        assert_eq!(bounded_fc_q(f32::NAN, f32::NAN, sr), (FILTER_FC_MIN, FILTER_Q_MIN));
        for v in [-1e9_f32, -1.0, 0.0, 23_520.0, 1e9, f32::INFINITY, f32::NEG_INFINITY] {
            let (fc, q) = bounded_fc_q(v, v, sr);
            assert!(fc.is_finite() && q.is_finite(), "bounded_fc_q({v}) = ({fc}, {q})");
        }
    }

    /// One guard through a run of `(fc, q)` gives the bits of clamping both
    /// afresh each time: q still, stepping (−0 and NaN included), sweeping.
    #[test]
    fn kept_q_matches_clamping_every_time() {
        let sr = 48_000.0_f32;
        let sweeps: [fn(usize) -> f32; 3] = [
            |_| 0.5,
            |i| [0.4, 0.0, -0.0, f32::NAN, 9.99, 0.5, 1e9][i / 3 % 7],
            |i| 5.0 + 6.0 * math::sin(i as f32 * 0.002),
        ];
        for sweep in sweeps {
            let mut guard = FcQGuard::new();
            for i in 0..4_000 {
                let (fc, q) = (i as f32 * 7.0, sweep(i));
                let (got_fc, got_q) = guard.bounded_fc_q(fc, q, sr);
                let want = [bounded_fc(fc, sr), soft_clamp(q, FILTER_Q_MIN, FILTER_Q_MAX)];
                assert_eq!([got_fc, got_q].map(f32::to_bits), want.map(f32::to_bits), "step {i}: q {q} gave {got_q}");
            }
        }
    }

    /// The two `softplus` shortcuts give the bits of the full formula: every
    /// `f32` within 100,000 steps of each threshold (one step too low, or too
    /// high on the zero side, fails), every 4099th bit pattern of the whole
    /// range, and the special values.
    #[test]
    fn softplus_shortcuts_are_bit_exact() {
        let full = |z: f32| {
            if z > 0.0 { z + math::ln(1.0 + math::exp(-z)) } else { math::ln(1.0 + math::exp(z)) }
        };
        let near = |t: f32| t.to_bits() - 100_000..=t.to_bits() + 100_000;
        let specials = [0.0, -0.0, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, f32::MAX, f32::MIN,
            f32::MIN_POSITIVE, -f32::MIN_POSITIVE, f32::from_bits(1), -f32::from_bits(1)];
        for bits in near(SOFTPLUS_IS_Z)
            .chain(near(SOFTPLUS_IS_ZERO))
            .chain((0..=u32::MAX).step_by(4099))
            .chain(specials.map(f32::to_bits))
        {
            let z = f32::from_bits(bits);
            let (got, want) = (softplus(z), full(z));
            assert!(got.to_bits() == want.to_bits() || (got.is_nan() && want.is_nan()), "softplus({z}): {got} vs {want}");
        }
    }

    /// Interpreter dispatch path: a filter that retunes from raw fc/q ports
    /// stays finite.
    #[test]
    fn low_pass_and_ladder_steps_stay_finite_past_nyquist_at_q_zero() {
        // (fc, q) chosen to drive a naive implementation into non-finite
        // territory: fc far above Nyquist and Q at zero.
        let sr = 48_000.0_f32;
        let pathological_ports = [1.0_f32, 96_000.0_f32, 0.0_f32];

        let mut lp = LowPass::new(sr);
        let y = Stage::step(&mut lp, &pathological_ports, sr);
        assert!(y.is_finite(), "low_pass step path: non-finite output (y={y})");

        let mut ladder = LadderStage::new(sr);
        let y = Stage::step(&mut ladder, &pathological_ports, sr);
        assert!(y.is_finite(), "ladder step path: non-finite output (y={y})");
    }

    /// The ladder's resonance is 0..1, not a Q: settings below 0.5
    /// must reach the filter, and the step path must agree with a bare
    /// `Ladder` at the same resonance.
    #[test]
    fn ladder_step_path_honours_resonance_below_half() {
        use fugue_kernel::Sf;
        let sr = 48_000.0_f32;
        let run = |q: f32| -> Vec<f32> {
            let mut st = LadderStage::new(sr);
            (0..64).map(|i| Stage::step(&mut st, &[if i == 0 { 1.0 } else { 0.0 }, 2000.0, q], sr)).collect()
        };
        assert_ne!(run(0.2), run(0.5), "resonance below 0.5 is being clamped away");
        let mut bare = Ladder::new(2000.0, 0.2, sr);
        let want: Vec<f32> = (0..64)
            .map(|i| Sf::<1, 1>::step(&mut bare, [if i == 0 { 1.0 } else { 0.0 }])[0])
            .collect();
        assert_eq!(run(0.2), want);
    }
}
