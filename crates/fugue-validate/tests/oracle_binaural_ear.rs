//! Faust oracle: `BinauralEar` — one ear of the analytic spherical-head binaural
//! model. At a FIXED direction `(az, el, side)` the stage is LTI: it reduces to
//! a Lagrange-2 fractional delay followed by two bilinear 1P1Z shelving filters
//! (the head shadow and the pinna front/back shadow).
//!
//! ## Oracle strategy
//!
//! Two complementary oracles are employed:
//!
//! 1. **Shadow-shelf oracle** (`oracle_binaural_ear_shadow_shelf_snr`):
//!    The head-shadow filter at a fixed direction is `fi.tf1(b0, b1, a1)` with
//!    the Brown-Duda bilinear shelf coefficients evaluated at that direction.
//!    This portion is oracled in isolation via the kernel `OnePoleOneZeroBody`
//!    primitive (not the full `BinauralEar`) at ≥120 dB (declared LTI),
//!    providing an independent Faust reference for the core 1P1Z coefficient
//!    formula.
//!
//! 2. **Full-chain oracle** (`oracle_binaural_ear_full_chain_snr`):
//!    The complete ear at five fixed directions — ITD delay → head shadow →
//!    pinna front/back shadow — with every coefficient pre-computed in Rust and
//!    injected into the Faust source. The Faust reference mirrors the chain
//!    block-for-block (`de.fdelay2` → `fi.tf1` → `fi.tf1`). Targeted at ≥120 dB
//!    (declared LTI). The ITD path is additionally covered by `oracle_delay.rs`
//!    (≥120 dB) and the shelves by oracle 1.
//!
//! ## Pre-computation discipline
//!
//! All numeric constants (delay length, shelf coefficients) are computed in Rust
//! by the same formulas as `BinauralEar::step()`, with std's functions, then
//! formatted into the Faust source with 10 decimal places — sufficient for
//! IEEE-754 f32 round-trip fidelity (9 significant digits guaranteed; 10 is safe).
//! The stage calls `fugue_kernel::math` for `acos`/`sin`/`cos`/`tanh`, so a
//! constant can differ from the stage's in the last bits.
//!
//! `fugue_validate::to_faust` returns `Unsupported` for `binaural_ear` (composite,
//! sample-rate-dependent stage with no trivial Faust analog). The Faust sources
//! below are hand-authored per the oracle workflow.

use std::f32::consts::{FRAC_PI_2, PI};

use fugue_kernel::filters::OnePoleOneZeroBody;
use fugue_kernel::{RecBody, Sf};
use fugue_stdlib::BinauralEar;
use fugue_validate::signals;

mod common;

// ─── Physical constants (mirrored from binaural.rs) ──────────────────────────

const HEAD_RADIUS: f32 = 0.08;
const PINNA_RADIUS: f32 = 0.027;
const SPEED_OF_SOUND: f32 = 343.0;
const FS: f32 = 48_000.0;
const PINNA_ALPHA_MIN: f32 = 0.6;
const PINNA_ALPHA_SPAN: f32 = 0.8;

// ─── Pre-computation helpers ──────────────────────────────────────────────────

/// Compute the ITD delay in samples for a single ear at a fixed direction.
/// The same formula as `BinauralEar::step`, with std's `sin`.
/// Woodworth-Schlosberg: `θ + sin θ` in front; behind, the angle is taken from
/// straight back, so a source there is as far from one ear as from the other.
fn binaural_delay_samps(az: f32, side: f32, g: f32) -> f32 {
    let theta = az * PI;
    let from_axis = if theta.abs() <= FRAC_PI_2 { theta.abs() } else { PI - theta.abs() };
    let f = (from_axis + theta.abs().sin()) * 0.5 * theta.signum();
    (g * (FRAC_PI_2 - side * f)).max(0.0)
}

/// Bilinear 1P1Z shelf `(b0, b1, a1)` for HF gain `alpha` — mirror of
/// `bilinear_shelf` in binaural.rs.
fn shelf(alpha: f32, g: f32) -> (f32, f32, f32) {
    let inv = 1.0 / (1.0 + g);
    ((1.0 + alpha * g) * inv, (1.0 - alpha * g) * inv, (1.0 - g) * inv)
}

/// Compute the Brown-Duda head-shadow shelf coefficients (b0, b1, a1) for a
/// fixed direction. The same formula as `BinauralEar::step`, with std's functions.
fn binaural_shelf_coefs(az: f32, el: f32, side: f32, g: f32) -> (f32, f32, f32) {
    let theta = az * PI;
    let phi = el * FRAC_PI_2;
    let cos_inc = (phi.cos() * (theta - side * FRAC_PI_2).cos()).clamp(-1.0, 1.0);
    let theta_inc = cos_inc.acos();
    // Romblom & Bahu (2018) revised α(θ), the formula of
    // `BinauralEar::step` (SHADOW_* constants: σ=1.7, θc=1.7, αmin=0.3, αmax=2.0).
    let gamma = 1.7_f32 * (theta_inc - 1.7);
    let alpha_range = (2.0_f32 - 0.3) / 2.0;
    let alpha = 0.3_f32 + alpha_range * (1.0 - gamma.tanh());
    shelf(alpha, g)
}

/// Pinna front/back shadow shelf coefficients (b0, b1, a1) for a fixed
/// direction. Mirrors `BinauralEar::step`: `front_f = clamp(0.5 + 0.5·cosφ·cosθ,
/// 0, 1)`, `α = αmin + αspan·front_f`.
fn binaural_pinna_coefs(az: f32, el: f32, g_pinna: f32) -> (f32, f32, f32) {
    let src_x = (el * FRAC_PI_2).cos() * (az * PI).cos();
    let front_f = (0.5 + 0.5 * src_x).clamp(0.0, 1.0);
    shelf(PINNA_ALPHA_MIN + PINNA_ALPHA_SPAN * front_f, g_pinna)
}

// ─── Oracle 1: shadow shelf in isolation ──────────────────────────────────────
//
// Drive the kernel `OnePoleOneZeroBody` (the primitive the stage runs) with
// the binaural Brown-Duda coefficients evaluated at az=0.5 (90° right),
// el=0.0 (level), side=−1 (left contralateral ear — maximum head shadow).
// Target ≥120 dB (declared LTI).

#[test]
fn oracle_binaural_ear_shadow_shelf_snr() {
    let az = 0.5_f32;
    let el = 0.0_f32;
    let side = -1.0_f32;
    let g = (HEAD_RADIUS / SPEED_OF_SOUND) * FS;

    let (b0, b1, a1) = binaural_shelf_coefs(az, el, side, g);

    let sr = 48_000_u32;
    let n = 4096;
    let input = signals::impulse(n);

    // Rust: the production 1P1Z primitive driven at the binaural shelf
    // coefficients, state threaded by hand (z = [x[n−1], y[n−1]]).
    let mut body = OnePoleOneZeroBody { b0, b1, a1 };
    let mut z = [0.0_f32; 2];
    let fugue_out: Vec<f32> = input
        .iter()
        .map(|&x| {
            let (z_next, y) = body.body(z, [x]);
            z = z_next;
            y[0]
        })
        .collect();

    // Faust: identical fi.tf1 with the same constant coefficients.
    let faust_src = format!(
        "import(\"stdfaust.lib\");\n\
         process = fi.tf1({b0:.10}, {b1:.10}, {a1:.10});\n"
    );

    let label = format!("binaural_ear shadow shelf (az={az} el={el} side={side})");
    let Some(faust_out) = common::faust(&label, &faust_src, sr, &input) else { return };
    common::assert_snr(&label, &fugue_out, &faust_out, common::LTI_DB, &faust_src);
}

// ─── Oracle 2: full chain (delay + two shelves) at fixed direction ────────────
//
// Pre-compute delay_samps and both shelves' coefficients in Rust, then inject
// them as constants into the Faust source. Both engines see the same LTI chain:
// Lagrange-2 delay of `delay_samps` samples → head-shadow 1P1Z → pinna 1P1Z.
//
// The pinna shelf's gain is 0.6 + 0.8·front_f: 1.0, no filter at all, for a
// source straight to the side, where the first direction is. It cuts or lifts
// at the others: in front and raised, and behind, each at both ears.
//
// Target: ≥120 dB (declared LTI). The fractional-delay portion is also covered
// by oracle_delay.rs (`delay` vs `de.fdelay2`) at 120 dB.

#[test]
fn oracle_binaural_ear_full_chain_snr() {
    for (az, el, side) in [(0.5, 0.0, -1.0), (0.2, 0.3, -1.0), (0.2, 0.3, 1.0), (0.9, 0.0, -1.0), (0.9, 0.0, 1.0)] {
        full_chain(az, el, side);
    }
}

fn full_chain(az: f32, el: f32, side: f32) {
    let g = (HEAD_RADIUS / SPEED_OF_SOUND) * FS;
    let g_pinna = (PINNA_RADIUS / SPEED_OF_SOUND) * FS;

    let delay_samps = binaural_delay_samps(az, side, g);
    let (b0, b1, a1) = binaural_shelf_coefs(az, el, side, g);
    let (pb0, pb1, pa1) = binaural_pinna_coefs(az, el, g_pinna);

    let sr = 48_000_u32;
    let n = 4096;
    let input = signals::impulse(n);

    // Rust side: the `binaural_ear` stage at a fixed direction, in the engine.
    let src = format!("process main(in: audio) {{ out = binaural_ear(in, {az:?}, {el:?}, {side:?}) }}\nlive -> main -> out");
    let fugue_out = common::render(&fugue_compiler::compile(&src).expect("fugue compile"), sr, &input);

    // Faust side: the full ear — ITD delay → head shadow → pinna front/back
    // shadow. All constants pre-computed in Rust by the same formulas
    // (pre-computation discipline, see module doc). DELAY_CAP=256 matches the
    // kernel's BinauralEar buffer size.
    let faust_src = format!(
        "import(\"stdfaust.lib\");\n\
         DELAY = {delay_samps:.10};\n\
         B0 = {b0:.10}; B1 = {b1:.10}; A1 = {a1:.10};\n\
         PB0 = {pb0:.10}; PB1 = {pb1:.10}; PA1 = {pa1:.10};\n\
         process = de.fdelay2(256, DELAY) : fi.tf1(B0, B1, A1) : fi.tf1(PB0, PB1, PA1);\n"
    );

    let label = format!("binaural_ear full chain (az={az} el={el} side={side}, delay={delay_samps:.4})");
    let Some(faust_out) = common::faust(&label, &faust_src, sr, &input) else { return };
    common::assert_snr(&label, &fugue_out, &faust_out, common::LTI_DB, &faust_src);
}

// ─── Analytic reference tests ─────────────────────────────────────────────────

#[test]
fn analytic_binaural_ear_shadow_dc_gain_is_unity() {
    // Both 1P1Z shelves (head + pinna) have unity DC gain by construction, so a
    // DC input passes through the whole chain at unity gain, any direction.
    let az = 0.3_f32;
    let el = 0.0_f32;
    let side = 1.0_f32; // ipsilateral right ear
    let mut ear = BinauralEar::new(FS).unwrap();
    let mut last = 0.0_f32;
    for _ in 0..8000 {
        last = ear.step([1.0, az, el, side])[0];
    }
    assert!(
        (last - 1.0).abs() < 1e-3,
        "BinauralEar DC gain should be ≈1.0, got {last:.6}"
    );
}

#[test]
fn analytic_binaural_ear_contralateral_shadows_highs() {
    // The head shadow reduces high-frequency energy at the contralateral ear.
    // Source hard right (az=0.5): HF energy at left ear (side=-1) < right ear
    // (side=+1). Measure via RMS of Nyquist-band output (alternating ±1 input).
    let az = 0.5_f32;
    let el = 0.0_f32;
    let n = 4000;
    let measure_hf_rms = |side: f32| -> f32 {
        let mut ear = BinauralEar::new(FS).unwrap();
        let mut acc = 0.0_f64;
        for i in 0..n {
            let x = if i % 2 == 0 { 1.0_f32 } else { -1.0 };
            let y = ear.step([x, az, el, side])[0];
            acc += (y as f64) * (y as f64);
        }
        (acc / n as f64).sqrt() as f32
    };
    let hf_ipsi = measure_hf_rms(1.0);  // right ear (source side)
    let hf_contra = measure_hf_rms(-1.0); // left ear (shadowed)
    assert!(
        hf_ipsi > hf_contra,
        "ILD: ipsilateral HF RMS {hf_ipsi:.4} should exceed contralateral {hf_contra:.4}"
    );
}
