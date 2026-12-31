//! `tape` — a fixed tape loop with one record head and one play head.
//!
//! Surface: `in |> tape(rec, len:s, pos:s, speed, trig)`; one output.
//! This is the stage with the longest buffer: up to `1 << 21` samples (43.7 s
//! at 48 kHz, 8 MB of `f32`), as long as `len` can get, allocated once at
//! construction; every delay-family stage keeps its 65 536-sample cap. It is a record-then-replay
//! loop, as on a tape looper or a sampler's loop mode; cubic read is the
//! Catmull-Rom Hermite spline (Niemitalo, "Polynomial interpolators for
//! high-quality resampling").
//!
//! | port    | type            | range / contract                             |
//! |---------|-----------------|----------------------------------------------|
//! | `in`    | audio           | sound-on-sound input                         |
//! | `rec`   | bare Real       | clamped `[0, 1]`; 1 replaces, 0 freezes      |
//! | `len`   | time (s)        | `L = clamp(round(len·sr), 4, 1<<21)`         |
//! | `pos`   | time (s)        | play-head start point on a rising `trig`     |
//! | `speed` | signed bare Real| 1 normal, 0.5 octave down, -1 reverse, 0 stop|
//! | `trig`  | Bool event      | rising edge through 0.5 jumps to `pos`       |
//!
//! Record head `w` is an integer advancing 1 per sample, wrapping to 0 at `L`
//! (and to 0 if `L` shrinks below it). Each sample, *before* the read:
//! `buf[w] = in·r + buf[w]·(1 − r)`. `r = 0` skips the write entirely (tape
//! bit-identical), `r = 1` stores `in` outright.
//!
//! Play head `phi` is an `f64` sample position (an `f32` position at 2^21
//! resolves only 1/8 sample, audible as jitter on a moving read). It is
//! wrapped into `[0, L)`, read with 4-point cubic interpolation whose four
//! taps wrap modulo `L` (the seam interpolates cleanly), then advanced by
//! `speed`. With no trig ever it free-runs from 0: a plain looper. At
//! `speed = 1` with `phi == w` the head reads what it just wrote, so with
//! `rec = 1` the output is the input; once `rec = 0` it replays the loop.
//!
//! While recording, the tape holds a splice at the record head: new audio
//! behind it, old audio ahead. Taps up to 256 samples (a quarter of a short loop) ahead of the head are
//! lifted by the size of that splice, fading out with distance, so a play head
//! crossing the record head hears a crossfade a few milliseconds long. A
//! frozen tape (`rec = 0`) has no splice and is read untouched.
//!
//! Boundaries: `len` below 4 samples or NaN clamps to 4, above the buffer
//! to its length; `rec` clamps to `[0, 1]` (NaN reads as 0); a non-finite
//! `phi` (NaN `speed` / `pos`) resets to 0; `pos` and `speed` are otherwise
//! unbounded (any value wraps modulo `L`). Interpolation is exact (the stored
//! sample) at integer positions.
//!
//! To hear it: record a 1 s phrase,
//! `rec = 0`, sweep `speed` through 1 / 0.5 / -1, retrigger `pos`.

use fugue_kernel::{Ring, Sf};

/// Tape ring capacity in samples (power of two; the loop length is `<=` this).
pub const TAPE_CAP: usize = 1 << 21;
/// Smallest loop: the cubic stencil needs four distinct taps.
const MIN_LEN: usize = 4;
/// Length in samples of the crossfade ahead of the record head.
const SPLICE: usize = 256;

/// Tape loop. `Sf<6, 1>` consuming
/// `[audio, rec, len_samples, pos_samples, speed, trig]`; `len` / `pos` arrive
/// in samples (`PortKind::TimeToSamples`), so the stage never needs `sr`.
pub struct Tape {
    pub ring: Ring,
    w: usize,
    phi: f64,
    prev_trig: bool,
}

impl Tape {
    /// A loop of up to `max_samples` samples, and at least four.
    pub fn with_max_samples(max_samples: usize) -> Option<Self> {
        Some(Self { ring: Ring::new(max_samples.max(MIN_LEN))?, w: 0, phi: 0.0, prev_trig: false })
    }
}

impl Sf<6, 1> for Tape {
    #[inline(always)]
    fn step(&mut self, x: [f32; 6]) -> [f32; 1] {
        let l = (fugue_kernel::math::round(x[2]).max(MIN_LEN as f32) as usize).min(self.ring.reach() + 1);
        let lf = l as f64;
        if self.w >= l {
            self.w = 0;
        }

        // Record (sound-on-sound), before the read. `step` is how far the new
        // sample sits from what it replaced: the size of the splice that now
        // lies between the record head and the old tape just ahead of it.
        let r = x[1];
        let r = if r > 0.0 { r.min(1.0) } else { 0.0 }; // NaN -> 0
        let w = self.w;
        let mut step = 0.0_f32;
        if r > 0.0 {
            let old = self.ring.read(w);
            let new = if r >= 1.0 { x[0] } else { let rs = r; x[0] * rs + old * (1.0 - rs) };
            *self.ring.slot(w) = new;
            step = new - old;
        }

        // Play head: rising edge of trig jumps to `pos`.
        let t = x[5] > 0.5;
        if t && !self.prev_trig {
            self.phi = x[3] as f64;
        }
        self.prev_trig = t;
        self.phi = wrap(self.phi, lf);

        // Catmull-Rom Hermite over taps phi-1 .. phi+2, wrapped modulo L.
        let i0 = self.phi as usize; // phi in [0, L): floor
        let t = (self.phi - i0 as f64) as f32;
        // A tap within `SPLICE` samples ahead of the record head is old tape
        // about to be overwritten. Lift it by the splice step, fading to
        // nothing at `SPLICE`, so a play head that crosses the record head
        // while it records hears a short crossfade and not a click.
        let fade = SPLICE.min(l / 4);
        let at = |i: usize| {
            let j = i % l;
            let v = self.ring.read(j);
            let a = if j >= w { j - w } else { j + l - w }; // samples ahead of the record head
            if a == 0 || a > fade {
                v
            } else {
                v + step * (1.0 - (a - 1) as f32 / fade as f32)
            }
        };
        let (xm1, x0, x1, x2) = (at(i0 + l - 1), at(i0), at(i0 + 1), at(i0 + 2));
        let half = 0.5_f32;
        let c1 = half * (x1 - xm1);
        let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - half * x2;
        let c3 = half * (x2 - xm1) + 1.5 * (x0 - x1);
        let y = ((c3 * t + c2) * t + c1) * t + x0;

        self.phi = wrap(self.phi + x[4] as f64, lf);
        self.w += 1;
        if self.w >= l {
            self.w = 0;
        }
        [y]
    }
}

/// Wrap `p` into `[0, l)`; non-finite resets to 0.
#[inline(always)]
fn wrap(p: f64, l: f64) -> f64 {
    if p >= 0.0 && p < l {
        return p;
    }
    let r = p % l;
    let q = if r < 0.0 { r + l } else { r };
    if q.is_finite() && q < l { q } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use fugue_kernel::math;
    use super::*;

    #[test]
    fn play_head_crossing_the_record_head_does_not_click() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let len = 4000.0;
        for _ in 0..4000 {
            run(&mut t, 1.0, 1.0, len, 0.0, 1.0, 0.0); // a tape full of +1
        }
        // Now record -1 while the play head runs backwards through the record
        // head (they meet near sample 1000). Stop before the play head reaches
        // sample 0, where the input itself stepped from +1 to -1.
        let (mut prev, mut worst) = (f32::NAN, 0.0_f32);
        for n in 0..1900 {
            let y = run(&mut t, -1.0, 1.0, len, 2000.0, -1.0, if n == 0 { 1.0 } else { 0.0 });
            if n > 0 {
                worst = worst.max((y - prev).abs());
            }
            prev = y;
        }
        assert!(worst < 0.05, "largest jump {worst}; an unfaded splice jumps by 2");
    }

    const REC: f32 = 1.0;
    // [audio, rec, len, pos, speed, trig]
    fn run(t: &mut Tape, x: f32, rec: f32, len: f32, pos: f32, speed: f32, trig: f32) -> f32 {
        t.step([x, rec, len, pos, speed, trig])[0]
    }
    fn sine(n: usize) -> f32 {
        math::sin(n as f32 * 0.05)
    }

    #[test]
    fn record_then_replay_is_input_delayed_by_loop() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let l = 100usize;
        // First pass: head reads what it just wrote -> output == input.
        for n in 0..l {
            assert_eq!(run(&mut t, sine(n), REC, l as f32, 0.0, 1.0, 0.0), sine(n));
        }
        // Frozen replay: input is garbage, output is the recording a loop late.
        for n in 0..3 * l {
            let y = run(&mut t, 99.0, 0.0, l as f32, 0.0, 1.0, 0.0);
            assert_eq!(y, sine(n % l), "n={n}");
        }
    }

    #[test]
    fn rec_zero_leaves_tape_bit_identical() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let l = 64usize;
        for n in 0..l {
            run(&mut t, sine(n), REC, l as f32, 0.0, 1.0, 0.0);
        }
        let before: Vec<u32> = (0..l).map(|i| t.ring.read(i).to_bits()).collect();
        for n in 0..50 * l {
            run(&mut t, f32::NAN * (n as f32), 0.0, l as f32, 0.0, 0.37, 0.0);
        }
        let after: Vec<u32> = (0..l).map(|i| t.ring.read(i).to_bits()).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn overdub_crossfades() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let l = 8usize;
        for _ in 0..l {
            run(&mut t, 1.0, REC, l as f32, 0.0, 0.0, 0.0);
        }
        for _ in 0..l {
            run(&mut t, 0.0, 0.25, l as f32, 0.0, 0.0, 0.0);
        }
        assert!((t.ring.read(0) - 0.75).abs() < 1e-6, "{}", t.ring.read(0));
    }

    #[test]
    fn speed_half_gives_half_frequency() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let l = 2000usize;
        let f = std::f32::consts::TAU * 50.0 / l as f32; // 50 whole cycles: seam-continuous
        for n in 0..l {
            run(&mut t, math::sin(n as f32 * f), REC, l as f32, 0.0, 1.0, 0.0);
        }
        // phi is at 0 again (wrapped); read at 0.5 against the recorded sine.
        for n in 0..1000 {
            let y = run(&mut t, 0.0, 0.0, l as f32, 0.0, 0.5, 0.0);
            let want = math::sin(n as f32 * 0.5 * f);
            assert!((y - want).abs() < 2e-3, "n={n}: {y} vs {want}");
        }
    }

    #[test]
    fn speed_minus_one_plays_ramp_backwards() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let l = 50usize;
        for n in 0..l {
            run(&mut t, n as f32, REC, l as f32, 0.0, 0.0, 0.0);
        }
        // Park the head at 10, then run backwards.
        let mut y = run(&mut t, 0.0, 0.0, l as f32, 10.0, -1.0, 1.0);
        assert_eq!(y, 10.0);
        for k in 1..=30 {
            y = run(&mut t, 0.0, 0.0, l as f32, 10.0, -1.0, 1.0);
            assert_eq!(y, ((10 + l - k) % l) as f32, "k={k}");
        }
    }

    #[test]
    fn trig_jumps_to_pos_once_per_rising_edge() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let l = 100usize;
        for n in 0..l {
            run(&mut t, n as f32, REC, l as f32, 0.0, 0.0, 0.0);
        }
        let y0 = run(&mut t, 0.0, 0.0, l as f32, 40.0, 1.0, 1.0);
        assert_eq!(y0, 40.0);
        // Held gate must not re-fire: the head keeps advancing.
        assert_eq!(run(&mut t, 0.0, 0.0, l as f32, 40.0, 1.0, 1.0), 41.0);
        assert_eq!(run(&mut t, 0.0, 0.0, l as f32, 40.0, 1.0, 1.0), 42.0);
        run(&mut t, 0.0, 0.0, l as f32, 70.0, 1.0, 0.0);
        assert_eq!(run(&mut t, 0.0, 0.0, l as f32, 70.0, 1.0, 1.0), 70.0);
    }

    #[test]
    fn interpolation_exact_at_integers_and_smooth_between() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let l = 100usize;
        for n in 0..l {
            run(&mut t, n as f32, REC, l as f32, 0.0, 0.0, 0.0);
        }
        // A linear ramp is reproduced exactly by Catmull-Rom between taps.
        let y = run(&mut t, 0.0, 0.0, l as f32, 20.25, 0.0, 1.0);
        assert!((y - 20.25).abs() < 1e-5, "{y}");
        // Loop seam: between sample 99 and sample 0 stays finite and bounded.
        let y = run(&mut t, 0.0, 0.0, l as f32, 99.5, 0.0, 0.0);
        assert!(y.is_finite() && y.abs() < 200.0, "{y}");
    }

    #[test]
    fn len_clamp_at_cap_and_floor_is_safe() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        for n in 0..5000 {
            let y = run(&mut t, sine(n), REC, 1.0e9, 1.0e9, -3.7, if n % 2 == 0 { 1.0 } else { 0.0 });
            assert!(y.is_finite());
        }
        for n in 0..50 {
            let y = run(&mut t, sine(n), REC, -5.0, f32::NAN, f32::NAN, 1.0);
            assert!(y.is_finite());
        }
        assert!(t.w < MIN_LEN && t.phi >= 0.0 && t.phi < MIN_LEN as f64);
    }

    #[test]
    fn full_wrap_of_both_heads_at_cap() {
        let mut t = Tape::with_max_samples(TAPE_CAP).unwrap();
        let cap = TAPE_CAP as f32;
        for n in 0..TAPE_CAP + 8 {
            let y = run(&mut t, (n % 97) as f32, REC, cap, 0.0, 1.0, 0.0);
            assert!(y.is_finite());
        }
        assert_eq!(t.w, 8);
        assert!((t.phi - 8.0).abs() < 1e-9, "{}", t.phi);
    }
}
