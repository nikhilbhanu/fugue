//! MIDI helpers.
//!
//! These are plain Rust functions (not stages) — host-side glue between
//! event-shaped MIDI input and audio-shaped param values.

use fugue_kernel::math;

/// Convert a MIDI pitch number (0..=127) to a frequency in Hz, A4 = 440 Hz.
///
/// `pitch_to_hz(69) = 440.0` (A4 — concert pitch).
/// `pitch_to_hz(60) ≈ 261.63` (middle C).
/// `pitch_to_hz(57) = 220.0` (A3, one octave below).
#[inline]
pub fn pitch_to_hz(pitch: u8) -> f32 {
    // f = 440 · 2^((pitch - 69) / 12)
    440.0_f32 * math::pow(2.0_f32, ((pitch as f32) - 69.0) / 12.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pitch_to_hz_matches_concert_pitch() {
        assert!((pitch_to_hz(69) - 440.0).abs() < 1e-3);
    }

    #[test]
    fn pitch_to_hz_octave_doubles() {
        let lo = pitch_to_hz(57);
        let hi = pitch_to_hz(69);
        assert!((hi - 2.0 * lo).abs() < 1e-3);
    }

    #[test]
    fn pitch_to_hz_middle_c() {
        // C4 = MIDI 60 ≈ 261.63 Hz.
        let c4 = pitch_to_hz(60);
        assert!((c4 - 261.626).abs() < 0.01);
    }
}
