//! Four-state ADSR envelope (Attack/Decay/Sustain/Release).
//!
//! Inputs: `[attack_seconds, decay_seconds, sustain_level, release_seconds,
//! gate, trig]`. Times are *to-99%* (same convention as [`crate::Ar`]);
//! sustain is a linear level in `[0, 1]`.
//!
//! Two event wires: `gate` is a held **level** —
//! high while a note sounds — and `trig` is a one-frame **impulse** at each
//! onset. Attack fires on a **gate rise OR a trig edge**; release fires when the
//! gate falls, in the attack too. Struck with the gate low, by `trig` alone, the
//! envelope finishes its attack and then releases. So a gate-only feed starts
//! and releases on the same edges as Faust's `en.adsr` (whose segments are
//! linear, where these are exponential: `docs/DIVERGENCES.md`), while a trig
//! arriving under a held gate re-strikes the envelope — the hardware-ADSR
//! retrigger input, and what makes `"1 1"` play twice.
//!
//! A re-attack ramps from the **current** env value (no reset to zero), so
//! there is no discontinuity mid-note; a `sustain = 1` envelope therefore ties
//! across a re-strike (1 → 1 is a no-op — correct organ behaviour). With
//! `attack` at 0 s each strike is one frame at 1 and then the fall, which is
//! the one-shot of the library's drums (`adsr(0s, decay, 0, decay, 0, trig)`).
//!
//! Per-stage IIR target with `τ = t99 / ln(100)`.

use fugue_kernel::Sf;

use crate::coef::{LN_100, OnePoleCoef, clamp_or};

/// IIR attack target. The exponential converges asymptotically and would
/// take infinite time to reach 1.0 exactly; aiming past 1.0 ensures the
/// envelope crosses 1.0 in finite time. Calibration: at `t = attack_t99`,
/// the env should equal 1.0 exactly. Solving `1.0 = target · (1 − e^(−ln 100))`
/// gives `target = 1/0.99 ≈ 1.01010101`, which is the precise overshoot
/// that aligns "user says attack = 5 ms" with "env hits peak at 5 ms."
const ATTACK_OVERSHOOT: f32 = 1.0 / 0.99;

#[derive(Copy, Clone, PartialEq, Debug)]
enum Phase {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

pub struct Adsr {
    phase: Phase,
    env: f32,
    last_gate: f32,
    last_trig: f32,
    sr: f32,
    /// Caches `coef = exp(-1/(τ·sr))`; τ is constant within a phase and
    /// moves only at phase transitions. See [`OnePoleCoef`].
    coef_cache: OnePoleCoef,
}

impl Adsr {
    pub fn new(sr: f32) -> Self {
        Self {
            phase: Phase::Idle,
            env: 0.0,
            last_gate: 0.0,
            last_trig: 0.0,
            sr: sr.max(1.0),
            coef_cache: OnePoleCoef::new(),
        }
    }
}

impl Sf<6, 1> for Adsr {
    #[inline(always)]
    fn step(&mut self, x: [f32; 6]) -> [f32; 1] {
        let attack_t99 = x[0].max(1e-9);
        let decay_t99 = x[1].max(1e-9);
        let sustain = clamp_or(x[2], 0.0, 1.0, 0.0);
        let release_t99 = x[3].max(1e-9);
        let gate = x[4];
        let trig = x[5];

        let gate_on = gate > 0.5;
        let prior_on = self.last_gate > 0.5;
        let trig_edge = trig > 0.5 && self.last_trig <= 0.5;
        // Attack on a gate rise or a trig edge; the two coincide at a bare
        // drive's first onset, and `Phase::Attack` is idempotent. Release when the
        // gate falls, and past the attack while it is low: a strike with no gate
        // gets to its peak, and does not hang at sustain with nothing to close it.
        if (gate_on && !prior_on) || trig_edge {
            // Ramps from the current `env` — no reset, so a re-strike mid-note
            // is continuous.
            self.phase = Phase::Attack;
        } else if !gate_on && (prior_on || matches!(self.phase, Phase::Decay | Phase::Sustain)) {
            self.phase = Phase::Release;
        }
        self.last_gate = gate;
        self.last_trig = trig;

        let (target, t99) = match self.phase {
            Phase::Idle => (0.0, 1e-3),
            Phase::Attack => (ATTACK_OVERSHOOT, attack_t99),
            Phase::Decay => (sustain, decay_t99),
            Phase::Sustain => (sustain, 1e-3),
            Phase::Release => (0.0, release_t99),
        };
        let tau = t99 / LN_100;
        let coef = self.coef_cache.get(tau, self.sr);
        let was = self.env;
        self.env = coef * was + (1.0 - coef) * target;

        // Phase transitions.
        match self.phase {
            Phase::Attack if self.env >= 1.0 => {
                self.env = 1.0;
                self.phase = Phase::Decay;
            }
            // An attack too slow for an `f32` to climb, and no gate to end it.
            Phase::Attack if !gate_on && self.env <= was => self.phase = Phase::Release,
            Phase::Decay if (self.env - sustain).abs() < 1e-3 => {
                self.env = sustain;
                self.phase = Phase::Sustain;
            }
            Phase::Release if self.env < 1e-4 => {
                self.env = 0.0;
                self.phase = Phase::Idle;
            }
            _ => {}
        }
        [self.env]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adsr_attack_reaches_99_percent_in_attack_time() {
        // Time-to-99% is the user-facing convention (as `Ar`).
        // At fs=48k, attack=5 ms ⇒ envelope must reach
        // ≈1.0 after 5 ms of gate-on.
        let fs = 48_000.0_f32;
        let mut a = Adsr::new(fs);
        let attack = 0.005_f32;
        let n = (fs * attack) as usize;
        let mut last = 0.0_f32;
        for _ in 0..n {
            last = Sf::<6, 1>::step(&mut a, [attack, 0.100, 0.5, 0.500, 1.0, 0.0])[0];
        }
        // The attack target overshoots to 1/0.99 so the env crosses 1.0 at
        // the attack time; once crossed, the state machine clamps to 1.0 and
        // transitions to Decay. By 5 ms the envelope is at the transition
        // boundary (≈1.0) or just into Decay heading toward sustain=0.5.
        assert!(
            last > 0.97 && last < 1.01,
            "attack=5ms should reach ≈1.0 at 5 ms, got {last}",
        );
    }

    #[test]
    fn adsr_decay_reaches_sustain_in_decay_time() {
        // After attack completes, decay should bring env to sustain within
        // the decay time-to-99%. Test: hold gate high; check env hits
        // ≈sustain after (attack + decay).
        let fs = 48_000.0_f32;
        let mut a = Adsr::new(fs);
        let attack = 0.005_f32;
        let decay = 0.020_f32;
        let sustain = 0.4_f32;
        let n = (fs * (attack + decay)) as usize;
        let mut last = 0.0_f32;
        for _ in 0..n {
            last = Sf::<6, 1>::step(&mut a, [attack, decay, sustain, 0.500, 1.0, 0.0])[0];
        }
        // After A+D the env should be very close to sustain. Tolerance
        // ±5% absolute (time-to-99% gives 1% remaining gap at the boundary,
        // plus float-precision slack).
        assert!(
            (last - sustain).abs() < 0.05,
            "after attack+decay env should be ≈ sustain={sustain}, got {last}",
        );
    }

    #[test]
    fn adsr_release_reaches_one_percent_in_release_time() {
        // Drive to sustain, drop gate, verify env falls to ≤1% within
        // the release time-to-99%.
        let fs = 48_000.0_f32;
        let mut a = Adsr::new(fs);
        let attack = 0.005_f32;
        let decay = 0.020_f32;
        let sustain = 0.5_f32;
        let release = 0.050_f32;
        // Settle at sustain.
        for _ in 0..(fs as usize / 4) {
            Sf::<6, 1>::step(&mut a, [attack, decay, sustain, release, 1.0, 0.0]);
        }
        // Drop gate; run for `release` seconds.
        let n = (fs * release) as usize;
        let mut last = sustain;
        for _ in 0..n {
            last = Sf::<6, 1>::step(&mut a, [attack, decay, sustain, release, 0.0, 0.0])[0];
        }
        // Release time-to-99% from sustain=0.5: residual at 1% of sustain ≈ 0.005.
        // Allow up to 1.5% absolute (the IIR is asymptotic; integer-sample
        // truncation can leave a tiny residual).
        assert!(
            last < 0.015,
            "after release=50ms from sustain=0.5, env should be ≤0.015, got {last}",
        );
    }

    #[test]
    fn adsr_reaches_sustain_then_releases_to_zero() {
        let fs = 48_000.0_f32;
        let mut adsr = Adsr::new(fs);
        let attack = 0.005_f32;
        let decay = 0.020_f32;
        let sustain = 0.6_f32;
        let release = 0.050_f32;

        // Gate-on for 200 ms — long enough to reach sustain.
        let n_on = (fs * 0.200) as usize;
        let mut env_at_sustain = 0.0_f32;
        for _ in 0..n_on {
            env_at_sustain =
                Sf::<6, 1>::step(&mut adsr, [attack, decay, sustain, release, 1.0, 0.0])[0];
        }
        assert!(
            (env_at_sustain - sustain).abs() < 0.05,
            "expected env ≈ {sustain}, got {env_at_sustain}",
        );

        // Gate-off for 200 ms — env should decay to ≈0.
        let n_off = (fs * 0.200) as usize;
        let mut last = env_at_sustain;
        for _ in 0..n_off {
            last = Sf::<6, 1>::step(&mut adsr, [attack, decay, sustain, release, 0.0, 0.0])[0];
        }
        assert!(last < 0.01, "expected env ≈ 0 after release, got {last}");
    }

    /// One frame of `trig` under a held gate re-strikes the envelope — the
    /// `"1 1"` case. The gate never moves, so a gate-only ADSR would fuse the
    /// two onsets into one gesture.
    #[test]
    fn adsr_trig_edge_restrikes_under_a_held_gate() {
        let fs = 48_000.0_f32;
        let (a, d, s, r) = (0.005_f32, 0.020_f32, 0.3_f32, 0.050_f32);
        let mut e = Adsr::new(fs);
        // Settle at sustain (gate high throughout, one trig at the first frame).
        let mut env = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 1.0])[0];
        for _ in 0..(fs as usize / 4) {
            env = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 0.0])[0];
        }
        assert!((env - s).abs() < 0.05, "expected sustain ≈ {s}, got {env}");

        // A one-frame impulse with the gate still high: the env must climb back
        // toward the peak, i.e. re-attack.
        Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 1.0]);
        let mut peak = 0.0_f32;
        for _ in 0..(fs * a) as usize {
            peak = peak.max(Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 0.0])[0]);
        }
        assert!(peak > 0.97, "trig under a held gate must re-attack, peaked {peak}");
    }

    /// The re-attack ramps from the *current* env value, so a re-strike never
    /// introduces a step discontinuity (which would click). Pins the
    /// no-reset-to-zero contract.
    #[test]
    fn adsr_restrike_has_no_discontinuity() {
        let fs = 48_000.0_f32;
        let (a, d, s, r) = (0.005_f32, 0.020_f32, 0.3_f32, 0.050_f32);
        let mut e = Adsr::new(fs);
        let mut prev = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 1.0])[0];
        for _ in 0..(fs as usize / 4) {
            prev = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 0.0])[0];
        }
        // The single largest per-frame jump across the re-strike. A reset-to-0
        // would show |Δ| ≈ sustain; a ramp-from-current shows the attack slope,
        // which over 5 ms at 48 kHz is ~1/240 per frame.
        let mut max_jump = 0.0_f32;
        for i in 0..(fs * a) as usize {
            let trig = if i == 0 { 1.0 } else { 0.0 };
            let v = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, trig])[0];
            max_jump = max_jump.max((v - prev).abs());
            prev = v;
        }
        assert!(max_jump < 0.02, "re-attack must be continuous, max jump {max_jump}");
    }

    /// A gate alone opens the envelope, so an all-`~`
    /// trig over a held gate is a legato drone, not silence: `en.adsr`'s gate
    /// logic with no trig patched.
    #[test]
    fn adsr_gate_alone_attacks_and_sustains() {
        let fs = 48_000.0_f32;
        let (a, d, s, r) = (0.005_f32, 0.020_f32, 0.5_f32, 0.050_f32);
        let mut e = Adsr::new(fs);
        let mut env = 0.0_f32;
        for _ in 0..(fs as usize / 4) {
            env = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 0.0])[0];
        }
        assert!((env - s).abs() < 0.05, "gate-only must reach sustain, got {env}");
    }

    /// A `sustain = 1` envelope ties across a re-strike: 1 → 1 is a no-op, so
    /// `"1 1"` on an organ patch is one continuous tone, not two.
    #[test]
    fn adsr_full_sustain_ties_across_a_restrike() {
        let fs = 48_000.0_f32;
        let (a, d, s, r) = (0.005_f32, 0.020_f32, 1.0_f32, 0.050_f32);
        let mut e = Adsr::new(fs);
        for _ in 0..(fs as usize / 4) {
            Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 0.0]);
        }
        let before = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 0.0])[0];
        let at_trig = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, 1.0])[0];
        assert!(
            (before - 1.0).abs() < 1e-3 && (at_trig - 1.0).abs() < 1e-3,
            "sustain=1 must tie across a trig ({before} → {at_trig})",
        );
    }

    /// Struck by `trig` alone the envelope reaches its peak, and with nothing to
    /// hold it there it releases.
    #[test]
    fn adsr_struck_without_a_gate_finishes_its_attack_and_releases() {
        let fs = 48_000.0_f32;
        for a in [0.0_f32, 0.001, 0.005, 0.5] {
            let (d, s, r) = (0.020_f32, 0.5_f32, 0.010_f32);
            let mut e = Adsr::new(fs);
            let (mut peak, mut at, mut last) = (0.0_f32, 0, 1.0);
            for i in 0..(fs * (a + 0.1)) as usize {
                last = Sf::<6, 1>::step(&mut e, [a, d, s, r, 0.0, if i == 0 { 1.0 } else { 0.0 }])[0];
                if last > peak {
                    (peak, at) = (last, i);
                }
            }
            assert!((peak - 1.0).abs() < 0.01, "attack {a} s: peaked at {peak}");
            assert!((at as f32 - fs * a).abs() <= fs * a * 0.01 + 1.0, "attack {a} s: at its peak after {at} samples");
            assert!(last < 0.01, "attack {a} s: a strike must release, not hang at {last}");
        }
    }

    /// Past about 30 s an attack is too slow for an `f32`: it stops short of 1.
    /// Struck without a gate, it releases from there.
    #[test]
    fn adsr_struck_without_a_gate_ends_however_long_its_attack() {
        for a in [60.0_f32, f32::INFINITY] {
            let mut e = Adsr::new(48_000.0);
            let mut last = 1.0;
            for i in 0..48_000 * 60 {
                last = Sf::<6, 1>::step(&mut e, [a, 0.020, 0.5, 0.010, 0.0, if i == 0 { 1.0 } else { 0.0 }])[0];
            }
            assert!(last < 0.01, "attack {a} s: hangs at {last}");
        }
    }

    /// A gate that falls during the attack releases there and then, struck or not,
    /// as `en.adsr` does.
    #[test]
    fn adsr_gate_falling_in_the_attack_releases() {
        let (a, d, s, r) = (0.010_f32, 0.020_f32, 0.5_f32, 0.050_f32);
        for trig in [0.0_f32, 1.0] {
            let mut e = Adsr::new(48_000.0);
            let mut env = 0.0;
            for i in 0..48 {
                env = Sf::<6, 1>::step(&mut e, [a, d, s, r, 1.0, if i == 0 { trig } else { 0.0 }])[0];
            }
            for _ in 0..480 {
                let next = Sf::<6, 1>::step(&mut e, [a, d, s, r, 0.0, 0.0])[0];
                assert!(next < env, "rose from {env} to {next} with the gate down");
                env = next;
            }
        }
    }
}
