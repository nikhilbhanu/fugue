//! The limiter between a playing engine and the speakers. It keeps the true peak, the
//! highest point of the wave the samples stand for and not only of the samples, at or
//! under [`CEILING`], and it turns the gain down: it never bends the wave.
//!
//! It is `comp_gain` at a ratio of ∞ with one key for all channels, wired as
//! that stage's docs say to wire a look-ahead: the audio waits 1 ms, the key
//! 16 samples, and the gain is averaged over what is between, so it has arrived
//! where a peak needs it when the peak comes out. The key is held for 20 ms, half a
//! cycle of 25 Hz, so the gain rests between the peaks of a bass note instead
//! of riding up and down on each.
//!
//! **The key** is the highest of the samples and of eleven points between each two, by two filters:
//! - Seven, evenly spaced, by a sinc 32 samples long under a Hann window: the wave itself. A tone up to
//!   20 kHz at 48 kHz is at most 0.14 dB over the highest of these and the samples
//!   (`the_key_reads_a_tone_to_less_than_its_margin`): 0.117 for a crest midway between two points
//!   (BS.1770-4's own formula, 20·log₁₀ cos(π·f/8), with `f` in parts of the rate) and the rest for the filter.
//!   [`TARGET_DB`] is 0.17 under the ceiling.
//! - Four by the filter Rec. ITU-R BS.1770-4 prints for a true-peak meter. That is short, and reads a tone
//!   up to 0.22 dB high (the same test); with its points in the key, what the meter reads is held as well.
//!
//! What can still go over is a sound with much between 20 kHz and 24, where 32 samples do not tell
//! the wave. White noise 6 dB over the ceiling leaves at −0.05 dBTP, with every sample there is in each of eight
//! points a sample. A tone that is cut in or out has some of that at the cut: a full-scale one of 19,999 Hz that starts
//! and stops at once leaves at −0.94 dBTP where it starts and −0.89 where it stops, 0.11 over the ceiling. All three are
//! under −1.1 by the standard's meter (`what_goes_over_the_ceiling_goes_this_far`).
//!
//! Hosts own one and run it last, after their own fader and across hot swaps
//! (its state is no engine's). Renders, the goldens, the oracle and the tap
//! are all before it.
//!
//! A settled sine 0.1, 6 or 12 dB over the ceiling, from 30 Hz to 1 kHz, keeps
//! its harmonics and noise under −120 dB
//! (`a_held_tone_is_turned_down_not_bent`). The stage alone at the same
//! release, with no look-ahead and no hold, has them at −38 dB for 50 Hz, 6 dB over (the same test).

use alloc::vec::Vec;
use core::f32::consts::PI;
use fugue_kernel::{Sf, math};
use fugue_stdlib::comp_gain::CompGain;

/// The highest true peak that leaves, −1 dBTP: the most EBU R 128 permits a programme.
pub const CEILING: f32 = 0.891_250_94;
/// Where the key is held: the ceiling, less what the key can miss (the header says how much).
const TARGET_DB: f32 = -1.17;
const LOOKAHEAD_S: f32 = 0.001;
/// Blocks of one look-ahead the key is held for.
const HOLD: usize = 21;
const RELEASE_S: f32 = 0.1;
/// How many frames on each side go into a point.
const REACH: usize = 16;
/// Points between two frames, less those that mirror another: 1/8 to 4/8 of the way, and
/// the standard's two.
const POINTS: usize = 6;
/// Rec. ITU-R BS.1770-4, Annex 2: phases 0 and 1 of its 48-tap filter. The other two are these backwards.
const ANNEX_2: [[f32; 12]; 2] = [
    [0.001_708_984_4, 0.010_986_328, -0.019_653_32, 0.033_203_125, -0.059_448_242, 0.137_329_1,
     0.972_167_97, -0.102_294_92, 0.047_607_42, -0.026_611_328, 0.014_892_578, -0.008_300_781],
    [-0.029_174_805, 0.029_296_875, -0.051_757_813, 0.089_111_33, -0.166_503_9, 0.465_087_9,
     0.779_785_16, -0.200_317_38, 0.101_562_5, -0.058_227_54, 0.033_081_055, -0.018_920_898],
];

pub struct Limiter {
    comp: CompGain,
    /// Per frame of the first half of [`Limiter::past`], and per point, what goes with the sum of it and
    /// its mirror in the second half, and with their difference. A point is the two results
    /// added, its mirror the one less the other, so the higher of the two is the sum of their sizes.
    weights: [[[f32; POINTS]; 2]; REACH],
    /// Per channel, the last frames, oldest first.
    past: Vec<[f32; 2 * REACH]>,
    /// The last look-ahead of frames, interleaved, and of gains.
    audio: Vec<f32>,
    gains: Vec<f32>,
    at: usize,
    /// The gains' sum. Exact in `f64` down to a gain of −130 dB, so that a
    /// millisecond of 1s averages to 1.
    sum: f64,
    /// The key's peak in this look-ahead, in each before it, and over those.
    peak: f32,
    peaks: [f32; HOLD],
    block: usize,
    held: f32,
    /// The lowest gain since [`Limiter::reduction_db`] was read.
    lowest: f32,
}

impl Limiter {
    #[allow(clippy::indexing_slicing, reason = "`i` is below `REACH`, and a filter is twice as long")]
    pub fn new(sr: f32, channels: usize) -> Self {
        let n = ((sr * LOOKAHEAD_S) as usize).max(2 * REACH);
        let filters: [[f32; 2 * REACH]; POINTS] = core::array::from_fn(|p| {
            // The standard's, in the middle of ours, or a sinc under a Hann window, its weights adding up to 1.
            if let Some(phase) = p.checked_sub(POINTS - ANNEX_2.len()).and_then(|p| ANNEX_2.get(p)) {
                return core::array::from_fn(|i| (i + 6).checked_sub(REACH).and_then(|i| phase.get(i)).copied().unwrap_or(0.0));
            }
            let w: [f32; 2 * REACH] = core::array::from_fn(|i| {
                let x = PI * (REACH as f32 - i as f32 - (p + 1) as f32 / 8.0);
                let window = math::cos(x / (2 * REACH) as f32);
                math::sin(x) / x * window * window
            });
            w.map(|v| v / w.iter().sum::<f32>())
        });
        Self {
            comp: CompGain::new(sr),
            weights: core::array::from_fn(|i| [1.0, -1.0].map(|sign| filters.map(|w| 0.5 * (w[i] + sign * w[2 * REACH - 1 - i])))),
            past: vec![[0.0; 2 * REACH]; channels],
            audio: vec![0.0; n * channels],
            gains: vec![1.0; n],
            at: 0,
            sum: (n - REACH) as f64,
            peak: 0.0,
            peaks: [0.0; HOLD],
            block: 0,
            held: 0.0,
            lowest: 1.0,
        }
    }

    /// Frames from in to out.
    pub fn latency(&self) -> usize {
        self.gains.len() - 1
    }

    /// Limit one frame in place, a sample that is not finite as silence; what
    /// comes out is the frame [`Limiter::latency`] ago. While the key is under its target the
    /// bits do not change. A frame of another width than its channels is silence.
    #[inline]
    #[allow(clippy::indexing_slicing, reason = "`at` is below `gains.len()`, `block` below `HOLD`, and `audio` is `gains.len()` frames of the width checked first; the rest are arrays indexed under their own length")]
    pub fn step(&mut self, frame: &mut [f32]) {
        if frame.len() != self.past.len() {
            return frame.fill(0.0);
        }
        let n = self.gains.len();
        frame.iter_mut().filter(|x| !x.is_finite()).for_each(|x| *x = 0.0);
        for (x, past) in frame.iter().zip(&mut self.past) {
            past.copy_within(1.., 0);
            past[2 * REACH - 1] = *x;
            let (mut even, mut odd) = ([0.0_f32; POINTS], [0.0_f32; POINTS]);
            for (i, [e, o]) in self.weights.iter().enumerate() {
                let (a, b) = (past[i], past[2 * REACH - 1 - i]);
                for p in 0..POINTS {
                    even[p] += e[p] * (a + b);
                    odd[p] += o[p] * (a - b);
                }
            }
            self.peak = self.peak.max(x.abs());
            for (e, o) in even.iter().zip(&odd) {
                self.peak = self.peak.max((e.abs() + o.abs()).min(f32::MAX));
            }
        }
        let [gain] = self.comp.step([self.peak.max(self.held), TARGET_DB, f32::INFINITY, 0.0, RELEASE_S]);
        // A point is known `REACH` frames late, so the gain has that much less time.
        self.sum += f64::from(gain) - f64::from(self.gains[(self.at + REACH) % n]);
        self.gains[self.at] = gain;
        let gain = (self.sum / (n - REACH) as f64) as f32;
        self.lowest = self.lowest.min(gain);

        let width = frame.len();
        self.audio[self.at * width..][..width].copy_from_slice(frame);
        self.at += 1;
        if self.at == n {
            self.at = 0;
            self.peaks[self.block] = core::mem::take(&mut self.peak);
            self.block = (self.block + 1) % HOLD;
            self.held = self.peaks.iter().fold(0.0, |a, &b| a.max(b));
        }
        // The clamp is for a peak so high that its gain is lost in the sum's last bits.
        for (y, &x) in frame.iter_mut().zip(&self.audio[self.at * width..]) {
            *y = (x * gain).clamp(-CEILING, CEILING);
        }
    }

    /// The most the gain was turned down since the last call, in dB: 0 when
    /// nothing was limited.
    pub fn reduction_db(&mut self) -> f32 {
        (-20.0 * math::log10(core::mem::replace(&mut self.lowest, 1.0))).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::f32::consts::TAU;

    const SR: f32 = 48_000.0;

    /// `x` on the left and at half the level on the right, limited, with the
    /// delay taken off.
    fn limit(l: &mut Limiter, x: &[f32]) -> Vec<[f32; 2]> {
        let late = l.latency();
        let mut out: Vec<_> = x.iter().map(|&x| [x, x * 0.5]).chain(vec![[0.0; 2]; late]).collect();
        out.iter_mut().for_each(|f| l.step(f));
        out.split_off(late)
    }

    fn sine(hz: f32, amp: f32, n: usize) -> Vec<f32> {
        let turns = |i: usize| (f64::from(hz) * i as f64 / f64::from(SR)).fract() as f32;
        (0..n).map(|i| amp * math::sin(TAU * turns(i))).collect()
    }

    fn times(db: f32) -> f32 {
        CEILING * math::pow(10.0, db / 20.0)
    }

    #[test]
    fn below_the_ceiling_the_bits_do_not_change() {
        let mut x = sine(997.0, times(-0.2), 48_000);
        x[0] = 1.0e-30;
        let mut l = Limiter::new(SR, 2);
        for (y, x) in limit(&mut l, &x).iter().zip(&x) {
            assert_eq!(y.map(f32::to_bits), [x.to_bits(), (x * 0.5).to_bits()]);
        }
        assert_eq!(l.reduction_db(), 0.0);
        assert_eq!(l.latency(), 47, "under 1 ms");
    }

    /// The highest point, in dBFS, of the wave through the left channel's samples: at
    /// eight points a sample, from 64 of them, where the limiter has 32. The last
    /// 32 samples only go into it, since a wave cut off there rises by itself.
    #[allow(clippy::disallowed_methods, reason = "a measurement, not audio")]
    fn true_peak_db(y: &[[f32; 2]]) -> f64 {
        use core::f64::consts::PI;
        let at = |i: isize| usize::try_from(i).ok().and_then(|i| y.get(i)).map_or(0.0, |f| f64::from(f[0]));
        let mut top = 0.0_f64;
        for p in 0..8 {
            let weights: Vec<(isize, f64)> = (-31..=32).map(|k| {
                let x = PI * (k as f64 - f64::from(p) / 8.0);
                (k, if x == 0.0 { 1.0 } else { x.sin() / x * (x / 65.0).cos().powi(2) })
            }).collect();
            for i in 0..y.len() as isize - 32 {
                top = top.max(weights.iter().map(|(k, w)| w * at(i + k)).sum::<f64>().abs());
            }
        }
        20.0 * top.log10()
    }

    /// The wave between the samples is held as they are: a tone at a quarter of the
    /// rate whose samples are all 3 dB under its peak (11,025 Hz at 44.1 kHz), from
    /// the start and in bursts, a pair of clicks, and noise up to 5/12 of it, which is 20 kHz at 48.
    /// Noise up to half the rate is what the key cannot promise to hold.
    #[test]
    fn nothing_between_the_samples_passes_the_ceiling() {
        let quarter: Vec<f32> = (0..9_600).map(|i| if i & 2 == 0 { 2.0 } else { -2.0 }).collect();
        let bursts = (0..9_600).map(|i| if i % 2_400 < 600 { quarter[i] } else { 0.0 }).collect();
        let clicks = (0..9_600).map(|i| if i % 3_000 / 2 == 500 { 2.0 } else { 0.0 }).collect();
        let mut n = 1_u32;
        let noise: Vec<f32> = (0..9_600).map(|_| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (n as i32 as f32) / 1.0e9
        }).collect();
        // A low pass of 129 samples at 0.4 of the rate, all but shut by 5/12.
        let low: Vec<f32> = (-64..=64).map(|k| {
            let t = PI * k as f32;
            let window = math::cos(t / 130.0);
            window * window * if k == 0 { 0.8 } else { math::sin(0.8 * t) / t }
        }).collect();
        let under = noise.windows(low.len()).map(|x| x.iter().zip(&low).map(|(x, w)| x * w).sum()).collect();
        for (name, x, most) in [("quarter", quarter, -1.0), ("bursts", bursts, -1.0), ("clicks", clicks, -1.0), ("noise to 5/12", under, -1.0), ("noise", noise, -0.5)] {
            let db = true_peak_db(&limit(&mut Limiter::new(44_100.0, 2), &x));
            assert!(db < most && db > -1.2, "{name}: {db:.2} dBTP");
        }
    }

    /// Nothing passes the ceiling, and the gain is what holds it there: the
    /// right channel stays half the left, which a clamp at the ceiling, never
    /// reached by the right, would bend. It is turned down no more than the
    /// wave between the samples asks for, or the standard's filter, which reads the burst 0.04 dB high.
    #[test]
    fn nothing_passes_the_ceiling_and_the_gain_holds_it() {
        let mut burst = vec![0.0; 1_000];
        burst.extend(sine(3_000.0, times(12.0), 4_800));
        burst.extend(sine(40.0, times(3.0), 9_600));
        let step: Vec<f32> = (0..9_600).map(|i| if i < 100 { 0.0 } else { 2.0 }).collect();
        let square: Vec<f32> = (0..9_600).map(|i| if i / 50 % 2 == 0 { 1.0 } else { -1.0 }).collect();
        let mut click = vec![0.1; 9_600];
        click[4_000] = 1.0e6;
        for (name, x) in [("burst", burst), ("step", step), ("square", square), ("click", click)] {
            let y = limit(&mut Limiter::new(SR, 2), &x);
            let peak = y.iter().fold(0.0_f32, |p, f| p.max(f[0].abs()));
            assert!(peak <= CEILING, "{name}: {peak}");
            let top = true_peak_db(&y);
            assert!(top > -1.21, "{name}: turned down too far, {top:.3} dBTP");
            for (i, [l, r]) in y.iter().enumerate() {
                assert!((l - 2.0 * r).abs() < 1.0e-5, "{name}: bent at {i}: {l} against {r}");
            }
        }
    }

    /// The gain ramps to a peak over the look-ahead, less the key's 16 samples: a loud click in a steady
    /// level makes no second click of the level around it.
    #[test]
    fn the_gain_gets_there_in_a_ramp() {
        let mut x = vec![0.1; 9_600];
        x[4_000] = 100.0;
        let mut l = Limiter::new(SR, 2);
        let most = 0.1 / (l.latency() + 1 - REACH) as f32;
        let y = limit(&mut l, &x);
        for i in (1..9_600).filter(|i| !(4_000..=4_001).contains(i)) {
            assert!((y[i][0] - y[i - 1][0]).abs() <= most, "a step at {i}");
        }
    }

    /// What the seven points of the key and the samples miss of a tone, wherever between two samples
    /// its crest is, and how high the standard's filter reads one, in dB: the most over the tones up to 20 kHz at 48.
    /// Shown to fail with the sinc's window taken away.
    #[test]
    #[allow(clippy::disallowed_methods, reason = "a measurement, not audio")]
    fn the_key_reads_a_tone_to_less_than_its_margin() {
        use core::f64::consts::TAU;
        let l = Limiter::new(SR, 1);
        // The filters as they were before they were folded, and where between two samples each reads.
        let weight = |p: usize, i: usize| {
            let [e, o] = l.weights[i.min(2 * REACH - 1 - i)].map(|w| f64::from(w[p]));
            if i < REACH { e + o } else { e - o }
        };
        let (mut low, mut high) = (0.0_f64, 0.0_f64);
        for f in (0..=20_000).step_by(100) {
            let w = TAU * f64::from(f) / f64::from(SR);
            // A cosine that crests at `x`, 0 to 1 from sample `REACH - 1` to the next, through filter `p`.
            let read = |p: usize, x: f64| (0..2 * REACH).map(|i| weight(p, i) * (w * (i as f64 + 1.0 - REACH as f64 - x)).cos()).sum::<f64>().abs();
            for x in (0..=32).map(|x| f64::from(x) / 32.0) {
                let of = |points: core::ops::Range<usize>| points.flat_map(|p| [read(p, x), read(p, 1.0 - x)]).fold(0.0, f64::max);
                let samples = (w * x).cos().abs().max((w * (1.0 - x)).cos().abs());
                low = low.max(-20.0 * of(0..4).max(samples).log10());
                high = high.max(20.0 * of(4..POINTS).log10());
            }
        }
        assert!((low - 0.141).abs() < 0.01 && low < -1.0 - f64::from(TARGET_DB), "{low:.4} dB low");
        assert!((high - 0.222).abs() < 0.01, "{high:.4} dB high");
    }

    /// The highest point, in dBFS, among `frames` of the wave through the left channel's samples: at eight points a
    /// sample, from every sample there is, with silence before and after. It is the wave itself, where [`true_peak_db`] cuts it short.
    #[allow(clippy::disallowed_methods, reason = "a measurement, not audio")]
    fn exact_peak_db(y: &[[f32; 2]], frames: core::ops::Range<usize>) -> f64 {
        use core::f64::consts::PI;
        let sinc = |x: f64| if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) };
        let at = |t: f64| y.iter().enumerate().map(|(k, f)| f64::from(f[0]) * sinc(t - k as f64)).sum::<f64>().abs();
        20.0 * frames.flat_map(|n| (0..8).map(move |p| n as f64 + f64::from(p) / 8.0)).map(at).fold(0.0, f64::max).log10()
    }

    /// The same by the filter that Rec. ITU-R BS.1770-4 prints.
    #[allow(clippy::disallowed_methods, reason = "a measurement, not audio")]
    fn meter_db(y: &[[f32; 2]]) -> f64 {
        let read = |x: &[[f32; 2]]| ANNEX_2.map(|w| {
            let one = |a: f64, (x, w): (&[f32; 2], &f32)| a + f64::from(x[0] * w);
            x.iter().zip(&w).fold(0.0, one).abs().max(x.iter().rev().zip(&w).fold(0.0, one).abs())
        });
        20.0 * y.windows(12).flat_map(read).fold(0.0, f64::max).log10()
    }

    /// What does go over the ceiling, and by how much: a sound with much over 20 kHz. The standard's meter does not see
    /// it. Shown to fail with the key held at the ceiling, and with no points between the samples in it.
    #[test]
    fn what_goes_over_the_ceiling_goes_this_far() {
        let mut n = 1_u32;
        let noise: Vec<f32> = (0..4_800).map(|_| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            times(6.0) * (n as i32 as f32 / i32::MAX as f32)
        }).collect();
        let tone = sine(19_999.0, 1.0, 2_400);
        for (name, x, frames, want) in [("noise", &noise, 0..400, -0.05), ("a tone's start", &tone, 0..100, -0.94), ("its stop", &tone, 2_300..2_400, -0.89)] {
            let y = limit(&mut Limiter::new(SR, 2), x);
            let (db, meter) = (exact_peak_db(&y, frames), meter_db(&y));
            assert!((db - want).abs() < 0.01, "{name}: {db:.3} dBTP");
            assert!(meter < -1.1, "{name}: {meter:.3} by the standard's meter");
        }
    }

    /// Harmonics and noise of a tone that has settled, against the tone; and the same of the stage
    /// alone, with no look-ahead and no hold. Shown to fail with the hold taken away, and for the stage alone with
    /// its release ten times as long.
    #[test]
    fn a_held_tone_is_turned_down_not_bent() {
        for hz in [30.0, 50.0, 110.0, 1_000.0] {
            for over in [0.1, 6.0, 12.0] {
                let y = limit(&mut Limiter::new(SR, 2), &sine(hz, times(over), 72_000));
                let db = bent_db(hz, y.iter().map(|f| f[0]));
                assert!(db < -120.0, "{hz} Hz, {over} dB over: {db:.1} dB");
            }
        }
        let mut alone = CompGain::new(SR);
        let y = sine(50.0, times(6.0), 72_000).into_iter().map(|x| x * alone.step([x, TARGET_DB, f32::INFINITY, 0.0, RELEASE_S])[0]);
        let db = bent_db(50.0, y);
        assert!((db + 38.0).abs() < 0.5, "the stage alone: {db:.1} dB");
    }

    /// What is not the tone of `hz` in `y` once it has settled, in dB against it.
    #[allow(clippy::disallowed_methods, reason = "a measurement, not audio")]
    fn bent_db(hz: f32, y: impl Iterator<Item = f32>) -> f64 {
        let y: Vec<f64> = y.skip(24_000).map(f64::from).collect();
        let turn = |i: usize| core::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(SR);
        let (s, c) = y.iter().enumerate().fold((0.0, 0.0), |(s, c), (i, y)| (s + y * turn(i).sin(), c + y * turn(i).cos()));
        let tone = 2.0 * (s * s + c * c) / y.len() as f64;
        let all: f64 = y.iter().map(|y| y * y).sum();
        10.0 * ((all - tone).max(0.0) / tone).log10()
    }

    #[test]
    fn it_reports_what_it_took_off_and_lets_go() {
        let mut l = Limiter::new(SR, 2);
        limit(&mut l, &sine(1_000.0, times(12.0), 4_800));
        let off = l.reduction_db();
        assert!((off - 12.0 + TARGET_DB + 1.0).abs() < 0.01, "{off}");
        // 20 ms held, then back at a time constant of 100 ms.
        let quiet = sine(1_000.0, 0.1, 48_000);
        let y = limit(&mut l, &quiet);
        assert!(l.reduction_db() > 11.9, "the tail of the hold");
        let back = (0..48_000).rfind(|&i| y[i][0].to_bits() != quiet[i].to_bits()).unwrap() + 1;
        assert!((6_000..9_600).contains(&back), "bit for bit again from {back}");
        limit(&mut l, &quiet);
        assert_eq!(l.reduction_db(), 0.0);
    }
}
