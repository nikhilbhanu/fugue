#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
#![deny(clippy::indexing_slicing, clippy::string_slice, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)]

mod map;
mod parse;

pub use map::{CONTROLS, Control, Curve, DRUM_CHANNEL, DRUMS, FIRST_DRUM, KEYS, Keys, Map, Mode, TOUCH};
pub use parse::{Kind, Message, Parser};

/// An [`Event`] and when: the time that the host gave with the byte that completed the message.
/// It is the host's own, a sample position for one that has such a clock; nothing here reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timed {
    pub at: u64,
    pub event: Event,
}

/// What the engine is asked to do. A process and a knob are numbered as [`Map`] says.
///
/// `channel`, 0 to 15, tells one player from another: the same key on two channels is two keys,
/// and a bend is for the notes of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// Strike a note. `strength`, over 0 and up to 1, is a gain. For a key that is still down,
    /// or that the pedal holds, it is a new strike of that same note.
    KeyDown { process: u16, channel: u8, key: u8, strength: f32 },
    /// Let it go. Comes once for each key that is down, and not before the pedal is up, except for
    /// All Sound Off and a new table with other keys or drums.
    KeyUp { process: u16, channel: u8, key: u8 },
    /// Every note of this channel, those to come too, is this far off its key.
    Bend { process: u16, channel: u8, semitones: f32 },
    /// Set a knob to `position` of its travel, 0 to 1. Its range and its taper are the engine's.
    Knob { knob: u16, position: f32 },
    /// A pedal with no effect here, for an engine that has one for it.
    Pedal { process: u16, channel: u8, pedal: Pedal, down: bool },
    /// Cut off what still rings, at once. The keys that were down have had their [`Event::KeyUp`].
    Silence { process: u16, channel: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pedal {
    Sostenuto,
    Soft,
}

/// The controller moved last, as it came: see [`Midi::last_moved`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    pub channel: u8,
    pub number: u8,
    pub value: u8,
}

/// The middle of the pitch wheel.
const CENTRE: u16 = 0x2000;
/// The parameter number that stands for none.
const NO_PARAMETER: (u8, u8) = (127, 127);

/// What has been heard on one channel.
#[derive(Debug, Clone, Copy)]
struct Channel {
    /// A bit a key: down now; and up again, but held by the pedal.
    down: u128,
    kept: u128,
    pedal: bool,
    bend: u16,
    /// Semitones and hundredths, once a controller has set them.
    range: Option<(u8, u8)>,
    /// The parameter that data entry is for, upper byte first, and whether it is a registered one.
    parameter: (u8, u8),
    registered: bool,
    /// The last value of controllers 0 to 31, the upper halves of [`Mode::Fine`].
    coarse: [u8; 32],
}

/// Where a knob is, 0 to 1 of its travel. A type of its own, for the size of the engine on a board: with a
/// bare `f32` here, `scripts/board-size.sh` reads 1,088 bytes more. A build for size shares one copy of the
/// code that walks a list of `f32`s, and the engine's stages then call it where they had it inlined.
#[derive(Debug, Clone, Copy)]
struct Position(f32);

/// From MIDI to [`Event`]s: the parser, the table, and what has to be remembered between
/// messages, which is the keys that are down, the pedals, the bends, the knobs' positions and the order in
/// which controllers were touched.
/// It allocates nothing and cannot fail.
#[derive(Debug, Clone)]
pub struct Midi {
    parser: Parser,
    map: Map,
    channels: [Channel; 16],
    /// Where the knob of each row of `map.controls` is, for a controller that only tells of steps.
    positions: [Position; CONTROLS],
    /// The channel and the number of the controller that has each place in `map.touch`. It outlives the table.
    touched: [Option<(u8, u8)>; TOUCH],
    last: Option<Moved>,
}

impl Default for Midi {
    fn default() -> Self {
        Self::new(Map::default())
    }
}

impl Midi {
    pub fn new(mut map: Map) -> Self {
        map.keep_finite();
        let channel = Channel {
            down: 0,
            kept: 0,
            pedal: false,
            bend: CENTRE,
            range: None,
            parameter: NO_PARAMETER,
            registered: false,
            coarse: [0; 32],
        };
        Self { parser: Parser::new(), map, channels: [channel; 16], positions: [Position(0.0); CONTROLS], touched: [None; TOUCH], last: None }
    }

    /// Bytes as they come, in pieces of any size, and when they came. `out` gets each event, in order.
    pub fn feed(&mut self, at: u64, bytes: &[u8], mut out: impl FnMut(Timed)) {
        for &byte in bytes {
            if let Some(message) = self.parser.push(byte) {
                self.take(at, message, &mut out);
            }
        }
    }

    /// One message, for a host with several devices, and so a [`Parser`] for each.
    pub fn take(&mut self, at: u64, message: Message, mut out: impl FnMut(Timed)) {
        let channel = message.channel;
        let mut out = |event| out(Timed { at, event });
        if let Kind::Control { number, value } = message.kind {
            return self.control(channel, number, value, &mut out);
        }
        let Some(state) = self.channels.get_mut(usize::from(channel)) else { return };
        match message.kind {
            Kind::NoteOn { key, velocity } => {
                state.down |= bit(key);
                state.kept &= !bit(key);
                let strength = self.map.curve.strength(velocity);
                self.map.processes(channel, Some(key)).for_each(|process| out(Event::KeyDown { process, channel, key, strength }));
            }
            Kind::NoteOff { key } => state.lift(state.down & bit(key), &self.map, channel, &mut out),
            Kind::Bend { value } => {
                state.bend = value;
                state.tell_bend(&self.map, channel, &mut out);
            }
            Kind::Control { .. } | Kind::KeyPressure { .. } | Kind::Pressure { .. } | Kind::Program { .. } => {}
        }
    }

    fn control(&mut self, channel: u8, number: u8, value: u8, out: &mut impl FnMut(Event)) {
        let Some(state) = self.channels.get_mut(usize::from(channel)) else { return };
        let map = &self.map;
        if number < 120 {
            self.last = Some(Moved { channel, number, value });
        }
        if let Some(coarse) = state.coarse.get_mut(usize::from(number)) {
            *coarse = value;
        }
        // Data entry belongs to the parameter that was chosen, once both halves of its number are here.
        // With none, 6 and 38 are like any other.
        if matches!(number, 6 | 38) && state.parameter.0 != 127 && state.parameter.1 != 127 {
            if state.registered && state.parameter == (0, 0) {
                let semitones = state.range.map_or(map.bend_range as u8, |r| r.0);
                state.range = Some(if number == 6 { (value, 0) } else { (semitones, value) });
                if state.bend != CENTRE {
                    state.tell_bend(map, channel, out);
                }
            }
            return;
        }
        if self.turn(channel, number, value, out) {
            return;
        }
        let Some(state) = self.channels.get_mut(usize::from(channel)) else { return };
        let map = &self.map;
        let pedal = |pedal, down, out: &mut dyn FnMut(Event)| {
            map.processes(channel, None).for_each(|process| out(Event::Pedal { process, channel, pedal, down }));
        };
        match number {
            64 => {
                state.pedal = value >= 64;
                if !state.pedal {
                    state.let_go(map, channel, out);
                }
            }
            66 => pedal(Pedal::Sostenuto, value >= 64, out),
            67 => pedal(Pedal::Soft, value >= 64, out),
            98 | 100 => (state.parameter.1, state.registered) = (value, number == 100),
            99 | 101 => (state.parameter.0, state.registered) = (value, number == 101),
            // All Sound Off, which no pedal holds back.
            120 => {
                state.kept |= core::mem::take(&mut state.down);
                state.let_go(map, channel, out);
                map.processes(channel, None).for_each(|process| out(Event::Silence { process, channel }));
            }
            // Reset All Controllers. Knobs stay: where they were at first is the piece's to say.
            121 => {
                state.pedal = false;
                state.let_go(map, channel, out);
                pedal(Pedal::Sostenuto, false, out);
                pedal(Pedal::Soft, false, out);
                state.parameter = NO_PARAMETER;
                if state.bend != CENTRE {
                    state.bend = CENTRE;
                    state.tell_bend(map, channel, out);
                }
            }
            // All Notes Off, and the four modes, which are one too.
            123..=127 => state.lift(state.down, map, channel, out),
            // Data entry, the other pedals, the steps of a parameter, and Local Control: no knob of a device sends these.
            6 | 38 | 65 | 68 | 69 | 96 | 97 | 122 => {}
            _ => self.touch(channel, number, value, out),
        }
    }

    /// Turn the knob that this controller has by [`Map::touch`]. It gets one, the next that is free, with the first value
    /// that is neither 0 nor 127: a button sends those two and no other, and has none for ever. A knob that is
    /// turned from its end sends one between within a message or two.
    fn touch(&mut self, channel: u8, number: u8, value: u8, out: &mut impl FnMut(Event)) {
        let who = Some((channel, number));
        let place = self.touched.iter().position(|t| *t == who);
        let new = || self.touched.iter().position(Option::is_none).filter(|_| (1..127).contains(&value));
        let Some(place) = place.or_else(new) else { return };
        let (Some(&Some(knob)), Some(touched)) = (self.map.touch.get(place), self.touched.get_mut(place)) else { return };
        *touched = who;
        let position = f32::from(value) / 127.0;
        self.knob_at(knob, position);
        out(Event::Knob { knob, position });
    }

    /// Turn the knobs that have a row for this controller. Whether any has.
    fn turn(&mut self, channel: u8, number: u8, value: u8, out: &mut impl FnMut(Event)) -> bool {
        let state = self.channels.get(usize::from(channel));
        let coarse = number.checked_sub(32).and_then(|n| state?.coarse.get(usize::from(n)).copied());
        let mut any = false;
        for i in 0..CONTROLS {
            let (Some(Some(row)), Some(&Position(position))) = (self.map.controls.get(i), self.positions.get(i)) else { continue };
            if row.channel.is_some_and(|c| c != channel) {
                continue;
            }
            let fourteen = |upper: u8, lower: u8| row.at(f32::from(u16::from(upper) << 7 | u16::from(lower)) / 16383.0);
            let steps = match row.mode {
                Mode::Offset => i16::from(value) - 64,
                Mode::TwosComplement if value > 63 => i16::from(value) - 128,
                _ => i16::from(value),
            };
            let position = match (row.mode, coarse) {
                (Mode::Fine, Some(upper)) if row.number.checked_add(32) == Some(number) => fourteen(upper, value),
                _ if row.number != number => continue,
                (Mode::Fine, _) if number < 32 => fourteen(value, 0),
                (Mode::Absolute | Mode::Fine, _) => row.at(f32::from(value) / 127.0),
                (Mode::Offset | Mode::TwosComplement, _) => {
                    let (from, to) = (map::unit(row.from), map::unit(row.to));
                    (position + (to - from) * f32::from(steps) / 127.0).clamp(from.min(to), from.max(to))
                }
            };
            let knob = row.knob;
            self.knob_at(knob, position);
            out(Event::Knob { knob, position });
            any = true;
        }
        any
    }

    /// Say where a knob is, 0 to 1 of its travel. A controller that only tells of steps
    /// ([`Mode::Offset`], [`Mode::TwosComplement`]) goes on from there. A host says it for each such knob
    /// when it gives one a row ([`Self::new`], [`Self::set_map`], [`Self::set_control`]), and when something other than a controller
    /// has moved one: after [`Self::rebuilt`], if the edit did. Until it is said, a new row's knob is taken to be at 0.
    pub fn knob_at(&mut self, knob: u16, position: f32) {
        let rows = self.map.controls.iter().zip(&mut self.positions);
        rows.filter(|(row, _)| row.is_some_and(|r| r.knob == knob)).for_each(|(_, at)| *at = Position(map::unit(position)));
    }

    pub fn map(&self) -> &Map {
        &self.map
    }

    /// Use another table from now on. The controllers that were touched keep their places in [`Map::touch`], so the first is
    /// the first knob of another process too. If it has other rows for keys or other drums, the keys that are down are let
    /// go first, and their bends taken off, in the processes they were playing; so none is left on. If only its
    /// [`Map::bend_range`] is another, a wheel that is off its middle bends by that at once, unless the device has set its own.
    pub fn set_map(&mut self, at: u64, map: Map, mut out: impl FnMut(Timed)) {
        let mut out = |event| out(Timed { at, event });
        let old = core::mem::replace(&mut self.map, map);
        self.map.keep_finite();
        for ((was, now), position) in old.controls.iter().zip(&self.map.controls).zip(&mut self.positions) {
            if was.map(|r| r.knob) != now.map(|r| r.knob) {
                *position = Position(0.0);
            }
        }
        if old.keys == self.map.keys && old.drums == self.map.drums {
            if old.bend_range != self.map.bend_range {
                for (channel, state) in (0..).zip(&self.channels).filter(|(_, s)| s.bend != CENTRE && s.range.is_none()) {
                    state.tell_bend(&self.map, channel, &mut out);
                }
            }
            return;
        }
        for (channel, state) in (0..).zip(&mut self.channels) {
            state.kept |= core::mem::take(&mut state.down);
            state.let_go(&old, channel, &mut out);
            if state.bend != CENTRE {
                old.processes(channel, None).for_each(|process| out(Event::Bend { process, channel, semitones: 0.0 }));
                state.tell_bend(&self.map, channel, &mut out);
            }
        }
    }

    /// Change one row for a controller, or empty it. A row past the last is ignored.
    pub fn set_control(&mut self, row: usize, control: Option<Control>) {
        if let (Some(was), Some(position)) = (self.map.controls.get_mut(row), self.positions.get_mut(row)) {
            if was.map(|r| r.knob) != control.map(|r| r.knob) {
                *position = Position(0.0);
            }
            *was = control;
        }
    }

    /// The engine is another build, after an edit or to start over, and `map` is the same table with
    /// its numbers in the same rows. The controller that was touched third has the third knob of the new one. Unlike with [`Self::set_map`] nothing is let go: an engine that
    /// took over from the last has the keys that are down, under its own numbers. `out` gets the bends
    /// that are off the middle, for one that did not.
    pub fn rebuilt(&mut self, at: u64, map: Map, mut out: impl FnMut(Timed)) {
        self.map = map;
        self.map.keep_finite();
        for (channel, state) in (0..).zip(&self.channels) {
            if state.bend != CENTRE {
                state.tell_bend(&self.map, channel, &mut |event| out(Timed { at, event }));
            }
        }
    }

    /// The controller that moved last, on any channel, whether or not a row has it; `None` after the
    /// first call until the next one moves. This is what a "learn" button waits for. A controller in 14 bits
    /// sends two numbers, and the later, 32 to 63, is the one that is seen here.
    pub fn last_moved(&mut self) -> Option<Moved> {
        self.last.take()
    }
}

impl Channel {
    /// The keys `up` have come up: the pedal keeps them, or they are let go.
    fn lift(&mut self, up: u128, map: &Map, channel: u8, out: &mut impl FnMut(Event)) {
        self.down &= !up;
        self.kept |= up;
        if !self.pedal {
            self.let_go(map, channel, out);
        }
    }

    /// Let go of every key that is kept, the lowest first.
    fn let_go(&mut self, map: &Map, channel: u8, out: &mut impl FnMut(Event)) {
        let mut keys = core::mem::take(&mut self.kept);
        while keys != 0 {
            let key = keys.trailing_zeros() as u8;
            keys &= keys - 1;
            map.processes(channel, Some(key)).for_each(|process| out(Event::KeyUp { process, channel, key }));
        }
    }

    fn tell_bend(&self, map: &Map, channel: u8, out: &mut impl FnMut(Event)) {
        let range = self.range.map_or(map.bend_range, |(whole, hundredths)| f32::from(whole) + f32::from(hundredths) / 100.0);
        let semitones = range * ((f32::from(self.bend) - 8192.0) / 8192.0);
        map.processes(channel, None).for_each(|process| out(Event::Bend { process, channel, semitones }));
    }
}

fn bit(key: u8) -> u128 {
    1 << (key & 127)
}
