//! Standard test signals.
//!
//! The set is small on purpose: the Faust oracle only needs an input long
//! enough to settle filter state and exercise the algorithm. A fuller
//! per-stage cookbook (impulse + log sweep + 1s free-run + multitone +
//! pink noise) is deferred.

/// Discrete unit impulse: `[1.0, 0.0, 0.0, ...]` of length `n`.
///
/// The canonical filter test signal — the impulse response is the
/// inverse Z-transform of the transfer function, so an SNR > 100 dB
/// against a reference impulse response proves the filter matches at
/// every frequency.
pub fn impulse(n: usize) -> Vec<f32> {
    let mut v = vec![0.0; n];
    if !v.is_empty() {
        v[0] = 1.0;
    }
    v
}

/// Reproducible full-scale white noise in `[-1, 1]` via xorshift32: a test
/// input, not the stream of the `noise` stage (which runs Faust's LCG).
pub fn white_noise(n: usize, seed: u32) -> Vec<f32> {
    let mut state = if seed == 0 { 0x9E37_79B9 } else { seed };
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        v.push((state as f32) / (u32::MAX as f32) * 2.0 - 1.0);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_is_one_then_zeros() {
        let x = impulse(8);
        assert_eq!(x[0], 1.0);
        assert!(x[1..].iter().all(|&s| s == 0.0));
    }

    #[test]
    fn impulse_zero_length_is_empty() {
        assert!(impulse(0).is_empty());
    }

    #[test]
    fn white_noise_same_seed_is_reproducible() {
        assert_eq!(white_noise(256, 42), white_noise(256, 42));
    }

    #[test]
    fn white_noise_in_unit_interval() {
        for &y in &white_noise(4096, 1) {
            assert!((-1.0..1.0).contains(&y), "noise sample out of range: {y}");
        }
    }
}
