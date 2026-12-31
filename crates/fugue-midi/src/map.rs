//! The table that says what a key and a controller are for.

/// Rows for keys in a [`Map`].
pub const KEYS: usize = 16;
/// Rows for controllers in a [`Map`]: two devices with four banks of sixteen.
pub const CONTROLS: usize = 128;
/// Knobs that wait for a controller in a [`Map`].
pub const TOUCH: usize = 64;
/// Keys in a [`Map`] that strike a drum each: all from [`FIRST_DRUM`] up.
pub const DRUMS: usize = 92;
/// Channel 10, counted from 0: General MIDI's for drums.
pub const DRUM_CHANNEL: u8 = 9;
/// The key of the first drum, 36: the lowest pad of most devices that have some.
pub const FIRST_DRUM: u8 = 36;

/// What the keys play and what each controller turns. Plain data: the host fills it, from
/// a menu, a file, a "learn" button or [`Map::simple`], and hands a new one to
/// [`crate::Midi::set_map`] whenever it likes. In `keys` and `controls` the order of rows means
/// nothing, and an empty row may stand anywhere. `touch` and `drums` go by place, and no new
/// controller gets past an empty row of `touch`.
///
/// A process and a knob go by number, the ones the engine takes: a process by its place in
/// `Manifest::voices`, a knob by its place in `Manifest::knobs` (`fugue_knob` in C). So an event
/// needs no memory of its own and no name is looked up while the music plays. The numbers are
/// those of one build of one text: a host that keeps a mapping keeps the names (`bass.cut`), and
/// makes the table again after each build.
#[derive(Debug, Clone, PartialEq)]
pub struct Map {
    pub keys: [Option<Keys>; KEYS],
    pub controls: [Option<Control>; CONTROLS],
    /// Knobs for controllers that no row of `controls` has, in the order they are touched: the first
    /// that is turned has the first of these for good, the next the second. [`crate::Midi`] remembers
    /// which had which place, and says when one is turned.
    pub touch: [Option<u16>; TOUCH],
    /// The processes that keys strike on [`DRUM_CHANNEL`], one each: [`FIRST_DRUM`] the first, the key after it the second.
    /// If there is one at all, no row of `keys` is for that channel, and a key with no drum plays nothing.
    /// With none it is a channel like any other.
    pub drums: [Option<u16>; DRUMS],
    pub curve: Curve,
    /// How far the pitch wheel bends, in semitones each way, until a controller says
    /// otherwise on its channel (Registered Parameter 0).
    pub bend_range: f32,
}

/// The keys `first` to `last` of a channel, or of `None`, any channel, play `process`. A key
/// that two rows have plays both processes; one that no row has plays nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keys {
    pub channel: Option<u8>,
    pub first: u8,
    pub last: u8,
    pub process: u16,
}

/// Controller `number` of a channel, or of `None`, any channel, turns `knob`. One may turn
/// several knobs, and several may turn one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Control {
    pub channel: Option<u8>,
    /// 0 to 119. A row takes its controller for itself: with one for 64, that pedal no
    /// longer sustains. One for 120 to 127 would take a mode message, All Notes Off for one.
    pub number: u8,
    pub knob: u16,
    /// The part of the knob's travel it covers: where it is with the controller all the way
    /// down, and all the way up. 0 and 1 are the ends of the travel; `from` over `to`
    /// turns it round.
    pub from: f32,
    pub to: f32,
    pub mode: Mode,
}

/// How a controller tells its position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 0 to 127 is where it is.
    Absolute,
    /// The same in 14 bits: `number`, 0 to 31, has the upper seven, and `number + 32` the lower.
    Fine,
    /// It says how far it was turned, as 64 more than that: 65 is a step up, 63 a step down
    /// (`ENC 3FH/41H` on a Midi Fighter Twister). A step is 1/127 of the way.
    Offset,
    /// How far it was turned, in two's complement of seven bits: 1 is a step up, 127 a step down.
    TwosComplement,
}

/// From how fast a key went down, 1 to 127, to how strong the note is, 0 to 1. The strength
/// is a gain: an instrument multiplies by it (`* vel`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Curve {
    /// `v / 127`.
    Linear,
    /// `(v / 127)²`, the law of SoundFont 2.01: half as fast is a quarter of the amplitude.
    #[default]
    Squared,
}

impl Curve {
    pub fn strength(self, velocity: u8) -> f32 {
        let v = f32::from(velocity.min(127));
        match self {
            Curve::Linear => v / 127.0,
            Curve::Squared => v * v / (127.0 * 127.0),
        }
    }
}

impl Default for Map {
    /// Nothing plays and nothing turns.
    fn default() -> Self {
        Self { keys: [None; KEYS], controls: [None; CONTROLS], touch: [None; TOUCH], drums: [None; DRUMS], curve: Curve::default(), bend_range: 2.0 }
    }
}

impl Map {
    /// The simple default, **provisional**: this function fills the table, and [`crate::Midi`] and [`Map`] carry it out.
    ///
    /// 1. **The keys play `process`, and the controllers turn its knobs in the order they are first touched.**
    ///    `knobs` are the numbers of its knobs in the order its text declares them.
    /// 2. **Channel 10 strikes the drums in order**, from key 36. `drums` are the processes that take `trig` or `gate`
    ///    and no `note`, in the order of the text. With none, channel 10 plays `process` as any other does.
    ///
    /// Keys are those from A0 up, the lowest of a piano: a Midi Fighter Twister tells of a bank by
    /// holding down one of the keys 0 to 3, by its user guide.
    pub fn simple(process: Option<u16>, knobs: impl IntoIterator<Item = u16>, drums: impl IntoIterator<Item = u16>) -> Self {
        let mut map = Self::default();
        let [first, ..] = &mut map.keys;
        *first = process.map(|process| Keys { channel: None, first: 21, last: 127, process });
        map.touch.iter_mut().zip(knobs).for_each(|(row, knob)| *row = Some(knob));
        map.drums.iter_mut().zip(drums).for_each(|(row, drum)| *row = Some(drum));
        map
    }

    /// A bend range that is not a finite number is 0: the wheel bends nothing.
    pub(crate) fn keep_finite(&mut self) {
        if !self.bend_range.is_finite() {
            self.bend_range = 0.0;
        }
    }

    /// The processes that `key` of `channel` plays, or with `None` any key of it, each once.
    pub(crate) fn processes(&self, channel: u8, key: Option<u8>) -> impl Iterator<Item = u16> {
        let drums = channel == DRUM_CHANNEL && self.drums.iter().any(Option::is_some);
        let struck = (FIRST_DRUM..).zip(&self.drums).filter(move |(k, _)| drums && key.is_none_or(|key| key == *k)).filter_map(|(_, drum)| *drum);
        let rows = self.keys.iter().flatten().filter(move |row| {
            !drums && row.channel.is_none_or(|c| c == channel) && key.is_none_or(|k| (row.first..=row.last).contains(&k))
        });
        let all = struck.chain(rows.map(|row| row.process));
        let before = all.clone();
        all.enumerate().filter(move |(i, process)| !before.clone().take(*i).any(|b| b == *process)).map(|(_, process)| process)
    }
}

impl Control {
    /// Where the knob is with the controller at `t` of its way, 0 to 1. Exact at both ends.
    pub(crate) fn at(&self, t: f32) -> f32 {
        unit(self.from * (1.0 - t) + self.to * t)
    }
}

/// `x` held to 0 to 1; a NaN is 0.
pub(crate) fn unit(x: f32) -> f32 {
    if x > 0.0 { x.min(1.0) } else { 0.0 }
}
