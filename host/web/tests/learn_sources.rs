//! Gate: the lessons of the Learn page compile, build and step cleanly through `Engine`,
//! natively. The page (`host/web/static/learn/index.html`) writes lessons 1 to 7 itself;
//! `tests/playground/learn.spec.ts` plays them there, and holds each equal to its file here.

use fugue_wasm::Engine;

/// Compile + build at 48 kHz, step ~256 frames, assert finite output.
fn check(label: &str, src: &str) {
    let mut eng = match Engine::try_new(src) {
        Ok(e) => e,
        Err(e) => panic!("{label}: compile/build failed: {e:?}\n--- source ---\n{src}"),
    };
    let oa = eng.output_arity().max(1);
    let mut buf = vec![0.0_f32; 256 * oa];
    eng.step_block(&mut buf);
    for x in &buf {
        assert!(x.is_finite(), "{label}: non-finite sample escaped");
    }
}

/// Render `secs` of audio and return the peak |sample|.
fn peak_of(label: &str, src: &str, secs: f32) -> f32 {
    let mut eng = Engine::try_new(src).unwrap_or_else(|e| panic!("{label}: {e:?}"));
    let oa = eng.output_arity().max(1);
    let frames = (48_000.0 * secs) as usize;
    let mut buf = vec![0.0_f32; frames * oa];
    eng.step_block(&mut buf);
    buf.iter().fold(0.0_f32, |m, &x| m.max(x.abs()))
}

// Each as the page opens it. Lesson 8 plays `slipstream` as it is.
const LESSONS: [(&str, &str); 8] = [
    ("L1 beats", include_str!("../../../examples/learn/curriculum/01-beats.fugue")),
    ("L2 sounds", include_str!("../../../examples/learn/curriculum/02-sounds.fugue")),
    ("L3 basslines", include_str!("../../../examples/learn/curriculum/03-basslines.fugue")),
    ("L4 chords", include_str!("../../../examples/learn/curriculum/04-chords.fugue")),
    ("L5 melodies", include_str!("../../../examples/learn/curriculum/05-melodies.fugue")),
    ("L6 movement", include_str!("../../../examples/learn/curriculum/06-movement.fugue")),
    ("L7 arrange", include_str!("../../../examples/learn/curriculum/07-arrange.fugue")),
    ("L8 slipstream", include_str!("../../../examples/songs/slipstream.fugue")),
];

#[test]
fn canonical_lesson_sources_compile_and_step() {
    for (label, src) in LESSONS {
        check(label, src);
    }
}

#[test]
fn canonical_lesson_sources_have_headroom() {
    // Every lesson peaks at 0.95 or less, as the page opens it. Above 1.0 the
    // page's limiter turns the lesson down.
    for (label, src) in LESSONS {
        let p = peak_of(label, src, 6.0);
        assert!(p <= 0.95, "{label}: peaks at {p:.3} — no headroom, will clip (keep ≤ 0.95)");
    }
}
