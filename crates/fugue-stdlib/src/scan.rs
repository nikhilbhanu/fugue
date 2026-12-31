//! `scan`: the last few seconds, read from any place in them.
//!
//! Surface: `in |> scan(rec, len:s, pos:s)`; one output. A [`Ring`] with a record head
//! that can be stopped, read as `delay` reads its own ([`Ring::lagrange`], Faust's
//! `de.fdelay2`), so `x |> scan(1, 2s, t)` is `x |> delay(t)` to the last bit.
//!
//! | port  | type      | range / contract                                              |
//! |-------|-----------|---------------------------------------------------------------|
//! | `in`  | audio     | what is recorded                                              |
//! | `rec` | bare Real | above 0.5 it records and the head moves; else the head stands |
//! | `len` | time (s)  | a constant or of `bar`, above 0, at most 4 s; `pos` wraps at it |
//! | `pos` | time (s)  | how far behind the head to read; may move every sample        |
//!
//! Each sample, before the read, `in` is written at the head if `rec` is above 0.5. With
//! `rec` at 0 the head stands, so the same `pos` gives the same sample for ever, and a
//! `pos` that rises by a second each second plays the past backwards.
//!
//! **The head.** While it records, a `pos` that falls is on its way through the record head, from
//! the newest sound to the oldest. The head has nothing further on the newest side, so what
//! is heard goes over to the oldest side before it arrives: at `pos` back, `pos + len` is
//! blended in, by a weight that rises over the distance that is left, and after the crossing
//! `pos - len` is blended out the same way. The zone is as far as `pos` falls in [`SEAM`]
//! samples, 240 or 5 ms, so the blend takes that long at any speed up to 2 samples a sample,
//! which reads at three times the speed of the recording; there the zone is 480 samples, all
//! that the buffer is sure to hold past `len`. From 2 to [`FASTEST`] the blend is shorter, and a
//! `pos` that falls faster than that has jumped, not travelled. The weight's way is taken no
//! faster than 1/240 a sample back, so a `pos` that stops or turns round is out of the blend in
//! 5 ms. A `pos` that stands, rises or falls by under [`SLOWEST`] a sample has no zone: its samples are the plain read, to the bit.
//! A blend under way when the head stops goes on to its end, and what a `rec` edge fades out of
//! is blended like the rest.
//!
//! The weight is `t^3 (10 - 15t + 6t^2)`, level and straight at both ends, and 240 samples are
//! the fewest, by 24s, at which a 440 Hz sine read at three times its speed stays under -60.
//! The smoothstep of the other fades would take 360.
//!
//! **Fades.** Where `pos` wraps, and where `rec` starts or stops, the output crossfades for
//! 168 samples: what was read goes on at the speed it had, under a smoothstep. When the
//! head stops, [`TAIL`] samples more are recorded past it, so that a loop has something to
//! go on into; a new recording fades in over them. Between fades a sample is what it would
//! be without them, to the bit. A jump of `pos` that stays
//! inside `len` is not faded, and a wrap that the head's blend carried over is not faded again.
//!
//! Measured on a 440 Hz sine at eight phases, as the loudest thing over 2 kHz against the tone's
//! peak (`click` in `scripts/lab/measure.py`): a wrap -5 dBc without the fade and -61 with it, a
//! recording's start -6 and -62, its stop under a `pos` that stands -23 and -61. A gain
//! that goes from 0.3 to 1 behind `smooth(20ms)` is at -60, and 168 samples are the
//! fewest, by 24s, that come under that.
//!
//! Boundaries: `pos` wraps into `[0, len)` from both sides, and one that is no finite
//! number is 0. Under half a sample it reads as half a sample, as `delay` does, while it
//! records. A NaN `rec` does not record. Two edges within a fade cut the first one short.
//! A buffer that an edit makes longer comes over without the tail, and a loop then
//! fades from silence at its seam until it records again. A read next to `len` takes up to two samples from past it, which
//! the ring still has. The compiler refuses a `len` past the buffer; were one to get here,
//! the read stands at the buffer's end. A `pos` that would have reached the head in 5 ms and turns
//! back instead has taken in some of the sound `len` ago: a delay time that sweeps down is that close
//! only if it sweeps to nothing, or nearly, and fast: 1 ms each way at 5 Hz is not.
//!
//! To hear it: record a phrase, `rec = 0`, then move `pos` still, up, down, and in
//! eight overlapping windows at places of their own.

use fugue_kernel::{Ring, Sf};

/// The longest `len` in samples: 4 s at 48 kHz.
pub const SCAN_CAP: usize = 192_000;

/// The samples of a crossfade: 3.5 ms.
const FADE: usize = 168;
/// What is recorded past the place where the head stops, for a crossfade to go on into:
/// enough for one that plays at twice the speed.
const TAIL: usize = 2 * FADE;
/// The samples of the blend across the head: 5 ms.
const SEAM: usize = 240;
/// The samples a buffer has beside its `len`: the tail, and past the far end as much as the
/// blend across the head reads at twice the speed.
pub const SCAN_SPARE: usize = TAIL + 2 * SEAM;
/// The fastest fall of `pos`, in samples a sample, that is taken for travel and not a jump.
const FASTEST: f32 = 4.0;
/// The slowest that is blended. A `pos` that crawls through the head clicks in proportion to
/// its speed, and from here down the fade of a wrap already keeps a 440 Hz sine under -60.
const SLOWEST: f32 = 0.0125;

/// `Sf<4, 1>` consuming `[audio, rec, len_samples, pos_samples]`.
pub struct Scan {
    pub ring: Ring,
    /// Whether it recorded on the last sample; `None` before the first.
    on: Option<bool>,
    /// The samples there are past a head that stands.
    tail: usize,
    /// The start of a recording that fades in over the tail: how far in, and how long.
    start: (usize, usize),
    /// `pos` less where it wrapped to, on the last sample; NaN before the first.
    turn: f32,
    /// The last place read, and how fast what is played went by: 1 is as recorded.
    last: (f32, f32),
    /// What a read fades out of: such a place, its speed, and the samples to go.
    out_of: (f32, f32, usize),
    /// How far over to the other side of the head a read is, 0 to 1.
    blend: f32,
    /// Where that side is: 1 for `len` further back, -1 for `len` nearer.
    side: f32,
}

impl Scan {
    /// A buffer of `max_samples`, and at least the three that one read takes.
    pub fn with_max_samples(max_samples: usize) -> Option<Self> {
        let ring = Ring::new(max_samples.max(3))?;
        // Before the first sample there is silence, on both sides of the head.
        Some(Self { ring, on: None, tail: TAIL, start: (0, 0), turn: f32::NAN, last: (0.0, 0.0), out_of: (0.0, 0.0, 0), blend: 0.0, side: 1.0 })
    }
}

/// From `a` to `b`, `n` samples into a fade of `of`: level where it sets out and lands.
#[inline(always)]
fn fade(a: f32, b: f32, n: usize, of: usize) -> f32 {
    let t = (n + 1) as f32 / (of + 1) as f32;
    a + (b - a) * (t * t * (3.0 - 2.0 * t))
}

impl Sf<4, 1> for Scan {
    #[inline(always)]
    fn step(&mut self, [x, rec, len, pos]: [f32; 4]) -> [f32; 1] {
        let (on, back) = (rec > 0.5, wrap(pos, len));
        let edge = self.on.replace(on).is_some_and(|was| was != on);
        if on {
            if edge {
                self.start = (0, self.tail.min(FADE));
            }
            self.tail = 0;
            let (n, of) = self.start;
            let x = if n < of { fade(*self.ring.coming(0), x, n, of) } else { x };
            self.start.0 = (n + 1).min(of);
            self.ring.write(x);
        } else if self.tail < TAIL {
            *self.ring.coming(self.tail) = if x.is_finite() { x } else { 0.0 };
            self.tail += 1;
        }
        // A head that stands is past what was last written: one sample before now.
        let (head, moves) = if on { (0, 1.0) } else { (usize::MAX, 0.0) };
        // A place among the last samples, or past them as far as there are any.
        let near = |d: f32| self.ring.lagrange(head.wrapping_add(TAIL), d.max(0.5 - self.tail as f32) + TAIL as f32);
        let mut y = if on || back >= 0.5 { self.ring.lagrange(head, back) } else { near(back) };

        let wrapped = (pos - back - self.turn).abs() > len * 0.5;
        let (place, speed) = self.last;
        // How far `pos` fell since the last sample, the short way round the loop; below 0 it
        // rose. `crossed` is that the read went through the head to get there.
        let (mut fell, mut crossed) = (place - back, false);
        if wrapped && (fell > len * 0.5 || fell < len * -0.5) {
            (fell, crossed) = (if fell > 0.0 { fell - len } else { fell + len }, true);
        }
        // A `pos` that travels through the head out of the blend: the two sides change places,
        // and the weight with them, which leaves what is heard as it was.
        let over = crossed && self.blend > 0.0 && (-FASTEST..=FASTEST).contains(&fell);
        if over {
            (self.blend, self.side) = (1.0 - self.blend, if place < back { -1.0 } else { 1.0 });
        }
        if wrapped && !over || edge {
            self.out_of = (place, speed, FADE);
        }
        // What is fading out changes sides with the rest.
        if over {
            self.out_of.0 -= self.side * len;
        }
        self.turn = pos - back;
        self.last = (back, if wrapped { speed } else { moves - (back - place) });

        // Near the head, a `pos` that is falling toward it goes over to the far side; and a
        // blend under way goes on to the end if the head stops.
        let (mut weight, mut far) = (0.0, 0.0);
        if self.blend > 0.0 || on && (SLOWEST..=FASTEST).contains(&fell) {
            let (mut want, mut rise) = (0.0, 1.0 / SEAM as f32);
            if (SLOWEST..=FASTEST).contains(&fell) {
                let zone = (fell * SEAM as f32).min(2.0 * SEAM as f32).min(len * 0.5);
                if back < zone {
                    (want, rise) = (1.0 - back / zone, rise.max(fell / zone));
                    if self.blend == 0.0 {
                        self.side = 1.0;
                    }
                }
            }
            let t = want.min(self.blend + rise).max(self.blend - 1.0 / SEAM as f32);
            self.blend = t;
            (weight, far) = (t * t * t * (10.0 - 15.0 * t + 6.0 * t * t), self.side * len);
        }
        let across = |d: f32, y: f32| if weight > 0.0 { y + (near(d + far) - y) * weight } else { y };
        y = across(back, y);

        // What was read goes on as it went, for as long as it fades out.
        let (place, speed, left) = &mut self.out_of;
        if *left > 0 {
            *place += moves - *speed;
            y = fade(across(*place, near(*place)), y, FADE - *left, FADE);
            *left -= 1;
        }
        if on {
            self.ring.advance();
        }
        [y]
    }
}

/// `pos` in `[0, len)`; 0 for one that is no finite number, and wherever `len` is not above 0.
#[inline(always)]
fn wrap(pos: f32, len: f32) -> f32 {
    if pos >= 0.0 && pos < len {
        return pos;
    }
    let past = pos % len;
    let back = if past < 0.0 { past + len } else { past };
    // A hair below 0 comes up to `len` itself, which is 0 again.
    if (0.0..len).contains(&back) { back } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fugue_kernel::DelayFractional;

    const LEN: f32 = 1000.0;

    /// Noise in ±1.
    fn noise(n: usize) -> f32 {
        let x = (n as u32).wrapping_mul(0x9E37_79B1);
        (x ^ (x >> 15)).wrapping_mul(0x85EB_CA77) as i32 as f32 / i32::MAX as f32
    }

    /// One with the noise from 0 to `n` in it.
    fn recorded(n: usize) -> Scan {
        let mut s = Scan::with_max_samples(LEN as usize + 3 + SCAN_SPARE).unwrap();
        for i in 0..n {
            s.step([noise(i), 1.0, LEN, 0.0]);
        }
        s
    }

    /// What it reads `pos` back with the head standing, once no fade is on.
    fn still(s: &mut Scan, pos: f32) -> [f32; 1] {
        for _ in 0..FADE {
            s.step([0.0, 0.0, LEN, pos]);
        }
        s.step([0.0, 0.0, LEN, pos])
    }

    #[test]
    fn a_head_that_moves_is_a_delay() {
        let (mut s, mut d) = (recorded(0), DelayFractional::with_max_samples(1003).unwrap());
        for n in 0..20_000 {
            let back = (n as f32 * 0.37) % 998.0;
            let (got, want) = (s.step([noise(n), 1.0, LEN, back]), d.step([noise(n), back]));
            assert_eq!(got.map(f32::to_bits), want.map(f32::to_bits), "sample {n}, {back} back");
        }
    }

    /// The head stops where it is: what a still `pos` read last, it reads on.
    #[test]
    fn a_stopped_head_keeps_every_place() {
        for pos in [0.0, 0.5, 1.25, 400.0, 731.8, 999.9] {
            let mut s = recorded(3000);
            let last = s.step([noise(3000), 1.0, LEN, pos]);
            // Running, it reads half a sample back at the least.
            let last = if pos < 0.5 { [noise(3000)] } else { last };
            for n in 0..5000 {
                let y = s.step([f32::NAN, 0.0, LEN, pos]);
                assert!(y == last || n < FADE && y[0].abs() <= 1.25, "{pos} back, {n} on: {y:?}");
            }
            // It goes on from there, with nothing lost and nothing twice.
            for n in 3001..3200 {
                s.step([noise(n), 1.0, LEN, pos]);
            }
            assert_eq!(still(&mut s, 250.0), still(&mut recorded(3200), 250.0));
        }
    }

    #[test]
    fn a_pos_that_rises_plays_the_past_backwards() {
        let mut s = recorded(5000);
        still(&mut s, 0.0);
        // A whole number of samples back is that sample.
        for back in 0..1000 {
            assert_eq!(s.step([0.0, 0.0, LEN, back as f32]), [noise(4999 - back)], "{back}");
        }
        // And falling by one a sample, forwards.
        for back in (1..1000).rev() {
            assert_eq!(s.step([0.0, 0.0, LEN, back as f32]), [noise(4999 - back)], "{back}");
        }
    }

    #[test]
    fn pos_wraps_at_len_both_ways() {
        let mut s = recorded(5000);
        for at in [1.0, 2.5, 333.0, 998.75] {
            let want = still(&mut s, at);
            for turns in [-3.0, -1.0, 1.0, 2.0, 7.0] {
                assert_eq!(still(&mut s, at + turns * LEN), want, "{at}, {turns} times round");
            }
        }
        let newest = still(&mut s, 0.0);
        for back in [LEN, -LEN, -1e-9, 5.0 * LEN] {
            assert_eq!(still(&mut s, back), newest, "{back}");
        }
    }

    #[test]
    fn a_place_is_never_ahead_of_the_head() {
        for len in [-100.0, -1e-30, f32::MIN, f32::NEG_INFINITY, 0.0, -0.0, f32::NAN] {
            for pos in [-250.5, -100.0, -10.0, -0.0, 0.0, 10.0, 150.0, 1e30, f32::NAN, f32::INFINITY] {
                assert_eq!(wrap(pos, len), 0.0, "{pos} in {len}");
            }
        }
        assert_eq!([-250.5, -1.0, 0.0, 99.5, 100.0, 250.5].map(|pos| wrap(pos, 100.0)), [49.5, 99.0, 0.0, 99.5, 0.0, 50.5]);
    }

    /// Whatever the ports carry, a read is of a sample that was recorded, and none panics.
    #[test]
    fn no_port_reads_outside_the_buffer() {
        let odd = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN, -0.0, 0.0, 1e-30, -1e-30, 1e9, -1e9, 999.99994, 1e5];
        let mut s = recorded(5000);
        let newest = still(&mut s, 0.0);
        for pos in odd {
            for rec in odd {
                for len in odd.into_iter().chain([LEN]) {
                    let [y] = s.step([0.5, rec, len, pos]);
                    // The three weights of a read add to at most 1.25 in size.
                    assert!(y.abs() <= 1.25, "rec {rec}, len {len}, pos {pos}: {y}");
                }
            }
        }
        let mut s = recorded(5000);
        for pos in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            still(&mut s, pos);
            assert_eq!(s.step([0.0, f32::NAN, LEN, pos]), newest);
        }
    }
}
