//! The browser's `Midi`, called as the page calls it: with the numbers JavaScript may send, which
//! are any at all.

use fugue_wasm::{Engine, Midi};

const TWO: &str = "process a(note, gate) { k = param.lin(0, 1) 0.5\n out = sine(note) * gate * k }\n\
    process b(note, gate) { out = gate }\na -> out\nb -> out\n";
const GATE: &str = "process a(gate) { k = param.lin(0, 1) 1\n out = gate * k }\na -> out\n";

fn block(engine: &mut Engine) -> Vec<f32> {
    engine.render(128, false);
    engine.rendered().to_vec()
}

#[test]
fn a_key_and_a_controller_land_on_their_samples() {
    let mut engine = Engine::try_new(GATE).expect("builds");
    let mut midi = Midi::new();
    midi.simple(&engine, 0);
    midi.use_map(&mut engine, false);
    // `currentFrame` may be far along, and a time between two samples is the earlier.
    let now = 1e10;
    // A controller has the first knob once it has sent something between 0 and 127.
    assert!(midi.feed(&mut engine, now, now, 0xB0, 21, 64) && midi.feed(&mut engine, now, now, 0xB0, 21, 127));
    assert!(midi.feed(&mut engine, now, now + 20.9, 0x90, 60, 127));
    assert!(midi.feed(&mut engine, now, now + 60.0, 0xB0, 21, 0));
    let out = block(&mut engine);
    assert!((0..60).all(|n| out[n] == f32::from(u8::from(n >= 20))), "{out:?}");
    // From its own sample the knob goes down to 0 in a line of 10 ms.
    assert!((60..128).all(|n| (out[n] - 1.0 + (n - 59) as f32 / 480.0).abs() < 1e-5), "{out:?}");
    assert_eq!(midi.last_moved(), 21 << 7);
    assert_eq!(midi.last_moved(), -1);
}

/// What the page draws a knob by, and finds the armed process by after an edit. All 128 values of a
/// controller come back whole.
#[test]
fn it_says_which_knob_was_turned_and_where_a_process_is() {
    let mut engine = Engine::try_new(&format!("process z(gate) {{ k = param.lin(0, 1) 0\n out = gate * k }}\nz -> out\n{GATE}")).expect("builds");
    assert_eq!((engine.voice("z"), engine.voice("a"), engine.voice("a.k")), (0, 1, -1));
    let mut midi = Midi::new();
    midi.simple(&engine, 1);
    midi.use_map(&mut engine, false);
    assert_eq!(midi.turned(), -1);
    midi.feed(&mut engine, 0.0, 0.0, 0xB0, 0, 127);
    assert_eq!(midi.turned(), -1, "a button");
    midi.feed(&mut engine, 0.0, 0.0, 0xB0, 0, 1);
    midi.turned();
    for value in 0..=127 {
        midi.feed(&mut engine, 0.0, 0.0, 0xB0, 0, value);
        assert_eq!(midi.turned(), (1 << 14) + i32::from(value) * 129);
        assert_eq!(midi.turned(), -1);
    }
    midi.feed(&mut engine, 0.0, 0.0, 0xB0, 5, 1);
    midi.feed(&mut engine, 0.0, 0.0, 0x90, 60, 1);
    assert_eq!(midi.turned(), -1, "there is one knob, and a key is none");
}

/// Shown to fail with `migrate_from` leaving the keys behind.
#[test]
fn a_swap_keeps_the_keys_and_another_table_lets_go() {
    let mut engine = Engine::try_new(GATE).expect("builds");
    let mut midi = Midi::new();
    midi.simple(&engine, 0);
    midi.use_map(&mut engine, false);
    midi.feed(&mut engine, 0.0, 0.0, 0x90, 60, 127);
    block(&mut engine);
    let mut next = engine.try_build_successor(&format!("// edited\n{GATE}")).expect("builds");
    next.migrate_from(&mut engine);
    midi.simple(&next, 0);
    midi.use_map(&mut next, true);
    assert!(block(&mut next).iter().all(|x| *x == 1.0), "the key went");
    midi.clear(true, 2.0);
    midi.keys(0, -1, 0, 10, 0);
    midi.use_map(&mut next, false);
    assert!(block(&mut next).iter().all(|x| *x == 0.0), "the key is still down");
}

/// No number stops the engine, or makes it sound anything but numbers, and it plays on afterwards.
/// The queue is full by then of what waits for ever, so a key comes at the start of the block; it comes.
#[test]
fn no_number_does_harm() {
    let wild = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0, 1e300, 4_503_599_627_370_497.5];
    let mut engine = Engine::try_new(TWO).expect("builds");
    let mut midi = Midi::new();
    for range in [f32::NAN, f32::INFINITY, -1e30, 1e30] {
        midi.clear(false, range);
        midi.keys(0, -1, 0, 255, 0);
        midi.keys(1, 99, 200, 3, 1);
        midi.keys(99, 0, 0, 127, 65_535);
        midi.control(0, -1, 7, 65_535, f32::NAN, 1e30, 255);
        midi.control(9_999, -9, 255, 0, 0.0, 1.0, 0);
        midi.knob_at(0, f32::NAN);
        midi.use_map(&mut engine, false);
        for now in wild {
            for at in wild {
                for (status, a, b) in [(0x90, 60, 100), (0xE0, 127, 127), (0xB0, 7, 9), (0xB0, 120, 0), (0x00, 255, 255), (0xF0, 1, 2), (0xFF, 0, 0)] {
                    midi.feed(&mut engine, now, at, status, a, b);
                }
            }
            assert!(block(&mut engine).iter().all(|x| x.is_finite()), "range {range}, now {now}");
        }
    }
    midi.clear(true, 2.0);
    midi.keys(0, -1, 0, 127, 1);
    midi.use_map(&mut engine, false);
    block(&mut engine);
    assert!(!midi.feed(&mut engine, 0.0, 3.0, 0x90, 60, 127), "there was room");
    assert_eq!(block(&mut engine)[3], 1.0, "it plays no more");
    midi.feed(&mut engine, 0.0, 3.0, 0x80, 60, 0);
    assert_eq!(block(&mut engine)[3], 0.0, "it does not stop");
}
