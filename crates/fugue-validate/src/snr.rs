//! Signal-to-noise ratio: how close are two signal vectors?
//!
//! SNR_dB = 10 · log₁₀ ( Σref² / Σ(ref − measured)² )
//!
//! Higher is better. The oracle uses 100 dB as the pass threshold for
//! general comparison and 120 dB for declared-LTI primitives, where
//! analytic agreement is expected. See CLAUDE.md, principle 1.

/// SNR of `measured` against `reference`, in decibels.
///
/// Returns `f32::INFINITY` if the signals are sample-identical
/// (zero error power) and `f32::NEG_INFINITY` if `reference` is the
/// zero signal but `measured` is not.
///
/// Panics if the two vectors differ in length — that's a bug in the
/// caller, not a measurement to report.
pub fn snr_db(reference: &[f32], measured: &[f32]) -> f32 {
    assert_eq!(
        reference.len(),
        measured.len(),
        "snr_db: length mismatch (ref={} vs meas={})",
        reference.len(),
        measured.len()
    );
    if reference.is_empty() {
        return f32::INFINITY;
    }
    let signal_power: f64 = reference.iter().map(|&x| (x as f64).powi(2)).sum();
    let noise_power: f64 = reference
        .iter()
        .zip(measured.iter())
        .map(|(&r, &m)| ((r - m) as f64).powi(2))
        .sum();
    if noise_power == 0.0 {
        // Perfect match (zero error). Treat zero/zero as infinite SNR by convention.
        return f32::INFINITY;
    }
    if signal_power == 0.0 {
        return f32::NEG_INFINITY;
    }
    (10.0 * (signal_power / noise_power).log10()) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_signals_return_infinite_snr() {
        let v = vec![1.0_f32, -0.5, 0.25, -0.125];
        assert_eq!(snr_db(&v, &v), f32::INFINITY);
    }

    #[test]
    fn empty_signals_return_infinite_snr() {
        assert_eq!(snr_db(&[], &[]), f32::INFINITY);
    }

    #[test]
    fn one_part_in_a_thousand_error_is_about_60_db() {
        // signal = unit, measurement = signal + 0.001 → SNR ≈ 60 dB.
        let n = 1024;
        let signal: Vec<f32> = (0..n).map(|i| (0.05 * i as f32).sin()).collect();
        let measured: Vec<f32> = signal.iter().map(|&s| s + 0.001).collect();
        let snr = snr_db(&signal, &measured);
        // Signal energy averages 0.5; noise is constant 0.001² = 1e-6.
        // SNR = 10·log10(0.5 / 1e-6) ≈ 57 dB.
        assert!(snr > 55.0 && snr < 60.0, "expected ~57 dB, got {snr}");
    }

    #[test]
    fn large_error_yields_low_snr() {
        let signal = vec![1.0_f32; 64];
        let measured = vec![0.5_f32; 64];
        // Per-sample error 0.5; signal power 1; SNR = 10·log10(1/0.25) = 6 dB.
        let snr = snr_db(&signal, &measured);
        assert!((snr - 6.0).abs() < 0.1, "expected ~6 dB, got {snr}");
    }

    #[test]
    #[should_panic(expected = "length mismatch")]
    fn length_mismatch_panics() {
        snr_db(&[1.0, 2.0], &[1.0]);
    }
}
