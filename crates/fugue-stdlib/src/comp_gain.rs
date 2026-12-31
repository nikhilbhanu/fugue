//! `comp_gain` — the gain of a feed-forward peak compressor, not the audio.
//!
//! Inputs `[key, thresh_db, ratio, attack_s, release_s]`; the output is a
//! linear gain in `[0, 1]` to multiply into the audio: `x * comp_gain(x, …)`.
//! The key is what the detector hears, so a sidechain, one detector for both
//! sides of a bus (`max(abs(l), abs(r))`) and a look-ahead (the audio
//! through `delay`, the key not) are ordinary wiring, not modes.
//!
//! The textbook peak compressor (Giannoulis, Massberg and Reiss, JAES 2012): hard knee,
//! detector before the gain computer. Written from Bart Brouns'
//! `co.peak_compression_gain_mono` (Faust's compressors.lib, GPL-3.0-only). Reference: Faust's envelope follower
//! `an.amp_follower_ar(att, rel)` (analyzers.lib), and the curve below written out.
//! `fugue-validate/tests/oracle_comp_gain.rs` holds it to that.
//!
//! ```text
//! e[n] = (1 − c)·|key| + c·e[n−1]      c = pole(att) if |key| > e[n−1], else pole(rel)
//! pole(τ) = exp(−(1/SR)/τ), and 0 for τ < f32::EPSILON (τ is the time to 63 % of a step)
//! L = 20·log10(max(e, f32::MIN_POSITIVE))
//! gain = 10^(−0.05·(1 − 1/ratio)·(L − thresh))  if L > thresh, else 1
//! ```
//!
//! | port | unit | range | at the edge |
//! |---|---|---|---|
//! | `key` | linear | any | silence or a zero key gives a gain of exactly 1; a NaN or ∞ key makes the gain NaN from then on |
//! | `thresh` | dB | any | |
//! | `ratio` | | `[1, ∞]` | below 1 reads as 1 (gain 1); `∞` is a hard limiter at `thresh` |
//! | `attack`, `release` | s | `[0, ∞)` | below `f32::EPSILON`, or negative, is instant |
//!
//! The clamps on `ratio` and the times are written into the emitted Faust as
//! `max(1.0, ratio)` / `max(0.0, t)`, so the reference computes the same thing.
//! Hard knee, no make-up gain, no look-ahead inside the stage. The poles and
//! `0.05·(1 − 1/ratio)` are recomputed only when `attack`, `release` or
//! `ratio` change, in the operation order Faust's generated C++ uses.

use fugue_kernel::math;
use fugue_kernel::Sf;

pub struct CompGain {
    env: f32,
    inv_sr: f32,
    /// `[attack, release, ratio]` as last seen; NaN forces the first compute.
    last: [f32; 3],
    att_pole: f32,
    rel_pole: f32,
    /// `0.05·(1 − 1/ratio)`: dB over the threshold → exponent of ten.
    k: f32,
}

impl CompGain {
    pub fn new(sr: f32) -> Self {
        Self {
            env: 0.0,
            inv_sr: 1.0 / sr.clamp(1.0, 192_000.0),
            last: [f32::NAN; 3],
            att_pole: 0.0,
            rel_pole: 0.0,
            k: 0.0,
        }
    }

    /// As Faust's `ba.tau2pole`.
    fn pole(&self, tau: f32) -> f32 {
        let tau = tau.max(0.0);
        if tau < f32::EPSILON { 0.0 } else { math::exp(-(self.inv_sr / tau)) }
    }
}

impl Sf<5, 1> for CompGain {
    #[inline(always)]
    fn step(&mut self, x: [f32; 5]) -> [f32; 1] {
        let [key, thresh, ratio, att, rel] = x;
        if [att, rel, ratio] != self.last {
            self.last = [att, rel, ratio];
            self.att_pole = self.pole(att);
            self.rel_pole = self.pole(rel);
            self.k = 0.05 * (1.0 - 1.0 / ratio.max(1.0));
        }
        let a = key.abs();
        let c = if a > self.env { self.att_pole } else { self.rel_pole };
        self.env = a * (1.0 - c) + self.env * c;
        let level = 20.0 * math::log10(self.env.max(f32::MIN_POSITIVE));
        // At a ratio of 1 nothing is over, even a threshold of −∞: 0 · ∞ is no number.
        let over = if level > thresh && self.k != 0.0 { level - thresh } else { 0.0 };
        // A non-finite envelope latches; its gain must not read as unity
        // (the `max` above would turn NaN into silence-level), so it renders NaN.
        [if self.env.is_finite() { math::pow(10.0_f32, -(self.k * over)) } else { f32::NAN }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn run(c: &mut CompGain, key: impl Fn(usize) -> f32, n: usize, p: [f32; 4]) -> Vec<f32> {
        (0..n).map(|i| c.step([key(i), p[0], p[1], p[2], p[3]])[0]).collect()
    }

    fn sine(db: f32) -> impl Fn(usize) -> f32 {
        let a = math::pow(10.0_f32, db / 20.0);
        move |i| a * math::sin(core::f32::consts::TAU * 1000.0 * i as f32 / SR)
    }

    fn db(x: f32) -> f32 {
        20.0 * math::log10(x)
    }

    #[test]
    fn unity_below_threshold_and_for_silence() {
        let mut c = CompGain::new(SR);
        let g = run(&mut c, sine(-30.0), 48_000, [-20.0, 4.0, 0.005, 0.1]);
        assert!(g.iter().all(|&g| g == 1.0));
        for key in [0.0, -0.0] {
            let mut c = CompGain::new(SR);
            let g = run(&mut c, |_| key, 4800, [-20.0, 1e6, 0.0, 0.0]);
            assert!(g.iter().all(|&g| g == 1.0), "zero key must give gain 1");
        }
    }

    #[test]
    fn static_curve_is_over_divided_by_ratio() {
        // A steady 1 kHz sine whose peak is 12 dB over the threshold comes out
        // 12/ratio dB over it. Instant attack and a long release hold `e` on
        // the peak, so the curve is read cleanly.
        for ratio in [2.0_f32, 4.0, 10.0] {
            let mut c = CompGain::new(SR);
            let g = run(&mut c, sine(-8.0), 48_000, [-20.0, ratio, 0.0, 10.0]);
            let out_db = -8.0 + db(g[47_999]);
            let want = -20.0 + 12.0 / ratio;
            assert!((out_db - want).abs() < 0.01, "ratio {ratio}: {out_db} vs {want}");
        }
    }

    #[test]
    fn huge_ratio_is_a_limiter_on_a_steady_tone() {
        let mut c = CompGain::new(SR);
        let k = sine(0.0);
        let g = run(&mut c, &k, 48_000, [-6.0, 1e9, 0.0, 10.0]);
        let peak = (40_000..48_000).map(|i| (k(i) * g[i]).abs()).fold(0.0, f32::max);
        assert!((db(peak) + 6.0).abs() < 0.01, "limited peak {} dB", db(peak));
        let mut c = CompGain::new(SR);
        let g = run(&mut c, |_| 1.0, 100, [-6.0, f32::INFINITY, 0.0, 0.0]);
        assert!((db(g[99]) + 6.0).abs() < 1e-4);
    }

    #[test]
    fn attack_and_release_times_are_time_constants() {
        // A DC step from 0 to 1: `e` reaches 1 − 1/e of the step after `att`;
        // stepping back to 0, it falls to 1/e of its value after `rel`.
        let (att, rel) = (0.010_f32, 0.100_f32);
        let mut c = CompGain::new(SR);
        let mut n = 0;
        while c.env < 1.0 - math::exp(-1.0_f32) {
            c.step([1.0, 0.0, 1.0, att, rel]);
            n += 1;
        }
        assert!((n as f32 / SR - att).abs() < 0.05 * att, "attack {n} samples");
        let from = c.env;
        let mut n = 0;
        while c.env > from * math::exp(-1.0_f32) {
            c.step([0.0, 0.0, 1.0, att, rel]);
            n += 1;
        }
        assert!((n as f32 / SR - rel).abs() < 0.05 * rel, "release {n} samples");
    }

    #[test]
    fn gain_never_exceeds_one_and_stays_finite() {
        let mut c = CompGain::new(SR);
        let mut s = 1u32;
        for i in 0..96_000 {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let key = (s as f32 / u32::MAX as f32 - 0.5) * 8.0 * ((i / 9_000) % 2) as f32;
            for p in [[-20.0, 0.5, 0.001, 0.05], [-40.0, 1e9, -1.0, 0.0], [0.0, f32::INFINITY, 0.0, 1.0]] {
                let g = c.step([key, p[0], p[1], p[2], p[3]])[0];
                assert!(g.is_finite() && (0.0..=1.0).contains(&g), "gain {g}");
            }
        }
    }

    #[test]
    fn a_ratio_of_one_is_a_gain_of_one_at_any_threshold() {
        for thresh in [f32::NEG_INFINITY, f32::MIN, -20.0, 0.0, f32::INFINITY] {
            for ratio in [1.0, 0.5, f32::NAN] {
                for key in [0.0, 0.5, 1e30] {
                    let g = run(&mut CompGain::new(SR), |_| key, 100, [thresh, ratio, 0.005, 0.1]);
                    assert!(g.iter().all(|&g| g == 1.0), "threshold {thresh}, ratio {ratio}, key {key}: {:?}", &g[..4]);
                }
            }
        }
    }

    /// A broken key renders broken: the gain goes non-finite with the
    /// envelope and stays so, rather than reading as no compression.
    #[test]
    fn a_non_finite_key_propagates() {
        for bad in [f32::NAN, f32::INFINITY] {
            let mut c = CompGain::new(SR);
            let g = run(&mut c, |i| if i == 100 { bad } else { 0.5 }, 4800, [-20.0, 4.0, 0.0, 0.05]);
            assert!(g[..100].iter().all(|g| g.is_finite()));
            assert!(g[100..].iter().all(|g| !g.is_finite()), "{bad}: gain {:?}", &g[100..104]);
        }
    }
}
