//! Kernel delay-family behaviour tests: `DelayFractional`,
//! `DelayFb` and `Allpass1`.

use fugue_kernel::math;
use fugue_kernel::{Allpass1, DelayFb, DelayFractional, Ring, Sf};

// ─── DelayFractional ────────────────────────────────────────────────────
//
// Lagrange-2 interpolation. Sample-equivalence vs Faust's `de.fdelay2` is
// covered by the oracle test in `fugue-validate`; these tests pin down the
// kernel-level invariants that the oracle can't see directly: zero-input
// produces zero output, constant input produces constant output, and the
// stencil weights land on the taps they should at integer and half-sample
// delays.

#[test]
fn fractional_delay_zero_input_yields_zero_output() {
    let mut d: DelayFractional = DelayFractional::with_max_samples(64).unwrap();
    for _ in 0..200 {
        let [y] = d.step([0.0, 4.5]);
        assert_eq!(y, 0.0);
    }
}

#[test]
fn fractional_delay_constant_input_steady_state_passes_through() {
    // Once the buffer is full, a DC input must come out as the same DC value:
    // h0 + h1 + h2 ≡ 1 for any fd, so DC has unity gain through Lagrange-2.
    let mut d: DelayFractional = DelayFractional::with_max_samples(128).unwrap();
    // Prime past the max delay we'll request.
    for _ in 0..40 {
        d.step([1.0, 8.7]);
    }
    let [y] = d.step([1.0, 8.7]);
    assert!((y - 1.0).abs() < 1e-6, "DC steady-state should be 1.0, got {y}");
}

#[test]
fn fractional_delay_impulse_lands_around_requested_offset() {
    // Push a unit impulse at step 0 with delay = 5 samples. The Lagrange-2
    // stencil straddles three samples; the impulse should appear primarily
    // around step ≈ 5, with energy spread across {4, 5, 6}.
    let mut d: DelayFractional = DelayFractional::with_max_samples(64).unwrap();
    let mut output = Vec::new();
    let [y0] = d.step([1.0, 5.0]);
    output.push(y0);
    for _ in 1..16 {
        let [y] = d.step([0.0, 5.0]);
        output.push(y);
    }
    // Faust convention: o = 0.5 ⇒ dmo = 4.5 ⇒ id = 4, fd = 1.0.
    // h0 = (1-1)(1-2)/2 = 0, h1 = 1·(2-1) = 1, h2 = 1·(1-1)/2 = 0.
    // So energy lands entirely on offset id+1 = 5 — i.e. y[5] = 1, others 0.
    assert!((output[5] - 1.0).abs() < 1e-6, "impulse @ d=5 lands at step 5; got {:?}", &output[..8]);
    for (i, &v) in output.iter().enumerate() {
        if i == 5 { continue; }
        assert!(v.abs() < 1e-6, "expected zero at step {i}, got {v}");
    }
}

#[test]
fn fractional_delay_half_sample_lies_between_neighbours() {
    // At d = 5.5: dmo = 5.5 - 0.5 = 5.0, id = 5, frac(5.0) = 0, fd = 0.5.
    // h0 = (-0.5)(-1.5)/2 = 0.375
    // h1 = 0.5 · 1.5      = 0.75
    // h2 = 0.5 · -0.5 / 2 = -0.125
    // Sum check: 0.375 + 0.75 - 0.125 = 1.0 ✓
    // Impulse appears spread across offsets {5, 6, 7}.
    let mut d: DelayFractional = DelayFractional::with_max_samples(64).unwrap();
    let mut output = Vec::new();
    let [y0] = d.step([1.0, 5.5]);
    output.push(y0);
    for _ in 1..16 {
        let [y] = d.step([0.0, 5.5]);
        output.push(y);
    }
    assert!((output[5] - 0.375).abs() < 1e-6, "y[5] should be h0=0.375, got {}", output[5]);
    assert!((output[6] - 0.75).abs()  < 1e-6, "y[6] should be h1=0.75,  got {}", output[6]);
    assert!((output[7] + 0.125).abs() < 1e-6, "y[7] should be h2=-0.125, got {}", output[7]);
}

// ─── DelayFb, Allpass1 ─────────────────────────────────
//
// Two stages built over `DelayFractional`. Kernel tests pin down
// the topology-level invariants (impulse response shape, DC gain at common
// coefficient values); sample-exact equivalence to Faust is in the oracle
// suite (`fugue-validate/tests/oracle_delay_family.rs`).

#[test]
fn delay_fb_unit_pulse_decays_geometrically() {
    // y[n] = x[n] + c · y[n − 1 − D]. Impulse at n=0; subsequent peaks at
    // n = 1+D, 2(1+D), 3(1+D), … with gains c, c², c³, …
    let mut d: DelayFb = DelayFb::with_max_samples(64).unwrap();
    let coef = 0.7_f32;
    let dly = 4.0_f32;     // structural feedback period = 1 + 4 = 5 samples
    let mut out = Vec::with_capacity(40);
    let [y0] = d.step([1.0, dly, coef]);
    out.push(y0);
    for _ in 1..40 {
        let [y] = d.step([0.0, dly, coef]);
        out.push(y);
    }
    assert!((out[0] - 1.0).abs() < 1e-6, "y[0]=1");
    assert!((out[5] - coef).abs() < 1e-6, "y[5]=c, got {}", out[5]);
    assert!((out[10] - coef * coef).abs() < 1e-6, "y[10]=c², got {}", out[10]);
    assert!((out[15] - coef * coef * coef).abs() < 1e-5, "y[15]=c³, got {}", out[15]);
}

#[test]
fn delay_fb_dc_gain_matches_geometric_series() {
    // For a stable feedback delay (|c| < 1), the DC gain equals 1/(1 − c).
    // Drive with constant 1.0 long enough to reach steady state; check.
    let mut d: DelayFb = DelayFb::with_max_samples(64).unwrap();
    let coef = 0.6_f32;
    let dly = 3.0_f32;
    for _ in 0..2000 {
        d.step([1.0, dly, coef]);
    }
    let [y_ss] = d.step([1.0, dly, coef]);
    let expected = 1.0 / (1.0 - coef);
    assert!(
        (y_ss - expected).abs() < 1e-3,
        "DC gain should be 1/(1-c) = {expected}, got {y_ss}"
    );
}

#[test]
fn allpass1_unity_magnitude_at_dc_steady_state() {
    // True allpass: |H(e^{jω})| ≡ 1. At DC, sustained input X passes through
    // with unit gain. Run long enough for transients to die.
    let mut a: Allpass1 = Allpass1::with_max_samples(64).unwrap();
    let coef = 0.5_f32;
    let dly = 3.0_f32;
    for _ in 0..2000 {
        a.step([1.0, dly, coef]);
    }
    let [y_ss] = a.step([1.0, dly, coef]);
    assert!(
        (y_ss - 1.0).abs() < 1e-3,
        "DC steady-state should pass through at unit gain (allpass), got {y_ss}"
    );
}

#[test]
fn allpass1_first_order_at_d1_matches_canonical_form() {
    // At D=1, H(z) = (−c + z^{−2})/(1 − c · z^{−2}). Impulse response via
    // the lattice, with x = δ[n]:
    //   step 0: v_old = 0 (init), v_n = (1−c²)·1 + c·0 = 1−c²,
    //           y[0] = −c·1 + 0 = −c.    last_v = 1−c².
    //   step 1: x=0; v_old = inner.step([1−c², 1])[0] — DelayFractional at
    //           d=1 is a pure 1-sample delay, so this returns the value
    //           written one step earlier (which was last_v's prior = 0).
    //           y[1] = 0 + 0 = 0.        last_v = 0.
    //   step 2: x=0; v_old = inner.step([0, 1])[0] — returns last_v from
    //           the n=0 write through inner = 1−c². y[2] = 0 + (1−c²) = 1−c².
    //   step 3: y[3] = 0.
    //   step 4: v_old = c·(1−c²) (from v_n at step 2). y[4] = c(1−c²).
    //
    // The geometric pattern y[2k] = c^{k−1} · (1−c²) for k ≥ 1, plus y[0] = −c
    // matches the canonical second-order allpass impulse response.
    let coef: f32 = 0.5;
    let mut a: Allpass1 = Allpass1::with_max_samples(32).unwrap();
    let mut out = Vec::with_capacity(12);
    let [y0] = a.step([1.0, 1.0, coef]);
    out.push(y0);
    for _ in 1..12 {
        let [y] = a.step([0.0, 1.0, coef]);
        out.push(y);
    }
    let one_minus_c2 = 1.0 - coef * coef;
    assert!((out[0] - (-coef)).abs() < 1e-6, "y[0]=-c={}, got {}", -coef, out[0]);
    assert!(out[1].abs() < 1e-6, "y[1]=0, got {}", out[1]);
    assert!(
        (out[2] - one_minus_c2).abs() < 1e-6,
        "y[2]=1-c²={one_minus_c2}, got {}",
        out[2]
    );
    assert!(out[3].abs() < 1e-6, "y[3]=0, got {}", out[3]);
    assert!(
        (out[4] - coef * one_minus_c2).abs() < 1e-6,
        "y[4]=c·(1-c²)={}, got {}",
        coef * one_minus_c2,
        out[4]
    );
}

#[test]
fn fractional_delay_survives_any_delay_value() {
    // A huge or non-finite delay must neither panic (index overflow) nor
    // poison the output with NaN: it saturates at the ring's longest tap.
    for d in [1e30_f32, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, -5.0, f32::MAX] {
        let mut dl = DelayFractional::with_max_samples(16).unwrap();
        for i in 0..40 {
            let [y] = dl.step([if i == 0 { 1.0 } else { 0.0 }, d]);
            assert!(y.is_finite(), "d = {d}: step {i} gave {y}");
        }
    }
}

#[test]
fn fractional_delay_saturates_at_the_requested_length() {
    // The ring is rounded up to a power of two internally; the longest tap
    // stays `max_samples - 1`, whatever the rounding.
    for n in [10_usize, 16, 100] {
        let mut dl = DelayFractional::with_max_samples(n).unwrap();
        let out: Vec<f32> = (0..2 * n)
            .map(|i| dl.step([if i == 0 { 1.0 } else { 0.0 }, 1e6])[0])
            .collect();
        let peak = out.iter().position(|&v| v == 1.0);
        assert_eq!(peak, Some(n - 1), "n = {n}: {out:?}");
        assert_eq!(out.iter().filter(|&&v| v != 0.0).count(), 1, "n = {n}");
    }
}

#[test]
fn fractional_delay_reads_nan_as_the_shortest_delay() {
    let mut nan = DelayFractional::with_max_samples(16).unwrap();
    let mut half = DelayFractional::with_max_samples(16).unwrap();
    for i in 0..20 {
        let x = math::sin(i as f32 * 0.7);
        assert_eq!(nan.step([x, f32::NAN]), half.step([x, 0.5]), "step {i}");
    }
}

// ─── Ring ───────────────────────────────────────────────────────────────

/// Two lengths that round up to one buffer still differ in how far back they reach.
#[test]
fn a_ring_that_grows_reaches_as_far_as_the_longer() {
    for (from, to, reach) in [(1000, 1024, 1023), (1024, 1000, 1023), (600, 1000, 999), (1000, 3000, 2999), (3000, 1000, 2999)] {
        let (mut ring, mut other) = (Ring::new(from).unwrap(), Ring::new(to).unwrap());
        for n in 0..from {
            ring.write(n as f32);
            ring.advance();
        }
        ring.grow_into(&mut other);
        assert_eq!(ring.reach(), reach, "{from} into {to}");
        // One sample on, the last one written is one back, and the oldest is still there.
        ring.write(-1.0);
        assert_eq!((ring.back(1), ring.back(from - 1)), ((from - 1) as f32, 1.0), "{from} into {to}");
    }
}
