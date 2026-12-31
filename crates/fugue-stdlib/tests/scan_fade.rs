//! What `scan` does where `pos` wraps and where `rec` starts and stops: it crossfades, so
//! a tone goes through with no step and no corner in it.

use fugue_kernel::{DelayFractional, Sf, math};
use fugue_stdlib::scan::{SCAN_SPARE, Scan};

/// Samples in a period of the tone, 440 Hz at 48 kHz; and the length of a fade.
const PERIOD: f32 = 48_000.0 / 440.0;
const FADE: usize = 168;
/// Where the wrap or the edge is.
const AT: usize = 24_000;

fn tone(n: usize) -> f32 {
    // Within a period, or an `f32` of so many radians would be a rough tone itself.
    0.5 * math::sin(core::f32::consts::TAU * ((n as f32 / PERIOD) % 1.0))
}

fn play(len: f32, rec: impl Fn(usize) -> bool, pos: impl Fn(f32) -> f32) -> Vec<f32> {
    let mut s = Scan::with_max_samples(len as usize + 4 + SCAN_SPARE).unwrap();
    (0..2 * AT).map(|n| s.step([tone(n), f32::from(u8::from(rec(n))), len, pos(n as f32 - AT as f32)])[0]).collect()
}

/// The sharpest corner around `AT`: the most a sample is off the line through the two
/// before it. The tone's own is 0.0017; a jump by its height is 0.5, and a tone that stops
/// dead 0.029.
fn corner(y: &[f32]) -> f32 {
    y[AT - 50..AT + 2000].windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn a_wrap_and_an_edge_of_rec_are_smooth() {
    for eighth in 0..8 {
        let off = eighth as f32 / 8.0 * PERIOD;
        let len = 55.0 * PERIOD + off;
        // At eight phases, so that not one of them can meet a crest or a crossing by chance.
        let (stop, early) = (AT + off as usize, AT - 6000);
        type Case = (&'static str, Vec<f32>);
        let cases: [Case; 8] = [
            ("up, recording", play(len, |_| true, |t| len + t * 0.5)),
            ("up, stopped", play(len, |n| n < early, |t| len + t)),
            ("down, stopped: a loop", play(len, |n| n < early, |t| -t)),
            ("down at twice the speed", play(len, |n| n < early, |t| -t * 2.0)),
            ("rec starts, heard 480 on", play(len, |n| n < early || n > stop - 480, |_| 480.0)),
            ("rec stops, pos stands", play(len, |n| n < stop, |_| 480.0)),
            ("rec stops, pos stands at 0", play(len, |n| n < stop, |_| 0.0)),
            ("rec stops, pos goes on", play(len, |n| n < stop, |t| 3000.0 - (t - (stop - AT) as f32).max(0.0))),
        ];
        for (what, y) in cases {
            // An octave up, the tone's own corner is four times as sharp.
            let own = if what.contains("twice") { 4.0 } else { 1.0 };
            assert!(corner(&y) < 0.0022 * own, "{what}, {eighth}/8 of a period: {}", corner(&y));
            assert!(y.iter().all(|v| v.abs() < 0.51), "{what}: a fade is between what it joins");
        }
    }
}

/// It fades for so long and no longer: a loop is the sound to the bit but for its seams.
#[test]
fn a_loop_is_what_was_recorded_but_for_the_seam() {
    let y = play(5000.0, |n| n < 10_000, |t| -t);
    for (n, &y) in y.iter().enumerate().skip(AT - 4999) {
        // `pos` falls through 0 at `AT`, and every 5,000 samples from there.
        let into = (n + 5000 - AT - 1) % 5000;
        if into >= FADE {
            assert_eq!(y, tone(5000 + into), "sample {n}");
        }
    }
    // Twice round is once round.
    assert_eq!(y[AT + 1..AT + 5001], y[AT + 5001..AT + 10_001]);
}

/// A stop shorter than a fade, an edge on every sample, and a first start late: no more
/// comes out than went in.
#[test]
fn edges_on_each_others_heels_stay_in_bounds() {
    for every in [1, 2, 5, 100, 167, 168, 169, 400] {
        for speed in [0.0, 1.0, -7.3] {
            let y = play(1000.0, |n| n > 3000 && n / every % 2 == 0, |t| 400.0 + t * speed);
            assert!(y.iter().all(|v| v.abs() <= 0.5 * 1.25), "every {every}, at {speed}");
            assert!(y.iter().any(|v| v.abs() > 0.1), "every {every}, at {speed}");
        }
    }
}

/// While it records, a `pos` that falls through 0 goes over the head with no step and no
/// corner: at a fifth of the tape's speed, at its speed and at twice; and no more of one if
/// the head stops, or starts again, while the blend is on.
#[test]
fn a_pos_that_falls_through_the_head_is_smooth() {
    for eighth in 0..8 {
        let len = 55.0 * PERIOD + eighth as f32 / 8.0 * PERIOD;
        for speed in [0.2, 1.0, 2.0] {
            // When `rec` goes to 0, and when back to 1.
            for (stops, starts) in [(2 * AT, 2 * AT), (AT - 100, 2 * AT), (AT - 30, 2 * AT), (AT - 3000, AT - 30)] {
                let y = play(len, |n| n < stops || n >= starts, |t| -t * speed);
                let sharpest = y[AT - 700..AT + 2000].windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0, f32::max);
                // Read at `1 + speed`, the tone's own corner is so much the sharper.
                let own = (1.0 + speed) * (1.0 + speed) * 0.0017;
                assert!(sharpest < 1.3 * own, "at {speed}, rec off from {stops} to {starts}, {eighth}/8 of a period: {sharpest}");
                assert!(y.iter().all(|v| v.abs() < 0.51), "a blend is between what it joins");
            }
        }
    }
}

/// Away from the head there is no blend: a `pos` that falls is the delay it was, to the bit,
/// until it is as far from the head as it falls in 240 samples; and one that stops there
/// is the delay again 240 samples on.
#[test]
fn a_pos_short_of_the_head_is_a_delay() {
    let mut s = Scan::with_max_samples(5004 + SCAN_SPARE).unwrap();
    let mut d = DelayFractional::with_max_samples(5004).unwrap();
    let (mut blended, mut back_again) = (0, 0);
    for n in 0..30_000 {
        // Down by half a sample a sample from 4,000 to 40, and there it stands.
        let pos = (4000.0 - n as f32 * 0.5).max(40.0);
        let (got, want) = (s.step([tone(n), 1.0, 5000.0, pos])[0], d.step([tone(n), pos])[0]);
        if pos >= 120.0 {
            assert_eq!(got.to_bits(), want.to_bits(), "sample {n}, {pos} back");
        } else if got != want {
            blended += 1;
            back_again = n;
        }
    }
    assert!(blended > 100, "{blended}");
    // It reaches 40 at sample 7,920.
    assert!(back_again <= 7920 + 240, "{back_again}");
}
