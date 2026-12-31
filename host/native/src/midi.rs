//! `fugue-play --midi`: what a MIDI device sends, played on the sample it is for
//! (docs/DESIGN.md §24).
//!
//! The operating system calls back on a thread of its own ([`Port`]), which puts each message
//! with its time in a ring. The audio callback ([`Keyboard`]) takes from the ring what falls
//! in the samples it is about to ask the engine for. Neither waits for the other.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use fugue_eval::arrangement::ArrangementEngine;
use fugue_kernel::math;
use fugue_module::{SAMPLE_RATE, Taper};
use fugue_midi::{CONTROLS, FIRST_DRUM, Map, Midi, Mode};
use midir::{Ignore, MidiInput, MidiInputConnection};
use rtrb::{Consumer, Producer};

/// How many messages wait, for each port: a second of a MIDI cable with no gap in it, or 50 ms of a burst of 20 a millisecond.
/// At [`SAMPLES_EACH`] a full one is played in 43 ms.
pub const RING: usize = 1024;

/// No more than one message in so many samples is played, 24,000 a second, which is what 23 MIDI cables carry. What is over waits for the
/// next pass, in its order, and counts as off its sample. The dearest measured, a key down in a pool of 64 voices with all of
/// them held, takes 6 to 8.4 µs, so a pass spends a fifth of its time on them at most, where 4,096 at once took 34 ms of a block's
/// 2.7 (`what_a_burst_costs`; an M-series Mac at a load of 14).
const SAMPLES_EACH: usize = 2;

/// How late a message may reach the ring, in nanoseconds, and still be played on time. Of 900 sent through a virtual port to
/// a busy machine half took 0.05 ms and the slowest 0.38 (macOS 15.6; the player reports its own as
/// `slowest_ms`). More would be more delay under the fingers.
const MARGIN: u64 = 1_500_000;

/// The latency goes by the median of so many blocks: one that the system asks for early or late, or one odd reading of a clock, does
/// not count, and 9 are over before a hand is at the keys (96 ms at 512 samples).
const READINGS: usize = 9;

const SECOND: i64 = 1_000_000_000;

/// The clock that messages and audio blocks are both put on, in nanoseconds.
///
/// On macOS it is the host time that CoreMIDI stamps packets with and CoreAudio stamps blocks with, in the unit that
/// `midir` and `cpal` both turn it into.
#[cfg(target_os = "macos")]
pub fn now() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` is a valid `timespec` that outlives the call. It reads a register; it is no system call.
    unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut t) };
    (t.tv_sec as u64).wrapping_mul(SECOND as u64).wrapping_add(t.tv_nsec as u64)
}

/// Elsewhere it counts from the first call, which the player makes before there is an audio thread.
#[cfg(not(target_os = "macos"))]
pub fn now() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}

/// When a message happened. Only on macOS is the time that `midir` gives on a clock the audio is on too, so elsewhere it
/// is when the message arrived.
fn stamp(micros: u64) -> u64 {
    if cfg!(target_os = "macos") { micros.saturating_mul(1000) } else { now() }
}

/// When the first sample of this block passes to the hardware. CoreAudio says so, a block and a little ahead, in what cpal calls
/// `callback`. Elsewhere it is taken to be now.
pub fn heard(info: &cpal::OutputCallbackInfo) -> u64 {
    if cfg!(target_os = "macos") { info.timestamp().callback.as_nanos() as u64 } else { now() }
}

/// What happened to the messages, for the thread that reports.
// Ordering rationale: Relaxed throughout. Each is a statistic by itself, read once the audio and the
// MIDI threads are done; no thread acts on one, and the messages are ordered by their ring.
#[derive(Default)]
pub struct Counts {
    messages: AtomicU64,
    lost: AtomicU64,
    ahead: AtomicU64,
    off_time: AtomicU64,
    slowest: AtomicU64,
    latency: AtomicU64,
    /// The first and the last block: its first sample, counted from the start, and when that is heard.
    first: AtomicU64,
    last: [AtomicU64; 2],
}

/// [`Counts`] after a run.
#[derive(Debug, Clone, Copy)]
pub struct MidiSummary {
    pub messages: u64,
    /// Dropped because the ring was full.
    pub lost: u64,
    /// Stamped for later than they came, and played as if stamped when they did.
    pub ahead: u64,
    /// Events that were not played on their sample: too late, or too many at once.
    pub off_time: u64,
    /// The longest a message took to reach the ring.
    pub slowest_ms: f64,
    /// From the time in a message to its sample passing to the hardware.
    pub latency_ms: f64,
    /// Two samples, counted from the first, and when each passes to the hardware, in nanoseconds of [`now`].
    pub clock: [(u64, u64); 2],
}

impl Counts {
    pub fn summary(&self) -> MidiSummary {
        let ms = |n: &AtomicU64| n.load(Relaxed) as f64 / 1e6;
        let [sample, at] = &self.last;
        MidiSummary {
            messages: self.messages.load(Relaxed),
            lost: self.lost.load(Relaxed),
            ahead: self.ahead.load(Relaxed),
            off_time: self.off_time.load(Relaxed),
            slowest_ms: ms(&self.slowest),
            latency_ms: ms(&self.latency),
            clock: [(0, self.first.load(Relaxed)), (sample.load(Relaxed), at.load(Relaxed))],
        }
    }
}

/// A message on its way: when, and its bytes. With none it stands where one or more were dropped.
#[derive(Clone, Copy)]
pub struct Raw {
    at: u64,
    len: u8,
    bytes: [u8; 3],
}

/// The end of a ring that the operating system's thread writes.
///
/// A key whose way up was dropped would sound for ever. So where a full ring dropped messages, a mark goes in
/// their place, and the audio thread lets every key go there.
/// The last free slot is kept for it.
pub struct Port {
    tx: Producer<Raw>,
    counts: Arc<Counts>,
    /// The last thing in the ring is a mark. If not, a slot is free.
    marked: bool,
    /// The time of the last thing in the ring. Nothing after it is for earlier, whatever its stamp: the engine plays by time,
    /// and a way up that went before its way down would leave the key down.
    last: u64,
}

impl Port {
    pub fn new(counts: &Arc<Counts>) -> (Self, Consumer<Raw>) {
        let (tx, rx) = rtrb::RingBuffer::new(RING);
        (Self { tx, counts: Arc::clone(counts), marked: false, last: 0 }, rx)
    }

    /// One whole message, stamped `at`, that is here `now`. Never waits.
    pub fn take(&mut self, at: u64, now: u64, message: &[u8]) {
        // Nothing but channel messages, which have a status and at most two more bytes.
        let (Some(0x80..=0xEF), len @ 1..=3) = (message.first(), message.len()) else { return };
        self.counts.messages.fetch_add(1, Relaxed);
        self.counts.slowest.fetch_max(now.saturating_sub(at), Relaxed);
        self.counts.ahead.fetch_add(u64::from(at > now), Relaxed);
        // Nobody has struck a key later than now. CoreMIDI keeps what is stamped for later until then (measured),
        // so such a stamp is a clock that is not ours, and to wait for it
        // would hold back all that the port sends after.
        self.last = at.min(now).max(self.last);
        if self.tx.slots() < 2 {
            self.counts.lost.fetch_add(1, Relaxed);
            self.marked = self.marked || self.tx.push(Raw { at: self.last, len: 0, bytes: [0; 3] }).is_ok();
            return;
        }
        let mut bytes = [0; 3];
        bytes[..len].copy_from_slice(message);
        self.marked = self.tx.push(Raw { at: self.last, len: len as u8, bytes }).is_err();
    }
}

/// The audio thread's side: the rings, one a port, and what they play. Nothing here allocates, waits or can panic.
pub struct Keyboard {
    ports: Vec<Consumer<Raw>>,
    midi: Midi,
    counts: Arc<Counts>,
    /// Samples asked of the engine so far: the clock of `schedule`.
    played: u64,
    /// The device's block: its first sample, and when that is heard.
    block: (u64, u64),
    /// From the time in a message to its sample being heard, in nanoseconds.
    latency: u64,
    /// The least latency that each of the last blocks would do with, and how many there were.
    least: [u64; READINGS],
    blocks: usize,
}

impl Keyboard {
    /// `map` is by the numbers of `engine`, the one that plays first.
    pub fn new(ports: Vec<Consumer<Raw>>, map: Map, engine: &mut ArrangementEngine, counts: Arc<Counts>) -> Self {
        let places = places(engine, &map);
        let mut midi = Midi::new(map);
        tell(&mut midi, &places);
        Self { ports, midi, counts, played: 0, block: (0, 0), latency: 0, least: [0; READINGS], blocks: 0 }
    }

    /// The device asks for `frames` samples, the first of which is `heard` then; it is `now`.
    ///
    /// A message that comes just after one block has begun waits for the next, which begins a block later and is heard
    /// `heard - now` after that. So the least that puts every message on its sample is the sum of the two and the time that
    /// the message is on its way. The median of the first [`READINGS`] blocks sets it, and it stays, unless the median of as many
    /// comes to be more, as when the device changes. A block that needs more than that has late messages, which are played at once and counted.
    ///
    /// A `heard` more than a second from `now` is not on this clock, and `now` is taken for it. So the latency is never over a block and a second.
    pub fn begin(&mut self, frames: usize, heard: u64, now: u64) {
        let heard = if heard.abs_diff(now) > SECOND as u64 { now } else { heard };
        self.block = (self.played, heard);
        let least = (frames as u64 * SECOND as u64 / u64::from(SAMPLE_RATE)).saturating_add(heard.saturating_sub(now));
        if let Some(reading) = self.least.get_mut(self.blocks % READINGS) {
            *reading = least;
        }
        self.blocks = self.blocks.wrapping_add(1);
        let mut last = self.least;
        let last = last.get_mut(..self.blocks.min(READINGS)).unwrap_or_default();
        last.sort_unstable();
        let median = last.get(last.len().saturating_sub(1) / 2).copied().unwrap_or(least);
        let latency = median.saturating_add(MARGIN);
        if self.blocks <= READINGS || latency > self.latency {
            self.latency = latency;
            self.counts.latency.store(self.latency, Relaxed);
        }
        if self.played == 0 {
            self.counts.first.store(heard, Relaxed);
        }
        let [sample, at] = &self.counts.last;
        sample.store(self.played, Relaxed);
        at.store(heard, Relaxed);
    }

    /// The sample for a message stamped `at`.
    fn sample(&self, at: u64) -> u64 {
        let (first, heard) = self.block;
        let after = (i128::from(at) + i128::from(self.latency) - i128::from(heard)).clamp(-10 * i128::from(SECOND), 10 * i128::from(SECOND)) as i64;
        first.saturating_add_signed((after * i64::from(SAMPLE_RATE) + SECOND / 2).div_euclid(SECOND))
    }

    /// Give `engine` what falls in the next `frames` samples, right before it is asked for them. The rest stays in the
    /// rings, so an engine that takes over in between gets it by its own numbers.
    pub fn play(&mut self, engine: &mut ArrangementEngine, frames: usize) {
        let now = self.played;
        self.played = now.saturating_add(frames as u64);
        for _ in 0..(frames / SAMPLES_EACH).max(1) {
            let heads = self.ports.iter().enumerate().filter_map(|(i, port)| Some((port.peek().ok()?.at, i)));
            let Some((at, port)) = heads.min() else { return };
            // `untimed-midi` is a known-bad build: it plays every message at the start of the next block, so that a
            // timing test can be shown to fail on it.
            let at = if cfg!(feature = "untimed-midi") { now } else { self.sample(at) };
            if at >= self.played {
                return;
            }
            let Some(Ok(raw)) = self.ports.get_mut(port).map(Consumer::pop) else { return };
            let mut off = 0;
            let mut play = |event| off += u64::from(!engine.schedule(now, event));
            match raw.bytes.get(..usize::from(raw.len)) {
                // The pedals up, and then all notes off, on each channel.
                None | Some([]) => (0xB0..=0xBF).for_each(|status| self.midi.feed(at, &[status, 121, 0, 123, 0], &mut play)),
                Some(bytes) => self.midi.feed(at, bytes, &mut play),
            }
            if off > 0 {
                self.counts.off_time.fetch_add(off, Relaxed);
            }
        }
    }

    /// `engine` has taken over from `old`, and `map` is by its numbers. An encoder whose knob the edit left where it was
    /// goes on from its own place, which is finer than that of a knob of whole numbers.
    /// Not so for a `param.step` knob with `smooth`: the old engine reads it part of the way there, the new one at its
    /// target, so the two differ, and the encoder goes on from the knob's whole number.
    pub fn rebuilt(&mut self, old: &mut ArrangementEngine, engine: &mut ArrangementEngine, map: Map) {
        let now = self.played;
        let (was, mut is) = (places(old, self.midi.map()), places(engine, &map));
        is.iter_mut().zip(was).filter(|(is, was)| **is == *was).for_each(|(is, _)| *is = None);
        self.midi.rebuilt(now, map, |event| _ = engine.schedule(now, event));
        tell(&mut self.midi, &is);
    }
}

/// Where the knob of each row of `map` that has an encoder is in `engine`, 0 to 1 of its travel: what
/// [`along`](fugue_eval::arrangement::along) goes the other way.
fn places(engine: &mut ArrangementEngine, map: &Map) -> [Option<f32>; CONTROLS] {
    let knobs = map.controls.map(|row| {
        let row = row.filter(|row| matches!(row.mode, Mode::Offset | Mode::TwosComplement))?;
        let knob = engine.manifest().knobs.get(usize::from(row.knob))?;
        Some((knob.slot, knob.spec.range?, knob.spec.taper == Taper::Log))
    });
    if knobs.iter().all(Option::is_none) {
        return [None; CONTROLS];
    }
    let tap = engine.tap();
    knobs.map(|knob| {
        let (slot, (lo, hi), log) = knob?;
        let (value, lo, hi) = (*tap.get(slot)? as f32, lo as f32, hi as f32);
        Some(if log && lo > 0.0 { math::ln(value / lo) / math::ln(hi / lo) } else { (value - lo) / (hi - lo) })
    })
}

/// Have each encoder go on from its place in `places`, by the row, where there is one.
fn tell(midi: &mut Midi, places: &[Option<f32>; CONTROLS]) {
    for (row, place) in places.iter().enumerate() {
        if let (Some(Some(row)), Some(place)) = (midi.map().controls.get(row), place) {
            midi.knob_at(row.knob, *place);
        }
    }
}

/// Which process the keys play, from one save of the file to the next: the same one, by its name, for as long as the file
/// has it, or a key that is down over a save that put another before it would never come up. Once it is gone the engine has
/// let its keys go, and the choice is made again.
#[derive(Clone)]
pub struct Choice {
    /// `--midi-to`.
    to: Option<&'static str>,
    process: Option<String>,
    /// What there is to say of it, or why the keys play nothing.
    pub said: Result<String, String>,
}

impl Choice {
    pub fn new(to: Option<&'static str>) -> Self {
        Self { to, process: None, said: Ok(String::new()) }
    }

    /// The table for `engine`, the next build.
    pub fn map(&mut self, engine: &ArrangementEngine) -> Map {
        let voices = &engine.manifest().voices;
        let stays = self.process.as_deref().filter(|p| voices.iter().any(|v| v.armable && v.address == *p));
        let (map, said) = map(engine, self.to.or(stays));
        self.process = map.keys[0].and_then(|k| voices.get(usize::from(k.process))).map(|v| v.address.clone());
        self.said = said;
        map
    }
}

/// What a device does in `engine`, by [`Manifest::midi_map`](fugue_eval::arrangement::Manifest::midi_map) as on the page: the keys play the
/// process called `to`, or the first that takes `note`, the controllers turn its knobs, and channel 10 strikes the drums.
/// Also that in words. `Err` says why the keys play nothing; the drums are struck all the same. `--midi` and
/// `--render --events` both have their table from here.
pub(crate) fn map(engine: &ArrangementEngine, to: Option<&str>) -> (Map, Result<String, String>) {
    let m = engine.manifest();
    let process = m.voices.iter().position(|v| v.armable && to.map_or(v.note, |to| v.address == to));
    let map = m.midi_map(process);
    let list = |names: Vec<String>| names.join(", ");
    let drums = list(map.drums.iter().flatten().filter_map(|&d| m.voices.get(usize::from(d))).map(|v| format!("`{}`", v.address)).collect());
    let strikes = if drums.is_empty() { String::new() } else { format!("; on channel 10, keys from {FIRST_DRUM} up strike {drums}") };
    let Some(voice) = process.and_then(|p| m.voices.get(p)) else {
        let why = match to {
            Some(to) => format!("--midi-to: the patch has no process `{to}` with a `gate` or a `trig`"),
            None => format!("no process takes `note` and a `gate` or a `trig`, so the keys of a MIDI device play nothing (--midi-to <process> names one){strikes}"),
        };
        return (map, Err(why));
    };
    let knobs = list(map.touch.iter().flatten().filter_map(|&k| m.knobs.get(usize::from(k)))
        .map(|k| format!("`{}`{}", k.address, if k.driven { " (the score has it)" } else { "" })).collect());
    let turns = if knobs.is_empty() { String::new() } else { format!(", and the knobs of the device, in the order you first turn them, turn {knobs}") };
    (map, Ok(format!("midi: the keys play `{}`{turns}{strikes}", voice.address)))
}

fn client() -> Result<MidiInput, String> {
    let mut client = MidiInput::new("fugue-play").map_err(|e| format!("MIDI is not available: {e}"))?;
    client.ignore(Ignore::All);
    Ok(client)
}

/// The names of the input ports, in the order that `--midi <number>` counts them.
pub fn names() -> Result<Vec<String>, String> {
    let client = client()?;
    Ok(client.ports().iter().map(|p| client.port_name(p).unwrap_or_else(|_| "?".into())).collect())
}

/// Which of `names` is `want`: a whole name, a number from 1, or a part of just one name.
fn pick(names: &[String], want: &str) -> Result<usize, String> {
    let number = || want.parse::<usize>().ok().filter(|n| (1..=names.len()).contains(n)).map(|n| n - 1);
    let part = || {
        let holds = |name: &String| name.to_lowercase().contains(&want.to_lowercase());
        let mut found = (0..names.len()).filter(|&i| holds(&names[i]));
        found.next().filter(|_| found.next().is_none())
    };
    names.iter().position(|n| n == want).or_else(number).or_else(part).ok_or_else(|| {
        let known: Vec<String> = names.iter().enumerate().map(|(i, n)| format!("\n  {} {n}", i + 1)).collect();
        format!("--midi: no one MIDI input port is `{want}`; {}", if known.is_empty() { "there is none".into() } else { format!("there are:{}", known.concat()) })
    })
}

/// Ports that send to a [`Keyboard`] for as long as this is held.
#[derive(Default)]
pub struct Open {
    pub names: Vec<String>,
    pub rings: Vec<Consumer<Raw>>,
    pub connections: Vec<MidiInputConnection<()>>,
}

/// Listen to the port that is `want`, or to every one there is now.
pub fn open(want: Option<&str>, counts: &Arc<Counts>) -> Result<Open, String> {
    let names = names()?;
    let which: Vec<usize> = match want {
        Some(want) => vec![pick(&names, want)?],
        None => (0..names.len()).collect(),
    };
    let mut open = Open::default();
    for i in which {
        let client = client()?;
        // Ports are found by their place, and a device may go in between.
        let ports = client.ports();
        let Some(port) = ports.get(i).filter(|p| client.port_name(p).ok().as_ref() == names.get(i)) else { continue };
        let (mut to, ring) = Port::new(counts);
        match client.connect(port, "fugue-play", move |micros, bytes, ()| to.take(stamp(micros), now(), bytes), ()) {
            Ok(connection) => {
                open.names.push(names[i].clone());
                open.rings.push(ring);
                open.connections.push(connection);
            }
            Err(e) if want.is_some() => return Err(format!("--midi: `{}` cannot be opened: {e}", names[i])),
            Err(e) => eprintln!("warning: --midi: `{}` cannot be opened: {e}", names[i]),
        }
    }
    match want {
        Some(want) if open.names.is_empty() => Err(format!("--midi: the port `{want}` has gone")),
        _ => Ok(open),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fugue_midi::Control;
    use fugue_eval::arrangement::build_arrangement_from_module;

    const GATE: &str = "process hat(trig) { out = trig }\nprocess v(note, gate, trig) voices 8 {\n cut = param.lin(0, 1) 0\n out = gate + cut * 0\n}\nv -> out";
    /// A knob from 0 to 1, one with another range, one with a logarithmic curve and one of whole numbers.
    const KNOBS: &str = "process v(note, gate) {\n a = param.lin(0, 1) 0.5\n b = param.lin(200, 1000) 400\n c = param.log(100, 10000) 1000\n d = param.step(0, 4) 2\n out = gate * (a + b + c + d)\n}\nv -> out";
    const MS: u64 = 1_000_000;
    /// 480 samples.
    const BLOCK: u64 = 10 * MS;
    /// When the first block is heard; the callback is a block and 1 ms before that, as on a Mac.
    const T: u64 = 5_000 * MS;
    const LEAD: u64 = 11 * MS;

    fn engine(src: &str) -> ArrangementEngine {
        build_arrangement_from_module(&fugue_compiler::compile_to_module(src).unwrap(), 48_000.0).unwrap()
    }

    struct Rig {
        engine: ArrangementEngine,
        keyboard: Keyboard,
        choice: Choice,
        ports: Vec<Port>,
        counts: Arc<Counts>,
        blocks: u64,
    }

    impl Rig {
        fn new(ports: usize) -> Self {
            let (mut engine, counts) = (engine(GATE), Arc::new(Counts::default()));
            let (ports, rings) = (0..ports).map(|_| Port::new(&counts)).unzip();
            let mut choice = Choice::new(None);
            let map = choice.map(&engine);
            assert!(choice.said.is_ok());
            Self { keyboard: Keyboard::new(rings, map, &mut engine, Arc::clone(&counts)), choice, engine, ports, counts, blocks: 0 }
        }

        fn block(&mut self) -> Vec<f32> {
            self.block_heard(LEAD)
        }

        /// A block that is asked for `lead` before it is heard.
        fn block_heard(&mut self, lead: u64) -> Vec<f32> {
            let mut out = vec![0.0; 480];
            let now = T + self.blocks * BLOCK - LEAD;
            self.keyboard.begin(480, now.wrapping_add(lead), now);
            // Two passes, as for a device whose block is longer than an engine's.
            for part in out.chunks_mut(240) {
                self.keyboard.play(&mut self.engine, 240);
                self.engine.step_block(part);
            }
            self.blocks += 1;
            out
        }

        /// What the watcher and then the audio thread do at a save.
        fn save(&mut self, src: &str) {
            let engine = engine(src);
            let map = self.choice.map(&engine);
            self.swap(engine, map);
        }

        fn swap(&mut self, engine: ArrangementEngine, map: Map) {
            let plan = engine.plan_migration(&self.engine);
            let map = Some(map);
            let ((mut to, mut swaps), (mut drops, _dropped)) = (rtrb::RingBuffer::new(1), rtrb::RingBuffer::new(1));
            assert!(to.push(crate::swap::Swap { engine, plan, map }).is_ok());
            assert!(crate::swap::commit_swap(&mut self.engine, &mut swaps, &mut drops, Some(&mut self.keyboard)));
        }

        fn blocks(&mut self, n: usize) -> Vec<f32> {
            (0..n).flat_map(|_| self.block()).collect()
        }
    }

    /// The latency is a block, the lead and the margin, here 22.5 ms, and every message is that much after its time to
    /// the sample, whichever block it is in and whenever it came.
    #[test]
    fn a_message_is_a_fixed_time_later_on_its_sample() {
        let mut rig = Rig::new(2);
        rig.block();
        for (port, at, bytes) in [(0, 3 * MS, [0x90, 60, 127]), (1, 3 * MS + 500_000, [0x91, 60, 127]), (0, 7 * MS, [0x80, 60, 0]), (1, 9 * MS, [0x81, 60, 0])] {
            rig.ports[port].take(T + at, T + at, &bytes);
        }
        let out = rig.blocks(5);
        let edges: Vec<(usize, f32)> = (1..out.len()).filter(|&i| out[i] != out[i - 1]).map(|i| (i + 480, out[i])).collect();
        // 25.5, 26, 29.5 and 31.5 ms.
        assert_eq!(edges, [(1224, 1.0), (1248, 2.0), (1416, 1.0), (1512, 0.0)]);
        let s = rig.counts.summary();
        assert_eq!((s.latency_ms, s.messages, s.lost, s.ahead, s.off_time), (22.5, 4, 0, 0, 0));
        assert_eq!(s.clock, [(0, T), (2400, T + 5 * BLOCK)]);
    }

    /// One that is too late plays at once and is counted.
    #[test]
    fn a_late_message_is_played_at_once_and_counted() {
        let mut rig = Rig::new(1);
        rig.blocks(9);
        rig.ports[0].take(T, T, &[0x90, 60, 127]);
        assert_eq!(rig.block()[0], 1.0);
        assert_eq!(rig.counts.summary().off_time, 1);
    }

    /// A full ring drops the newest, and no key hangs, though the ways up of all of them were
    /// dropped and nothing comes after. What comes once there is room plays again.
    #[test]
    fn where_messages_are_dropped_every_key_is_let_go() {
        let mut rig = Rig::new(1);
        rig.block();
        let port = &mut rig.ports[0];
        port.take(T, T, &[0xB0, 64, 127]);
        for i in 0..RING - 2 {
            port.take(T, T, &[0x90, 60 + (i % 4) as u8, 127]);
        }
        for key in 60..64 {
            port.take(T, T, &[0x80, key, 0]);
        }
        port.take(T, T, &[0xB0, 64, 0]);
        let out = rig.blocks(10);
        assert!(out.contains(&4.0), "the keys sound");
        assert_eq!(out.last(), Some(&0.0), "and no longer");
        let s = rig.counts.summary();
        assert_eq!((s.messages, s.lost), (RING as u64 + 4, 5));
        rig.ports[0].take(T + 100 * MS, T + 100 * MS, &[0x90, 60, 127]);
        assert_eq!(rig.blocks(4).last(), Some(&1.0));
    }

    /// One stamped for later than it came is played as if stamped when it came, however far off that is, and holds nothing back.
    #[test]
    fn a_stamp_ahead_of_its_message_is_when_it_came() {
        for ahead in [MS, 1900 * MS, u64::MAX - 2 * T] {
            let mut rig = Rig::new(1);
            rig.block();
            rig.ports[0].take(T + 3 * MS + ahead, T + 3 * MS, &[0x90, 60, 127]);
            rig.ports[0].take(T + 7 * MS, T + 7 * MS, &[0x80, 60, 0]);
            let out = rig.blocks(5);
            // 25.5 and 29.5 ms, as of any.
            assert_eq!((1..out.len()).filter(|&i| out[i] != out[i - 1]).map(|i| i + 480).collect::<Vec<_>>(), [1224, 1416], "{ahead} ns ahead");
            assert_eq!(rig.counts.summary().ahead, 1);
        }
    }

    /// A save that puts a `note` process above the playing one: the keys stay with the one they play, and a key
    /// that is down comes up. As the watcher does it, with no `--midi-to`.
    #[test]
    fn keys_stay_with_their_process_over_a_save() {
        let mut rig = Rig::new(1);
        rig.block();
        rig.ports[0].take(T, T, &[0x90, 60, 127]);
        assert_eq!(rig.blocks(3).last(), Some(&1.0));
        rig.save(&format!("process first(note, gate) {{ out = gate * 0.25 }}\nfirst -> out\n{GATE}"));
        assert_eq!(rig.block(), [1.0; 480]);
        rig.ports[0].take(T + 50 * MS, T + 50 * MS, &[0x80, 60, 0]);
        assert_eq!(rig.blocks(3).last(), Some(&0.0));
        // Its name is gone: what is down is let go, and the keys go to the first there is.
        rig.ports[0].take(T + 80 * MS, T + 80 * MS, &[0x90, 60, 127]);
        assert_eq!(rig.blocks(3).last(), Some(&1.0));
        rig.save(&format!("process first(note, gate) {{ out = gate * 0.25 }}\nfirst -> out\n{}", GATE.replace("process v", "process w").replace("v ->", "w ->")));
        assert_eq!(rig.blocks(2).last(), Some(&0.0));
        rig.ports[0].take(T + 130 * MS, T + 130 * MS, &[0x80, 60, 0]);
        rig.ports[0].take(T + 131 * MS, T + 131 * MS, &[0x90, 62, 127]);
        assert_eq!(rig.blocks(3).last(), Some(&0.25));
    }

    /// The order a port sent is the order played, whatever the stamps: a way up that is stamped before its way down
    /// does not go first.
    #[test]
    fn a_way_up_stamped_before_its_way_down_comes_after_it() {
        for ahead in [0, 5 * MS, 100 * MS, 1900 * MS] {
            let mut rig = Rig::new(1);
            rig.block();
            rig.ports[0].take(T + 10 * MS + ahead, T + 10 * MS, &[0x90, 60, 127]);
            rig.ports[0].take(T + 3 * MS, T + 11 * MS, &[0x80, 60, 0]);
            assert_eq!(rig.blocks(220).last(), Some(&0.0), "{ahead} ns ahead");
        }
    }

    /// So does the mark, for what was dropped was stamped before the way down that is in the ring.
    #[test]
    fn a_mark_stamped_before_a_way_down_comes_after_it() {
        let mut rig = Rig::new(1);
        rig.block();
        let port = &mut rig.ports[0];
        port.take(T, T, &[0x90, 60, 127]);
        (0..RING).for_each(|_| port.take(T - 5 * MS, T, &[0xB0, 1, 1]));
        port.take(T - 5 * MS, T, &[0x80, 60, 0]);
        assert_eq!(rig.blocks(30).last(), Some(&0.0));
    }

    /// One odd reading of when a block is heard, the first or a later one, does not stay in the latency; a device that
    /// asks further ahead from then on does.
    #[test]
    fn an_odd_reading_of_the_clock_does_not_stay() {
        for odd in [0, 5] {
            let mut rig = Rig::new(1);
            for n in 0..20 {
                rig.block_heard(if n == odd { 400 * MS } else { LEAD });
            }
            assert_eq!(rig.counts.summary().latency_ms, 22.5, "block {odd}");
            (0..20).for_each(|_| _ = rig.block_heard(LEAD + 30 * MS));
            assert_eq!(rig.counts.summary().latency_ms, 52.5);
        }
    }

    /// A device that asks further ahead by less than the margin is followed too, and the margin stays whole.
    #[test]
    fn a_rise_within_the_margin_raises_the_latency() {
        let mut rig = Rig::new(1);
        rig.blocks(9);
        assert_eq!(rig.counts.summary().latency_ms, 22.5);
        (0..9).for_each(|_| _ = rig.block_heard(LEAD + MS));
        assert_eq!(rig.counts.summary().latency_ms, 23.5);
    }

    /// A clock that says nothing of now is not used: the keys still sound, and the latency stays in reason.
    #[test]
    fn a_time_out_of_reason_is_taken_as_now() {
        for lead in [0_u64.wrapping_sub(T), 3600 * 1000 * MS] {
            let mut rig = Rig::new(1);
            rig.block_heard(lead);
            rig.ports[0].take(T, T, &[0x90, 60, 127]);
            assert_eq!((0..5).flat_map(|_| rig.block_heard(lead)).last(), Some(1.0));
            assert_eq!(rig.counts.summary().latency_ms, 11.5);
        }
    }

    /// More than a pass may take waits for the next, and the order holds: the way up of a key comes last.
    #[test]
    fn a_burst_is_played_over_several_passes_in_its_order() {
        let mut rig = Rig::new(1);
        rig.blocks(3);
        let port = &mut rig.ports[0];
        port.take(T, T, &[0x90, 60, 127]);
        (1..299).for_each(|n| port.take(T, T, &[0xB0, 0, (n % 128) as u8]));
        port.take(T, T, &[0x80, 60, 0]);
        // 120 of the 300 in each pass of 240 samples.
        let mut waiting = vec![];
        let out: Vec<f32> = (0..2).flat_map(|_| {
            let out = rig.block();
            waiting.push(RING - rig.ports[0].tx.slots());
            out
        }).collect();
        assert_eq!(waiting, [60, 0]);
        assert_eq!(out.iter().position(|&x| x == 0.0), Some(480), "the key is up in the third pass");
        assert_eq!(rig.counts.summary().off_time, 300);
    }

    /// How long a full ring takes, for [`SAMPLES_EACH`]: `cargo test --release -p fugue-host --lib what_a_burst -- --ignored --nocapture`
    #[test]
    #[ignore = "prints a time"]
    fn what_a_burst_costs() {
        let pool = "process v(note, gate, trig, vel) voices 64 {\n cut = param.log(100Hz, 8kHz) 2kHz |> smooth(20ms)\n out = (saw(note) |> lpf(cut, 0.7)) * adsr(1ms, 5ms, 0.5, 20ms, gate, trig) * vel\n}\nv -> out";
        type Of = fn(u8) -> [u8; 3];
        let kinds: [(&str, Of); 4] = [
            ("keys down", |n| [0x90 | (n % 16), n % 127, 100]),
            ("a controller", |n| [0xB0, 0, n % 128]),
            ("the pedal and a key", |n| [[0xB0, 64, 127], [0x90, n % 127, 99], [0x80, n % 127, 0], [0xB0, 64, 0]][usize::from(n % 4)]),
            ("marks", |_| [0; 3]),
        ];
        for (src, (kind, of)) in [pool, GATE].into_iter().flat_map(|src| kinds.map(|kind| (src, kind))) {
            let worst = (0..40).map(|_| {
                let (mut rig, mut out) = (Rig::new(1), [0.0; 128]);
                let mut old = std::mem::replace(&mut rig.engine, engine(src));
                let map = Choice::new(None).map(&rig.engine);
                rig.keyboard.rebuilt(&mut old, &mut rig.engine, map);
                (0..300).for_each(|_| rig.engine.step_block(&mut out));
                rig.keyboard.begin(128, T, T - LEAD);
                for n in 0..RING {
                    let len = if kind == "marks" { 0 } else { 3 };
                    assert!(rig.ports[0].tx.push(Raw { at: 0, len, bytes: of(n as u8) }).is_ok());
                }
                let began = std::time::Instant::now();
                for _ in 0..RING * SAMPLES_EACH / 128 {
                    rig.keyboard.play(&mut rig.engine, 128);
                }
                began.elapsed().as_secs_f64() * 1e6 / RING as f64
            });
            eprintln!("{kind}, {}: {:.2} µs each, the worst of 40 runs", if src == GATE { "a bare gate" } else { "64 voices" }, worst.fold(0.0, f64::max));
        }
    }

    /// What is no channel message, or more than one, takes no place.
    #[test]
    fn other_messages_are_left_out() {
        let mut rig = Rig::new(1);
        for bytes in [&[][..], &[0xF8], &[0xF0, 1, 2, 0xF7], &[60, 127], &[0xF2, 0, 0], &[0x90, 60, 127, 0x80]] {
            rig.ports[0].take(0, 0, bytes);
        }
        assert_eq!(rig.counts.summary().messages, 0);
    }

    /// The first process that takes `note`, not the first of all; its own knobs, in their order; and what is said of it.
    #[test]
    fn the_keys_and_the_controllers_of_a_file() {
        let src = "process hat(trig) {\n a = param.lin(0, 1) 0\n out = trig * a\n}\nprocess v(note, gate) {\n b = param.lin(0, 1) 0\n c = param.lin(0, 1) 0\n out = gate * b * c\n}\n\"0 1\" -> v.b\nv -> out";
        let engine = engine(src);
        let (m, said) = map(&engine, None);
        assert_eq!(m, Map::simple(Some(1), 1..3, [0]));
        assert_eq!(
            said.unwrap(),
            "midi: the keys play `v`, and the knobs of the device, in the order you first turn them, turn `v.b` (the score has it), `v.c`; on channel 10, keys from 36 up strike `hat`"
        );
        assert_eq!(map(&engine, Some("hat")).0, Map::simple(Some(0), 0..1, [0]));
        let (m, said) = map(&engine, Some("nobody"));
        assert_eq!(m, Map::simple(None, [], [0]));
        assert!(said.unwrap_err().starts_with("--midi-to: the patch has no process `nobody` with a `gate` or a `trig`"));
    }

    /// Pads and knobs over a save: the drums by their new places, though no process takes `note`, and a knob touched
    /// before keeps its place in the order.
    #[test]
    fn pads_and_knobs_go_on_over_a_save() {
        let mut rig = Rig::new(1);
        rig.block();
        let send = |rig: &mut Rig, bytes: &[u8]| { let t = T + (rig.blocks - 1) * BLOCK; rig.ports[0].take(t, t, bytes) };
        send(&mut rig, &[0xB0, 105, 127]);
        send(&mut rig, &[0xB0, 21, 64]);
        rig.blocks(3);
        let slot = rig.engine.manifest().knobs[0].slot;
        assert_eq!(rig.engine.tap()[slot], f64::from(64.0_f32 / 127.0));
        rig.save("process low(gate) { out = gate * 0.5 }\nprocess high(trig) { out = trig * 0.25 }\nlow -> out\nhigh -> out");
        assert!(rig.choice.said.is_err());
        send(&mut rig, &[0x99, 37, 127]);
        assert_eq!(rig.blocks(3).iter().sum::<f32>(), 0.25, "one strike of the second drum");
        send(&mut rig, &[0x90, 37, 127]);
        assert_eq!(rig.blocks(3).iter().sum::<f32>(), 0.0, "a key that has no process");
        send(&mut rig, &[0x99, 36, 127]);
        assert_eq!(rig.blocks(3).last(), Some(&0.5));
        rig.save(&GATE.replace(" cut =", " new = param.lin(0, 1) 0.25\n cut ="));
        send(&mut rig, &[0xB0, 21, 127]);
        rig.blocks(3);
        let slots: Vec<usize> = rig.engine.manifest().knobs.iter().map(|k| k.slot).collect();
        assert_eq!(slots.iter().map(|&s| rig.engine.tap()[s]).collect::<Vec<_>>(), [1.0, 0.0]);
    }

    /// `src` with an encoder, controller 9 in two's complement, on each of its knobs.
    fn encoders(src: &str) -> Rig {
        let mut rig = Rig::new(1);
        rig.engine = engine(src);
        let map = on_encoders(&rig.engine);
        rig.keyboard = Keyboard::new(std::mem::take(&mut rig.keyboard.ports), map, &mut rig.engine, Arc::clone(&rig.counts));
        rig.block();
        rig
    }

    fn on_encoders(engine: &ArrangementEngine) -> Map {
        let mut map = Map::default();
        for (row, knob) in map.controls.iter_mut().zip(0..engine.manifest().knobs.len() as u16) {
            *row = Some(Control { channel: None, number: 9, knob, from: 0.0, to: 1.0, mode: Mode::TwosComplement });
        }
        map
    }

    /// A tenth of an encoder's step apart at most, in each knob's own units.
    fn near(at: &[f64], want: &[f64; 4]) {
        let step = [1.0 / 127.0, 800.0 / 127.0, want[2] * (math::pow64(100.0, 1.0 / 127.0) - 1.0), 0.0];
        assert!(at.len() == 4 && at.iter().zip(want).zip(step).all(|((at, want), step)| (at - want).abs() <= step / 10.0), "{at:?}, not {want:?}");
    }

    /// Where the knobs are after `steps` of the encoder.
    fn turned(rig: &mut Rig, steps: u8) -> Vec<f64> {
        let t = T + (rig.blocks - 1) * BLOCK;
        rig.ports[0].take(t, t, &[0xB0, 9, steps]);
        rig.blocks(3);
        let slots: Vec<usize> = rig.engine.manifest().knobs.iter().map(|k| k.slot).collect();
        slots.iter().map(|&s| rig.engine.tap()[s]).collect()
    }

    /// An encoder's first step goes on from where the patch starts the knob.
    #[test]
    fn an_encoder_starts_from_where_its_knob_is() {
        let mut rig = encoders(KNOBS);
        let at = turned(&mut rig, 1);
        let step = |x: f64| x + 1.0 / 127.0;
        near(&at, &[step(0.5), 200.0 + 800.0 * step(0.25), 100.0 * math::pow64(100.0, step(0.5)), 2.0]);
    }

    /// Over a save an encoder goes on from its place, also one between two whole numbers of its knob. Where the save moves a
    /// knob, by another start or another range, it goes on from there.
    #[test]
    fn an_encoder_goes_on_over_a_save() {
        let mut rig = encoders(KNOBS);
        // Of the last knob's 127 steps 32 are a whole number: half of one is at 80.
        turned(&mut rig, 10);
        let save = |rig: &mut Rig, src: &str| { let engine = engine(src); let map = on_encoders(&engine); rig.swap(engine, map) };
        save(&mut rig, &KNOBS.replace("gate * (", "gate * 0.5 * ("));
        let at = |x: f64, steps: f64| x + steps / 127.0;
        near(&turned(&mut rig, 10), &[at(0.5, 20.0), 200.0 + 800.0 * at(0.25, 20.0), 100.0 * math::pow64(100.0, at(0.5, 20.0)), 3.0]);
        save(&mut rig, &KNOBS.replace("0.5\n", "0.25\n").replace("(200, 1000)", "(200, 1800)").replace("2\n", "1\n"));
        near(&turned(&mut rig, 1), &[at(0.25, 1.0), 200.0 + 1600.0 * (at(0.25, 20.0) / 2.0 + 1.0 / 127.0), 100.0 * math::pow64(100.0, at(0.5, 21.0)), 1.0]);
    }

    #[test]
    fn a_port_goes_by_name_number_or_part() {
        let names = ["Midi Fighter Twister", "Keystep 37", "Keystep Pro", "2"].map(String::from);
        let got = |want| pick(&names, want).ok();
        assert_eq!([got("Keystep 37"), got("1"), got("2"), got("fighter"), got("keystep"), got("9"), got("0")], [Some(1), Some(0), Some(3), Some(0), None, None, None]);
        assert!(pick(&names, "keystep").unwrap_err().contains("\n  2 Keystep 37\n"));
    }
}
