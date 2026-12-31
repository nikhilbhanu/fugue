//! Bytes to messages.

/// One channel message. Of the rest of MIDI (System Exclusive, clock, song position and
/// so on) nothing is given: see [`Parser`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    /// 0 to 15. A person, and most screens, call them 1 to 16.
    pub channel: u8,
    pub kind: Kind,
}

/// What a [`Message`] says. Every number is 0 to 127, but for the bend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `velocity` is 1 to 127. A Note On with velocity 0 is a [`Kind::NoteOff`].
    NoteOn { key: u8, velocity: u8 },
    /// How fast the key came up is not kept: nothing in fugue hears it.
    NoteOff { key: u8 },
    /// Polyphonic key pressure.
    KeyPressure { key: u8, value: u8 },
    /// Control Change, and from number 120 on a Channel Mode message.
    Control { number: u8, value: u8 },
    Program { number: u8 },
    /// Channel pressure.
    Pressure { value: u8 },
    /// 0 to 16383, and 8192 is the middle.
    Bend { value: u16 },
}

/// Takes a stream a byte at a time, in pieces of any size: a serial port's bytes, or the
/// whole messages that Web MIDI and the operating systems give.
///
/// - **Running status:** data bytes with no status byte before them are another message
///   of the last kind.
/// - **Real-time bytes** (`F8` to `FF`) may come anywhere, inside a message too, and
///   change nothing. None is given: fugue does not follow a clock.
/// - **System Exclusive and System Common** (`F0` to `F7`) end the running status, and
///   what follows is skipped up to the next status byte.
/// - **What is broken** is dropped, and no more than that: a message cut short by a
///   status byte, or data bytes that no status byte came before.
///
/// One stream, one parser: two devices each have a running status of their own.
#[derive(Debug, Clone, Default)]
pub struct Parser {
    /// The channel status in force, or 0.
    status: u8,
    /// The first data byte of a message that has two, once it is here.
    first: Option<u8>,
}

impl Parser {
    pub const fn new() -> Self {
        Self { status: 0, first: None }
    }

    /// The message that `byte` completes, if it does.
    pub fn push(&mut self, byte: u8) -> Option<Message> {
        match byte {
            0xF8.. => return None,
            0x80.. => {
                self.status = if byte < 0xF0 { byte } else { 0 };
                self.first = None;
                return None;
            }
            _ if self.status == 0 => return None,
            _ => {}
        }
        let kind = match (self.status >> 4, self.first.take()) {
            (0xC, _) => Kind::Program { number: byte },
            (0xD, _) => Kind::Pressure { value: byte },
            (_, None) => {
                self.first = Some(byte);
                return None;
            }
            (0x8, Some(key)) => Kind::NoteOff { key },
            (0x9, Some(key)) if byte == 0 => Kind::NoteOff { key },
            (0x9, Some(key)) => Kind::NoteOn { key, velocity: byte },
            (0xA, Some(key)) => Kind::KeyPressure { key, value: byte },
            (0xB, Some(number)) => Kind::Control { number, value: byte },
            (_, Some(low)) => Kind::Bend { value: u16::from(byte) << 7 | u16::from(low) },
        };
        Some(Message { channel: self.status & 0x0F, kind })
    }
}
