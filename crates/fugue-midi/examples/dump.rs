//! What the crate makes of a stream, as JSON lines, to compare with another reading of the MIDI specification.
//!
//!     cargo run --release -p fugue-midi --example dump < lines
//!
//! A line is `<time> <hex bytes>`, which are fed, or a word and what it needs:
//!
//!     case NAME                                  start afresh, with an empty table
//!     simple PROCESS|- KNOB... [drums PROCESS...] the table of `Map::simple`
//!     again PROCESS|- KNOB... [drums PROCESS...]  the same, by `Midi::rebuilt`
//!     keys CHANNEL|* FIRST LAST PROCESS          one more row for keys
//!     control CHANNEL|* NUMBER KNOB FROM TO MODE one more row for controllers
//!     curve linear|squared
//!     bend SEMITONES
//!     knob KNOB POSITION                         `Midi::knob_at`
//!     moved                                      `Midi::last_moved`
//!
//! Each line has the `case`, and a `message` (what the parser gives), an `event` (what comes of it) or `moved`.

use fugue_midi::{Control, Curve, Event, Keys, Kind, Map, Message, Midi, Mode, Parser, Timed};
use std::fmt::Display;
use std::io::{BufRead, stdin};
use std::str::FromStr;

fn main() {
    let (mut name, mut parser, mut midi, mut now) = (String::new(), Parser::new(), Midi::default(), 0);
    for line in stdin().lock().lines() {
        let line = line.expect("standard input can be read");
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some((&first, rest)) = words.split_first() else { continue };
        let mut map = midi.map().clone();
        match first {
            "case" => {
                (name, parser, midi) = (rest.join(" "), Parser::new(), Midi::default());
                continue;
            }
            "simple" | "again" => {
                let (knobs, drums) = rest[1..].split_at(rest[1..].iter().position(|w| *w == "drums").unwrap_or(rest.len() - 1));
                let of = |words: &[&str]| words.iter().map(|w| number(w)).collect::<Vec<u16>>();
                map = Map::simple((rest[0] != "-").then(|| number(rest[0])), of(knobs), of(drums.get(1..).unwrap_or_default()));
                if first == "again" {
                    midi.rebuilt(now, map, |timed| event(&name, timed));
                    continue;
                }
            }
            "keys" => {
                let row = Keys { channel: channel(rest[0]), first: number(rest[1]), last: number(rest[2]), process: number(rest[3]) };
                *map.keys.iter_mut().find(|r| r.is_none()).expect("a free row") = Some(row);
            }
            "control" => {
                let mode = match rest[5] {
                    "absolute" => Mode::Absolute,
                    "fine" => Mode::Fine,
                    "offset" => Mode::Offset,
                    "twos" => Mode::TwosComplement,
                    other => panic!("no mode {other}"),
                };
                let (from, to) = (number(rest[3]), number(rest[4]));
                let row = Control { channel: channel(rest[0]), number: number(rest[1]), knob: number(rest[2]), from, to, mode };
                *map.controls.iter_mut().find(|r| r.is_none()).expect("a free row") = Some(row);
            }
            "curve" => map.curve = if rest[0] == "linear" { Curve::Linear } else { Curve::Squared },
            "bend" => map.bend_range = number(rest[0]),
            "knob" => midi.knob_at(number(rest[0]), number(rest[1])),
            "moved" => {
                let moved = midi.last_moved().map_or("null".into(), |m| format!("[{},{},{}]", m.channel, m.number, m.value));
                println!(r#"{{"case":"{name}","moved":{moved}}}"#);
            }
            time => {
                now = number(time);
                for hex in rest {
                    let byte = u8::from_str_radix(hex, 16).expect("a byte in hexadecimal");
                    if let Some(message) = parser.push(byte) {
                        println!(r#"{{"case":"{name}","at":{now},"message":{}}}"#, written(message));
                        midi.take(now, message, |timed| event(&name, timed));
                    }
                }
            }
        }
        midi.set_map(now, map, |timed| event(&name, timed));
    }
}

fn number<T: FromStr>(word: &str) -> T {
    word.parse().unwrap_or_else(|_| panic!("not a number here: {word}"))
}

fn channel(word: &str) -> Option<u8> {
    (word != "*").then(|| number(word))
}

fn written(Message { channel, kind }: Message) -> String {
    match kind {
        Kind::NoteOn { key, velocity } => format!(r#"["on",{channel},{key},{velocity}]"#),
        Kind::NoteOff { key } => format!(r#"["off",{channel},{key}]"#),
        Kind::KeyPressure { key, value } => format!(r#"["key pressure",{channel},{key},{value}]"#),
        Kind::Control { number, value } => format!(r#"["control",{channel},{number},{value}]"#),
        Kind::Program { number } => format!(r#"["program",{channel},{number}]"#),
        Kind::Pressure { value } => format!(r#"["pressure",{channel},{value}]"#),
        Kind::Bend { value } => format!(r#"["bend",{channel},{value}]"#),
    }
}

fn event(name: &str, Timed { at, event }: Timed) {
    let list = |kind: &str, rest: &[&dyn Display]| {
        let rest: String = rest.iter().map(|x| format!(",{x}")).collect();
        println!(r#"{{"case":"{name}","at":{at},"event":["{kind}"{rest}]}}"#);
    };
    match event {
        Event::KeyDown { process, channel, key, strength } => list("down", &[&process, &channel, &key, &strength]),
        Event::KeyUp { process, channel, key } => list("up", &[&process, &channel, &key]),
        Event::Bend { process, channel, semitones } => list("bend", &[&process, &channel, &semitones]),
        Event::Knob { knob, position } => list("knob", &[&knob, &position]),
        Event::Pedal { process, channel, pedal, down } => list(&format!("{pedal:?}").to_lowercase(), &[&process, &channel, &down]),
        Event::Silence { process, channel } => list("silence", &[&process, &channel]),
    }
}
