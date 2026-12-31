//! Zero-delay-feedback solver — the algebraic ground floor for ZDF filters.
//!
//! In the continuous-time analog prototype, an integrator's output reacts
//! *instantaneously* to its input — there is no sample delay. The naive
//! discretisation breaks this: a unit-delay loop around an integrator emits
//! `y[n]` from `state[n−1]`, which mistunes the filter and lets resonance
//! diverge near Nyquist (Zavalishin TAOVAFD §4.1).
//!
//! The ZDF method (Zavalishin TAOVAFD §5; Stilson/Smith 1996) resolves the
//! instantaneous feedback algebraically: collect the closed-form expression
//! for the *solved* integrator outputs, run that per-sample, and update the
//! integrator equivalent-circuit registers (`ic`) afterwards. The DSP cost is
//! the same as the naive form; the only price is the topology-specific
//! algebra at coefficient time.
//!
//! ## Trait shape
//!
//! [`ZdfTopology<X, IN, OUT>`] declares one method:
//!
//! ```ignore
//! fn solve(&self, states: [f32; X], x: [f32; IN]) -> ([f32; X], [f32; OUT]);
//! ```
//!
//! `states` are the integrator equivalent-circuit registers (length `X`);
//! the return pair is `(next_states, outputs)`. The topology owns its
//! coefficients (e.g. `alpha`, `k` for the ladder) and updates them via a
//! topology-specific `set_params` — the trait doesn't dictate how.
//!
//! [`ZdfSolve<T, X, IN, OUT>`] is the `Sf<IN, OUT>` adapter: holds the
//! topology and the integrator state vector, dispatches `step` through the
//! topology's `solve`. The Layer-2 [`crate::Ladder`] wraps it with a
//! friendly `set_params(fc, q, fs)`; the Moog ladder is the one topology.

use fugue_kernel::math;
use fugue_kernel::Sf;

/// A ZDF filter topology — the algebraic relationship between integrator
/// states, inputs, and outputs at a single sample step, with instantaneous
/// feedback resolved in closed form.
///
/// Implementors own their coefficients (e.g. the per-stage `alpha` and
/// the feedback gain `k` for the ladder). The `solve` method returns the
/// updated state vector and the projected outputs; the surrounding
/// [`ZdfSolve`] adapter handles state storage and `Sf` semantics.
pub trait ZdfTopology<const X: usize, const IN: usize, const OUT: usize> {
    /// Resolve instantaneous feedback for one sample.
    ///
    /// - `states`: integrator equivalent-circuit registers (`ic1`, `ic2`, …)
    /// - `x`: current input frame
    ///
    /// Returns `(next_states, outputs)`. The adapter writes `next_states`
    /// into its register file before returning `outputs` to the caller.
    fn solve(&self, states: [f32; X], x: [f32; IN]) -> ([f32; X], [f32; OUT]);
}

/// `Sf<IN, OUT>` adapter over a [`ZdfTopology`]. Owns the integrator
/// state vector; defers per-sample algebra to the topology's `solve`.
///
/// Construct from any topology via [`ZdfSolve::new`]. The state vector
/// starts at zero.
pub struct ZdfSolve<T, const X: usize, const IN: usize, const OUT: usize> {
    topology: T,
    states: [f32; X],
}

impl<T, const X: usize, const IN: usize, const OUT: usize> ZdfSolve<T, X, IN, OUT> {
    pub fn new(topology: T) -> Self {
        Self {
            topology,
            states: [0.0_f32; X],
        }
    }

    pub fn topology_mut(&mut self) -> &mut T {
        &mut self.topology
    }
}

impl<T, const X: usize, const IN: usize, const OUT: usize> Sf<IN, OUT>
    for ZdfSolve<T, X, IN, OUT>
where
    T: ZdfTopology<X, IN, OUT>,
{
    #[inline(always)]
    fn step(&mut self, x: [f32; IN]) -> [f32; OUT] {
        let (next_states, y) = self.topology.solve(self.states, x);
        self.states = next_states;
        y
    }
}

// The state-variable filter behind `lpf` / `hpf` / `bpf` is the kernel's
// `fugue_kernel::svf::Svf`, not a `ZdfTopology` here: only the ladder's
// instantaneous loop needs the closed-form resolver.

// ─────────────────────────────────────────────────────────────────────────────
// Topology: Moog ladder (linear ZDF/TPT form, Zavalishin §6.5).
//
// This is the *linear* ladder — four cascaded TPT one-poles with global
// negative feedback, no per-stage saturator in the audio path (Huovilainen
// 2004's per-stage `tanh` is not implemented). The closed-form resolve below
// follows Faust's linear `ve.moogLadder`; only the integrator states are
// soft-limited, past a knee that quiet settings never reach.
// ─────────────────────────────────────────────────────────────────────────────

/// Coefficient pack for the ZDF Moog-ladder filter.
///
/// `g` is the pre-warped per-stage cutoff `tan(π·fc/fs)`; `k` is the global
/// feedback gain (`0 ≤ k ≤ 4` covers under-resonant up to self-oscillation).
///
/// The closed-form solve folds four cascaded TPT one-poles plus global
/// negative feedback into one expression. Each state is soft-limited
/// afterwards (`limit`) so a self-oscillating loop settles instead of
/// growing. Reference: Zavalishin TAOVAFD
/// §6.5 (revision 2.1.2, February 2020); Faust `ve.moogLadder`
/// (`vaeffects.lib`, Dario Sanfilippo)
/// uses the same derivation under a renamed coefficient.
///
/// ## Naming bridge to Faust
///
/// The Faust source names its per-stage coefficient `g`; we name ours
/// `alpha`. They are equivalent:
///
/// ```text
///   Faust:  g_F     = omegaWarp / (1 + omegaWarp)   with omegaWarp = tan(π·fc·T)
///   here:   alpha   = g       / (1 + g)             with g         = tan(π·fc/fs)
///   ⇒  alpha == g_F.
/// ```
///
/// ## Derivation
///
/// Each stage `i ∈ 0..4` has equivalent-circuit register `ic[i]`. The
/// TPT one-pole produces `v[i] = alpha·in[i] + (1−alpha)·ic[i]`. Cascade:
/// `in[0] = x − k·y`, `in[i] = v[i−1]`, `y = v[3]`. Expanding `v[3]` in
/// terms of `x` and the four `ic[]`:
///
/// ```text
///   G  = alpha^4                                     (instantaneous forward gain)
///   S  = (1−alpha) · ( alpha^3·ic[0] + alpha^2·ic[1]
///                     + alpha·ic[2] + ic[3] )       (state contribution)
///   y  = (G·x + S) / (1 + k·G)                       (instantaneous solve)
/// ```
///
/// matching `S` in Faust's `ve.moogLadder`:
/// `S = g³·(s1·(1−g)) + g²·(s2·(1−g)) + g·(s3·(1−g)) + (s4·(1−g))`.
pub struct LadderTopo {
    alpha: f32,
    one_minus_alpha: f32,
    alpha2: f32,
    alpha3: f32,
    alpha4: f32,
    k: f32,
    /// `1 / (1 + k·alpha4)` — the algebraic-loop denominator, cached as
    /// reciprocal so per-sample evaluation uses a multiply.
    inv_loop_denom: f32,
}

impl LadderTopo {
    /// Precomputes `alpha = g/(1+g)`, its powers `α²`, `α³`, `α⁴`,
    /// `1-alpha`, and the reciprocal of the algebraic-loop denominator
    /// `1 / (1 + k·alpha⁴)`. The caller ([`crate::Ladder`]) keeps
    /// `k ∈ [0, 4]`.
    #[inline]
    pub fn new(g: f32, k: f32) -> Self {
        let one = 1.0_f32;
        let alpha = g / (one + g);
        let one_minus_alpha = one - alpha;
        let alpha2 = alpha * alpha;
        let alpha3 = alpha2 * alpha;
        let alpha4 = alpha2 * alpha2;
        let inv_loop_denom = one / (one + k * alpha4);
        Self { alpha, one_minus_alpha, alpha2, alpha3, alpha4, k, inv_loop_denom }
    }
}

/// Below this magnitude an integrator state passes untouched.
const STATE_KNEE: f32 = 4.0;
/// No integrator state ever exceeds this magnitude.
const STATE_CEIL: f32 = 6.0;

/// Soft limit on one integrator state: the identity up to `STATE_KNEE`,
/// then a `tanh` knee that never passes `STATE_CEIL`.
///
/// The linear ladder at `k = 4` has its poles on the unit circle, so any
/// energy near the cutoff grows without bound. Limiting the states is the
/// analog behaviour (the real circuit saturates) and leaves every quieter
/// setting bit-for-bit linear: at q = 0 the states stay under the knee for
/// inputs up to about ±2.5, and every `examples/` patch renders unchanged at
/// 44.1 and 48 kHz. A full-scale saw at q = 1 comes out within ±2.5
/// (`ladder_at_full_resonance_stays_bounded`).
#[inline(always)]
fn limit(s: f32) -> f32 {
    let m = s.abs();
    if m <= STATE_KNEE {
        s
    } else {
        let span = STATE_CEIL - STATE_KNEE;
        (STATE_KNEE + span * math::tanh((m - STATE_KNEE) / span)).copysign(s)
    }
}

impl ZdfTopology<4, 1, 1> for LadderTopo {
    #[inline(always)]
    fn solve(&self, states: [f32; 4], x: [f32; 1]) -> ([f32; 4], [f32; 1]) {
        // The instantaneous loop equation:
        //   y = G · (x - k·y) + S
        //   y · (1 + k·G) = G·x + S
        //   y = (G·x + S) / (1 + k·G)
        //
        // where G = alpha^4 is the instantaneous forward gain of four cascaded
        // one-poles, and S is the contribution from the four ic[] states.
        // All derived coefficients land here as already-cached scalars; the
        // hot path is six multiplies and four adds, plus the per-stage TPT
        // reconstruction.
        let two = 2.0_f32;
        let alpha = self.alpha;
        let one_minus_alpha = self.one_minus_alpha;
        let alpha2 = self.alpha2;
        let alpha3 = self.alpha3;
        let alpha4 = self.alpha4;
        let k = self.k;

        let state_sum = one_minus_alpha
            * (alpha3 * states[0] + alpha2 * states[1] + alpha * states[2] + states[3]);
        let y = (alpha4 * x[0] + state_sum) * self.inv_loop_denom;

        // Reconstruct the per-stage inputs and outputs to update each ic[].
        let in0 = x[0] - k * y;
        let v0 = alpha * in0 + one_minus_alpha * states[0];
        let v1 = alpha * v0 + one_minus_alpha * states[1];
        let v2 = alpha * v1 + one_minus_alpha * states[2];
        let v3 = alpha * v2 + one_minus_alpha * states[3];

        let next0 = limit(two * v0 - states[0]);
        let next1 = limit(two * v1 - states[1]);
        let next2 = limit(two * v2 - states[2]);
        let next3 = limit(two * v3 - states[3]);

        ([next0, next1, next2, next3], [v3])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `g = tan(π · fc / fs)` test helper.
    fn prewarp(fc: f32, fs: f32) -> f32 {
        math::tan(core::f32::consts::PI * fc / fs)
    }

    #[test]
    fn moog_ladder_low_pass_attenuates_high_frequency_and_is_finite() {
        // The Moog ladder LP must (a) attenuate the high band, (b) stay
        // finite — divergence at high k is exactly what the ZDF method
        // promises to suppress.
        let fs = 48_000.0_f32;
        let fc = 500.0_f32;
        let g = prewarp(fc, fs);
        let k = 3.5_f32; // near self-oscillation
        let mut moog: ZdfSolve<LadderTopo, 4, 1, 1> =
            ZdfSolve::new(LadderTopo::new(g, k));

        let f_test = 8_000.0_f32;
        let mut peak = 0.0_f32;
        for n in 0..(fs as usize) {
            let phase = 2.0 * core::f32::consts::PI * f_test * (n as f32) / fs;
            let x = math::sin(phase);
            let [y] = Sf::<1, 1>::step(&mut moog, [x]);
            assert!(y.is_finite(), "Moog ladder output non-finite at step {n}");
            if n > 4096 {
                peak = peak.max(y.abs());
            }
        }
        // 4-pole rolloff: 4·6 = 24 dB/oct slope. 8 kHz / 500 Hz ≈ 4 octaves
        // above fc → very deep attenuation. Loose bound: well under 0.2.
        assert!(
            peak < 0.2,
            "Moog ladder should attenuate 8 kHz at fc=500 Hz; peak was {peak}",
        );
    }

    /// Reference: a naïve cascade of four TPT one-poles with **no** global
    /// feedback. At `k = 0` the ZDF Moog ladder reduces to this exact
    /// cascade, so sample-for-sample agreement is the strong "no
    /// coefficient bugs" gate. Adapted directly from Faust
    /// `vaeffects.lib:moogLadder` with the `k·S` and `k·G` terms zeroed.
    struct CascadeReference {
        s: [f32; 4],
        alpha: f32,
    }

    impl CascadeReference {
        fn new(alpha: f32) -> Self {
            Self { s: [0.0; 4], alpha }
        }

        fn step(&mut self, x: f32) -> f32 {
            let a = self.alpha;
            let oma = 1.0 - a;
            let in0 = x; // no feedback: in[0] = x exactly
            let v0 = a * in0 + oma * self.s[0];
            let v1 = a * v0 + oma * self.s[1];
            let v2 = a * v1 + oma * self.s[2];
            let v3 = a * v2 + oma * self.s[3];
            // TPT update: s' = 2·v − s.
            self.s[0] = 2.0 * v0 - self.s[0];
            self.s[1] = 2.0 * v1 - self.s[1];
            self.s[2] = 2.0 * v2 - self.s[2];
            self.s[3] = 2.0 * v3 - self.s[3];
            v3
        }
    }

    #[test]
    fn moog_ladder_at_k_zero_matches_naive_cascade_sample_for_sample() {
        // Drive both at k=0 and assert agreement to 1e-5.
        let fs = 48_000.0_f32;
        let fc = 1_200.0_f32;
        let g = prewarp(fc, fs);
        let alpha = g / (1.0 + g);

        let mut zdf: ZdfSolve<LadderTopo, 4, 1, 1> =
            ZdfSolve::new(LadderTopo::new(g, 0.0));
        let mut cascade = CascadeReference::new(alpha);

        let mut acc = 1_u32;
        for n in 0..4096 {
            acc = acc.wrapping_mul(1664525).wrapping_add(1013904223);
            let x = (acc as f32) / (u32::MAX as f32) * 2.0 - 1.0;
            let [y_zdf] = Sf::<1, 1>::step(&mut zdf, [x]);
            let y_cas = cascade.step(x);
            // Closed-form expansion vs sample-for-sample cascade can drift
            // by a few ulps from FP associativity. 1e-5 absolute is loose
            // enough to absorb that and tight enough to catch a real bug.
            assert!(
                (y_zdf - y_cas).abs() < 1e-5,
                "n={n}: ZDF={y_zdf} cascade={y_cas} diff={d}",
                d = y_zdf - y_cas,
            );
        }
    }

    #[test]
    fn moog_ladder_dc_gain_is_near_unity_at_low_k() {
        // At k=0 (no resonance) the ladder is just four cascaded LPs.
        // DC gain → 1 in steady state. Settle long enough for all four
        // states to stabilise.
        let fs = 48_000.0_f32;
        let fc = 1_000.0_f32;
        let g = prewarp(fc, fs);
        let k = 0.0_f32;
        let mut moog: ZdfSolve<LadderTopo, 4, 1, 1> =
            ZdfSolve::new(LadderTopo::new(g, k));

        let mut y = 0.0_f32;
        for _ in 0..8192 {
            y = Sf::<1, 1>::step(&mut moog, [1.0])[0];
        }
        assert!(
            (y - 1.0).abs() < 1e-3,
            "Moog ladder DC gain at k=0 should be 1, got {y}",
        );
    }

    #[test]
    fn moog_ladder_self_oscillates_near_k_four() {
        // At k=4 the analog ladder oscillates at fc. The ZDF form should
        // sustain (not diverge, not decay) a small disturbance. Test: the
        // long-tail RMS stays comparable to the early transient — no
        // unbounded growth, no full decay.
        let fs = 48_000.0_f32;
        let fc = 440.0_f32;
        let g = prewarp(fc, fs);
        let k = 4.0_f32;
        let mut moog: ZdfSolve<LadderTopo, 4, 1, 1> =
            ZdfSolve::new(LadderTopo::new(g, k));

        // Impulse perturbation.
        let _ = Sf::<1, 1>::step(&mut moog, [1.0]);
        let mut rms_sq = 0.0_f64;
        let n_tail: usize = 8192;
        // Discard transient.
        for _ in 0..4096 {
            Sf::<1, 1>::step(&mut moog, [0.0]);
        }
        for _ in 0..n_tail {
            let [y] = Sf::<1, 1>::step(&mut moog, [0.0]);
            rms_sq += (y as f64) * (y as f64);
        }
        let rms = (rms_sq / n_tail as f64).sqrt();
        // Sustained oscillation: RMS measurably > 0 (not numerical noise).
        // Bounded: not blowing up to infinity.
        assert!(
            rms > 1e-6 && rms < 100.0,
            "Moog ladder at k=4 should self-oscillate (RMS > 0, finite); got RMS={rms}",
        );
    }
}
