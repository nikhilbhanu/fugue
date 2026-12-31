//! What holds for any bytes at all, tried on streams from a small generator, and the numbers
//! that have to be exact.

use fugue_midi::{Control, Curve, Event, Keys, Kind, Map, Midi, Mode, Parser, Timed};

/// xorshift64: the same streams on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    /// Up to 60 bytes. In half of the streams any byte is as likely as another; in the rest it is mostly
    /// messages with running status, on three channels, one the drums', and few keys, with the controllers that mean something.
    fn stream(&mut self) -> Vec<u8> {
        const NUMBERS: [u8; 18] = [0, 1, 6, 32, 38, 64, 64, 66, 67, 98, 99, 100, 101, 120, 121, 123, 127, 7];
        let wild = self.below(2) == 0;
        let mut bytes = Vec::new();
        for _ in 0..self.below(20) + 1 {
            if wild || self.below(12) == 0 {
                bytes.push(self.below(256) as u8);
                continue;
            }
            let kind = 0x80 + 0x10 * self.below(7) as u8;
            if self.below(3) > 0 {
                bytes.push(kind | [0, 1, 9][self.below(3) as usize]);
            }
            bytes.push(if kind == 0xB0 { NUMBERS[self.below(18) as usize] } else { 60 + self.below(4) as u8 });
            if !matches!(kind, 0xC0 | 0xD0) {
                bytes.push([0, 0, 64, 127, self.below(128) as u8][self.below(5) as usize]);
            }
        }
        bytes
    }
}

/// Rows of every kind: a split, a layer, and each mode, with a range that is turned round.
fn table() -> Map {
    let mut map = Map::simple(Some(0), 10..13, [20, 21]);
    map.keys[3] = Some(Keys { channel: Some(1), first: 0, last: 61, process: 7 });
    let modes = [Mode::Absolute, Mode::Fine, Mode::Offset, Mode::TwosComplement];
    for (i, mode) in modes.into_iter().enumerate() {
        map.controls[20 + i] = Some(Control { channel: None, number: i as u8, knob: i as u16, from: 0.75, to: 0.25, mode });
    }
    map
}

fn run(pieces: &[&[u8]]) -> Vec<Timed> {
    let (mut midi, mut out) = (Midi::new(table()), Vec::new());
    pieces.iter().for_each(|piece| midi.feed(9, piece, |event| out.push(event)));
    out
}

fn streams() -> impl Iterator<Item = (Vec<u8>, Random)> {
    (1..=20_000).map(|seed| {
        let mut random = Random(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed));
        (random.stream(), random)
    })
}

/// The streams reach what they are for, or the rest of this file says little.
#[test]
fn the_streams_have_every_event_in_them() {
    let mut seen = [0; 8];
    for (stream, _) in streams() {
        for Timed { at, event } in run(&[&stream]) {
            assert_eq!(at, 9);
            seen[match event {
                Event::KeyDown { .. } => 0,
                Event::KeyUp { .. } => 1,
                Event::Bend { .. } => 2,
                Event::Knob { .. } => 3,
                Event::Pedal { down: true, .. } => 4,
                Event::Pedal { down: false, .. } => 5,
                Event::Silence { .. } => 6,
            }] += 1;
        }
        seen[7] += 1;
    }
    assert!(seen.iter().all(|&n| n > 500), "{seen:?}");
}

#[test]
fn a_stream_may_be_cut_anywhere() {
    for (stream, _) in streams() {
        let whole = run(&[&stream]);
        for at in 0..=stream.len() {
            let (a, b) = stream.split_at(at);
            assert_eq!(run(&[a, b]), whole, "{stream:02X?} cut at {at}");
        }
    }
}

#[test]
fn real_time_bytes_change_nothing_wherever_they_are() {
    for (stream, mut random) in streams() {
        let mut with = Vec::new();
        for &byte in &stream {
            while random.below(2) == 0 {
                with.push(0xF8 + random.below(8) as u8);
            }
            with.push(byte);
        }
        assert_eq!(run(&[&with]), run(&[&stream]), "{stream:02X?} and {with:02X?}");
    }
}

/// Whatever comes, a number stays in its bounds, and once the pedal is up and all notes are off no key is left on.
#[test]
fn no_key_is_left_on_and_no_number_leaves_its_bounds() {
    for (mut stream, _) in streams() {
        for channel in 0..16 {
            stream.extend([0xB0 | channel, 64, 0, 0xB0 | channel, 123, 0]);
        }
        let mut on = std::collections::BTreeSet::new();
        for Timed { event, .. } in run(&[&stream]) {
            match event {
                Event::KeyDown { process, channel, key, strength } => {
                    assert!(strength > 0.0 && strength <= 1.0 && key < 128 && channel < 16);
                    on.insert((process, channel, key));
                }
                Event::KeyUp { process, channel, key } => assert!(on.remove(&(process, channel, key)), "an up with no down: {stream:02X?}"),
                Event::Bend { semitones, .. } => assert!(semitones.abs() <= 128.27),
                Event::Knob { knob, position } => {
                    assert!((0.0..=1.0).contains(&position));
                    assert!(knob >= 10 || (0.25..=0.75).contains(&position));
                }
                Event::Pedal { .. } | Event::Silence { .. } => {}
            }
        }
        assert!(on.is_empty(), "{on:?} left on by {stream:02X?}");
    }
}

fn events(map: Map, bytes: &[u8]) -> Vec<Event> {
    let mut out = Vec::new();
    Midi::new(map).feed(0, bytes, |timed| out.push(timed.event));
    out
}

#[test]
fn the_ends_and_the_middle_are_exact() {
    let bend = |low, high| match events(Map::simple(Some(0), [], []), &[0xE0, low, high])[..] {
        [Event::Bend { semitones, .. }] => semitones,
        ref other => panic!("{other:?}"),
    };
    assert_eq!([bend(0, 0), bend(0, 64), bend(127, 127)], [-2.0, 0.0, 2.0 * 8191.0 / 8192.0]);
    assert_eq!([Curve::Linear, Curve::Squared].map(|c| c.strength(127)), [1.0, 1.0]);
    // No `from` and `to` that a multiplication would miss: the ends are what the table says.
    for (from, to) in [(0.1, 0.7), (0.7, 0.1), (0.0, 1.0), (0.3, 0.3)] {
        for (mode, low, high) in [(Mode::Absolute, &[1, 0][..], &[1, 127][..]), (Mode::Fine, &[1, 0, 33, 0], &[1, 127, 33, 127])] {
            let mut map = Map::default();
            map.controls[0] = Some(Control { channel: None, number: 1, knob: 0, from, to, mode });
            for (bytes, end) in [(low, from), (high, to)] {
                let bytes = [&[0xB0], bytes].concat();
                assert_eq!(events(map.clone(), &bytes).last(), Some(&Event::Knob { knob: 0, position: end }));
            }
        }
    }
}

/// A table from a host may hold anything.
#[test]
fn a_table_of_nonsense_gives_no_nonsense() {
    let odd = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, -3.0, 9.0, 0.5];
    for from in odd {
        for to in odd {
            for mode in [Mode::Absolute, Mode::Fine, Mode::Offset, Mode::TwosComplement] {
                let mut map = Map { bend_range: from, ..Map::default() };
                map.controls[0] = Some(Control { channel: Some(99), number: 1, knob: 0, from, to, mode });
                map.controls[1] = Some(Control { channel: None, number: 255, knob: 0, from, to, mode });
                map.controls[2] = Some(Control { channel: None, number: 1, knob: 0, from, to, mode });
                map.keys[0] = Some(Keys { channel: None, first: 200, last: 3, process: 0 });
                let mut out = events(map.clone(), &[0xB0, 1, 0, 1, 64, 1, 127, 33, 5, 0x90, 60, 1, 0xE0, 0, 0]);
                assert!(out.len() >= 4);
                // The same table by the two other ways in, with the wheel off its middle.
                let plain = Map { bend_range: 2.0, ..map.clone() };
                for built_again in [false, true] {
                    let mut midi = Midi::new(plain.clone());
                    midi.feed(0, &[0xE0, 0, 0], |_| {});
                    let (map, before) = (map.clone(), out.len());
                    let say = |timed: Timed| out.push(timed.event);
                    if built_again { midi.rebuilt(0, map, say) } else { midi.set_map(0, map, say) }
                    assert_eq!(out.len(), before + 1);
                }
                for event in out {
                    let sound = match event {
                        Event::Knob { position, .. } => (0.0..=1.0).contains(&position),
                        Event::Bend { semitones, .. } => semitones.is_finite(),
                        _ => false,
                    };
                    assert!(sound, "{event:?}");
                }
            }
        }
    }
}

/// An encoder steps from where a controller that has the same knob by touch left it.
#[test]
fn an_encoder_steps_from_where_a_touch_left_the_knob() {
    let mut map = Map::simple(None, [5], []);
    map.controls[0] = Some(Control { channel: None, number: 9, knob: 5, from: 0.0, to: 1.0, mode: Mode::Offset });
    let mut midi = Midi::new(map);
    let mut heard = |bytes: &[u8]| {
        let mut out = Vec::new();
        midi.feed(0, bytes, |timed| out.push(timed.event));
        out
    };
    let knob = |value: u8| Event::Knob { knob: 5, position: f32::from(value) / 127.0 };
    assert_eq!(heard(&[0xB0, 21, 100]), [knob(100)]);
    assert_eq!(heard(&[0xB0, 9, 65]), [knob(101)]);
}

/// Another table while keys are down and the wheel is off its middle.
#[test]
fn a_new_table_lets_go_of_what_the_old_one_played() {
    let mut midi = Midi::new(Map::simple(Some(1), [], []));
    midi.feed(0, &[0xB0, 64, 127, 0x90, 60, 100, 60, 0, 64, 100, 0xE0, 0, 0], |_| {});
    let mut out = Vec::new();
    // Rows for controllers alone: nothing is let go.
    let mut more = midi.map().clone();
    more.controls[5] = Some(Control { channel: None, number: 5, knob: 0, from: 0.0, to: 1.0, mode: Mode::Offset });
    midi.set_map(1, more, |timed| out.push(timed));
    assert_eq!(out, []);
    midi.set_map(2, Map::simple(Some(2), [], []), |timed| out.push(timed));
    let bend = |process, semitones| Event::Bend { process, channel: 0, semitones };
    let up = |key| Event::KeyUp { process: 1, channel: 0, key };
    assert_eq!(out, [up(60), up(64), bend(1, 0.0), bend(2, -2.0)].map(|event| Timed { at: 2, event }));
    // The key that was still down comes up, and has nothing left to say.
    midi.feed(3, &[0x80, 64, 0, 0xB0, 64, 0], |timed| panic!("{timed:?}"));
}

/// Another range for the wheel and nothing else: what is bent is bent by that at once, and no key is let go. A wheel in its
/// middle has nothing to say, nor has one whose device set the range itself.
#[test]
fn another_bend_range_is_heard_at_once() {
    let mut midi = Midi::new(Map::simple(Some(1), [], []));
    // Channel 1 is bent; 2 is in the middle; 3 is bent, by the 7 semitones it asked for.
    midi.feed(0, &[0x90, 60, 100, 0xE0, 0, 0, 0x91, 60, 100, 0xB2, 101, 0, 100, 0, 6, 7, 0xE2, 0, 0], |_| {});
    let wide = Map { bend_range: 12.0, ..midi.map().clone() };
    let mut out = Vec::new();
    midi.set_map(1, wide.clone(), |timed| out.push(timed));
    assert_eq!(out, [Timed { at: 1, event: Event::Bend { process: 1, channel: 0, semitones: -12.0 } }]);
    midi.set_map(2, wide, |timed| panic!("the same table: {timed:?}"));
}

/// The same table with other numbers, for an engine that was built again: what is down stays down,
/// and comes up under the new number. `set_map` in its place would let the key go.
#[test]
fn an_engine_built_again_keeps_the_keys() {
    let mut midi = Midi::new(Map::simple(Some(1), [7], []));
    midi.set_control(1, Some(Control { channel: None, number: 9, knob: 8, from: 0.0, to: 1.0, mode: Mode::Offset }));
    midi.feed(0, &[0x90, 60, 100, 0xE0, 0, 0, 0xB0, 9, 74], |_| {});
    let mut map = Map::simple(Some(2), [5], []);
    map.controls[1] = Some(Control { channel: None, number: 9, knob: 6, from: 0.0, to: 1.0, mode: Mode::Offset });
    let mut out = Vec::new();
    midi.rebuilt(3, map, |timed| out.push(timed));
    assert_eq!(out, [Timed { at: 3, event: Event::Bend { process: 2, channel: 0, semitones: -2.0 } }]);
    out.clear();
    // An encoder goes on from where it was.
    midi.feed(4, &[0x80, 60, 0, 0xB0, 9, 65], |timed| out.push(timed));
    let events = [Event::KeyUp { process: 2, channel: 0, key: 60 }, Event::Knob { knob: 6, position: 11.0 / 127.0 }];
    assert_eq!(out.iter().map(|t| t.event).collect::<Vec<_>>(), events);
    // A row emptied turns nothing (127, or the controller would be touched), and one past the last is no row.
    midi.set_control(1, None);
    midi.set_control(usize::MAX, None);
    midi.feed(5, &[0xB0, 9, 127], |timed| panic!("{timed:?}"));
}

/// The two rules of the simple default. This is what a host sees:
/// buttons first, then a Launchkey's knobs, another process, a build, and pads.
#[test]
fn knobs_are_had_in_the_order_they_are_touched_and_pads_strike_the_drums() {
    let mut midi = Midi::new(Map::simple(Some(0), 4..6, [2, 3]));
    let heard = |midi: &mut Midi, bytes: &[u8]| {
        let mut out = Vec::new();
        midi.feed(0, bytes, |timed| out.push(timed.event));
        out
    };
    let knob = |knob, value: u8| Event::Knob { knob, position: f32::from(value) / 127.0 };
    assert_eq!(heard(&mut midi, &[0xB0, 104, 127, 104, 0, 109, 127, 109, 0]), [], "buttons");
    assert_eq!(heard(&mut midi, &[0xB0, 21, 127, 21, 126, 22, 1, 21, 127, 23, 64]), [knob(4, 126), knob(5, 1), knob(4, 127)]);
    let mut out = Vec::new();
    midi.set_map(1, Map::simple(Some(1), 7..10, [2, 3]), |timed| out.push(timed));
    assert_eq!(out, []);
    assert_eq!(heard(&mut midi, &[0xB0, 21, 5, 24, 6, 23, 7, 22, 8]), [knob(7, 5), knob(9, 6), knob(8, 8)], "24 before 23: there were two knobs then");
    midi.rebuilt(2, Map::simple(Some(1), [9, 8, 7], [3]), |timed| panic!("{timed:?}"));
    assert_eq!(heard(&mut midi, &[0xB0, 21, 0, 0xB1, 21, 9]), [knob(9, 0)], "another channel, another controller");
    let down = |process, key| Event::KeyDown { process, channel: 9, key, strength: 1.0 };
    assert_eq!(heard(&mut midi, &[0x99, 35, 127, 36, 127, 37, 127, 36, 0]), [down(3, 36), Event::KeyUp { process: 3, channel: 9, key: 36 }]);
    midi.rebuilt(3, Map::simple(Some(1), [], []), |timed| panic!("{timed:?}"));
    assert_eq!(heard(&mut midi, &[0x99, 37, 127]), [down(1, 37)], "with no drum it is a channel like any other");
}

/// Two devices, a parser each: the running status of one is not the other's.
#[test]
fn two_devices_share_a_table() {
    let (mut midi, mut a, mut b, mut out) = (Midi::new(Map::simple(Some(0), [], [])), Parser::new(), Parser::new(), Vec::new());
    assert_eq!([0x90, 60].map(|byte| a.push(byte)), [None, None]);
    assert_eq!([0xE1, 0].map(|byte| b.push(byte)), [None, None]);
    for message in [a.push(127), b.push(0)].into_iter().flatten() {
        midi.take(0, message, |timed| out.push(timed.event));
    }
    assert!(matches!(out[..], [Event::KeyDown { channel: 0, key: 60, .. }, Event::Bend { channel: 1, .. }]), "{out:?}");
    assert_eq!(b.push(5), None);
    assert_eq!(b.push(6).map(|m| m.kind), Some(Kind::Bend { value: 6 << 7 | 5 }));
}
