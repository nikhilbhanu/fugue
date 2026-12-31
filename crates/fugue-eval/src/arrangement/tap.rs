//! The tap: everything a page can draw of a playing patch, addressed by name.
//!
//! - [`ArrangementEngine::manifest`] lists the voices, knobs and routes, built
//!   once with the engine.
//! - [`ArrangementEngine::events`] says what one route plays in a stretch of
//!   time, on the samples the scheduler plays it.
//! - [`ArrangementEngine::tap`] fills one flat buffer with the playhead, the
//!   levels and the knob values. The manifest's `slot`s index it.
//!
//! An **address** is the name a route's target is written with: `bass` for a
//! voice, `bass.cut` for its knob, `bass.note` / `bass.gate` / `bass.trig` / `bass.vel` for
//! an event port, `hall.in` for an audio port, `bass.out` for its send to the master. Voices and knobs have one entry per
//! address, and a knob at most one route.

use fugue_kernel::math;
use alloc::{string::String, vec::Vec};
use alloc::sync::Arc;

use fugue_module::module::{Module, RouteSource, RouteTarget, ScheduleNode};
use fugue_module::{ParamSpec, SourceLoc};
use fugue_pattern::combinators::is_onset;
use fugue_pattern::{Cycle, Event, Pattern, Span, State};
use serde::Serialize;

use super::{ArrangementEngine, Feed, float_to_cycle, pattern_error};
use crate::BuildError;
use crate::mem::{filled, push, reserve};
use crate::poly::sample_at;

/// What can be tapped in one build of a patch.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Manifest {
    /// Length of the tap buffer.
    pub tap_len: usize,
    /// Samples in one cycle (one bar) at the patch's tempo.
    pub samples_per_cycle: f64,
    /// Whether a route takes the host's input (`live -> fx`).
    pub live: bool,
    /// Whether any process is sent to `out`. With none the patch runs, silent.
    pub heard: bool,
    /// Every process, in file order; the index [`ArrangementEngine::arm`],
    /// the mixer and `voice` below take.
    pub voices: Vec<VoiceInfo>,
    /// The index is the one [`ArrangementEngine::set_knob`] takes.
    pub knobs: Vec<KnobInfo>,
    /// The index is the one [`ArrangementEngine::events`] takes.
    pub routes: Vec<RouteInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VoiceInfo {
    pub address: String,
    /// The whole `process` definition.
    pub span: Option<SourceLoc>,
    /// Whether the keyboard can play it.
    pub armable: bool,
    /// Whether it takes `note`. One that can be played and does not is a drum.
    pub note: bool,
    /// Its peak in the tap; the RMS is at `slot + 1`, and at `slot + 2` a 1
    /// while the keyboard has the voice (its pattern is not sounding).
    pub slot: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct KnobInfo {
    /// What `set_param` takes.
    pub address: String,
    pub voice: usize,
    /// The whole declaration.
    pub span: SourceLoc,
    /// Its value in the tap. At `slot + 1`, for a knob a signal route drives,
    /// how many times the route's value has turned back since the build, by a
    /// step that shows (1/50 of the knob's travel).
    pub slot: usize,
    /// Whether a route drives it: then the score has it, and `set_param` is
    /// refused.
    pub driven: bool,
    /// Its index in the engines' param table.
    #[serde(skip)]
    pub(super) param: usize,
    /// Range, default (where the knob starts), unit and taper.
    #[serde(flatten)]
    pub spec: ParamSpec,
}

#[derive(Debug, Clone, Serialize)]
pub struct RouteInfo {
    pub address: String,
    pub kind: RouteKind,
    pub voice: usize,
    /// The route's source as written.
    pub span: Option<SourceLoc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    /// Notes: the value is the pitch in Hz.
    Note,
    /// Hits held for their step, into a voice with a `gate` and no `note`.
    Gate,
    /// Impulses at the onset; the event still spans its step.
    Trig,
    /// The chord names under a note route's `|> n(...)`.
    Chord,
    /// A pattern driving a knob, held from one event to the next, or a voice's `vel`.
    Knob,
    /// A signal expression driving a knob, or a voice's `note` or `vel` (which have
    /// no entry in `knobs`): it has no steps.
    Signal,
    /// A pattern gating a send, to the master or into an audio port; the value is
    /// the gain. `voice` is the one that is sent, or the one whose port it is.
    Mask,
}

/// One step of a route: it holds `value` from sample `onset` up to `end`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct StepEvent {
    pub onset: u64,
    pub end: u64,
    /// The step in the source. `None` in a quote with an escape in it.
    pub span: Option<SourceLoc>,
    /// `None` for a chord name and for a signal.
    pub value: Option<f32>,
}

impl Manifest {
    /// What a MIDI device plays in this build if nobody says ([`fugue_midi::Map::simple`]): the keys and the
    /// controllers `process`, and channel 10 the drums. One table for every host.
    pub fn midi_map(&self, process: Option<usize>) -> fugue_midi::Map {
        let knobs = (0..).zip(&self.knobs).filter(|(_, k)| Some(k.voice) == process);
        let drums = (0..).zip(&self.voices).filter(|(_, v)| v.armable && !v.note);
        fugue_midi::Map::simple(process.map(|i| i as u16), knobs.map(|(i, _)| i), drums.map(|(i, _)| i))
    }
}

/// The tap's head: playhead sample and cycle, then the master peak and RMS.
const HEAD: usize = 4;
const PER_VOICE: usize = 3;

#[derive(Clone, Copy, Default)]
struct Meter {
    peak: f32,
    /// Sum of squares per channel.
    sumsq: f64,
}

/// The engine's side of the tap: the manifest, and what is gathered between
/// two reads.
#[derive(Default)]
pub(super) struct Tap {
    pub manifest: Manifest,
    /// Per route: the pattern the scheduler queries, or `None` for a signal.
    patterns: Vec<Option<Arc<dyn Pattern<f32>>>>,
    /// The master, then each voice.
    meters: Vec<Meter>,
    /// Frames rendered since the last read.
    pub frames: u64,
    out: Vec<f64>,
}

impl Tap {
    /// Read the finished engine `eng` against the module it was built from.
    pub fn build(module: &Module, eng: &ArrangementEngine) -> Result<Tap, BuildError> {
        let processes = &module.exports.processes;
        let mut m = Manifest { samples_per_cycle: eng.samples_per_cycle(), live: eng.routing.feeds.iter().flatten().any(|f| f.from.is_none()), heard: eng.routing.out.iter().any(Option::is_some), ..Manifest::default() };
        let bindings = || module.schedule.iter().flat_map(|s| &s.bindings);
        // Each list is made as long as it gets, but for the chords of a route.
        m.voices = reserve(processes.len())?;
        m.knobs = reserve(processes.iter().map(|p| p.knobs.len()).sum())?;
        m.routes = reserve(bindings().count())?;
        let mut patterns = reserve(bindings().count())?;
        let mut slot = HEAD;
        for (i, p) in processes.iter().enumerate() {
            push(&mut m.voices, VoiceInfo {
                address: p.name.clone(),
                span: p.span,
                armable: eng.is_armable(i),
                note: eng.voices.get(i).is_some_and(|v| v.note_param_idx.is_some()),
                slot,
            })?;
            slot += PER_VOICE;
        }
        for (voice, p) in processes.iter().enumerate() {
            for k in &p.knobs {
                let Some((param, spec)) = eng.param_specs().iter().enumerate().find(|(_, s)| s.name == k.param) else { continue };
                push(&mut m.knobs, KnobInfo {
                    address: k.param.clone(),
                    voice,
                    span: k.span,
                    slot,
                    driven: eng.param_targets.iter().any(|t| (t.voice_idx, t.param_idx) == (voice, param)),
                    param,
                    spec: spec.clone(),
                })?;
                slot += 2;
            }
        }

        // `value_mods` holds the knob routes in binding order.
        let mut value_mods = eng.value_mods.iter();
        for sb in bindings() {
            let ScheduleNode::Route { source, target } = &sb.node;
            let (voice, param) = match (source, target) {
                (RouteSource::Process { carry, .. } | RouteSource::Live { carry }, _) if carry.mask.is_none() => continue,
                (RouteSource::Process { process, .. }, RouteTarget::Out) => (process, None),
                (RouteSource::Process { .. } | RouteSource::Live { .. }, RouteTarget::Input { process, .. }) => (process, None),
                (_, RouteTarget::Voice { process, .. }) => (process, None),
                (_, RouteTarget::Param { process, param, .. }) => (process, Some(param)),
                _ => continue,
            };
            let voice = voice.0.local.0 as usize;
            let (Some(p), Some(v)) = (processes.get(voice), eng.voices.get(voice)) else { continue };
            let name = &p.name;
            let port = param.and_then(|p| p.strip_prefix(name.as_str())).unwrap_or_default();
            let mut route = |kind, address: String, pattern| {
                push(&mut m.routes, RouteInfo { address, kind, voice, span: sb.span })?;
                push(&mut patterns, pattern)
            };
            match (source, port) {
                (RouteSource::Process { .. } | RouteSource::Live { .. }, _) => {
                    let (address, load) = match target {
                        RouteTarget::Input { port, port_idx, .. } => {
                            let from = if let RouteSource::Process { process, .. } = source { Some(process.0.local.0 as usize) } else { None };
                            let sent = |f: &&Feed| (f.port, f.from) == (*port_idx as usize, from);
                            (format!("{name}.{port}"), eng.routing.feeds.get(voice).and_then(|f| f.iter().find(sent)).map(|f| &f.load))
                        }
                        _ => (format!("{name}.out"), eng.routing.out.get(voice).and_then(Option::as_ref)),
                    };
                    route(RouteKind::Mask, address, load.and_then(|l| l.mask.clone()))?
                }
                (RouteSource::Pattern { .. }, ".trig") => {
                    route(RouteKind::Trig, format!("{name}.trig"), v.trig_pattern.clone())?
                }
                (RouteSource::Pattern { pattern }, "" | ".note") => {
                    let (kind, port) = if v.note_param_idx.is_some() {
                        (RouteKind::Note, "note")
                    } else if v.gate_param_idx.is_some() {
                        (RouteKind::Gate, "gate")
                    } else {
                        (RouteKind::Trig, "trig")
                    };
                    route(kind, format!("{name}.{port}"), v.value_pattern.clone())?;
                    #[allow(clippy::indexing_slicing, reason = "it is what the voice plays (V08)")]
                    let expr = &module.patterns[pattern.0.0 as usize].expr;
                    if let Some(chords) = crate::pattern_build::build_chord_context(expr)
                        .map_err(|e| pattern_error(e, format!("chord-context build error in process `{name}`")))?
                    {
                        route(RouteKind::Chord, format!("{name}.{port}"), Some(chords))?;
                    }
                }
                _ => {
                    let (kind, pattern) = match source {
                        RouteSource::Pattern { .. } => (RouteKind::Knob, value_mods.next().map(|vm| vm.pattern.clone())),
                        _ => (RouteKind::Signal, None),
                    };
                    // A route into the `gate` or `trig` port moves nothing (the
                    // voice's own spans write it), and is not listed.
                    let knob = m.knobs.iter().find(|k| Some(&k.spec.name) == param).map(|k| k.address.clone());
                    if let Some(address) = knob.or([".note", ".vel"].contains(&port).then(|| format!("{name}{port}"))) {
                        route(kind, address, pattern)?;
                    }
                }
            }
        }
        m.tap_len = slot;
        Ok(Tap { patterns, meters: filled(Meter::default(), processes.len() + 1)?, frames: 0, out: filled(0.0, slot)?, manifest: m })
    }

    /// Add one block's peak and sum of squares, over `channels`, to meter `i`
    /// (the master, then each voice).
    #[inline]
    pub fn meter(&mut self, i: usize, peak: f32, sumsq: f32, channels: usize) {
        if let Some(m) = self.meters.get_mut(i) {
            m.peak = m.peak.max(peak);
            m.sumsq += f64::from(sumsq) / channels as f64;
        }
    }
}

/// The longest stretch [`ArrangementEngine::events`] lists, in samples: 93
/// minutes at 48 kHz.
const EVENTS_MAX: u64 = 1 << 28;

impl ArrangementEngine {
    /// The voices, knobs and routes of this build.
    pub fn manifest(&self) -> &Manifest {
        &self.tap.manifest
    }

    /// What route `route` plays from sample `from` up to sample `to`: every
    /// step that sounds in there, by onset, whole even where it runs past
    /// either end. A rest is a gap between steps; `0` in a mask is a step of
    /// value 0, and a step across a cycle line is one event per cycle. A signal
    /// has no steps and is one event over the whole stretch. Empty for an
    /// unknown route. A stretch longer than [`EVENTS_MAX`] is cut there.
    ///
    /// The scheduler's own pattern and its own rounding (`crate::poly`): a note
    /// strikes on `onset`, a knob or a mask first reads its value there. Off
    /// the audio thread: this allocates, by the number of steps.
    pub fn events(&self, route: usize, from: u64, to: u64) -> Vec<StepEvent> {
        let to = to.min(from.saturating_add(EVENTS_MAX));
        let Some(info) = self.tap.manifest.routes.get(route).filter(|_| from < to) else {
            return Vec::new();
        };
        let Some(Some(pattern)) = self.tap.patterns.get(route) else {
            return vec![StepEvent { onset: from, end: to, span: info.span, value: None }];
        };
        let cps = self.cycle_per_sample;
        let start = float_to_cycle(from as f64 * cps);
        let stop = float_to_cycle(to as f64 * cps);
        // A mask has no onsets: it is the pieces themselves that gate, so it is
        // read by whole cycles, which cut them alike whatever the stretch.
        let mask = info.kind == RouteKind::Mask;
        let windows: Vec<Span> = if mask {
            let cycle = |c| Span::new(Cycle::from_int(c), Cycle::from_int(c + 1));
            (start.floor_i64()..=stop.floor_i64()).map(cycle).collect()
        } else {
            vec![Span::new(start, stop)]
        };
        // A step cut into pieces by a cycle line is played once, from its
        // onset. Where the window opens on a later piece, it counts if that
        // onset was in fact played (a transform may have replaced its cycle).
        let played = |e: &Event<f32>| {
            let w = e.whole_or_part();
            is_onset(e)
                || e.part.start == start
                    && w.start >= Cycle::ZERO
                    && pattern
                        .query(State::new(Span::new(w.start, start)))
                        .iter()
                        .any(|o| is_onset(o) && o.whole == e.whole && o.src == e.src)
        };
        let mut events: Vec<StepEvent> = windows
            .into_iter()
            .flat_map(|w| pattern.query(State::new(w)))
            .filter(|e| mask || played(e))
            .map(|e| {
                let w = if mask { e.part } else { e.whole_or_part() };
                StepEvent {
                    onset: sample_at(w.start, cps),
                    end: sample_at(w.end, cps),
                    span: e.src.map(|(s, e)| SourceLoc::new(s, e)),
                    value: (info.kind != RouteKind::Chord).then_some(e.value),
                }
            })
            .filter(|e| e.onset < to && e.end > from)
            .collect();
        events.sort_by_key(|e| e.onset);
        events
    }

    /// Fill and return the tap buffer: the playhead in samples and in cycles,
    /// the master peak and RMS, then what the manifest's `slot`s name.
    ///
    /// A peak is the highest and an RMS the mean over every block since the
    /// last call, so a caller that reads once in several blocks misses
    /// nothing; with no block in between the levels stand. A voice is metered
    /// after its fader, on what it sends to the master, or on its whole output
    /// if it only sends to other voices. A knob is read at the end of the last
    /// block, after smoothing; in a poly voice, from the newest sounding note,
    /// or its target when none sounds.
    ///
    /// Runs on the audio thread: no allocation, lock or syscall.
    #[allow(clippy::indexing_slicing, reason = "`Tap::build` laid out `out` with the slots, and took each knob from its voice")]
    pub fn tap(&mut self) -> &[f64] {
        let Tap { manifest, meters, frames, out, .. } = &mut self.tap;
        out[0] = self.sample_n as f64;
        out[1] = self.sample_n as f64 * self.cycle_per_sample;
        if *frames > 0 {
            let slots = [2].into_iter().chain(manifest.voices.iter().map(|v| v.slot));
            for (m, slot) in meters.iter_mut().zip(slots) {
                out[slot] = f64::from(m.peak);
                out[slot + 1] = math::sqrt64(m.sumsq / *frames as f64);
                *m = Meter::default();
            }
            *frames = 0;
        }
        for (i, v) in manifest.voices.iter().enumerate() {
            out[v.slot + 2] = f64::from(u8::from(self.keys.have(i)));
        }
        for k in &manifest.knobs {
            let v = &self.voices[k.voice];
            let newest = v.poly.as_ref().and_then(|p| p.pool.busy_indices().max_by_key(|&i| p.pool.slot(i).seq));
            out[k.slot] = f64::from(match newest {
                Some(i) => v.engines[i].param_value(k.param),
                None => v.engine().params[k.param].target(),
            });
            let targets = self.param_target_ranges.get(k.voice).and_then(|r| self.param_targets.get(r.clone())).unwrap_or_default();
            out[k.slot + 1] = targets.iter().find(|t| t.param_idx == k.param).map_or(0.0, |t| t.turns.count as f64);
        }
        out
    }
}
