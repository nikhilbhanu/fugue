//! What is played by hand: keys, bends and knobs, each at its own sample
//! (docs/DESIGN.md §24). A pass ends where the next of them lands
//! ([`ArrangementEngine::step_block_live`]), as one ends at [`super::Host::block`], so
//! each is taken between two passes, and the size of the host's blocks does not show.

use alloc::vec::Vec;
use fugue_midi::{Event, Timed};

use super::{ArrangementEngine, PolyRuntime, VoiceSlot};
use fugue_module::ParamError;
use crate::math;
use crate::mem::{Full, filled, reserve};

/// How many events wait for their sample at most. A pedal that lifts lets go of 128 keys at most.
pub const DUE: usize = 128;
/// How many keys are held at most, over all processes: as many as the largest pool has voices.
pub const HELD: usize = 64;
/// How long a bend takes from one value of the wheel to the next: no less than a wheel leaves
/// between two, or the pitch stops at each.
const BEND_SECONDS: f32 = 0.01;

/// How long the line is that a hand-turned knob takes from one value to the next: as long as since
/// the value before, within these. Shorter, and it stands still at each of a controller's steps;
/// longer, and it lags.
const LINE_SECONDS: (f32, f32) = (0.01, 0.02);

/// The furthest a bend goes, each way, in semitones: MIDI can say no more than 127.99.
const BEND_MOST: f32 = 128.0;
/// How long what is cut off takes to be silent. A sine of 440 Hz that stops on one sample clicks at −7 dBc, and
/// one that takes this long at −64: the loudest thing over 2 kHz against the tone's peak
/// (`the_fade_takes_the_click_off_a_stop` in `tests/live_events.rs`).
const CUT_SECONDS: f32 = 0.003;

pub(super) fn cut_samples(sample_rate: f32) -> u32 {
    ((CUT_SECONDS * sample_rate) as u32).max(1)
}

/// A key that is down.
#[derive(Clone, Copy)]
pub(crate) struct Held {
    voice: u16,
    /// Its channel and its number.
    key: (u8, u8),
    vel: f32,
}

/// The keys that are down, whose they are, and what is still to come. Both lists are reserved
/// at the build and never grow (N4).
#[derive(Default)]
pub(super) struct Keys {
    /// The voice that [`ArrangementEngine::note_on`] plays, and whether its pattern is silent
    /// also while no key is down.
    pub armed: Option<usize>,
    pub only: bool,
    /// The one struck last is the last.
    held: Vec<Held>,
    /// In the order they take effect; `at` counts from the next sample to be played.
    due: Vec<Timed>,
    /// Takes what lands on the next sample. The first [`ArrangementEngine::schedule`] sets it, and
    /// nothing else names the code, so a program that never calls that is linked without it.
    take: Option<fn(&mut ArrangementEngine)>,
    /// On which sample each knob was last turned to another value.
    turned: Vec<u64>,
}

impl Keys {
    pub fn new(knobs: usize) -> Result<Self, Full> {
        Ok(Self { held: reserve(HELD)?, due: reserve(DUE)?, turned: filled(0, knobs)?, ..Self::default() })
    }

    /// Whether voice `i` is the keyboard's, so that its pattern does not play.
    pub fn have(&self, i: usize) -> bool {
        self.held.iter().any(|h| usize::from(h.voice) == i) || self.only && self.armed == Some(i)
    }

    /// Let go of the keys that `are`. Whether any was down.
    fn let_go(&mut self, are: impl Fn(&Held) -> bool) -> bool {
        let before = self.held.len();
        self.held.retain(|h| !are(h));
        self.held.len() < before
    }

    /// In how many samples the next event lands.
    pub fn next(&self) -> usize {
        self.due.first().map_or(usize::MAX, |e| usize::try_from(e.at).unwrap_or(usize::MAX))
    }

    pub fn passed(&mut self, frames: usize) {
        self.due.iter_mut().for_each(|e| e.at = e.at.saturating_sub(frames as u64));
    }

    /// Go on from `old`: its voices and knobs by the numbers they have here, if they are here,
    /// and `ahead` samples it has played already. What was sent here goes: until now `old` had
    /// the keyboard, and was sent the same or what counts. So neither list grows (N4).
    #[cfg(feature = "hot-swap")]
    pub fn carry(&mut self, old: &Keys, ahead: u64, voice: impl Fn(u16) -> Option<u16>, knob: impl Fn(u16) -> Option<u16>) {
        self.armed = old.armed.and_then(|i| voice(i as u16)).map(usize::from);
        self.only = old.only && self.armed.is_some();
        self.take = old.take;
        self.held.clear();
        self.due.clear();
        let (held, due) = (self.held.capacity(), self.due.capacity());
        self.held.extend(old.held.iter().filter_map(|h| Some(Held { voice: voice(h.voice)?, ..*h })).take(held));
        self.due.extend(old.due.iter().filter_map(|&(mut e)| {
            e.at = e.at.saturating_add(ahead);
            match &mut e.event {
                Event::Knob { knob: i, .. } => *i = knob(*i)?,
                Event::KeyDown { process, .. }
                | Event::KeyUp { process, .. }
                | Event::Bend { process, .. }
                | Event::Pedal { process, .. }
                | Event::Silence { process, .. } => *process = voice(*process)?,
            }
            Some(e)
        }).take(due));
    }
}

/// The pitch of a key that is bent.
fn hz(key: u8, semitones: f32) -> f32 {
    fugue_stdlib::midi::pitch_to_hz(key) * math::pow(2.0, semitones / 12.0)
}

/// Where in its range a knob is at `x` of its travel, 0 to 1.
pub fn along(log: bool, (lo, hi): (f32, f32), x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let value = if log && lo > 0.0 { lo * math::pow(hi / lo, x) } else { lo + (hi - lo) * x };
    value.max(lo).min(hi)
}

impl ArrangementEngine {
    /// Play `event` on its sample. `now` is the host's clock at the first sample of the block it
    /// is about to ask for, and `event.at` is on that clock too, so a host that counts from the
    /// start of the block says 0. An event for a sample that has been played takes effect on the
    /// first of the block. One for a later block waits. Those for one sample are taken in the
    /// order they came.
    ///
    /// Whether every event is on its sample. It is not if this one came too late, or if so many
    /// wait ([`DUE`]) that the earliest had to make room: none is ever dropped, and none
    /// overtakes another, so that one takes effect at once, ahead of its time.
    ///
    /// For the audio thread: nothing is allocated. What names no process that has a `gate` or a
    /// `trig`, or no knob, does nothing.
    pub fn schedule(&mut self, now: u64, Timed { at, event }: Timed) -> bool {
        self.keys.take = Some(Self::take_all);
        let due = &mut self.keys.due;
        let mut new = Some(Timed { at: at.saturating_sub(now), event });
        let place = due.partition_point(|e| e.at <= at.saturating_sub(now));
        let first = match due.len() < due.capacity() {
            true => None,
            false if place == 0 => new.take(),
            false => Some(due.remove(0)),
        };
        if let Some(new) = new {
            due.insert(place - usize::from(first.is_some()), new);
        }
        if let Some(first) = first {
            self.take(first.event);
        }
        at >= now && first.is_none_or(|e| e.at == 0)
    }

    /// Take what lands on the next sample.
    pub(super) fn take_due(&mut self) {
        if let Some(take) = self.keys.take {
            take(self);
        }
    }

    fn take_all(&mut self) {
        while self.keys.next() == 0 {
            let event = self.keys.due.remove(0).event;
            self.take(event);
        }
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::KeyDown { process, channel, key, strength } if self.is_armable(process.into()) => {
                self.press(Held { voice: process, key: (channel, key), vel: strength });
            }
            Event::KeyUp { process, channel, key } => {
                self.lift(process, (channel, key));
            }
            Event::Bend { process, channel, semitones } if semitones.is_finite() => {
                let semitones = semitones.clamp(-BEND_MOST, BEND_MOST);
                let glide = (BEND_SECONDS * self.sample_rate) as u16;
                let Some(VoiceSlot { poly: Some(poly), engines, note_param_idx: Some(note), .. }) = self.voices.get_mut(usize::from(process)) else { return };
                let Some(bend) = poly.bends.get_mut(usize::from(channel)) else { return };
                *bend = semitones;
                for (i, engine) in engines.iter_mut().enumerate() {
                    if let Some(slot) = poly.pool.of_channel(i, channel) && let Some((_, key)) = slot.key {
                        slot.note = hz(key, semitones);
                        engine.glide(*note, slot.note, glide);
                    }
                }
            }
            Event::Knob { knob, position } if position.is_finite() => {
                let spec = self.tap.manifest.knobs.get(usize::from(knob)).map(|k| &k.spec);
                if let Some((spec, (lo, hi))) = spec.and_then(|s| Some((s, s.range?))) {
                    let value = along(spec.taper == fugue_module::Taper::Log, (lo as f32, hi as f32), position);
                    // One the score drives stays the score's.
                    let _ = self.set_knob(knob.into(), value);
                }
            }
            Event::Silence { process, channel } => {
                self.keys.let_go(|h| (h.voice, h.key.0) == (process, channel));
                self.follow(process.into(), false);
                if let Some(poly) = self.voices.get_mut(usize::from(process)).and_then(|v| v.poly.as_mut()) {
                    poly.pool.cut(channel, cut_samples(self.sample_rate));
                }
            }
            _ => {}
        }
    }

    /// Take a param that is knob `knob` to `value`, by a line in each voice that sounds, so that a
    /// controller's steps are not heard. In one that does not, or has yet to play, it is there at once.
    pub(super) fn turn(&mut self, knob: usize, param: usize, value: f32) -> Result<(), ParamError> {
        let (n, (least, most)) = (self.sample_n, LINE_SECONDS);
        let Some(last) = self.keys.turned.get_mut(knob) else { return Ok(()) };
        let line = (n.saturating_sub(*last) as f32).clamp(least * self.sample_rate, most * self.sample_rate) as u16;
        for v in &mut self.voices {
            for (i, engine) in v.engines.iter_mut().enumerate() {
                let sounds = |p: &PolyRuntime| p.pool.slot(i).busy && p.pool.slot(i).onset_n < n;
                let sounds = engine.has_played() && v.poly.as_ref().is_none_or(sounds);
                if engine.turn(param, value, if sounds { line } else { 1 })? {
                    *last = n;
                }
            }
        }
        Ok(())
    }

    /// A voice's key goes down: a new strike, also of one that is down.
    fn press(&mut self, mut new: Held) {
        new.vel = if new.vel > 0.0 { new.vel.min(1.0) } else { 0.0 };
        self.keys.let_go(|h| (h.voice, h.key) == (new.voice, new.key));
        let held = &mut self.keys.held;
        // The oldest makes room, and is let go.
        let oldest = (held.len() == held.capacity() && !held.is_empty()).then(|| held.remove(0));
        if held.len() < held.capacity() {
            held.push(new);
        }
        if let Some(oldest) = oldest.filter(|h| h.voice != new.voice) {
            self.follow(oldest.voice.into(), false);
        }
        self.follow(new.voice.into(), true);
    }

    /// And up.
    fn lift(&mut self, voice: u16, key: (u8, u8)) {
        if self.keys.let_go(|h| (h.voice, h.key) == (voice, key)) {
            self.follow(voice.into(), false);
        }
    }

    /// Give voice `v`'s pool to the keys held for it, the newest first, as many as it has voices
    /// (docs/DESIGN.md §13, Decision 2). A key that lost its voice to a newer one and has it back
    /// was struck long ago: only `struck`, the newest of all, is a strike.
    pub(super) fn follow(&mut self, v: usize, struck: bool) {
        let (n, now) = (self.sample_n, self.sample_n as f64 * self.cycle_per_sample);
        let Some(poly) = self.voices.get_mut(v).and_then(|v| v.poly.as_mut()) else { return };
        let keys = self.keys.held.iter().rev().filter(|h| usize::from(h.voice) == v).take(poly.pool.len());
        for i in 0..poly.pool.len() {
            if poly.pool.slot(i).held().is_some_and(|key| !keys.clone().any(|h| h.key == key)) {
                poly.pool.release(i, now, n);
            }
        }
        if keys.clone().next().is_none() {
            poly.lifted = poly.lifted.max(now);
        }
        for (i, h) in keys.enumerate() {
            let bend = poly.bends.get(usize::from(h.key.0)).copied().unwrap_or(0.0);
            poly.pool.hold(h.key, hz(h.key.1, bend), (struck && i == 0).then_some(h.vel), now, n);
        }
    }

    // ── The armed voice ─────────────────────────────────────────────────────

    /// Arm voice `i`, the one [`Self::note_on`] plays, or `None` to disarm. Its pattern
    /// is silent while a key is down, and with `midi_only` also while none is. Arming one voice
    /// disarms any other, and an index out of range or not [armable](Self::is_armable) disarms.
    /// The keys of the voice armed before are let go.
    ///
    /// The *current* arm once more (same voice, same mode) changes nothing: the page
    /// sends it after every hot swap, right after [`Self::apply_migration`] carried the
    /// held keys across.
    pub fn arm(&mut self, voice: Option<usize>, midi_only: bool) {
        let target = voice.filter(|&i| self.is_armable(i));
        let only = target.is_some() && midi_only;
        if (target, only) == (self.keys.armed, self.keys.only) {
            return;
        }
        self.all_notes_off();
        (self.keys.armed, self.keys.only) = (target, only);
    }

    /// Whether voice `i` can take the keyboard: it declares at least one Bool
    /// event port. A melodic voice takes `gate` (held while a key is down); a
    /// drum voice takes `trig` alone and is armable too, keys firing its
    /// impulse.
    pub fn is_armable(&self, i: usize) -> bool {
        self.voices.get(i).is_some_and(|v| v.gate_param_idx.is_some() || v.trig_param_idx.is_some())
    }

    /// Strike a key of the armed voice, on channel 0, at full strength.
    pub fn note_on(&mut self, pitch: u8) {
        self.note_on_vel(pitch, 1.0);
    }

    /// [`Self::note_on`] with how hard the key was struck, 0 to 1, for a voice that
    /// takes `vel`. What is outside is held to the nearer end, and a NaN is 0.
    ///
    /// This and the two below take effect on the first sample of the next block, after what is
    /// scheduled for it so far.
    pub fn note_on_vel(&mut self, pitch: u8, vel: f32) {
        self.take_due();
        if let Some(armed) = self.keys.armed {
            self.press(Held { voice: armed as u16, key: (0, pitch), vel });
        }
    }

    /// Let a key of the armed voice go. After the last, its pattern goes on, in time:
    /// the transport never stopped.
    pub fn note_off(&mut self, pitch: u8) {
        self.take_due();
        if let Some(armed) = self.keys.armed {
            self.lift(armed as u16, (0, pitch));
        }
    }

    /// Let go of every key of the armed voice.
    pub fn all_notes_off(&mut self) {
        self.take_due();
        if let Some(armed) = self.keys.armed && self.keys.let_go(|h| usize::from(h.voice) == armed) {
            self.follow(armed, false);
        }
    }
}

/// What the two lists take ([`crate::footprint`]).
pub(crate) const BYTES: usize = DUE * size_of::<Timed>() + HELD * size_of::<Held>();
