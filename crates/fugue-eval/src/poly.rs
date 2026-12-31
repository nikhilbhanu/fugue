//! RT-safe polyphonic voice allocation (docs/DESIGN.md §3.4).
//!
//! The pure scheduling core: a bounded, pre-allocated pool of voice slots and a
//! **deterministic** allocator — no `malloc`, no lock, no RNG, no wall-clock, so
//! it is safe on the audio thread (N4 / rtsan) and reproducible
//! (`allocation_is_deterministic_across_identical_histories`).
//! The DSP engines themselves live in the arrangement, index-aligned with this
//! pool; this module owns only *which slot* an onset lands in and *when* a slot
//! returns to the pool. The hot loop reads each slot's `(onset_n, off_n, note,
//! gate_on)` to gate + pitch the matching engine and reports silence back so a
//! finished release frees the slot.
//!
//! Steal policy (§3.4): a fresh onset takes the lowest free slot; if the pool is
//! exhausted it steals the **oldest released** voice (gate already off, just
//! ringing out), and only if none is released the **oldest playing** one. "Oldest"
//! is the smallest onset cycle, ties broken by allocation sequence then slot
//! index — a total order, so the same event stream always yields the same voice
//! assignment.

use alloc::vec::Vec;
use crate::arrangement::{GRID, float_to_cycle};
use fugue_pattern::Cycle;

/// One poly voice's scheduling state. POD; the DSP engine is held alongside in
/// the arrangement at the same index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    /// Stepped: playing, ringing out or idle? `false` = free in the pool.
    pub busy: bool,
    /// Stepped with no note, its gate shut ([`VoicePool::keep_idle`]): the
    /// next strike takes it over.
    pub idle: bool,
    /// Gate currently held on? Goes `false` at `off` while `busy` stays `true`
    /// through the release tail. The "released" set for steal preference.
    pub gate_on: bool,
    /// Absolute cycle of the onset that owns this slot — the steal-age key.
    pub onset: f64,
    /// Whole-span end: the gate is held over `[onset, off)` (§3.1, the note's
    /// real extent drives the release, not a fixed time).
    pub off: f64,
    /// The same window in **absolute sample indices**, resolved once at
    /// allocation. Everything the audio loop does — start stepping, open the
    /// gate, fire the trig, close the gate — keys on these, so a slot's life is
    /// a function of the sample index and never of the host's buffer size
    /// (`fugue-eval/tests/block_exactness.rs`). `off_n == u64::MAX` is a held
    /// live key (`off = +∞`).
    pub onset_n: u64,
    pub off_n: u64,
    /// Pitch (Hz) latched at the onset.
    pub note: f32,
    /// This span still owes its onset trig. `allocate` sets it; the frame loop
    /// fires `{proc}.trig` on `onset_here && strike`; `carry_from` clears it so a
    /// carried (past-begun) span never re-strikes (docs/DESIGN.md §13 P4).
    pub strike: bool,
    /// How many samples in a row the voice's output has been silent, counted from
    /// where its gate shuts. A process with no `gate`, a drum, is counted before that
    /// too. Samples, not blocks, so that a voice is free on the same one at any
    /// block size.
    pub quiet: u32,
    /// What `quiet` was when this note took the slot, and whether it was idle.
    pub rested: u32,
    pub was_idle: bool,
    /// The key that plays it, as its channel and its number, and how hard it was struck.
    /// `None` for a note of the pattern. A voice that is idle again keeps the last.
    pub key: Option<(u8, u8)>,
    pub vel: f32,
    /// Cut off, and in how many samples it is silent. It rings out unheard, and the next strike
    /// is heard again.
    pub cut: Option<u32>,
    /// Monotonic allocation sequence — the deterministic age tiebreak.
    pub seq: u64,
}

impl Slot {
    const FREE: Slot = Slot {
        busy: false,
        idle: false,
        gate_on: false,
        onset: 0.0,
        off: 0.0,
        onset_n: 0,
        off_n: 0,
        note: 0.0,
        strike: false,
        quiet: u32::MAX,
        rested: 0,
        was_idle: false,
        key: None,
        vel: 1.0,
        cut: None,
        seq: 0,
    };

    /// The key that holds it now.
    pub fn held(&self) -> Option<(u8, u8)> {
        self.key.filter(|_| self.off_n == u64::MAX)
    }
}

/// A bounded pre-allocated pool of `n` voice slots.
pub struct VoicePool {
    slots: Vec<Slot>,
    /// Slot 0 sounds also while no note has it ([`VoicePool::keep_idle`]).
    pub(crate) keeps_idle: bool,
    /// Next allocation sequence number. Monotonic, deterministic — never a
    /// clock or RNG (docs/DESIGN.md §3.4).
    next_seq: u64,
}

impl VoicePool {
    /// Pre-allocate `n` free slots (`n ≥ 1`). All capacity is reserved here, off
    /// the audio thread; the audio thread only flips `busy`/`gate_on`.
    pub(crate) fn new(n: usize) -> Result<Self, crate::mem::Full> {
        Ok(Self {
            slots: crate::mem::filled(Slot::FREE, n.max(1))?,
            keeps_idle: false,
            next_seq: 0,
        })
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Carry the live schedule of every slot, its silence count too, plus
    /// the allocation counter from `old`, so a held / ringing chord survives a
    /// hot-swap (docs/DESIGN.md "Hot-swap DSP state migration"). Copies `min`
    /// slots — index-aligned with the carried engine clones — and **never
    /// allocates** (`Slot` is `Copy`; both pools were sized at build), so it is
    /// safe to call on the audio thread at swap-commit. On a `voices N` change
    /// the surplus slots keep their (free) default.
    #[cfg(feature = "hot-swap")]
    pub fn carry_from(&mut self, old: &VoicePool) {
        // A carried span began in the past: clear `strike` so the fade path's
        // re-render of the swap block can't re-strike it (docs/DESIGN.md §13 P4).
        for (to, from) in self.slots.iter_mut().zip(&old.slots) {
            *to = Slot { strike: false, ..*from };
        }
        self.next_seq = old.next_seq;
        // Whether a voice is idle is this score's to say, not the old one's.
        if self.slots.first().is_some_and(|s| !s.busy || s.idle) {
            self.free(0);
        }
    }

    /// Recompute every busy slot's cached `onset_n`/`off_n` under a new tempo
    /// (docs/DESIGN.md §13 P4). The cycle-space `(onset, off)` is the record;
    /// the sample positions are caches `carry_from` copied verbatim in the *old*
    /// tempo, so a tempo-changed hot-swap would otherwise gate at a wrong sample
    /// (halving the tempo halves the tail). The caller gates on a tempo change —
    /// the equal case stays a verbatim copy (idle-swap byte-identity). Alloc-free.
    #[cfg(feature = "hot-swap")]
    pub fn retime(&mut self, cps_new: f64, sample_n: u64) {
        for s in self.slots.iter_mut().filter(|s| s.busy) {
            // A held live key (`off = +∞`) stays open.
            if s.off.is_finite() {
                s.off_n = sample_at(float_to_cycle(s.off), cps_new);
            }
            // Clamp to `sample_n` so rounding skew (transport `.round()` vs the
            // onset rounding) can't push a sounding slot's `onset_n` past
            // `sample_n` and flip it dormant. Safe: `strike` is already false.
            s.onset_n = sample_at(float_to_cycle(s.onset), cps_new).min(sample_n);
        }
    }

    /// Does a busy slot already hold exactly this `(onset, off, note)`
    /// schedule? Used by the hot-swap resume guard: on the worklet's fade
    /// path the outgoing engine has already rendered (and allocated) the
    /// swap block once, so the successor's re-query of the same span must
    /// not re-allocate onsets whose slots it carried. Exact equality is
    /// right — a carried slot's schedule came from the identical pattern
    /// evaluation, so unchanged events are bit-equal and edited ones miss
    /// (and correctly allocate fresh). No alloc; a linear scan of a
    /// build-sized pool (N4/rtsan).
    pub fn carries(&self, onset: f64, off: f64, note: f32) -> bool {
        self.slots
            .iter()
            .any(|s| s.busy && s.onset == onset && s.off == off && s.note == note)
    }

    #[inline]
    pub fn slot(&self, i: usize) -> &Slot {
        self.slots.get(i).unwrap_or(&Slot::FREE)
    }

    /// Iterate the indices of currently-busy slots.
    pub fn busy_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.busy)
            .map(|(i, _)| i)
    }

    /// Allocate a slot for a new onset at `onset` cycle, held until `off`, at
    /// pitch `note`. Returns the chosen slot index, gated on. The slot's prior
    /// occupant (if a steal) is overwritten, its end with it — so in a pool of
    /// one each strike ends the note before it. The hot loop will re-trigger the
    /// engine at that index. Deterministic, and takes no memory: the `Vec`
    /// was sized at `new`.
    pub fn allocate(&mut self, onset: f64, off: f64, onset_n: u64, off_n: u64, note: f32) -> usize {
        let idx = self.pick();
        self.set_slot(idx, onset, off, onset_n, off_n, note);
        idx
    }

    /// Have `key` in the pool from `onset` until it is [released](Self::release), struck as
    /// hard as `strike` says. One that is in it already keeps its slot, and a new strike of it
    /// sounds there, on the state its engine has (docs/DESIGN.md §13, decision 2). One that comes back
    /// when a slot is free again was struck in the past: with no `strike`, the gate opens and
    /// the envelope is not fired.
    pub fn hold(&mut self, key: (u8, u8), note: f32, strike: Option<f32>, onset: f64, onset_n: u64) {
        let place = self.slots.iter().position(|s| s.held() == Some(key));
        if place.is_some() && strike.is_none() {
            return;
        }
        let i = place.unwrap_or_else(|| self.pick());
        self.set_slot(i, onset, f64::INFINITY, onset_n, u64::MAX, note);
        if let Some(s) = self.slots.get_mut(i) {
            (s.key, s.strike, s.vel) = (Some(key), strike.is_some(), strike.unwrap_or(1.0));
        }
    }

    /// Fade what sounds to nothing in `samples`, but for what a key of another channel plays or
    /// played last.
    pub fn cut(&mut self, channel: u8, samples: u32) {
        let mine = |s: &&mut Slot| s.busy && s.cut.is_none() && s.key.is_none_or(|key| key.0 == channel);
        self.slots.iter_mut().filter(mine).for_each(|s| s.cut = Some(samples));
    }

    /// Slot `i`, if a key of `channel` plays it or played it last.
    pub fn of_channel(&mut self, i: usize, channel: u8) -> Option<&mut Slot> {
        self.slots.get_mut(i).filter(|s| s.key.is_some_and(|key| key.0 == channel))
    }

    /// Have one voice sound whether or not a note plays it: slot 0, from sample 0,
    /// with its gate shut and no strike. For a process of one voice, whose
    /// oscillators, filters and delays run on through every rest, and for one that no
    /// pattern plays, a drone or an effect (docs/DESIGN.md §13, decision 1). The next
    /// strike takes that voice over, a key too, and it is idle again once the note has rung out.
    pub fn keep_idle(&mut self) {
        self.keeps_idle = true;
        self.free(0);
    }

    /// Overwrite slot `idx` with a fresh, struck span (`strike` set). The shared
    /// core of `allocate` (after slot choice) and `hold`.
    fn set_slot(&mut self, idx: usize, onset: f64, off: f64, onset_n: u64, off_n: u64, note: f32) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        if let Some(s) = self.slots.get_mut(idx) {
            let (rested, was_idle) = (s.quiet, s.idle);
            *s = Slot { busy: true, idle: false, gate_on: true, onset, off, onset_n, off_n, note, strike: true, quiet: 0, rested, was_idle, seq, ..Slot::FREE };
        }
    }

    /// Pick the slot a new onset should take (§3.4 steal policy):
    /// 1. the lowest-index slot no note has, free or idle, else
    /// 2. the oldest **released** slot (gate off, ringing out), else
    /// 3. the oldest **playing** slot.
    ///
    /// "Oldest" = smallest `(onset, seq, index)` — a total order, so the choice
    /// is a pure function of the allocation history.
    fn pick(&self) -> usize {
        if let Some(i) = self.slots.iter().position(|s| !s.busy || s.idle) {
            return i;
        }
        // Prefer released voices; fall back to all busy voices (= all playing,
        // since none are free or released). Both pick the oldest by the same key.
        // The pool is non-empty (`new` enforces `n.max(1)`) and we reach here
        // only when every slot is busy, so an oldest always exists — but the
        // audio thread must never panic, so fall back to slot 0 rather than
        // `expect` (a `debug_assert` catches a broken invariant in tests).
        match self.oldest(|s| !s.gate_on).or_else(|| self.oldest(|_| true)) {
            Some(i) => i,
            None => {
                debug_assert!(false, "pool is non-empty, so a busy slot exists");
                0
            }
        }
    }

    /// Index of the oldest busy slot satisfying `pred`, by `(onset, seq, index)`.
    fn oldest(&self, pred: impl Fn(&Slot) -> bool) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.busy && pred(s))
            .min_by(|(ai, a), (bi, b)| {
                a.onset
                    .total_cmp(&b.onset)
                    .then(a.seq.cmp(&b.seq))
                    .then(ai.cmp(bi))
            })
            .map(|(i, _)| i)
    }

    /// Slot `i` gave `samples` more.
    pub fn fade(&mut self, i: usize, samples: u32) {
        if let Some(left) = self.slots.get_mut(i).and_then(|s| s.cut.as_mut()) {
            *left = left.saturating_sub(samples);
        }
    }

    /// Slot `i` gave `len` samples with its gate shut, of which the last loud one was at `loud`.
    #[inline]
    pub fn hear(&mut self, i: usize, len: usize, loud: Option<usize>) {
        if let Some(s) = self.slots.get_mut(i) {
            s.quiet = loud.map_or(s.quiet.saturating_add(len as u32), |at| (len - 1 - at) as u32);
        }
    }

    /// Drop the gate on slot `i` (the note's `off` cycle was reached). The slot
    /// stays `busy` through its release tail.
    #[inline]
    pub fn gate_off(&mut self, i: usize) {
        if let Some(s) = self.slots.get_mut(i) {
            // The end of a drum's step says nothing of its sound: count from here.
            s.quiet = if s.gate_on { 0 } else { s.quiet };
            s.gate_on = false;
        }
    }

    /// Release a held live note (poly override): set slot `i`'s
    /// `off` cycle so the arrangement's `[onset, off)` gate drops from `off`
    /// onward. Live notes allocate with `off = +∞` and are released here on
    /// key-up; the hot loop's existing silence-reclaim takes it from
    /// there. The gate counts as shut at once, so that a strike on the same sample
    /// takes this slot before one that still plays.
    #[inline]
    pub fn release(&mut self, i: usize, off: f64, off_n: u64) {
        if let Some(s) = self.slots.get_mut(i) {
            (s.off, s.off_n) = (off, off_n);
        }
        self.gate_off(i);
    }

    /// Return slot `i` to the pool — called once its engine has rung out to
    /// silence (the hot loop's silence detector). The one that is kept idle
    /// sounds on, at the pitch it had.
    #[inline]
    pub fn free(&mut self, i: usize) {
        let idle = i == 0 && self.keeps_idle;
        if let Some(s) = self.slots.get_mut(i) {
            *s = Slot { busy: idle, idle, note: s.note, key: s.key.filter(|_| idle), cut: s.cut.filter(|_| idle), ..Slot::FREE };
        }
    }
}

/// Where the transport stops counting samples: 265 days at 48 kHz.
pub(crate) const TRANSPORT_END: u64 = 1 << 40;

/// The sample the instant `at` (in cycles) falls on: the **largest `n` with
/// `cycle(n) <= at`**, where `cycle(n)` is the same `float_to_cycle` rounding
/// the query span is built from. A note's start and end, a trig, a knob's step
/// and a mask's edge all go through here, so what is written for one instant
/// lands on one sample (docs/DESIGN.md §13 P3).
///
/// Rounded down, not up: an instant inside a block's query span
/// `[cycle(first), cycle(last + 1))` then maps into `[first, last]`, for **any**
/// block size. Rounded up it could be found in one block and belong to the next.
/// A plain `floor(at / cps)` is not enough either: it can disagree with the
/// span's own 1/2²⁴ rounding by a sample at a block's edge.
///
/// An instant past [`TRANSPORT_END`] is never reached: `u64::MAX`.
pub(crate) fn sample_at(at: Cycle, cps: f64) -> u64 {
    // `cycle(n)` stays at `at` up to half a step of the grid past it, many
    // samples at a slow tempo: starting there, the walk below is a step or two.
    let reach = (at.to_f64() + 0.5 / GRID as f64) / cps;
    if reach >= TRANSPORT_END as f64 {
        return u64::MAX;
    }
    let mut n = reach.max(0.0) as i64;
    while float_to_cycle((n + 1) as f64 * cps) <= at {
        n += 1;
    }
    while n > 0 && float_to_cycle(n as f64 * cps) > at {
        n -= 1;
    }
    n as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_lowest_free_index_first() {
        let mut p = VoicePool::new(4).unwrap();
        assert_eq!(p.allocate(0.0, 1.0, (0.0 * 1000.0) as u64, (1.0 * 1000.0) as u64, 110.0), 0);
        assert_eq!(p.allocate(0.1, 1.0, (0.1 * 1000.0) as u64, (1.0 * 1000.0) as u64, 220.0), 1);
        assert_eq!(p.allocate(0.2, 1.0, (0.2 * 1000.0) as u64, (1.0 * 1000.0) as u64, 330.0), 2);
        // Free slot 1; the next onset reuses the lowest free index (1), not 3.
        p.free(1);
        assert_eq!(p.allocate(0.3, 1.0, (0.3 * 1000.0) as u64, (1.0 * 1000.0) as u64, 440.0), 1);
        // Now 3 is the lowest free.
        assert_eq!(p.allocate(0.4, 1.0, (0.4 * 1000.0) as u64, (1.0 * 1000.0) as u64, 550.0), 3);
    }

    #[test]
    fn steals_oldest_released_before_oldest_playing() {
        let mut p = VoicePool::new(3).unwrap();
        let a = p.allocate(0.0, 1.0, (0.0 * 1000.0) as u64, (1.0 * 1000.0) as u64, 1.0); // slot 0, onset 0.0
        let _b = p.allocate(0.1, 1.0, (0.1 * 1000.0) as u64, (1.0 * 1000.0) as u64, 2.0); // slot 1, onset 0.1
        let c = p.allocate(0.2, 1.0, (0.2 * 1000.0) as u64, (1.0 * 1000.0) as u64, 3.0); // slot 2, onset 0.2
        // Release the *newest* (slot c, onset 0.2). It is younger than the
        // playing voices but, being released, must be stolen first.
        p.gate_off(c);
        let stolen = p.allocate(0.3, 1.0, (0.3 * 1000.0) as u64, (1.0 * 1000.0) as u64, 4.0);
        assert_eq!(stolen, c, "a released voice is stolen before any playing one");
        // No released voices now; the oldest *playing* is slot a (onset 0.0).
        let stolen2 = p.allocate(0.4, 1.0, (0.4 * 1000.0) as u64, (1.0 * 1000.0) as u64, 5.0);
        assert_eq!(stolen2, a, "with none released, steal the oldest playing");
    }

    #[test]
    fn steal_age_breaks_ties_by_seq_then_index() {
        // Two voices with the *same* onset cycle (a chord). The earlier
        // allocation (smaller seq) is the older → stolen first.
        let mut p = VoicePool::new(2).unwrap();
        let first = p.allocate(0.5, 1.0, (0.5 * 1000.0) as u64, (1.0 * 1000.0) as u64, 1.0); // seq 0
        let _second = p.allocate(0.5, 1.0, (0.5 * 1000.0) as u64, (1.0 * 1000.0) as u64, 2.0); // seq 1, same onset
        let stolen = p.allocate(0.9, 1.0, (0.9 * 1000.0) as u64, (1.0 * 1000.0) as u64, 3.0);
        assert_eq!(stolen, first, "equal onset → steal the earlier-allocated slot");
    }

    #[test]
    fn allocation_is_deterministic_across_identical_histories() {
        // Same onset stream → same slot assignment, every time.
        let run = || {
            let mut p = VoicePool::new(3).unwrap();
            let onsets = [(0.0, 1.0), (0.1, 1.0), (0.2, 1.0), (0.05, 0.5), (0.3, 1.0)];
            onsets
                .iter()
                .map(|&(on, off)| p.allocate(on, off, (on * 1000.0) as u64, (off * 1000.0) as u64, 100.0))
                .collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn busy_indices_tracks_allocation_and_free() {
        let mut p = VoicePool::new(3).unwrap();
        p.allocate(0.0, 1.0, (0.0 * 1000.0) as u64, (1.0 * 1000.0) as u64, 1.0); // 0
        p.allocate(0.1, 1.0, (0.1 * 1000.0) as u64, (1.0 * 1000.0) as u64, 2.0); // 1
        assert_eq!(p.busy_indices().collect::<Vec<_>>(), vec![0, 1]);
        p.free(0);
        assert_eq!(p.busy_indices().collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn gate_off_keeps_slot_busy_for_the_release_tail() {
        let mut p = VoicePool::new(2).unwrap();
        let i = p.allocate(0.0, 1.0, (0.0 * 1000.0) as u64, (1.0 * 1000.0) as u64, 1.0);
        p.gate_off(i);
        assert!(p.slot(i).busy, "released voice stays busy until it rings out");
        assert!(!p.slot(i).gate_on);
        p.free(i);
        assert!(!p.slot(i).busy);
    }

    #[cfg(feature = "hot-swap")]
    #[test]
    fn allocate_sets_strike_and_carry_clears_it() {
        // A fresh onset owes its trig; a carried span (begun in the past) does
        // not — so re-rendering the swap block over it can't re-fire (P4).
        let mut old = VoicePool::new(1).unwrap();
        old.allocate(0.25, 0.5, 250, 500, 440.0);
        assert!(old.slot(0).strike, "a fresh onset owes its trig");
        let mut new = VoicePool::new(1).unwrap();
        new.carry_from(&old);
        assert!(new.slot(0).busy, "the busy slot carried");
        assert!(!new.slot(0).strike, "a carried span owes no trig");
    }

    #[cfg(feature = "hot-swap")]
    #[test]
    fn retime_rescales_the_sample_window_to_the_new_tempo() {
        // Slot at onset 0.25, off 0.5 cycles, cached in a 1000-spc tempo.
        let mut old = VoicePool::new(1).unwrap();
        old.allocate(0.25, 0.5, 250, 500, 440.0);
        let mut new = VoicePool::new(1).unwrap();
        new.carry_from(&old);
        // Halve the tempo ⇒ 2000 samples/cycle. The cycle-space record is the
        // truth; the sample caches must double.
        new.retime(1.0 / 2000.0, 10_000);
        let s = new.slot(0);
        assert_eq!(s.off_n, 1000, "0.5 cycle * 2000 spc");
        assert_eq!(s.onset_n, 500, "0.25 cycle * 2000 spc");
        assert!(s.onset_n <= 10_000, "clamped at/below sample_n");
        assert!(!s.strike, "retime never re-arms a carried trig");
        // Cycle truth is untouched.
        assert_eq!(s.onset, 0.25);
        assert_eq!(s.off, 0.5);
    }

    #[cfg(feature = "hot-swap")]
    #[test]
    fn retime_clamps_onset_to_sample_n_and_holds_infinite_off() {
        // A held live key (off = +∞) stays open; a sounding slot whose onset
        // rounds past `sample_n` is clamped so it never flips dormant.
        let mut old = VoicePool::new(1).unwrap();
        old.allocate(0.25, f64::INFINITY, 250, u64::MAX, 440.0);
        let mut new = VoicePool::new(1).unwrap();
        new.carry_from(&old);
        new.retime(1.0 / 2000.0, 100); // sample_n well before the onset sample
        let s = new.slot(0);
        assert_eq!(s.off_n, u64::MAX, "an infinite off never closes");
        assert_eq!(s.onset_n, 100, "onset clamped to sample_n");
    }
}
