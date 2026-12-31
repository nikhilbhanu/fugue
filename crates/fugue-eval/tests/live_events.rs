//! What is played by hand lands on its sample (docs/DESIGN.md §24): keys, bends, knobs and
//! silence through `ArrangementEngine::schedule`, whatever the host's block.
//!
//! Shown to fail: with every event taken at the start of its block, several of these do. What else
//! was broken on purpose is said at each.

use fugue_eval::arrangement::{ArrangementEngine, DUE, HELD, Host, build_arrangement};
use fugue_midi::{Event, Pedal, Timed};

/// Its gate and its pitch, to be read off the output.
const WIRES: &str = "process v(note, gate, trig, vel) voices 1 { out = (gate, trig * vel) }\nv -> out\n";
const PITCH: &str = "process v(note, gate) voices 1 { out = note }\nv -> out\n";
/// A sound with a release, a pool, a pattern under it, a knob with a glide, an echo behind it.
const PIECE: &str = "tempo = 140bpm\n\
    process v(note, gate, trig, vel) voices 3 { cut = param.log(100Hz, 8kHz) 900Hz |> smooth(9ms)\n\
    out = saw(note) * adsr(1ms, 30ms, 0.6, 50ms, gate, trig) * vel |> lpf(cut, 0.7) }\n\
    process room(in: audio) { wet = param.lin(0, 1) 0.4\n out = (in |> delay_fb(31ms, 0.5)) * wet }\n\
    \"c3 e3 [g3,b3] ~\" -> v\n\"1 0.4\" -> v.vel\nv -> room\nv -> out\nroom -> out";

fn build(src: &str, block: usize) -> ArrangementEngine {
    let m = fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    build_arrangement(&m, Host { block, ..Host::default() }).unwrap()
}

fn down(key: u8) -> Event {
    Event::KeyDown { process: 0, channel: 0, key, strength: 1.0 }
}
fn up(key: u8) -> Event {
    Event::KeyUp { process: 0, channel: 0, key }
}
fn bend(channel: u8, semitones: f32) -> Event {
    Event::Bend { process: 0, channel, semitones }
}

/// `frames` in blocks of `block`, each handed the events that are for it just before it.
fn play(e: &mut ArrangementEngine, events: &[(u64, Event)], frames: usize, block: usize) -> Vec<f32> {
    let oa = e.output_arity();
    let mut out = vec![0.0; frames * oa];
    let mut events = events.iter().peekable();
    for (i, out) in out.chunks_mut(block * oa).enumerate() {
        let now = (i * block) as u64;
        while let Some(&(at, event)) = events.next_if(|e| e.0 < now + block as u64) {
            assert!(e.schedule(now, Timed { at, event }), "{event:?} at {at} is not on time");
        }
        e.step_block(out);
    }
    out
}

fn lane(out: &[f32], c: usize, of: usize) -> Vec<f32> {
    out.iter().skip(c).step_by(of).copied().collect()
}

#[test]
fn a_key_starts_and_ends_on_its_samples() {
    for at in [0, 1, 37, 127, 128, 129, 300] {
        let events = [(at, down(60)), (at + 91, up(60)), (at + 200, down(62)), (at + 201, up(62))];
        for block in [1, 64, 128, 512] {
            let out = play(&mut build(WIRES, 128), &events, 1024, block);
            let (gate, trig) = (lane(&out, 0, 2), lane(&out, 1, 2));
            let open = |n: u64| (at..at + 91).contains(&n) || n == at + 200;
            for n in 0..1024 {
                assert_eq!(gate[n as usize], f32::from(u8::from(open(n))), "gate at {n}, block {block}, key at {at}");
                let struck = n == at || n == at + 200;
                assert_eq!(trig[n as usize], f32::from(u8::from(struck)), "trig at {n}, block {block}, key at {at}");
            }
        }
    }
}

/// A process with no `note`, by its number: `trig` is struck on the sample, at the key's strength, also again while the key
/// is down, and `gate` is open from the way down to the way up. The other process hears nothing.
#[test]
fn a_drum_is_struck_on_its_sample() {
    let src = "process other(note, gate, trig) { out = (gate + trig, 0) }\nprocess hit(trig, vel) { out = (0, trig * vel) }\n\
        process held(gate, vel) { out = (0, gate * vel * 4) }\nother -> out\nhit -> out\nheld -> out\n";
    let e = build(src, 128);
    assert_eq!(e.manifest().voices.iter().map(|v| (v.armable, v.note)).collect::<Vec<_>>(), [(true, true), (true, false), (true, false)]);
    let map = e.manifest().midi_map(Some(0));
    assert_eq!((map.drums[..3].to_vec(), map.keys[0].map(|k| k.process)), (vec![Some(1), Some(2), None], Some(0)));
    let key = |process, strength| Event::KeyDown { process, channel: 9, key: 36, strength };
    for at in [0, 1, 37, 127, 128, 129, 300] {
        let events = [(at, key(1, 0.25)), (at + 50, key(1, 0.5)), (at + 60, Event::KeyUp { process: 1, channel: 9, key: 36 }),
            (at + 100, key(2, 0.25)), (at + 191, Event::KeyUp { process: 2, channel: 9, key: 36 })];
        for block in [1, 64, 128, 512] {
            let out = play(&mut build(src, 128), &events, 1024, block);
            assert!(lane(&out, 0, 2).iter().all(|x| *x == 0.0), "the other process is played");
            for (n, x) in (0_u64..).zip(lane(&out, 1, 2)) {
                let want = if n == at { 0.25 } else if n == at + 50 { 0.5 } else { f32::from(u8::from((at + 100..at + 191).contains(&n))) };
                assert_eq!(x, want, "at {n}, block {block}, struck at {at}");
            }
        }
    }
}

/// Everything at once, at awkward places, in blocks of any size, built for blocks of any size:
/// the same bits.
#[test]
fn the_hosts_block_does_not_show() {
    let key = |channel, key, strength| Event::KeyDown { process: 0, channel, key, strength };
    let mut events = vec![
        (0, key(0, 60, 0.3)),
        (37, key(0, 64, 1.0)),
        (38, key(1, 64, 0.5)),
        (2_000, bend(0, 2.0)),
        (2_100, bend(0, -0.7)),
        (2_101, key(0, 67, 0.8)),
        (5_001, up(64)),
        (5_001, up(60)),
        (9_000, Event::Silence { process: 0, channel: 1 }),
        (9_500, up(67)),
        // The pattern's for a while.
        (30_000, key(1, 50, 1.0)),
        (30_000, Event::KeyUp { process: 0, channel: 1, key: 50 }),
    ];
    events.extend((0..127).map(|i| (12_000 + 53 * i, Event::Knob { knob: 0, position: i as f32 / 127.0 })));
    events.sort_by_key(|e| e.0);
    let truth = play(&mut build(PIECE, 128), &events, 48_000, 1);
    assert!(truth.iter().any(|x| x.abs() > 0.1), "silent");
    assert_ne!(truth, play(&mut build(PIECE, 128), &events[1..], 48_000, 1), "the first key is not heard");
    for (built, asked) in [(128, 64), (128, 128), (128, 509), (128, 512), (512, 512), (48, 9_000), (1, 100)] {
        let out = play(&mut build(PIECE, built), &events, 48_000, asked);
        let first = truth.iter().zip(&out).position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(first, None, "built for {built}, asked for {asked}");
    }
    // All handed over before the first block, as many as wait at once.
    let few = &events[..DUE.min(events.len())];
    let mut e = build(PIECE, 128);
    few.iter().for_each(|&(at, event)| assert!(e.schedule(0, Timed { at, event })));
    assert_eq!(play(&mut e, &[], 48_000, 128), play(&mut build(PIECE, 128), few, 48_000, 128));
}

#[test]
fn an_event_for_the_past_is_late_and_plays_at_once() {
    let mut e = build(WIRES, 128);
    play(&mut e, &[], 512, 128);
    assert!(!e.schedule(512, Timed { at: 511, event: down(60) }));
    assert!(e.schedule(512, Timed { at: 512, event: up(60) }));
    assert!(e.schedule(512, Timed { at: 520, event: down(60) }));
    let out = play(&mut e, &[], 128, 128);
    assert_eq!(lane(&out, 1, 2).iter().enumerate().filter(|x| *x.1 != 0.0).map(|x| x.0).collect::<Vec<_>>(), [0, 8]);
}

/// More than can wait: the earliest is taken ahead of its time, and none is lost or overtaken.
/// Shown to fail with the newest dropped, and with the earliest dropped, when it is full.
#[test]
fn a_full_queue_drops_nothing() {
    let mut e = build(WIRES, 128);
    assert!(e.schedule(0, Timed { at: 0, event: down(60) }));
    play(&mut e, &[], 128, 128);
    let far = 48_000;
    assert!(e.schedule(0, Timed { at: 64, event: up(60) }));
    for i in 1..DUE as u64 {
        assert!(e.schedule(0, Timed { at: far + i, event: bend(3, 1.0) }), "{i} of {DUE}");
    }
    // One too many, and later than all: the key's end is the earliest.
    assert!(!e.schedule(0, Timed { at: far * 2, event: down(72) }));
    let gate = lane(&play(&mut e, &[], 128, 128), 0, 2);
    assert_eq!(gate, [0.0; 128], "the key is let go, 64 samples early");
    // One too many that is itself the earliest.
    assert!(!e.schedule(0, Timed { at: 9, event: down(61) }));
    assert_eq!(lane(&play(&mut e, &[], 128, 128), 0, 2), [1.0; 128]);
    // On time if the earliest is for the next sample anyway.
    let mut e = build(WIRES, 128);
    for key in 0..2 * DUE as u64 {
        assert!(e.schedule(0, Timed { at: 0, event: down(key as u8 & 127) }));
    }
}

#[test]
fn a_key_on_two_channels_is_two_keys() {
    let src = PITCH.replace("voices 1", "voices 2");
    let on = |channel| Event::KeyDown { process: 0, channel, key: 69, strength: 1.0 };
    let off = |channel| Event::KeyUp { process: 0, channel, key: 69 };
    // Each voice gives its pitch for as long as it is stepped, its gate open or not.
    let gates = "process v(note, gate) voices 2 { out = gate }\nv -> out\n";
    let out = play(&mut build(gates, 128), &[(0, on(0)), (10, on(5)), (20, off(0)), (30, on(5)), (40, off(5))], 64, 64);
    let want: Vec<f32> = (0..64).map(|n| if n < 10 { 1.0 } else if n < 20 { 2.0 } else if n < 40 { 1.0 } else { 0.0 }).collect();
    assert_eq!(out, want);
    // A bend is for the keys of its own channel: 440 Hz twice, then one an octave up.
    let out = play(&mut build(&src, 128), &[(0, on(0)), (0, on(5)), (64, bend(5, 12.0))], 1024, 128);
    assert_eq!((out[63], out[1023]), (880.0, 440.0 + 880.0));
}

/// The wheel's pitch, on the way and at its end, and where it does not reach. Shown to fail with
/// no glide, and with a strike at the key's own pitch.
#[test]
fn a_bend_glides_to_its_pitch_and_a_strike_begins_there() {
    let hz = |semitones: f32| 440.0 * fugue_kernel::math::pow(2.0, semitones / 12.0);
    // A cent is a ratio of 1.00058.
    let near = |x: f32, want: f32| assert!((x / want - 1.0).abs() < 5e-6, "{x} Hz, not {want}");
    let mut e = build(PITCH, 128);
    let out = play(&mut e, &[(0, down(69)), (100, bend(0, 2.0)), (1000, bend(0, -2.0)), (1120, bend(0, 0.0)), (2000, bend(0, 1.0)), (2001, down(69))], 3000, 128);
    assert_eq!(out[99], 440.0);
    // A straight line of 10 ms, the first step of it on the event's own sample.
    let step = (hz(2.0) - 440.0) / 480.0;
    assert!((out[100] - 440.0 - step).abs() < 1e-3 && (out[219] - 440.0 - 120.0 * step).abs() < 1e-2);
    near(out[579], hz(2.0));
    assert!(out[579..1000].iter().all(|x| *x == out[579]));
    // Turned back on the way: on from where it was, and the middle is the key's own pitch.
    assert!(out.windows(2).skip(1000).take(900).all(|w| (w[1] - w[0]).abs() < 0.5), "it jumped");
    assert_eq!(out[1999], 440.0);
    near(out[2001], hz(1.0));
    // A note of the pattern is not bent, and neither is what no key plays.
    let mut e = build(&format!("{PITCH}\"a4\" -> v\n"), 128);
    assert_eq!(play(&mut e, &[(10, bend(0, 2.0))], 1024, 128), [440.0; 1024]);
    // Nor is there anything to bend by.
    let out = play(&mut build(PITCH, 128), &[(0, down(69)), (1, bend(0, f32::NAN)), (2, bend(0, f32::INFINITY)), (3, bend(200, 1.0))], 512, 128);
    assert_eq!(out, [440.0; 512]);
}

#[test]
fn a_knob_goes_to_its_place_on_its_sample() {
    let src = "process v { a = param.log(100, 10000) 300\n b = param.lin(-1, 3) 0\n c = param.step(1, 5) 1\n d = param.lin(0, 1) 0.5\n out = (a, b + 10 * c + 100 * d) }\n\"0.25\" -> v.d\nv -> out\n";
    let mut e = build(src, 128);
    let knob = |knob, position| Event::Knob { knob, position };
    // Each a line's longest after the one before, but for those that do nothing.
    let events = [(5, knob(0, 0.5)), (1006, knob(1, 0.75)), (2007, knob(2, 0.6)), (2008, knob(3, 1.0)), (3009, knob(0, 1.0)), (3010, knob(0, 9.0)), (3011, knob(0, f32::NAN)), (3012, knob(77, 1.0)), (4013, knob(1, -4.0))];
    let out = play(&mut e, &events, 5000, 128);
    let (a, b) = (lane(&out, 0, 2), lane(&out, 1, 2));
    // It sets off on its sample and is there after 20 ms, 960 samples; the first is the engine's 5th, so 10 ms.
    for (at, long, from, to) in [(5, 480, 300.0, 1000.0), (3009, 960, 1000.0, 10_000.0)] {
        assert!(a[at - 1] == from && a[at] > from && a[at + long - 2] < to && a[at + long - 1] == to, "{from} to {to}");
    }
    assert_eq!(a[4999], 10_000.0);
    // `d` is the score's, and stays at 0.25. `c` has whole numbers only, and is there at once.
    assert_eq!((b[1005], b[1965], b[2006], b[2007], b[2008], b[4012], b[4972]), (35.0, 37.0, 37.0, 57.0, 57.0, 57.0, 54.0));
    assert!(b[1006] > 35.0 && b[1964] < 37.0 && b[4013] < 57.0 && b[4971] > 54.0);
}

/// A bend as large as a number can be is held to 128 semitones, all that MIDI can say, so no pitch is
/// 0 or infinite, and the voice is sound afterwards. Shown to fail with it taken as it is.
#[test]
fn a_bend_is_held_to_what_midi_can_say() {
    for (semitones, most) in [(1e30, 128.0), (f32::MAX, 128.0), (-1e30, -128.0), (127.99, 127.99)] {
        let out = play(&mut build(PITCH, 128), &[(0, bend(0, semitones)), (0, down(60))], 512, 128);
        let same = play(&mut build(PITCH, 128), &[(0, bend(0, most)), (0, down(60))], 512, 128);
        assert!(out == same && out[511] > 0.0 && out[511].is_finite(), "{semitones}: {} Hz, not {}", out[511], same[511]);
        let src = "process v(note, gate) { out = (saw(note) |> lpf(2kHz, 0.7)) * ar(1ms, 50ms, gate) }\nv -> out\n";
        let out = play(&mut build(src, 128), &[(0, down(127)), (100, bend(0, semitones)), (2_000, bend(0, 0.0)), (30_000, up(127)), (40_000, down(60))], 48_000, 128);
        assert!(out.iter().all(|x| x.is_finite()) && out[45_000..].iter().any(|x| x.abs() > 0.3), "{semitones}: the next note");
    }
}

/// Cut off means that nothing more is heard of it, and only of it. Shown to fail with nothing cut,
/// and with the channel not looked at.
#[test]
fn silence_cuts_what_rings_and_the_rest_plays() {
    let src = "process v(note, gate, trig) voices 4 { out = gate + ar(1ms, 400ms, gate) }\nv -> out\n";
    let on = |channel, key| Event::KeyDown { process: 0, channel, key, strength: 1.0 };
    let events = [
        (0, on(1, 50)),
        (0, on(2, 50)),
        (400, Event::KeyUp { process: 0, channel: 1, key: 50 }),
        (500, Event::Silence { process: 0, channel: 1 }),
        (700, Event::Silence { process: 0, channel: 2 }),
        (900, on(2, 50)),
    ];
    let out = play(&mut build(src, 128), &events, 1024, 128);
    assert!(out[499] > 2.5, "one held and one ringing: {}", out[499]);
    assert!(out[643] > 1.9 && out[643] < 2.1, "the one held: {}", out[643]);
    assert!(out[843..900].iter().all(|x| *x == 0.0) && out[901] > 1.0);
}

/// It is all that the process sounds, and for good: an echo longer than a rest, of a note that
/// was over or under the next one, a note of the pattern, a drone that nobody struck. The first
/// strike after it is heard. Shown to fail with a voice that is idle again heard again, and with
/// only the voices that a key holds cut.
#[test]
fn silence_stays_until_a_strike() {
    let echo = |head: &str, tail: &str| format!("process v(note, gate) {head} {{ dry = sine(note) * ar(1ms, 5ms, gate)\n out = dry + delay(dry, 1s) * 0.8 }}\nv -> out\n{tail}");
    let drone = "process v(note, gate) { out = sine(50Hz) * 0.5 + sine(note) * ar(1ms, 5ms, gate) }\nv -> out\n".to_string();
    let silence = Event::Silence { process: 0, channel: 0 };
    for (what, src, events, at) in [
        ("under the next note", echo("", ""), vec![(0, down(60)), (4_000, up(60)), (50_000, down(64)), (50_100, up(64))], 50_200),
        ("the note is over", echo("", ""), vec![(0, down(60)), (9_000, up(60))], 52_000),
        ("in a pool", echo("voices 4", ""), vec![(0, down(60)), (9_000, up(60)), (49_000, down(64)), (49_001, up(64))], 52_000),
        ("of the pattern", echo("", "tempo = 6bpm\n\"c3 ~ ~ ~\" -> v\n"), vec![], 60_000),
        ("a drone", drone, vec![], 5_000),
    ] {
        let mut e = build(&src, 128);
        let out = play(&mut e, &[events, vec![(at, silence)]].concat(), 200_000, 128);
        let peak = |x: &[f32]| x.iter().fold(0.0, |m: f32, x| m.max(x.abs()));
        let (before, after) = out.split_at(at as usize);
        assert!(peak(&before[before.len() - 1_000..]) > 0.1, "{what}: nothing sounded");
        assert_eq!(peak(&after[480..]), 0.0, "{what}: heard again");
        assert!(peak(&play(&mut e, &[(0, down(72))], 1_024, 128)) > 0.5, "{what}: a strike is not heard");
    }
}

/// It takes 3 ms, along a curve that is level at both ends: a stop on one sample is a click.
#[test]
fn silence_is_a_short_fade() {
    let gates = "process v(gate) { out = gate + 1 }\nv -> out\n";
    for block in [1, 64, 512] {
        let out = play(&mut build(gates, 128), &[(100, Event::Silence { process: 0, channel: 0 })], 512, block);
        assert_eq!((out[99], out[171], out[243], out[511]), (1.0, 0.5, 0.0, 0.0), "block {block}");
        assert!(out[99..244].windows(2).all(|w| w[1] < w[0] && w[0] - w[1] < 0.011), "block {block}");
    }
}

#[test]
fn what_names_nothing_that_can_be_played_does_nothing() {
    let src = format!("{PIECE}\nprocess drone {{ out = sine(50Hz) * 0.1 }}\ndrone -> out");
    let quiet = play(&mut build(&src, 128), &[], 4_800, 128);
    let on = |process| Event::KeyDown { process, channel: 0, key: 60, strength: 1.0 };
    let mut events = vec![(1, on(1)), (1, on(2)), (1, on(9)), (1, on(u16::MAX)), (2, up(60)), (3, Event::Silence { process: 7, channel: 0 })];
    events.extend([Pedal::Sostenuto, Pedal::Soft].map(|pedal| (4, Event::Pedal { process: 0, channel: 0, pedal, down: true })));
    assert_eq!(quiet, play(&mut build(&src, 128), &events, 4_800, 128));
}

/// More keys than are kept: the first are let go, whosever they are, and the newest play.
#[test]
fn the_oldest_of_too_many_keys_is_let_go() {
    let gates = "process v(note, gate) voices 64 { out = gate }\nprocess w(note, gate) { out = gate }\nv -> out\nw -> out\n";
    let mut e = build(gates, 128);
    e.schedule(0, Timed { at: 0, event: Event::KeyDown { process: 1, channel: 0, key: 1, strength: 1.0 } });
    for key in 0..HELD as u8 - 1 {
        e.schedule(0, Timed { at: 0, event: down(key) });
    }
    assert_eq!(play(&mut e, &[(1, down(100)), (2, down(101)), (3, up(0)), (4, up(5))], 8, 8), [64.0, 64.0, 64.0, 64.0, 63.0, 63.0, 63.0, 63.0]);
}

/// The keyboard's own calls are events for the first sample of the next block.
#[test]
fn the_armed_voices_calls_are_events_at_the_start() {
    let by_call = |src: &str| {
        let mut e = build(src, 128);
        e.arm(Some(0), false);
        let mut out = play(&mut e, &[], 640, 128);
        e.note_on_vel(60, 0.4);
        e.note_on(64);
        out.extend(play(&mut e, &[], 640, 128));
        e.note_off(60);
        out.extend(play(&mut e, &[], 640, 128));
        e.all_notes_off();
        out.extend(play(&mut e, &[], 9_600, 128));
        out
    };
    let events = [(640, Event::KeyDown { process: 0, channel: 0, key: 60, strength: 0.4 }), (640, down(64)), (1280, up(60)), (1920, up(64))];
    assert_eq!(by_call(PIECE), play(&mut build(PIECE, 128), &events, 11_520, 128));
}

/// An edit while a key is down, the wheel off its middle, a knob turned, and more to come: as if
/// there had been none. With processes and knobs in another order, on either way of swapping.
/// Shown to fail with the bends, the glide or the queue not carried, and with the processes or the
/// knobs of what is queued not renumbered.
#[cfg(feature = "hot-swap")]
#[test]
fn an_edit_loses_nothing_that_is_played_by_hand() {
    let v = "process v(note, gate, trig, vel) voices 3 { cut = param.log(100Hz, 8kHz) 900Hz\n res = param.lin(0.5, 4) 0.7\n out = saw(note) * adsr(1ms, 30ms, 0.6, 50ms, gate, trig) * vel |> lpf(cut, res) }\n";
    let drone = "process a(note, gate) { k = param.lin(0, 1) 0\n out = gate * k }\n";
    let (before, after) = (format!("{v}{drone}v -> out\na -> out\n"), format!("{drone}{v}v -> out\na -> out\n"));
    let events = [
        (3, bend(2, 1.0)),
        (5, Event::KeyDown { process: 0, channel: 2, key: 60, strength: 0.7 }),
        (90, down(64)),
        (100, Event::Knob { knob: 1, position: 0.8 }),
        // Glides over the swap.
        (630, bend(2, -1.0)),
        // In the block that both engines play, and after it.
        (700, Event::Knob { knob: 0, position: 0.9 }),
        (800, up(64)),
        (1_000, Event::Knob { knob: 0, position: 0.2 }),
        (1_001, Event::KeyDown { process: 0, channel: 2, key: 67, strength: 0.7 }),
        (5_000, bend(2, 0.0)),
        (6_000, Event::KeyUp { process: 0, channel: 2, key: 60 }),
        (6_000, Event::KeyUp { process: 0, channel: 2, key: 67 }),
    ];
    // What is still to come at sample 768 comes `later`.
    let hand_over = |e: &mut ArrangementEngine, later: u64| events.iter().for_each(|&(at, event)| {
        assert!(e.schedule(0, Timed { at: if at < 768 { at } else { at + later }, event }));
    });
    let whole = |later: usize| {
        let mut e = build(&before, 128);
        hand_over(&mut e, later as u64);
        play(&mut e, &[], 14_400 + later, 128)
    };
    for fade in [false, true] {
        let mut old = build(&before, 128);
        hand_over(&mut old, 0);
        let mut out = play(&mut old, &[], 640, 128);
        let mut new = build(&after, 128);
        new.restore_transport(old.transport_snapshot());
        let plan = new.plan_migration(&old);
        if fade {
            // The page plays the block in both, and fades from one to the other.
            old.step_block(&mut [0.0; 128]);
        }
        new.apply_migration(&mut old, &plan);
        out.extend(play(&mut new, &[], 14_400 - 640, 128));
        // On the fade, the sound itself is a block ahead, and what is to come is not. The knob turned at
        // 700 is still on its way there, and the edit puts it at its end: compare once that is not heard,
        // with both keys down.
        let (later, from) = if fade { (128, 5_000) } else { (0, 0) };
        let whole = whole(later);
        let off = |n: usize| (whole[n + later] - out[n]).abs();
        let worst = (from..14_400).map(off).fold(0.0, f32::max);
        assert!(worst < 1e-6, "fade {fade}: {worst} off");
        assert!(out[from..6_000].iter().any(|x| x.abs() > 0.1), "fade {fade}: silent");
    }
}

/// On the way of the page's fade, each event to come is where it was. Shown to fail with what `old`
/// is ahead not counted.
#[cfg(feature = "hot-swap")]
#[test]
fn a_fade_moves_no_event() {
    let mut old = build(WIRES, 128);
    old.schedule(0, Timed { at: 300, event: down(60) });
    old.schedule(0, Timed { at: 333, event: up(60) });
    play(&mut old, &[], 128, 128);
    let mut new = build(WIRES, 128);
    new.restore_transport(old.transport_snapshot());
    let plan = new.plan_migration(&old);
    old.step_block(&mut [0.0; 256]);
    new.apply_migration(&mut old, &plan);
    let gate = lane(&play(&mut new, &[], 384, 128), 0, 2);
    let open: Vec<usize> = (0..384).filter(|&n| gate[n] > 0.0).map(|n| n + 128).collect();
    assert_eq!(open, (300..333).collect::<Vec<_>>());
}

/// The same at another tempo, where the place in the song is another sample and rarely a whole one:
/// the events are the host's, and stay on its samples. Shown to fail with what `old` is ahead worked
/// out from the cycle.
#[cfg(feature = "hot-swap")]
#[test]
fn a_change_of_tempo_moves_no_event() {
    let at = |bpm: u32| format!("{WIRES}tempo = {bpm}bpm\n");
    for (before, after) in [(60, 200), (200, 60), (97, 141), (120, 240)] {
        for (played, fade) in [(128, false), (384, false), (128, true), (384, true)] {
            let mut old = build(&at(before), 128);
            for (at, event) in [(9, down(60)), (700, up(60)), (720, down(62)), (753, up(62))] {
                old.schedule(0, Timed { at, event });
            }
            play(&mut old, &[], played, 128);
            let mut new = build(&at(after), 128);
            new.restore_transport(old.transport_snapshot());
            let plan = new.plan_migration(&old);
            if fade {
                old.step_block(&mut [0.0; 256]);
            }
            new.apply_migration(&mut old, &plan);
            let gate = lane(&play(&mut new, &[], 1_024, 128), 0, 2);
            let open: Vec<usize> = (0..1_024).filter(|&n| gate[n] > 0.0).map(|n| n + played).collect();
            assert_eq!(open, (played..700).chain(720..753).collect::<Vec<_>>(), "{before} to {after} bpm after {played}, fade {fade}");
        }
    }
}

/// An edit that takes the voice out, or gives it another name, cuts its keys and drops what is still to
/// come for it, and so for a knob; what is played on another voice and what turns another knob goes on.
/// Shown to fail with any of the three left under its old number.
#[cfg(feature = "hot-swap")]
#[test]
fn an_edit_that_takes_out_what_is_played_leaves_the_rest() {
    let voice = |name: &str, knob: &str| format!("process {name}(gate) {{ {knob} = param.lin(0, 1) 0.5\n out = gate * {knob} }}\n{name} -> out\n");
    let to = |process| move |event| match event {
        Event::KeyDown { channel, key, strength, .. } => Event::KeyDown { process, channel, key, strength },
        Event::KeyUp { channel, key, .. } => Event::KeyUp { process, channel, key },
        event => event,
    };
    for (first, gone) in [(String::new(), "taken out"), (voice("c", "k"), "renamed"), (voice("a", "other"), "its knob renamed")] {
        let mut old = build(&(voice("a", "k") + &voice("b", "k")), 128);
        for (at, event) in [
            (3, down(60)),
            (4, to(1)(down(60))),
            (300, Event::Knob { knob: 0, position: 1.0 }),
            (310, Event::Knob { knob: 1, position: 0.25 }),
            (400, up(60)),
            (420, to(1)(up(60))),
            (500, down(62)),
            (510, up(62)),
        ] {
            old.schedule(0, Timed { at, event });
        }
        play(&mut old, &[], 128, 128);
        let mut new = build(&(first + &voice("b", "k")), 128);
        new.restore_transport(old.transport_snapshot());
        let plan = new.plan_migration(&old);
        new.apply_migration(&mut old, &plan);
        let out = play(&mut new, &[], 512, 128);
        for n in 128..640 {
            // Its knob sets off for 0.25 at 310, by a line of 480 samples.
            let b = if n < 310 { 0.5 } else if n < 420 { 0.5 - 0.25 * (n - 309) as f32 / 480.0 } else { 0.0 };
            // Its voice is there, and its knob is not: the keys go on, at the new knob's start.
            let a = if gone == "its knob renamed" && (n < 400 || (500..510).contains(&n)) { 0.5 } else { 0.0 };
            assert!((out[n - 128] - a - b).abs() < 1e-5, "{gone}, at {n}: {}, not {}", out[n - 128], a + b);
        }
    }
}

/// The keys of all processes share one list, and the oldest is let go in the process that has it.
/// Shown to fail with only the process of the new key told.
#[test]
fn the_oldest_key_makes_room_in_another_process() {
    let src = "process a(gate) { out = gate }\nprocess b(gate) voices 64 { out = gate }\na -> out\nb -> out\n";
    let mut e = build(src, 128);
    e.schedule(0, Timed { at: 0, event: down(60) });
    for i in 0..HELD as u64 {
        e.schedule(0, Timed { at: 10 + i, event: Event::KeyDown { process: 1, channel: 0, key: i as u8, strength: 1.0 } });
    }
    let out = play(&mut e, &[], 128, 128);
    assert_eq!((out[9], out[72], out[73]), (1.0, 64.0, 64.0), "one came and one went");
}

/// A time that cannot be waited for: it is late, or never comes, and what is on time is on time.
#[test]
fn a_wild_time_does_no_harm() {
    let mut e = build(WIRES, 128);
    assert!(!e.schedule(1_000, Timed { at: 0, event: down(50) }));
    assert!(e.schedule(0, Timed { at: u64::MAX, event: down(61) }));
    assert!(e.schedule(u64::MAX, Timed { at: u64::MAX, event: up(50) }));
    let out = play(&mut e, &[(200, down(60)), (300, up(60))], 1_024, 128);
    let gate = lane(&out, 0, 2);
    assert!((0..1_024).all(|n| (gate[n] > 0.0) == (200..300).contains(&n)));
}

/// On the way of the page's fade the new engine plays a block again that the old one has played. A
/// step of the pattern that fell in it while a key was down was not heard, and is not now; one after
/// the key is. By a pattern of notes and by one of strikes, at the old tempo and at another. Shown to
/// fail with where the key was let go left behind.
#[cfg(feature = "hot-swap")]
#[test]
fn a_fade_does_not_play_what_the_keys_kept_silent() {
    // At 120 bpm a step of 32 is 3,000 samples. The block is 20,480 to 22,528: the step at 21,000 is
    // under the key, which is let go at 22,000, and the one at 24,000 is after it. At 60 bpm all is twice that.
    let notes = "process v(note, gate, trig) { out = trig }\nv -> out\ntempo = 120bpm\n\"c4*32\" -> v\n".to_string();
    let strikes = "process v(trig) { out = trig }\nv -> out\ntempo = 120bpm\n\"1*32\" -> v\n".to_string();
    for (src, bpm) in [(&notes, 120), (&strikes, 120), (&notes, 60)] {
        let mut old = build(src, 2_048);
        old.schedule(0, Timed { at: 100, event: down(60) });
        old.schedule(0, Timed { at: 22_000, event: up(60) });
        play(&mut old, &[], 20_480, 2_048);
        let mut new = build(&src.replace("120", &bpm.to_string()).replace("out = trig", "out = trig + 0 * sine(1Hz)"), 2_048);
        new.restore_transport(old.transport_snapshot());
        let plan = new.plan_migration(&old);
        assert!(!plan.structural);
        old.step_block(&mut [0.0; 2_048]);
        new.apply_migration(&mut old, &plan);
        let out = play(&mut new, &[], 8_192, 2_048);
        let slower = 120 / bpm;
        let struck: Vec<usize> = (0..8_192).filter(|&n| out[n] > 0.5).map(|n| n + 20_480 * slower).collect();
        let want: &[usize] = if slower == 1 { &[24_000, 27_000] } else { &[48_000] };
        assert_eq!(struck, want, "at {bpm} bpm: {src}");
    }
}

/// What a successor was sent before the swap goes: the engine that plays has the keyboard until
/// then. So a host may tell both of the same events, and they are played once; and what only the
/// successor was told is not played. Shown to fail with its lists added to and not replaced.
#[cfg(feature = "hot-swap")]
#[test]
fn a_successor_takes_the_word_of_the_engine_that_plays() {
    let mut old = build(WIRES, 128);
    let mut new = build(WIRES, 128);
    let plan = new.plan_migration(&old);
    let events = [(5, down(60)), (100, up(60)), (200, down(62)), (250, up(62))];
    for (at, event) in events {
        old.schedule(0, Timed { at, event });
        new.schedule(0, Timed { at, event });
    }
    // Only the successor: taken at once, still to come, and more than there is room for.
    new.arm(Some(0), false);
    new.note_on(70);
    for at in 0..2 * DUE as u64 {
        new.schedule(0, Timed { at: 20 + at, event: down(at as u8 % 128) });
    }
    new.apply_migration(&mut old, &plan);
    let gate = lane(&play(&mut new, &[], 512, 128), 0, 2);
    let open: Vec<usize> = (0..512).filter(|&n| gate[n] > 0.0).collect();
    assert_eq!(open, (5..100).chain(200..250).collect::<Vec<_>>());
}

/// A pool made smaller keeps the newest keys; one whose process is gone lets go of them.
#[cfg(feature = "hot-swap")]
#[test]
fn an_edit_of_the_pool_keeps_the_newest_keys() {
    let gates = |n| format!("process v(note, gate) voices {n} {{ out = gate }}\nv -> out\n");
    let mut old = build(&gates(4), 128);
    assert_eq!(play(&mut old, &[(0, down(60)), (0, down(61)), (0, down(62))], 128, 128)[127], 3.0);
    let edit = |old: &mut ArrangementEngine, src: &str| {
        let mut new = build(src, 128);
        new.restore_transport(old.transport_snapshot());
        let plan = new.plan_migration(old);
        new.apply_migration(old, &plan);
        new
    };
    let mut two = edit(&mut old, &gates(2));
    assert_eq!(play(&mut two, &[], 128, 128)[127], 2.0);
    let mut six = edit(&mut two, &gates(6));
    assert_eq!(play(&mut six, &[], 128, 128)[127], 3.0, "all three are still down");
    let mut gone = edit(&mut six, "process w(note, gate) { out = gate }\nw -> out\n");
    assert_eq!(play(&mut gone, &[(5, up(60))], 128, 128), [0.0; 128]);
}

/// The loudest thing over 2 kHz in `x`, in dB.
#[allow(clippy::disallowed_methods, reason = "a measurement, not audio")]
fn click(x: &[f32]) -> f64 {
    use std::f64::consts::PI;
    // A high pass of 1,023 samples at 2 kHz under a Hann window: 1 less a low pass.
    let half = 511_i32;
    let high: Vec<f64> = (-half..=half).map(|k| {
        let (k, wide) = (f64::from(k), f64::from(half + 1));
        let low = if k == 0.0 { 2.0 * 2_000.0 / 48_000.0 } else { (2.0 * PI * 2_000.0 / 48_000.0 * k).sin() / (PI * k) };
        f64::from(u8::from(k == 0.0)) - low * (PI * k / wide / 2.0).cos().powi(2)
    }).collect();
    let through = x.windows(high.len()).map(|x| x.iter().zip(&high).map(|(x, h)| f64::from(*x) * h).sum::<f64>().abs());
    20.0 * through.fold(0.0, f64::max).log10()
}

/// The click of a stop: the loudest thing over 2 kHz, against the peak of the tone that stops, a sine of 440 Hz at the
/// worst of 16 phases. Stopped on one sample it is -7 dB, and faded as `Silence` fades it -64. Shown to fail with a fade of 2 ms and
/// with a straight one.
#[test]
fn the_fade_takes_the_click_off_a_stop() {
    let src = "process v(gate) { out = sine(440Hz) }\nv -> out\n";
    let tone = play(&mut build(src, 128), &[], 4_000, 128);
    let (mut stop, mut fade) = (f64::MIN, f64::MIN);
    for phase in 0..16 {
        let at = 2_000 + phase * 48_000 / 440 / 16;
        let mut cut = tone.clone();
        cut[at..].fill(0.0);
        stop = stop.max(click(&cut));
        fade = fade.max(click(&play(&mut build(src, 128), &[(at as u64, Event::Silence { process: 0, channel: 0 })], 4_000, 128)));
    }
    assert!(click(&tone) < -80.0, "the measure hears the tone itself: {:.1} dB", click(&tone));
    assert!((stop + 7.0).abs() < 1.0 && (fade + 64.0).abs() < 1.0, "{stop:.1} dB on one sample, {fade:.1} dB faded");
}

/// The click of a mask that shuts or opens on a held sine, measured as that of a stop above: with the gain changed on one
/// sample, and as the engine's ramp changes it. A higher tone leaves more over 2 kHz. Shown to fail with a ramp of 1.8 ms.
#[test]
fn the_ramp_takes_the_click_off_a_mask() {
    for (hz, on_one, ramped) in [(440, -6.7, -64.8), (880, -6.3, -56.9)] {
        let voice = format!("process v() {{ out = sine({hz}Hz) }}\n");
        let tone = play(&mut build(&format!("{voice}v -> out\n"), 128), &[], 6_000, 128);
        assert!(click(&tone) < -80.0, "the measure hears the tone itself: {:.1} dB", click(&tone));
        for (mask, shuts) in [("1 0 0 0", true), ("0 1 1 1", false)] {
            let (mut jump, mut ramp) = (f64::MIN, f64::MIN);
            for phase in 0..16 {
                // The tempo puts the second of the four steps on this sample.
                let step = 3_500 + phase * 48_000 / hz / 16;
                let tempo = 240.0 * 48_000.0 / (4 * step) as f64;
                let masked = play(&mut build(&format!("tempo = {tempo}bpm\n{voice}v * \"{mask}\" -> out\n"), 128), &[], 6_000, 128);
                let mut cut = tone.clone();
                if shuts { cut[step..].fill(0.0) } else { cut[..step].fill(0.0) }
                assert_eq!(masked[step..], cut[step..], "the step is on its sample");
                jump = jump.max(click(&cut));
                ramp = ramp.max(click(&masked));
            }
            assert!((jump - on_one).abs() < 1.0 && (ramp - ramped).abs() < 1.0, "{hz} Hz, {mask}: {jump:.1} dB on one sample, {ramp:.1} dB with the ramp");
        }
    }
}
