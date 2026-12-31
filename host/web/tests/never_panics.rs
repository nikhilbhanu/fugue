//! The engine's and the limiter's exports, run natively: no source typed in the
//! editor and no argument from the page panics, and what plays is finite. A panic
//! in the engine is a trap in the worklet, and its audio is over (processor.js, `crash`).
//!
//! The source goes through the compiler too, which runs in the page's own
//! instance: a panic there costs the page that instance, and the song goes on
//! (engine-core.js, `#prepare`).
//!
//! Shown to fail: with `Limiter::run` indexing by `frames`, a block longer than
//! `buffer` made room for is out of bounds.

use fugue_wasm::{Engine, Limiter};

const SOURCES: [&str; 5] = [
    include_str!("../../../examples/songs/undertow.fugue"),
    include_str!("../../../examples/songs/slipstream.fugue"),
    include_str!("../../../examples/songs/funk-break.fugue"),
    include_str!("../../../examples/songs/scratch-jam.fugue"),
    include_str!("../../../crates/fugue-compiler/library/rig/one_world.fugue"),
];

/// What a slip or a paste puts in the middle of a source.
const SPLICES: [&str; 24] = [
    "", "(", ")", "[", "]", "<", "\"", "{", "}", "|> ", "-> ", "~", "*0", "*256", "0", "-1", "1e39", "nan", "voices 64",
    "|> fast(1024)", "|> iter(1024)", "|> every(1, rev)", "Hz", "é𝄞",
];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }
    fn of<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

/// A source with a few pieces cut, doubled or replaced.
fn mutant(rng: &mut Rng) -> String {
    let mut chars: Vec<char> = rng.of(&SOURCES).chars().collect();
    for _ in 0..rng.below(4) {
        let at = rng.below(chars.len());
        let cut = at..(at + rng.of(&[0, 1, 3, 12])).min(chars.len());
        let piece: Vec<char> = match rng.below(4) {
            0 => chars[cut.clone()].repeat(2),
            _ => rng.of(&SPLICES).chars().collect(),
        };
        chars.splice(cut, piece);
    }
    chars.into_iter().collect()
}

#[test]
fn no_edit_and_no_argument_ends_the_audio() {
    let mut rng = Rng(0x0DD);
    let mut e = Engine::try_new(SOURCES[0]).unwrap();
    let mut waiting: Option<Engine> = None;
    let (mut swaps, mut heard) = (0, 0.0_f32);
    for step in 0..1_500 {
        match rng.below(6) {
            0 | 1 => {
                if let Ok(next) = e.try_build_successor(&mutant(&mut rng)) {
                    waiting = Some(next);
                }
            }
            // The successor may be committed late, over an engine it was not planned for.
            2 => {
                if let Some(mut next) = waiting.take() {
                    next.migrate_from(&mut e);
                    e = next;
                    swaps += 1;
                }
            }
            3 => {
                if let Ok(other) = Engine::try_new(rng.of(&SOURCES)) {
                    e = other;
                }
            }
            4 => {
                e.seek(rng.of(&[0.0, -1.0, 1e5, 4_294_967_296.0, 1e300, f64::NAN, f64::INFINITY]));
                e.set_voice_gain(rng.of(&[0, 2, usize::MAX]), rng.of(&[0.0, 1.0, f32::NAN, f32::INFINITY]));
                e.set_voice_solo(rng.of(&[1, usize::MAX]), rng.below(2) == 0);
            }
            _ => {
                e.arm(rng.of(&[-1, 0, 1, 4, i32::MAX, i32::MIN]), rng.below(2) == 0);
                (0..rng.below(30)).for_each(|_| e.note_on(rng.below(256) as u8));
                (0..rng.below(30)).for_each(|_| e.note_off(rng.below(256) as u8));
            }
        }
        let frames = rng.of(&[128, 128, 128, 0, 1, 129, 1_024]);
        for _ in 0..4 {
            e.render(frames, rng.below(2) == 0);
        }
        for x in &e.rendered()[..frames * e.output_arity()] {
            assert!(x.is_finite(), "step {step}: {x}");
            heard = heard.max(x.abs());
        }
        e.tap();
        let _: String = e.events(rng.below(20), rng.of(&[0.0, -5.0, f64::NAN]), rng.of(&[0.0, 48_000.0, f64::NAN]));
    }
    assert!(swaps > 100 && heard > 0.1, "{swaps} swaps, peak {heard}");
    // No memory for it: the longest block there is, instead.
    Engine::try_new("process main { out = sine(110Hz) }\nmain -> out").unwrap().render(usize::MAX, true);
}

#[test]
fn the_limiter_takes_any_block_and_any_sample() {
    let mut limiter = Limiter::new();
    for frames in [0, 128, 1, 4_096, usize::MAX] {
        limiter.run(frames);
        limiter.buffer(frames);
        limiter.run(frames);
        assert!(limiter.reduction_db().is_finite());
    }
}
