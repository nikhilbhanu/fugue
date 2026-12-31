//! A loaded patch: its engine, which is the audio callback's, and what the rest of the
//! host leaves for the callback to read.

use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::ffi::c_char;
use core::slice;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

use fugue_eval::BuildError;
use fugue_eval::arrangement::{ArrangementEngine, Host, RouteKind, along, build_arrangement};
use fugue_module::wire::WireError;
use fugue_module::{Module, ParamKind, Taper};
use fugue_kernel::math;
use fugue_midi::{CONTROLS, Control, Keys, Map, Midi, Mode};

use crate::Code;
use crate::text::Text;

/// `fugue_knob_info`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KnobInfo {
    pub name: [c_char; 48],
    pub unit: [c_char; 8],
    pub lo: f32,
    pub hi: f32,
    pub start: f32,
    pub curve: i32,
    pub driven: i32,
}

/// The index of one is that of [`ArrangementEngine::set_knob`].
pub struct Knob {
    pub info: KnobInfo,
    /// The value it was last set to, as bits, and whether the engine has yet to hear of it.
    value: AtomicU32,
    news: AtomicBool,
}

pub struct Patch {
    pub knobs: Vec<Knob>,
    /// Whether any knob has news.
    news: AtomicBool,
    /// A bit a key: down now, and pressed since the last block.
    down: [AtomicU32; 4],
    struck: [AtomicU32; 4],
    /// The level the gate input was last seen at.
    high: AtomicBool,
    /// Whether there is a process for keys.
    has_keys: bool,
    /// Whether a callback is in `audio`.
    playing: AtomicBool,
    audio: UnsafeCell<Audio>,
    #[cfg(test)]
    pub fail: AtomicBool,
}

/// The callback's own.
pub struct Audio {
    engine: ArrangementEngine,
    /// What MIDI has said so far, and what it is for.
    midi: Midi,
    /// The keys the engine has been told are down.
    held: [u32; 4],
    /// One block, interleaved.
    out: Vec<f32>,
    channels: usize,
}

/// The key a gate presses.
const GATE_KEY: u8 = 60;

/// What the call returns, and the reason.
type Refusal = (Code, Text);

fn refused(code: Code, why: impl core::fmt::Display) -> Refusal {
    let text = Text::new();
    text.write(format_args!("{why}"));
    (code, text)
}

/// `text` in an array of C's, cut to what fits with a 0 after it.
fn chars<const N: usize>(text: &str) -> [c_char; N] {
    let mut out = [0; N];
    out[..N - 1].iter_mut().zip(text.bytes()).for_each(|(to, b)| *to = b as c_char);
    out
}

impl Patch {
    // The refusal is its text, in place: a box for it would ask for memory when there is none.
    #[allow(clippy::result_large_err)]
    pub fn build(bytes: &[u8], block: usize) -> Result<Self, Refusal> {
        let module = Module::from_bytes(bytes).map_err(|e| {
            refused(if matches!(e, WireError::Memory) { Code::NoMemory } else { Code::BadPatch }, e)
        })?;
        // The limit is what the allocator has.
        let host = Host { block, memory: usize::MAX, ..Host::default() };
        let mut engine = build_arrangement(&module, host).map_err(|e| {
            refused(if matches!(e, BuildError::Memory { .. }) { Code::NoMemory } else { Code::BadPatch }, e)
        })?;
        drop(module);

        let full = |_| refused(Code::NoMemory, "no memory left for the knobs and one block");
        let manifest = engine.manifest();
        let mut knobs = Vec::new();
        knobs.try_reserve_exact(manifest.knobs.len()).map_err(full)?;
        knobs.extend(manifest.knobs.iter().map(|k| {
            let start = k.spec.default;
            let (lo, hi) = k.spec.range.unwrap_or((start, start));
            let unit = if let ParamKind::Quantity { unit } = &k.spec.kind { unit.as_str() } else { "" };
            let curve = match k.spec.taper {
                Taper::Log if lo > 0.0 => LOG,
                Taper::Step => STEP,
                _ => LINEAR,
            };
            let info = KnobInfo {
                name: chars(&k.address), unit: chars(unit),
                lo: lo as f32, hi: hi as f32, start: start as f32, curve, driven: k.driven.into(),
            };
            Knob { info, value: AtomicU32::new(0), news: AtomicBool::new(false) }
        }));
        // The score's own processes stay the score's.
        let plays = |kind| matches!(kind, RouteKind::Note | RouteKind::Gate | RouteKind::Trig);
        let scored = |voice| manifest.routes.iter().any(|r| r.voice == voice && plays(r.kind));
        let keys = (0..manifest.voices.len()).find(|&i| manifest.voices[i].armable && !scored(i));
        engine.arm(keys, true);

        let mut map = Map::default();
        map.keys[0] = keys.map(|i| Keys { channel: None, first: 0, last: 127, process: i as u16 });

        let channels = engine.output_arity();
        let samples = block.saturating_mul(channels);
        let mut out = Vec::new();
        out.try_reserve_exact(samples).map_err(full)?;
        out.resize(samples, 0.0);
        Ok(Patch {
            knobs,
            news: AtomicBool::new(false),
            down: Default::default(),
            struck: Default::default(),
            high: AtomicBool::new(false),
            has_keys: keys.is_some(),
            playing: AtomicBool::new(false),
            audio: UnsafeCell::new(Audio { engine, midi: Midi::new(map), held: [0; 4], out, channels }),
            #[cfg(test)]
            fail: AtomicBool::new(false),
        })
    }

    /// What a hand may turn.
    fn knob(&self, knob: usize) -> Result<&Knob, Code> {
        let knob = self.knobs.get(knob).ok_or(Code::BadCall)?;
        if knob.info.driven != 0 { Err(Code::Driven) } else { Ok(knob) }
    }

    /// The value is what the knob is then at.
    pub fn set(&self, knob: usize, value: f32) -> Result<f32, Code> {
        let k = self.knob(knob)?;
        if value.is_nan() {
            return Err(Code::BadCall);
        }
        // Not `clamp`, which panics on a range that is none, as a damaged patch may have.
        let value = value.max(k.info.lo).min(k.info.hi);
        let value = if k.info.curve == STEP { math::round(value) } else { value };
        // In this order, and read in the other: news without its value is never seen.
        k.value.store(value.to_bits(), Release);
        k.news.store(true, Release);
        self.news.store(true, Release);
        Ok(value)
    }

    pub fn turn(&self, knob: usize, position: f32) -> Result<f32, Code> {
        let KnobInfo { lo, hi, curve, .. } = self.knob(knob)?.info;
        if position.is_nan() {
            return Err(Code::BadCall);
        }
        self.set(knob, along(curve == LOG, (lo, hi), position))
    }

    pub fn key(&self, key: u8, down: bool) -> Code {
        let (word, bit) = (usize::from(key / 32), 1 << (key % 32));
        if !self.has_keys {
            return Code::NoKeys;
        }
        let Some(keys) = self.down.get(word) else { return Code::BadCall };
        if down {
            keys.fetch_or(bit, AcqRel);
            self.struck[word].fetch_or(bit, AcqRel);
        } else {
            keys.fetch_and(!bit, AcqRel);
        }
        Code::Ok
    }

    pub fn release(&self) -> Code {
        self.down.iter().for_each(|keys| keys.store(0, Release));
        if self.has_keys { Code::Ok } else { Code::NoKeys }
    }

    pub fn gate(&self, high: bool) -> Code {
        if self.high.swap(high, AcqRel) != high {
            return self.key(GATE_KEY, high);
        }
        if self.has_keys { Code::Ok } else { Code::NoKeys }
    }

    /// Do what only the callback may, unless it is under way.
    fn alone(&self, call: impl FnOnce(&mut Audio) -> Code) -> Code {
        if self.playing.swap(true, Acquire) {
            return Code::BadCall;
        }
        // SAFETY: `playing` keeps everyone else out. After a panic it stays set, and nobody
        // comes here again.
        let code = call(unsafe { &mut *self.audio.get() });
        self.playing.store(false, Release);
        code
    }

    /// # Safety
    /// `left`, `right`, and `live` if it is not null, are `frames` long.
    pub unsafe fn process(&self, live: *const f32, left: *mut f32, right: *mut f32, frames: usize) -> Code {
        self.alone(|audio| {
            audio.read(self);
            #[cfg(test)]
            assert!(!self.fail.load(Relaxed), "told to fail");
            // SAFETY: the caller's word.
            unsafe { audio.process(live, left, right, frames) };
            Code::Ok
        })
    }

    pub fn midi(&self, at: u32, bytes: &[u8]) -> Code {
        self.alone(|Audio { engine, midi, .. }| {
            midi.feed(at.into(), bytes, |event| {
                engine.schedule(0, event);
            });
            Code::Ok
        })
    }

    /// Have controller `number` turn `knob`, or nothing.
    pub fn midi_knob(&self, number: u8, knob: Option<usize>) -> Code {
        if let Some(Err(code)) = knob.map(|i| self.knob(i)) {
            return code;
        }
        if number >= 120 {
            return Code::BadCall;
        }
        self.alone(|Audio { midi, .. }| {
            // One row a controller, so there is always one.
            const { assert!(CONTROLS >= 120) };
            let turns = |knob| Control { channel: None, number, knob: knob as u16, from: 0.0, to: 1.0, mode: Mode::Absolute };
            midi.set_control(number.into(), knob.map(turns));
            Code::Ok
        })
    }
}

impl Audio {
    /// # Safety
    /// As [`Patch::process`].
    unsafe fn process(&mut self, live: *const f32, left: *mut f32, right: *mut f32, frames: usize) {
        // Nothing reaches `out`.
        if self.channels == 0 {
            for side in [left, right] {
                // SAFETY: the caller's word.
                unsafe { side.write_bytes(0, frames) };
            }
            return;
        }
        let block = self.out.len() / self.channels;
        for at in (0..frames).step_by(block) {
            let n = block.min(frames - at);
            let out = &mut self.out[..n * self.channels];
            // SAFETY: inside `live`, and done with before an output is written.
            let live = if live.is_null() { &[] } else { unsafe { slice::from_raw_parts(live.add(at), n) } };
            self.engine.step_block_live(live, out);
            let sound = |x: f32| if x.is_finite() { x } else { 0.0 };
            for (i, frame) in out.chunks_exact(self.channels).enumerate() {
                // SAFETY: `at + i` is under `frames`.
                unsafe {
                    left.add(at + i).write(sound(frame[0]));
                    right.add(at + i).write(sound(frame[self.channels - 1]));
                }
            }
        }
    }

    /// Do what was asked for since the last block.
    fn read(&mut self, from: &Patch) {
        if from.news.swap(false, AcqRel) {
            for (i, k) in from.knobs.iter().enumerate() {
                if k.news.swap(false, AcqRel) {
                    // Refused only outside its range, where it is not.
                    let _ = self.engine.set_knob(i, f32::from_bits(k.value.load(Acquire)));
                }
            }
        }
        for word in 0..4 {
            let struck = from.struck[word].swap(0, AcqRel);
            let down = from.down[word].load(Acquire);
            // A key pressed and released within a block is released in the next, so it is heard.
            let up = self.held[word] & !down & !struck;
            keys(word, struck).for_each(|key| self.engine.note_on(key));
            keys(word, up).for_each(|key| self.engine.note_off(key));
            self.held[word] = (self.held[word] | struck) & !up;
        }
    }
}

/// The keys whose bits are set in `bits`.
fn keys(word: usize, bits: u32) -> impl Iterator<Item = u8> {
    (0..32).filter(move |bit| bits >> bit & 1 == 1).map(move |bit| word as u8 * 32 + bit)
}

const LINEAR: i32 = 0;
const LOG: i32 = 1;
const STEP: i32 = 2;
