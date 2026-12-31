//! Analytic spherical-head binaural — one ear of the `binaural(az, el)` stereo
//! stage.
//!
//! Surface: `x |> binaural(az, el)` is a mono → stereo lowering macro that
//! instantiates two of these ears (`side = −1` left, `+1` right) and bundles
//! them into a stereo `Wire`. Each ear applies three structural cues:
//!
//!  1. **ITD** — interaural time difference, the Woodworth-Schlosberg
//!     approximation `τ(θ) = (a/c)(θ + sin θ)`, split symmetrically across the
//!     ears via a per-ear fractional delay (Lagrange-2, [`DelayFractional`]).
//!  2. **ILD / head shadow** — a one-pole/one-zero shelving filter (the
//!     Brown-Duda structure with Romblom & Bahu's 2018 *revised* modulation
//!     `α(θ_inc) = αmin + αrange·(1 − tanh(σ·(θ_inc − θc)))`, a hyperbolic-tangent
//!     fit to the Rayleigh reference that replaces Brown-Duda's cosine — it
//!     removes the original's retrograde-motion and over-shadowing artefacts),
//!     realised through the kernel [`OnePoleOneZeroBody`]. DC gain is unity; the
//!     high-frequency shelf gain is `α`, so the contralateral (shadowed) ear
//!     loses highs.
//!  3. **Pinna front/back shadow** — a second 1P1Z shelf (the head-shadow
//!     structure reused at the pinna scale) driven by the front/back angle:
//!     bright in front, dark behind. This is the cue that breaks the front/back
//!     symmetry the rigid sphere cannot — a smooth, fully continuous brightness
//!     gradient, the most robust front/back signal and the cleanest to
//!     generalise. There is no torso comb and no elevation notch: the shelf
//!     alone carries the cue, without the comb's fixed-anthropometry
//!     colouration or the notch's fixed-band EQ dip.
//!
//! An analytic model: textbook physics, no measured HRTF data.

use fugue_kernel::math;
use core::f32::consts::{FRAC_PI_2, PI};

use fugue_kernel::filters::OnePoleOneZeroBody;
use fugue_kernel::{DelayFractional, Rec, Sf};

/// The radius of the model's head (m): a value chosen for it, not a measured average.
const HEAD_RADIUS: f32 = 0.08;
/// Speed of sound at 20 °C (m/s).
const SPEED_OF_SOUND: f32 = 343.0;
/// The longest delay is `(a/c)·fs·(3π/4 + ½) ≈ 32` samples at 48 kHz; a
/// 256-slot ring is comfortably larger and power-of-two.
const DELAY_CAP: usize = 256;

// Romblom & Bahu (2018) revised head-shadow modulation
// `α(θ) = αmin + αrange·(1 − tanh(σ·(θ − θc)))`, αrange = (αmax − αmin)/2.
// At θ = 0 (source at the ear) α → αmax (HF boost); deep in shadow α → αmin.
const SHADOW_SIGMA: f32 = 1.7;
const SHADOW_THETA_CENTER: f32 = 1.7;
const SHADOW_ALPHA_MIN: f32 = 0.3;
const SHADOW_ALPHA_MAX: f32 = 2.0;
const SHADOW_ALPHA_RANGE: f32 = (SHADOW_ALPHA_MAX - SHADOW_ALPHA_MIN) / 2.0;

// ── Pinna front/back shadow shelf ────────────────────────────────────────────
// The head-shadow 1P1Z structure reused at the (much smaller) pinna scale, its
// HF gain driven by the front/back angle: bright ahead, dark behind. The higher
// corner (smaller baffle) puts the brightness gradient in the pinna's natural
// band. αmin/αspan give ≈ −4 dB fully behind … +3 dB in front.
const PINNA_RADIUS: f32 = 0.027; // pinna baffle radius → corner ≈ c/(π·a) ≈ 4 kHz
const PINNA_ALPHA_MIN: f32 = 0.6; // shelf HF gain fully behind (≈ −4 dB)
const PINNA_ALPHA_SPAN: f32 = 0.8; // α = MIN + SPAN·front_f (1.0 at the sides, 1.4 in front)

/// One ear of the analytic spherical-head binaural model. `Sf<4, 1>`
/// consuming `[in, az, el, side]`: `az`/`el` are normalised to `[-1, 1]`
/// (`az·π` = azimuth, `+` = toward the right; `el·π/2` = elevation), and
/// `side` is `−1` (left ear) or `+1` (right ear), supplied by the lowering
/// macro.
pub struct BinauralEar {
    delay: DelayFractional,
    shadow: Rec<OnePoleOneZeroBody, 2, 1, 1>,
    /// Pinna front/back shadow shelf — a second 1P1Z shelf (head-shadow
    /// structure) driven by the front/back angle: bright in front, dark behind.
    pinna_shadow: Rec<OnePoleOneZeroBody, 2, 1, 1>,
    /// `(a/c)·fs` — serves double duty as the ITD sample-scale and the
    /// head-shadow bilinear constant. They coincide because the Brown-Duda
    /// shelf time constant is `τ = a/2c` and the bilinear prewarp is `2·fs`
    /// (Romblom & Bahu 2018, eqs 1–2), so `τ·(2·fs) = (a/c)·fs` — the factors
    /// of 2 cancel. (Not a missing bilinear factor: the corner is `2c/a`.)
    g: f32,
    /// `(a_pinna/c)·fs` — the pinna-shadow shelf's bilinear constant (corner
    /// ~4 kHz, vs the head shadow's ~1.36 kHz).
    g_pinna: f32,
    /// Last `(az, el)` the geometry was computed for, plus the resulting delay
    /// length. NaN-initialised so sample 0 always computes; a static source
    /// then skips the per-sample `sin`/`cos`/`acos`/`tanh`.
    last_az: f32,
    last_el: f32,
    delay_samps: f32,
}

/// A Brown-Duda bilinear 1P1Z shelf for HF gain
/// `alpha` (DC gain unity) at bilinear constant `g`. Shared by the head shadow
/// and the pinna shadow.
#[inline]
fn bilinear_shelf(alpha: f32, g: f32) -> OnePoleOneZeroBody {
    let inv = 1.0 / (1.0 + g);
    OnePoleOneZeroBody { b0: (1.0 + alpha * g) * inv, b1: (1.0 - alpha * g) * inv, a1: (1.0 - g) * inv }
}

impl BinauralEar {
    pub fn new(sr: f32) -> Option<Self> {
        let unit_shelf =
            || Rec::new(OnePoleOneZeroBody { b0: 1.0, b1: 0.0, a1: 0.0 });
        Some(Self {
            delay: DelayFractional::with_max_samples(DELAY_CAP)?,
            shadow: unit_shelf(),
            pinna_shadow: unit_shelf(),
            g: (HEAD_RADIUS / SPEED_OF_SOUND) * sr,
            g_pinna: (PINNA_RADIUS / SPEED_OF_SOUND) * sr,
            last_az: f32::NAN,
            last_el: f32::NAN,
            delay_samps: 0.0,
        })
    }
}

impl Sf<4, 1> for BinauralEar {
    #[inline(always)]
    fn step(&mut self, x: [f32; 4]) -> [f32; 1] {
        let input = x[0];
        // Azimuth is periodic: fold it into [-1, 1]. Elevation stops at the
        // poles. NaN or ±∞ reads as 0 (straight ahead).
        let az = if x[1].abs() <= 1.0 {
            x[1]
        } else if x[1].is_finite() {
            x[1] - 2.0 * fugue_kernel::math::floor((x[1] + 1.0) * 0.5)
        } else {
            0.0
        };
        let el = if x[2].is_nan() { 0.0 } else { x[2].clamp(-1.0, 1.0) };
        let side = x[3]; // −1 left, +1 right

        // The delay length and shelf coefficients are a pure function of
        // (az, el, side); `side` is fixed per ear, so recompute only when the
        // source moves — once for a static source, every sample for a moving
        // one. RT-safe either way (no alloc/lock); the audio path below runs
        // every sample regardless.
        if az != self.last_az || el != self.last_el {
            self.last_az = az;
            self.last_el = el;
            let g = self.g;
            let theta = az * PI; // source azimuth, + = right
            let phi = el * FRAC_PI_2; // source elevation

            // ── ITD (Woodworth-Schlosberg, piecewise) ───────────────────
            // τ(θ) = (a/c)·(θ + sin θ) is the frontal-hemisphere law (|θ| ≤ π/2);
            // behind (π/2 < |θ| ≤ π) it folds to (a/c)·((π − |θ|) + sin|θ|) so a
            // source directly behind (θ = ±π) is equidistant (ITD 0), not maximal.
            // Split symmetrically: each ear delayed by (a/c)·fs·(π/2 − side·τ̂),
            // τ̂ = signed half-ITD. Ipsilateral ear (side·θ > 0) delayed less;
            // centre and rear both give ITD 0.
            let abs_theta = theta.abs();
            let half_itd = if abs_theta <= FRAC_PI_2 {
                (abs_theta + math::sin(abs_theta)) * 0.5
            } else {
                ((PI - abs_theta) + math::sin(abs_theta)) * 0.5
            };
            let f = half_itd * theta.signum();
            self.delay_samps = (g * (FRAC_PI_2 - side * f)).max(0.0);

            // ── ILD / head shadow (Romblom-Bahu revised 1P1Z shelf) ──────
            // Angle of incidence between source and this ear's outward normal
            // (the ear faces azimuth side·π/2). The tanh modulation brightens
            // toward the ear (α→αmax) and darkens into shadow (α→αmin).
            let cos_inc = (math::cos(phi) * math::cos(theta - side * FRAC_PI_2)).clamp(-1.0, 1.0);
            let theta_inc = math::acos(cos_inc);
            let gamma = SHADOW_SIGMA * (theta_inc - SHADOW_THETA_CENTER);
            let alpha = SHADOW_ALPHA_MIN + SHADOW_ALPHA_RANGE * (1.0 - math::tanh(gamma));
            // Bilinear-transformed shelf: DC gain 1, HF gain α.
            *self.shadow.body_mut() = bilinear_shelf(alpha, g);

            // ── Pinna front/back shadow shelf ────────────────────────────
            // The head-shadow structure driven by the front/back angle:
            // front_f = 1 ahead, ½ at the sides, 0 behind → bright front, dull
            // rear. The cue that breaks the cone-of-confusion symmetry.
            let front_f = (0.5 + 0.5 * math::cos(phi) * math::cos(theta)).clamp(0.0, 1.0);
            let alpha_pinna = PINNA_ALPHA_MIN + PINNA_ALPHA_SPAN * front_f;
            *self.pinna_shadow.body_mut() = bilinear_shelf(alpha_pinna, self.g_pinna);
        }

        // Audio path (every sample, alloc-free):
        // ITD delay → head shadow → pinna front/back shadow.
        let delayed =
            Sf::<2, 1>::step(&mut self.delay, [input, self.delay_samps])[0];
        let shadowed = Sf::<1, 1>::step(&mut self.shadow, [delayed])[0];
        Sf::<1, 1>::step(&mut self.pinna_shadow, [shadowed])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RMS of an ear's response to a short broadband burst at a fixed direction.
    fn ear_rms(side: f32, az: f32, el: f32) -> f32 {
        let mut ear: BinauralEar = BinauralEar::new(48_000.0).unwrap();
        let mut acc = 0.0_f64;
        let n = 4000;
        for i in 0..n {
            // pseudo-noise impulse train (deterministic)
            let x = if i % 7 == 0 { 1.0 } else { -0.2 } * (math::sin(i as f32 * 0.013));
            let y = ear.step([x, az, el, side])[0];
            acc += (y * y) as f64;
        }
        (acc / n as f64).sqrt() as f32
    }

    #[test]
    fn ipsilateral_ear_is_louder_than_contralateral() {
        // Source hard right (az = +0.5 → +90°): right ear (ipsilateral) should
        // be brighter/louder than the shadowed left ear.
        let right = ear_rms(1.0, 0.5, 0.0);
        let left = ear_rms(-1.0, 0.5, 0.0);
        assert!(right > left, "ILD: right(ipsi)={right:.4} should exceed left(contra)={left:.4}");
    }

    #[test]
    fn centre_is_symmetric() {
        // Source dead ahead (az = 0): both ears identical by symmetry.
        let right = ear_rms(1.0, 0.0, 0.0);
        let left = ear_rms(-1.0, 0.0, 0.0);
        assert!((right - left).abs() < 1e-4, "centre should be symmetric: L={left} R={right}");
    }

    #[test]
    fn itd_delays_the_contralateral_ear_more() {
        // Single impulse; find the first nonzero output sample index per ear.
        // Source hard right → left (contra) ear should peak later than right.
        let first_peak = |side: f32| -> usize {
            let mut ear: BinauralEar = BinauralEar::new(48_000.0).unwrap();
            let mut idx = usize::MAX;
            for i in 0..256 {
                let x = if i == 0 { 1.0 } else { 0.0 };
                let y = ear.step([x, 0.5, 0.0, side])[0];
                if idx == usize::MAX && y.abs() > 1e-4 {
                    idx = i;
                }
            }
            idx
        };
        let right = first_peak(1.0);
        let left = first_peak(-1.0);
        assert!(left > right, "ITD: left(contra) onset {left} should be later than right(ipsi) {right}");
    }

    #[test]
    fn source_directly_behind_has_zero_itd() {
        // A source at az = ±1 (θ = ±π, directly behind) is equidistant from
        // both ears: the Woodworth-Schlosberg law folds to ITD 0. Both ears
        // must have the same impulse onset.
        let first_peak = |side: f32| -> usize {
            let mut ear: BinauralEar = BinauralEar::new(48_000.0).unwrap();
            for i in 0..256 {
                let x = if i == 0 { 1.0 } else { 0.0 };
                if ear.step([x, 1.0, 0.0, side])[0].abs() > 1e-4 {
                    return i;
                }
            }
            usize::MAX
        };
        let (l, r) = (first_peak(-1.0), first_peak(1.0));
        assert!(
            (l as i64 - r as i64).abs() <= 1,
            "source behind (az=1) should have ~0 ITD: L onset {l}, R onset {r}"
        );
    }

    #[test]
    fn itd_decreases_from_side_toward_back() {
        // Onset of the contralateral (left) ear for a right-side source should
        // shrink as the source swings from 90° (az 0.5) past to the rear
        // (az 0.95) — the piecewise law folds back toward equidistant.
        let onset = |az: f32| -> usize {
            let mut ear: BinauralEar = BinauralEar::new(48_000.0).unwrap();
            for i in 0..256 {
                let x = if i == 0 { 1.0 } else { 0.0 };
                if ear.step([x, az, 0.0, -1.0])[0].abs() > 1e-4 {
                    return i;
                }
            }
            usize::MAX
        };
        assert!(
            onset(0.5) >= onset(0.95),
            "contra onset should not grow toward the rear: az0.5={}, az0.95={}",
            onset(0.5),
            onset(0.95)
        );
    }

    #[test]
    fn shadow_is_unity_at_dc() {
        // Both 1P1Z shelves (head + pinna) are unity at DC by construction, so a
        // DC input passes through at unity gain regardless of direction.
        let mut ear: BinauralEar = BinauralEar::new(48_000.0).unwrap();
        let mut last = 0.0;
        for _ in 0..4000 {
            last = ear.step([1.0, 0.5, 0.0, -1.0])[0];
        }
        assert!((last - 1.0).abs() < 1e-3, "DC gain should be ~1, got {last}");
    }

    /// FFT-free single-bin magnitude (Goertzel) of an ear's impulse response at
    /// a fixed direction — used to probe the front/back shelf shape.
    fn ir_mag_at(side: f32, az: f32, el: f32, freq: f32) -> f32 {
        let fs = 48_000.0_f32;
        let n = 4096;
        let mut ear: BinauralEar = BinauralEar::new(fs).unwrap();
        let w = 2.0 * std::f32::consts::PI * freq / fs;
        let (mut re, mut im) = (0.0_f32, 0.0_f32);
        for i in 0..n {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let y = ear.step([x, az, el, side])[0];
            let (c, s) = (math::cos(i as f32 * w), math::sin(i as f32 * w));
            re += y * c;
            im -= y * s;
        }
        (re * re + im * im).sqrt()
    }

    #[test]
    fn pinna_shadow_darkens_the_rear() {
        // The front/back shelf is the whole point: a frontal source must carry
        // more high-frequency energy than the same source behind. Compare
        // HF-band (8 kHz) magnitude front vs rear.
        let front = ir_mag_at(1.0, 0.0, 0.0, 8000.0);
        let rear = ir_mag_at(1.0, 1.0, 0.0, 8000.0);
        assert!(front > rear, "HF should be brighter in front ({front:.3}) than behind ({rear:.3})");
    }

    #[test]
    fn stays_bounded_over_directions() {
        // Long broadband run across a spread of directions: no NaN/blowup
        // (both shelves have their single pole inside the unit circle).
        for &(az, el, side) in &[(0.0, 0.0, 1.0), (0.5, 0.3, -1.0), (1.0, -0.5, 1.0), (-0.7, 1.0, -1.0)] {
            let mut ear: BinauralEar = BinauralEar::new(48_000.0).unwrap();
            let mut peak = 0.0_f32;
            for i in 0..8000 {
                let x = (math::sin(i as f32 * 0.017) + math::sin(i as f32 * 0.043)) * 0.5;
                let y = ear.step([x, az, el, side])[0];
                assert!(y.is_finite(), "non-finite output at ({az},{el},{side})");
                peak = peak.max(y.abs());
            }
            assert!(peak < 8.0, "output should stay bounded at ({az},{el},{side}), peak {peak}");
        }
    }
}
