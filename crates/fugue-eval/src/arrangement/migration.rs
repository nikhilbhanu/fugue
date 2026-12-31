//! Carrying the sound of one engine into its successor across an edit
//! (docs/DESIGN.md "Hot-swap DSP state migration"). Only in a build with the
//! `hot-swap` feature.

use alloc::{collections::BTreeMap, vec::Vec};

use super::{ArrangementEngine, VoiceSlot, tap};
use crate::swap::{Sorted, SwapPlan};
use fugue_module::NodeId;

/// A planned hot-swap DSP-state migration (docs/DESIGN.md "Hot-swap DSP state
/// migration"). Computed outside the audio callback by [`ArrangementEngine::plan_migration`]
/// (which diffs the old and new patches by node identity and **allocates**),
/// applied in it by [`ArrangementEngine::apply_migration`] (which
/// only `mem::swap`s node state — no alloc/clone/drop, N4/rtsan-clean).
pub struct Migration {
    voices: Vec<VoiceMigration>,
    /// The knobs that stay where they are, hand-set or not, as `(voice, param)`
    /// in the old engine and in the new: no route drives them on either side
    /// and their default was not edited (an edited default moves its knob). And
    /// each voice's `vel`, a slot at a time: what rings was struck before the edit.
    held: Vec<[(usize, usize); 2]>,
    signals: Vec<SignalMigration>,
    /// Value-pattern S&H mods matched old→new as `(old_idx, new_idx)` into
    /// the respective `value_mods` — the sample-and-hold `carry` moves across
    /// so a swap during a rest (or a held note's continuation, which is not
    /// an onset) keeps the last value instead of snapping to the 0.0 seed.
    /// This is what keeps any `"…" -> voice.param` modulation continuous
    /// across an edit.
    values: Vec<(usize, usize)>,
    /// Which knob of the old engine each of the new one's is, for one that is still to be turned.
    knobs: Vec<Option<usize>>,
    /// True iff every matched node carries with no node added/removed anywhere
    /// (voices, clones, signal mods) — the all-`matched` "retune" case. The
    /// caller hard-cuts when set (state is continuous, so the cut is click-free)
    /// and keeps a one-block fade otherwise (it masks the unavoidable step).
    /// Also set by a port-width edit, which always hard-cuts (see `plan_migration`).
    pub structural: bool,
}

/// One voice's migration: move state from `old_voice`'s engines into
/// `new_voice`'s, for the pairs of `nodes`, across the poly clones both have.
/// The same pairs apply to every clone — they share one subpatch shape.
struct VoiceMigration {
    old_voice: usize,
    new_voice: usize,
    nodes: Vec<(NodeId, NodeId)>,
    /// `(old, new)` param index of each param a route drives in the new voice:
    /// its smoother carries on from the old value instead of the default.
    driven: Vec<(usize, usize)>,
}

/// One signal mod's migration (LFO phase carry).
struct SignalMigration {
    old_sig: usize,
    new_sig: usize,
    nodes: Vec<(NodeId, NodeId)>,
}

/// Is `new` another library item than `old`? A body of the user's own on
/// either side is an edit (the item written out, say), and carries.
fn is_other_item(old: &VoiceSlot, new: &VoiceSlot) -> bool {
    old.item.is_some() && new.item.is_some() && old.item != new.item
}

/// The nodes of `old` with something to hand to `new`. `structural` goes if not every
/// node carries. `None` if two have one identity: the planner does not guess, so the
/// line starts fresh, under a fade.
fn carried(old: &Sorted, new: &Sorted, structural: &mut bool) -> Option<Vec<(NodeId, NodeId)>> {
    let plan = SwapPlan::diff(old, new);
    *structural &= plan.as_ref().is_some_and(SwapPlan::is_structurally_identical);
    let mut nodes = plan?.matched;
    nodes.retain(|(_, n)| new.0.node(*n).is_some_and(|n| n.op.has_state()));
    Some(nodes)
}

impl ArrangementEngine {
    /// Drop one engine of a voice, for a host that has to be rid of an arrangement on the
    /// audio thread. The number of its nodes, or `None` when all are gone. Nothing but
    /// this may be called on it after.
    pub fn drop_some(&mut self) -> Option<usize> {
        let voice = self.voices.last_mut()?;
        if voice.engines.pop().is_none() {
            self.voices.pop();
        }
        Some(self.voices.last().map_or(0, |v| v.graph.0.nodes.len()))
    }

    /// Plan a DSP-state migration from `old` into `self` (the freshly-built
    /// successor) — docs/DESIGN.md "Hot-swap DSP state migration". Matches voices
    /// by name (as `restore_voice_mix` does), diffs each matched pair's retained
    /// `graph` by node identity (`SwapPlan::diff`), and records the matched node
    /// pairs to move at commit. Outside the audio callback: this allocates (a map of
    /// the knobs, the plan Vecs). [`Self::apply_migration`] consumes the result on
    /// the audio thread without allocating.
    ///
    /// `structural` is set false by anything the all-`matched` hard-cut can't
    /// cover: a voice/signal added or removed, a `voices N` change, a pattern given to or
    /// taken from a drone with `voices N`, a node added
    /// or removed within a matched voice, or an ambiguous (duplicate-identity)
    /// diff. The caller fades in those cases and hard-cuts otherwise.
    ///
    /// A port-width edit (`audio` ↔ `(audio, audio)`, docs/DESIGN.md §17)
    /// overrides that: it is a hard cut, and the re-widened voice carries no
    /// state (its pool, nodes and clock start fresh); other voices carry as usual.
    /// One library item swapped for another under a name is a new voice, which
    /// starts from its own defaults.
    pub fn plan_migration(&self, old: &ArrangementEngine) -> Migration {
        let mut structural = old.voices.len() == self.voices.len()
            && old.signal_mods.len() == self.signal_mods.len();
        let mut rewidened = false;
        let (mut voices, mut struck) = (Vec::new(), Vec::new());
        for (new_voice, vnew) in self.voices.iter().enumerate() {
            let Some((old_voice, vold)) =
                old.voices.iter().enumerate().find(|(_, v)| v.name == vnew.name)
            else {
                structural = false; // a new voice with no old counterpart
                continue;
            };
            if is_other_item(vold, vnew) {
                structural = false;
                continue;
            }
            #[allow(clippy::indexing_slicing, reason = "each has an entry a voice")]
            let (po, pn) = (&old.routing.ports[old_voice], &self.routing.ports[new_voice]);
            if po.len() == pn.len() && po.iter().zip(pn).any(|(a, b)| a.1 != b.1) {
                rewidened = true;
                continue;
            }
            // A drone given a pattern loses the voice that sounds without one.
            let keeps = |v: &VoiceSlot| v.poly.as_ref().map(|p| p.pool.keeps_idle);
            structural &= vold.engines.len() == vnew.engines.len() && keeps(vold) == keeps(vnew);
            let Some(nodes) = carried(&vold.graph, &vnew.graph, &mut structural) else { continue };
            let driven = self.targets_of(new_voice)
                .iter()
                .filter_map(|t| {
                    let name = &vnew.engine().param_specs().get(t.param_idx)?.name;
                    Some((vold.engine().param_index(name)?, t.param_idx))
                })
                .collect();
            struck.extend(vold.vel_param_idx.zip(vnew.vel_param_idx).map(|(o, n)| [(old_voice, o), (new_voice, n)]));
            voices.push(VoiceMigration { old_voice, new_voice, nodes, driven });
        }
        // Signal mods (LFOs into knobs) match by their `(voice name, param
        // name)` target — names, not indices, so the carry survives a voice
        // reorder and can never cross-wire two mods whose indices happen to
        // coincide across the edit.
        let mut signals = Vec::new();
        for (new_sig, snew) in self.signal_mods.iter().enumerate() {
            let key = self.mod_key(snew.voice_idx, snew.param_idx);
            let hit = old.signal_mods.iter().enumerate().find(|(_, s)| {
                key.is_some() && old.mod_key(s.voice_idx, s.param_idx) == key
            });
            let Some((old_sig, sold)) = hit else {
                structural = false;
                continue;
            };
            let Some(nodes) = carried(&sold.graph, &snew.graph, &mut structural) else { continue };
            signals.push(SignalMigration { old_sig, new_sig, nodes });
        }
        // Value-pattern S&H mods: pair by the same name key so `carry` moves
        // across (see `Migration::values`). Unmatched mods are the edit itself
        // — an added/removed param route steps like a const edit, which the
        // worklet's declicker already covers, so this never flips `structural`.
        let mut values = Vec::new();
        for (new_i, vmn) in self.value_mods.iter().enumerate() {
            let key = self.mod_key(vmn.voice_idx, vmn.param_idx);
            let hit = old.value_mods.iter().position(|m| {
                key.is_some() && old.mod_key(m.voice_idx, m.param_idx) == key
            });
            if let Some(old_i) = hit {
                values.push((old_i, new_i));
            }
        }
        let free = |k: &&tap::KnobInfo| !k.driven;
        let was: BTreeMap<_, _> = old.manifest().knobs.iter().filter(free).map(|k| (&k.address, k)).collect();
        let pair = |k: &tap::KnobInfo| {
            let o = was.get(&k.address).filter(|o| o.spec.default == k.spec.default)?;
            (!is_other_item(old.voices.get(o.voice)?, self.voices.get(k.voice)?)).then_some([(o.voice, o.param), (k.voice, k.param)])
        };
        let held = self.manifest().knobs.iter().filter(free).filter_map(pair).chain(struck).collect();
        let knobs = self.manifest().knobs.iter().map(|k| old.manifest().knobs.iter().position(|o| o.address == k.address)).collect();
        Migration { voices, held, signals, knobs, values, structural: structural || rewidened }
    }

    /// What routes write to voice `voice`.
    fn targets_of(&self, voice: usize) -> &[crate::ParamTarget] {
        self.param_target_ranges.get(voice).and_then(|r| self.param_targets.get(r.clone())).unwrap_or_default()
    }

    /// The stable cross-swap identity of a param modulation: `(voice name,
    /// param name)`. Indices renumber when the edit reorders voices or the
    /// manifest; names don't. `None` for an out-of-range index (a mod built
    /// against a voice this engine doesn't have — never constructed today).
    fn mod_key(&self, voice_idx: usize, param_idx: usize) -> Option<(&str, &str)> {
        let v = self.voices.get(voice_idx)?;
        let p = v.engine().param_specs().get(param_idx)?;
        Some((v.name.as_str(), p.name.as_str()))
    }

    /// Apply a [`Migration`] planned by [`Self::plan_migration`]: move matched DSP
    /// node state from `old` into `self`, carry poly pools + held pitches, and
    /// carry LFO phase. **Audio-thread-safe**: every transfer is a
    /// `mem::swap` (node state) or a `Copy`-slice (pool slots) — no alloc, no
    /// clone, no drop (N4/rtsan). `old` is left holding `self`'s prior default
    /// state and must be dropped off-thread by the caller after commit. If `old`
    /// is not the engine the plan was made against, what it lacks is skipped.
    pub fn apply_migration(&mut self, old: &mut ArrangementEngine, plan: &Migration) {
        // A tempo edit's slot-cache retime (§13 P4) belongs here, at the pool-carry
        // commit, where `sample_n` is already restored (restore_transport ran at
        // build). Captured before the per-voice borrow below.
        let cps_new = self.cycle_per_sample;
        let cps_old = old.cycle_per_sample;
        let sample_n = self.sample_n;
        for &[(ov, from_param), (nv, param)] in &plan.held {
            let (Some(from), Some(to)) = (old.voices.get(ov), self.voices.get_mut(nv)) else { continue };
            for (c, e) in to.engines.iter_mut().enumerate() {
                if let Some(from) = from.engines.get(c).or(from.engines.first()) {
                    e.hold_param(param, from, from_param);
                }
            }
        }
        for vm in &plan.voices {
            let (Some(from), Some(to)) = (old.voices.get_mut(vm.old_voice), self.voices.get_mut(vm.new_voice)) else {
                continue;
            };
            // What played goes on, also where the edit took its last send out.
            if let (Some(true), Some(runs)) = (old.routing.runs.get(vm.old_voice), self.routing.runs.get_mut(vm.new_voice)) {
                *runs = true;
            }
            let notes = from.note_param_idx.zip(to.note_param_idx);
            // Per clone, per matched node: swap the persistent state across.
            for (from, to) in from.engines.iter_mut().zip(&mut to.engines) {
                // The sample clock: an LFO stage the edit adds takes its first
                // phase from it. One that carries has its phase in its state.
                to.carry_sample_clock(from);
                for &(old_id, new_id) in &vm.nodes {
                    from.move_node_state(old_id, to, new_id);
                }
                for &(old_param, new_param) in &vm.driven {
                    to.carry_param(new_param, from, old_param);
                }
                // The pitch was written once, at the strike, and is no node's state.
                if let Some((old_note, note)) = notes {
                    to.take_param(note, from, old_note);
                }
            }
            // Poly: carry the live pool schedule + silence tracking so a held /
            // ringing chord survives.
            let (Some(old_poly), Some(new_poly)) = (&from.poly, &mut to.poly) else { continue };
            new_poly.pool.carry_from(&old_poly.pool);
            (new_poly.bends, new_poly.lifted) = (old_poly.bends, old_poly.lifted);
            // carry_from copied each slot's sample window verbatim in the old
            // tempo; recompute under the new one (§13 P4). Equal-tempo stays a
            // verbatim copy (idle-swap byte-identity), like `restore_transport`.
            if cps_new != cps_old && cps_new > 0.0 {
                new_poly.pool.retime(cps_new, sample_n);
            }
        }
        // The keys that are down and what is still to come go with their voices: the
        // pools carried above have the held notes, which nothing would let go of here
        // otherwise. One whose voice has no match is cut. On the worklet's fade path
        // `old` has played a block that this engine is to play again.
        // Counted in its samples: the same place at another tempo is rounded to one of ours.
        let ahead = old.sample_n.saturating_sub(self.taken_at.unwrap_or(old.sample_n));
        let mut keys = core::mem::take(&mut self.keys);
        let voice = |i: u16| {
            let to = plan.voices.iter().find(|vm| vm.old_voice == usize::from(i))?.new_voice;
            self.is_armable(to).then_some(to as u16)
        };
        let knob = |i: u16| plan.knobs.iter().position(|&o| o == Some(usize::from(i))).map(|i| i as u16);
        keys.carry(&old.keys, ahead, voice, knob);
        self.keys = keys;
        // A pool that the edit made smaller or larger takes the newest that fit.
        (0..self.voices.len()).for_each(|v| self.follow(v, false));
        // Carry each matched value-pattern mod's S&H `carry` (a plain f32
        // copy — N4/rtsan-clean). Without it every swap re-seeds the hold at
        // 0.0, so a rest — or a held note, whose continuation fragments are
        // not onsets — snaps the param (a modulated cutoff) to 0
        // until the pattern's next onset.
        for &(old_i, new_i) in &plan.values {
            if let (Some(new), Some(old)) = (self.value_mods.get_mut(new_i), old.value_mods.get(old_i)) {
                new.carry = old.carry;
            }
        }
        // Resume guard for the worklet's fade path: the outgoing engine has
        // already rendered — and pool-allocated — every onset up to its
        // transport position, and those slots were just carried. The
        // successor's transport still points at the start of that block (the
        // fade re-renders it), so without this mark it would re-allocate the
        // same onsets: a doubled note (+6 dB, two slots burned) whenever an
        // onset lands in the swap block. `step_block` skips onsets before
        // this cycle iff an identical carried slot already holds them; on the
        // structural / native paths old's transport equals ours, so the guard
        // covers nothing and behaviour is unchanged. Self-disarming: every
        // later block's onsets sit at or past this position.
        self.skip_onsets_before = old.sample_n as f64 * old.cycle_per_sample;
        // Signal mods: carry node state (a `sine`
        // accumulator's phase) by the same node-state move, plus the sample
        // clock, as a voice's.
        for sm in &plan.signals {
            let (Some(from), Some(to)) = (old.signal_mods.get_mut(sm.old_sig), self.signal_mods.get_mut(sm.new_sig))
            else {
                continue;
            };
            to.engine.carry_sample_clock(&from.engine);
            for &(old_id, new_id) in &sm.nodes {
                from.engine.move_node_state(old_id, &mut to.engine, new_id);
            }
        }
    }
}
