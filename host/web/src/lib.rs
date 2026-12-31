//! **fugue-wasm** — the browser build of the fugue interpreter.
//!
//! A wasm-bindgen shim around [`fugue_eval::arrangement::ArrangementEngine`].
//! The web demo (`host/web/static/`) loads it twice: on the
//! main thread (compiling each source, the version pill, the library, the
//! formatter, the lit steps, the offline WAV bounce) and inside the `AudioWorklet` (`processor.js`),
//! which renders one 128-frame block per `process()` call.
//!
//! The crate also builds as an `rlib`, so the workspace tests drive the same
//! code natively.
//!
//! ## The audio-thread contract
//!
//! [`Engine::render`] writes into a buffer the engine owns, and the worklet
//! reads it through a `Float32Array` view of wasm memory
//! ([`Engine::out_ptr`]); the live input and the tap work the same way.
//! Passing a JS array to an exported function instead makes the generated
//! glue `malloc` a copy in wasm memory on every call, so nothing the worklet
//! calls per block takes an array.
//!
//! ## Errors and panics
//!
//! Every fallible export returns a readable message (compile errors carry
//! line, column and a caret). A Rust panic in wasm aborts the instance; the
//! hook installed at start-up keeps the panic message so the worklet can
//! report it ([`take_panic`]) before the page restarts the audio.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::pin::Pin;

use fugue_eval::{BuildError, go_on, has_room};
use fugue_eval::arrangement::{ArrangementEngine, Host, Migration, TransportSnapshot, build_arrangement, build_prepared};
use fugue_module::{Module, SAMPLE_RATE};
use fugue_midi::{Control, Event, Keys, Map, Mode};
use serde_json::json;
use wasm_bindgen::prelude::*;

/// Workspace version string, baked in at compile time. The playground shows
/// it in the header pill and the About card.
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// `source` in the canonical layout. Throws the rendered diagnostic if it
/// does not parse.
#[wasm_bindgen]
pub fn format(source: &str) -> Result<String, JsError> {
    fugue_compiler::fmt::format(source).map_err(|d| JsError::new(&fugue_compiler::render_diagnostics(source, &[d])))
}

/// The built-in library, as JSON: each item's name, description, ports,
/// voices, knobs (numbers as the source writes them, `160ms`) and source.
#[wasm_bindgen]
pub fn library() -> String {
    let items: Vec<_> = fugue_compiler::library::items()
        .into_iter()
        .map(|i| {
            let knobs: Vec<_> = i
                .knobs
                .iter()
                .map(|k| json!({ "name": k.name, "taper": k.taper.as_str(), "lo": k.lo, "hi": k.hi, "default": k.default }))
                .collect();
            json!({
                "name": i.name, "about": i.about, "ports": i.ports, "voices": i.voices, "knobs": knobs, "source": i.source,
            })
        })
        .collect();
    json!(items).to_string()
}

thread_local! {
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Keep each panic's message for [`take_panic`], then run the previous hook
/// (in wasm that one prints nowhere; natively it is the usual stderr report).
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        LAST_PANIC.with(|p| *p.borrow_mut() = Some(info.to_string()));
        previous(info);
    }));
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(start)]
fn start() {
    install_panic_hook();
}

/// The message of the last panic in this instance, if any, cleared on read.
/// After a call into the engine traps (`WebAssembly.RuntimeError`), the
/// worklet reads this to tell the page what went wrong. `None` after a trap
/// means the abort was not a panic: an allocation that failed is one such, which
/// [`room`] is there to prevent.
#[wasm_bindgen]
pub fn take_panic() -> Option<String> {
    LAST_PANIC.with(|p| p.borrow_mut().take())
}

/// The most one engine may take. An instance holds several at once: the one that
/// plays and its successor, and, when edits and songs come faster than blocks,
/// one fading out and one more waiting. Four of these are a quarter of
/// what an instance can address. The largest example takes under 10 MB.
const ENGINE_BYTES: usize = 256 << 20;

/// What stays free beside an engine. On the page's thread it is for the next source to
/// be compiled in, even when its engine is then refused; in the worklet, where nothing is
/// compiled, for the building of the next one. A compile and a build of the example that takes
/// the most of both, `effects/grains`, grow an instance by 5 MB.
const SPARE_BYTES: usize = 32 << 20;

/// What an instance is taken to get without asking: less than the page around it
/// uses. Memory that was asked for stays with the instance, so a page that plays
/// songs of the usual size asks for no more than they take.
#[cfg(target_arch = "wasm32")]
const SURE_BYTES: usize = 64 << 20;

/// Whether this instance can hold `needs` more bytes, and the spare ones. An
/// allocation that fails in wasm is a trap, and takes the instance with it. How far
/// it can grow is the browser's to say, and it says so only when asked: so ask
/// for all of it, and give it back for the build to take ([`has_room`]). In one
/// piece: where free memory is in pieces and there is no more, that refuses a
/// patch which might have fitted.
fn room(needs: usize) -> bool {
    #[cfg(target_arch = "wasm32")]
    if core::arch::wasm32::memory_size(0).saturating_mul(65536).saturating_add(needs).saturating_add(SPARE_BYTES) <= SURE_BYTES {
        return true;
    }
    has_room(needs.saturating_add(SPARE_BYTES))
}

/// The sums stop at the largest `usize`: 4 GB, in the browser.
fn mb(bytes: usize) -> String {
    let over = if bytes == usize::MAX { "over " } else { "" };
    format!("{over}{} MB", bytes.div_ceil(1 << 20))
}

fn host() -> Host {
    Host { block: BLOCK, memory: ENGINE_BYTES, room, ..Host::default() }
}

fn compile(source: &str) -> Result<Module, String> {
    fugue_compiler::compile_to_module(source).map_err(|diags| fugue_compiler::render_diagnostics(source, &diags))
}

/// Compile `source` and build an engine, with every error
/// rendered for a person: compile errors and a bad pattern atom both point
/// at the line and column.
fn build(source: &str) -> Result<ArrangementEngine, String> {
    build_arrangement(&compile(source)?, host()).map_err(|e| say(source, e))
}

/// Why `source` did not build, for a person.
fn say(source: &str, e: BuildError) -> String {
    match e {
        BuildError::Pattern { message, at: Some(at) } => {
            let start = at as usize;
            // Underline the atom: from its first byte to the next separator.
            let end = source
                .get(start..)
                .and_then(|rest| {
                    rest.find(|c: char| c.is_whitespace() || "\"[]<>{}(),|~".contains(c))
                })
                .map_or(source.len(), |n| start + n.max(1));
            fugue_compiler::render_diagnostics(source, &[fugue_compiler::Diagnostic { message, span: start..end }])
        }
        BuildError::Memory { needs, limit, most } => {
            let why = match needs > limit {
                true => format!("a patch may take {}", mb(limit)),
                false => "the browser has no more to give the page now".into(),
            };
            let place = most.voice.map_or(String::new(), |v| format!(" in `{v}`"));
            format!("error: this patch needs {} of memory, and {why}; the most goes to {}{place}, {}", mb(needs), most.what, mb(most.bytes))
        }
        other => format!("error: {other}"),
    }
}

/// The half of a build that need not be on the audio thread, for the page's own: compile
/// `source`, check it and work out how it is wired. The bytes are for [`Build`], in another
/// instance of this same wasm. Throws the rendered diagnostic.
#[wasm_bindgen]
pub fn prepare(source: &str) -> Result<Vec<u8>, JsError> {
    try_prepare(source).map_err(|msg| JsError::new(&msg))
}

/// Before the engine's own bytes go two texts the audio thread has no other way to: what to
/// say if there is no room, and the source, for an error in a pattern to point into.
pub fn try_prepare(source: &str) -> Result<Vec<u8>, String> {
    let (prepared, refused) = fugue_eval::arrangement::prepare(compile(source)?, host()).map_err(|e| say(source, e))?;
    let refused = say(source, refused);
    let text = |s: &str| [&(s.len() as u32).to_le_bytes(), s.as_bytes()].concat();
    Ok([text(&refused), text(source), prepared].concat())
}

type Building = dyn Future<Output = Result<ArrangementEngine, BuildError>>;

/// An engine being built from [`prepare`]'s bytes on the audio thread, a part at a time.
#[wasm_bindgen]
pub struct Build {
    /// Gone once it has ended.
    work: Option<Pin<Box<Building>>>,
    made: Option<ArrangementEngine>,
    refused: String,
    source: String,
}

impl Build {
    pub fn try_new(mut patch: Vec<u8>) -> Option<Build> {
        let mut text = || {
            let len = u32::from_le_bytes(*patch.first_chunk()?) as usize;
            let text = String::from_utf8(patch.get(4..)?.get(..len)?.to_vec()).ok()?;
            patch.drain(..4 + len);
            Some(text)
        };
        let (refused, source) = (text()?, text()?);
        Some(Build { work: Some(Box::pin(build_prepared(patch, host()))), made: None, refused, source })
    }

    pub fn try_step(&mut self) -> Result<bool, String> {
        if let Some(work) = &mut self.work
            && let Some(ended) = go_on(work.as_mut())
        {
            self.work = None;
            self.made = Some(ended.map_err(|e| match e {
                BuildError::Memory { .. } => self.refused.clone(),
                e => say(&self.source, e),
            })?);
        }
        Ok(self.made.is_some())
    }

    /// The fresh engine, once [`Build::try_step`] has said it is made.
    pub fn take(self) -> Option<Engine> {
        Some(Engine::wrap(self.made?, None))
    }
}

const NOT_MADE: &str = "error: the engine is not built yet";

#[wasm_bindgen]
impl Build {
    /// Take over [`prepare`]'s bytes. Builds nothing yet.
    #[wasm_bindgen(constructor)]
    pub fn new(patch: Vec<u8>) -> Result<Build, JsError> {
        Build::try_new(patch).ok_or_else(|| JsError::new("error: the prepared patch is damaged"))
    }

    /// Do the next part, a fraction of a block's time. True once the engine is made. Throws
    /// what [`Engine::new`] does; after that there is nothing to go on with.
    pub fn step(&mut self) -> Result<bool, JsError> {
        self.try_step().map_err(|msg| JsError::new(&msg))
    }

    /// [`Engine::manifest`] as the bytes of its text: the worklet hands them to the page
    /// unread. Empty until the engine is made.
    pub fn manifest(&self) -> Vec<u8> {
        self.made.as_ref().map_or(Vec::new(), |e| json(e.manifest()).into_bytes())
    }

    /// The engine, for a different file: params at their declared defaults, the transport at zero.
    pub fn engine(self) -> Result<Engine, JsError> {
        self.take().ok_or_else(|| JsError::new(NOT_MADE))
    }
}

/// An engine that will not play again, dropped a part at a time: all at once can take
/// longer than a block.
#[wasm_bindgen]
pub struct Remains(Engine);

#[wasm_bindgen]
impl Remains {
    /// Drop some. False when there is no more of it.
    pub fn drop_some(&mut self) -> bool {
        let mut nodes = 0;
        while nodes < 2048 {
            let Some(n) = self.0.inner.drop_some() else { return false };
            nodes += 64 + n;
        }
        true
    }
}

/// The tap's structs are plain data with string keys, which always serialise.
fn json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// One engine — a compiled patch, its transport, its mixer and its buffers.
#[wasm_bindgen]
pub struct Engine {
    inner: ArrangementEngine,
    /// Interleaved output of the last [`Engine::render`], `frames · arity`.
    out: Vec<f32>,
    /// Mono live input for the next [`Engine::render`] with `live` set. The
    /// worklet writes it through a view of wasm memory ([`Engine::live_ptr`]).
    live: Vec<f32>,
    /// For a successor built by [`Engine::build_successor`]: the DSP-state
    /// migration planned against the engine it succeeds (docs/DESIGN.md
    /// "Hot-swap DSP state migration"), used by [`Engine::migrate_from`].
    swap: Option<Migration>,
    /// The plan that brought the successor of this engine in, to be dropped with it.
    spent: Option<Migration>,
}

/// The render quantum the buffers are sized for. Web Audio renders 128
/// frames; a larger block grows the buffers once, off the steady state.
const BLOCK: usize = 128;

/// The longest block the buffers grow to: a wild `frames` is cut to it rather
/// than tried for in memory.
const MAX_BLOCK: usize = 1 << 20;

impl Engine {
    fn wrap(inner: ArrangementEngine, swap: Option<Migration>) -> Engine {
        let arity = inner.output_arity().max(1);
        Engine { inner, out: vec![0.0; BLOCK * arity], live: vec![0.0; BLOCK], swap, spent: None }
    }

    /// Compile `source` and build a fresh engine: params at their declared
    /// defaults, the transport at zero. The error is the rendered
    /// diagnostic, ready to show.
    pub fn try_new(source: &str) -> Result<Engine, String> {
        Ok(Engine::wrap(build(source)?, None))
    }

    /// Build the *successor* for a hot swap of the same file: compile
    /// `new_source`, carry the transport (bar
    /// position) and the mixer forward by name, and plan the migration of the
    /// DSP state and the knobs — but return the new engine rather than
    /// installing it. `self` stays untouched and steppable, so a caller
    /// can render its half of the crossfade. For tests and native callers: the
    /// worklet builds in parts ([`Engine::successor`]).
    pub fn try_build_successor(&self, new_source: &str) -> Result<Engine, String> {
        Ok(self.follow(build(new_source)?))
    }

    /// Make `next` this engine's successor.
    fn follow(&self, mut next: ArrangementEngine) -> Engine {
        // Without the transport, every edit would restart the bar and re-fire
        // every voice's first event.
        next.restore_transport(self.inner.transport_snapshot());
        next.restore_voice_mix(&self.inner.voice_mix_snapshot());
        // Planned here, before the commit; applied alloc-free at commit. In the
        // browser this runs in the worklet, after a block.
        let swap = Some(next.plan_migration(&self.inner));
        Engine::wrap(next, swap)
    }

    /// [`Engine::successor`], for native callers.
    pub fn try_successor(&self, build: Build) -> Option<Engine> {
        Some(self.follow(build.made?))
    }

    /// Hot swap in place: build the successor, migrate the DSP state, adopt
    /// it. The native counterpart of the worklet's crossfade, for tests.
    pub fn try_hot_swap(&mut self, new_source: &str) -> Result<(), String> {
        let mut next = self.try_build_successor(new_source)?;
        next.migrate_from(self);
        *self = next;
        Ok(())
    }

    /// [`Engine::step_block`] with a mono block of the host's input for the
    /// source's `live`.
    pub fn step_block_live(&mut self, live_in: &[f32], out: &mut [f32]) {
        self.inner.step_block_live(live_in, out);
    }

    /// The output of the last [`Engine::render`], interleaved.
    pub fn rendered(&self) -> &[f32] {
        &self.out
    }

    /// The engine itself, for native callers: its `manifest`, `events` and
    /// `tap` are what the exports below hand to JS.
    pub fn arrangement(&mut self) -> &mut ArrangementEngine {
        &mut self.inner
    }
}

#[wasm_bindgen]
impl Engine {
    /// Compile `source` and build a fresh engine. It runs at 48 kHz, so its
    /// host must too. Throws the rendered diagnostic on failure.
    #[wasm_bindgen(constructor)]
    pub fn new(source: &str) -> Result<Engine, JsError> {
        Engine::try_new(source).map_err(|msg| JsError::new(&msg))
    }

    /// Render `out.len() / output_arity()` frames into `out`, interleaved.
    /// For the main thread (the WAV bounce): the generated glue copies `out`
    /// through wasm memory on every call, so the worklet uses
    /// [`Engine::render`] instead.
    pub fn step_block(&mut self, out: &mut [f32]) {
        self.inner.step_block(out);
    }

    /// Render `frames` frames into the engine's own output buffer
    /// ([`Engine::out_ptr`]), interleaved at the output arity (1 for a patch
    /// with no output). With `live`, the live input buffer
    /// ([`Engine::live_ptr`]) feeds the process it is routed to. No allocation unless
    /// `frames` exceeds every earlier block.
    pub fn render(&mut self, frames: usize, live: bool) {
        let frames = frames.min(MAX_BLOCK);
        let len = frames * self.inner.output_arity().max(1);
        if self.out.len() < len {
            self.out.resize(len, 0.0);
        }
        if self.live.len() < frames {
            self.live.resize(frames, 0.0);
        }
        if live {
            self.inner.step_block_live(&self.live[..frames], &mut self.out[..len]);
        } else {
            self.inner.step_block(&mut self.out[..len]);
        }
    }

    /// Address of the output buffer in wasm memory. Stable until a larger
    /// block than any before it, so the worklet keeps one view per engine.
    pub fn out_ptr(&self) -> *const f32 {
        self.out.as_ptr()
    }

    /// Address of the live input buffer in wasm memory (one block of mono
    /// samples). Same stability as [`Engine::out_ptr`].
    pub fn live_ptr(&mut self) -> *mut f32 {
        self.live.as_mut_ptr()
    }

    /// What can be tapped in this build, as JSON: the voices, knobs and routes
    /// by address (`fugue_eval::arrangement::Manifest`). Spans are byte
    /// ranges of the UTF-8 source.
    pub fn manifest(&self) -> String {
        json(self.inner.manifest())
    }

    /// The steps route `route` plays from sample `from` up to sample `to`, as
    /// JSON: `[{onset, end, span, value}]` (`ArrangementEngine::events`).
    pub fn events(&self, route: usize, from: f64, to: f64) -> String {
        json(&self.inner.events(route, from as u64, to as u64))
    }

    /// Fill the tap (playhead, levels, knob values) and return its address in
    /// wasm memory: `manifest.tap_len` `f64`s, indexed by the manifest's
    /// slots. It never moves. Allocates nothing, so the worklet may call it on
    /// any block; levels cover every block since the last call.
    pub fn tap(&mut self) -> *const f64 {
        self.inner.tap().as_ptr()
    }

    /// Move the playhead to sample `n`, so that a test can play the hours past
    /// 2^32 samples, where wasm's 32-bit `usize` would show.
    pub fn seek(&mut self, n: f64) {
        self.inner.restore_transport(TransportSnapshot { sample_n: n as u64, ..self.inner.transport_snapshot() });
    }

    /// Build the successor for a hot swap of the same file without installing
    /// it (see [`Engine::try_build_successor`]), for the session tests in Node. Throws
    /// the rendered diagnostic on failure; `self` keeps playing either way.
    pub fn build_successor(&self, new_source: &str) -> Result<Engine, JsError> {
        self.try_build_successor(new_source).map_err(|msg| JsError::new(&msg))
    }

    /// [`Engine::build_successor`] with the engine built beforehand, a part at a time. No
    /// block may come between this and [`Engine::migrate_from`]: it takes the transport.
    pub fn successor(&self, build: Build) -> Result<Engine, JsError> {
        self.try_successor(build).ok_or_else(|| JsError::new(NOT_MADE))
    }

    /// This engine to be dropped in parts.
    pub fn retire(self) -> Remains {
        Remains(self)
    }

    /// Whether there is a knob at `address`.
    pub fn has_knob(&self, address: &str) -> bool {
        self.inner.manifest().knobs.iter().any(|k| k.address == address)
    }

    /// The place in `manifest.voices` of the process called `address`, or -1: an edit may move it.
    pub fn voice(&self, address: &str) -> i32 {
        self.inner.manifest().voices.iter().position(|v| v.address == address).map_or(-1, |i| i as i32)
    }

    /// The length of the tap, `manifest.tap_len`.
    pub fn tap_len(&self) -> usize {
        self.inner.manifest().tap_len
    }

    /// Move the matched DSP state (oscillator phase, filter memory, reverb
    /// tails, held poly notes, the sample clock) from `old` into this
    /// successor, with the plan made at build. Call once, at the swap, then
    /// drop `old`. A no-op on an engine that was not built as a successor.
    /// The move is a swap per node. It neither allocates nor frees: `old` keeps
    /// the spent plan, to go with it.
    pub fn migrate_from(&mut self, old: &mut Engine) {
        if let Some(plan) = self.swap.take() {
            self.inner.apply_migration(&mut old.inner, &plan);
            old.spent = Some(plan);
        }
    }

    /// Whether the pending swap is structural: every node carries and
    /// nothing was added or removed. The worklet hard-cuts such a swap
    /// (declicked) and crossfades the rest. `false` for a fresh engine.
    pub fn swap_is_structural(&self) -> bool {
        self.swap.as_ref().is_some_and(|m| m.structural)
    }

    /// Audio outputs per frame (0 for a patch with no output).
    pub fn output_arity(&self) -> usize {
        self.inner.output_arity()
    }

    /// Set a knob by its address (`bass.cut`). Throws on an unknown one, one the score drives, or a value
    /// outside the declared range.
    pub fn set_param(&mut self, name: &str, value: f32) -> Result<(), JsError> {
        self.inner
            .set_param(name, value)
            .map_err(|e| JsError::new(&e.to_string()))
    }

    /// Set process `i`'s fader (held non-negative), on all it sends: to the
    /// master bus and to other processes. A stale index is ignored.
    pub fn set_voice_gain(&mut self, i: usize, gain: f32) {
        self.inner.set_voice_gain(i, gain);
    }

    /// Mute or unmute process `i`: its fader at zero. A stale index is ignored.
    pub fn set_voice_mute(&mut self, i: usize, mute: bool) {
        self.inner.set_voice_mute(i, mute);
    }

    /// Solo process `i`: it sounds as it does in the mix, through its buses and
    /// with what feeds it; everything not soloed is silent.
    pub fn set_voice_solo(&mut self, i: usize, solo: bool) {
        self.inner.set_voice_solo(i, solo);
    }

    /// Arm process `i` for the live keyboard, or `-1` to disarm. `midi_only`
    /// mutes the process's own pattern while armed; otherwise the pattern plays
    /// and a held key takes over. Arming one process disarms the others.
    pub fn arm(&mut self, voice: i32, midi_only: bool) {
        self.inner
            .arm(usize::try_from(voice).ok(), midi_only);
    }

    /// Live note-on for the armed process, as a MIDI pitch.
    pub fn note_on(&mut self, pitch: u8) {
        self.inner.note_on(pitch);
    }

    /// Live note-off for the armed process.
    pub fn note_off(&mut self, pitch: u8) {
        self.inner.note_off(pitch);
    }

    /// Release every held key.
    pub fn all_notes_off(&mut self) {
        self.inner.all_notes_off();
    }
}

/// MIDI for an [`Engine`] ([`fugue_midi`]): what the devices have said so far, and the table that
/// says what a key and a controller are for. It outlives the engines, and is for the worklet, as
/// they are: [`Midi::feed`] hands over a message with its time, and allocates nothing.
///
/// A table is written row by row, and taken up whole by [`Midi::use_map`]. Processes and knobs go
/// in it by their places in `manifest.voices` and `manifest.knobs`, and an edit may move
/// those: after each build the worklet writes the table again.
#[wasm_bindgen]
pub struct Midi {
    midi: fugue_midi::Midi,
    /// The table being written.
    map: Map,
    /// See [`Midi::turned`].
    turned: i32,
}

/// A channel, or with `-1` any.
fn channel(n: i32) -> Option<u8> {
    u8::try_from(n).ok()
}

#[wasm_bindgen]
impl Midi {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Midi {
        Midi { midi: fugue_midi::Midi::default(), map: Map::default(), turned: -1 }
    }

    /// Write the table of `Map::simple`: the keys play `process`, controllers turn its knobs in the order they
    /// are first touched, and channel 10 strikes the drums.
    pub fn simple(&mut self, engine: &Engine, process: usize) {
        self.map = engine.inner.manifest().midi_map(Some(process));
    }

    /// Write an empty table, with the squared law of strength (`v/127`, or its square) and a
    /// wheel that bends `bend_range` semitones each way.
    pub fn clear(&mut self, linear: bool, bend_range: f32) {
        let curve = if linear { fugue_midi::Curve::Linear } else { fugue_midi::Curve::Squared };
        self.map = Map { curve, bend_range, ..Map::default() };
    }

    /// Row `row` of 16: keys `first` to `last` of `channel`, 0 to 15 or -1 for any, play `process`.
    pub fn keys(&mut self, row: usize, on: i32, first: u8, last: u8, process: u16) {
        if let Some(row) = self.map.keys.get_mut(row) {
            *row = Some(Keys { channel: channel(on), first, last, process });
        }
    }

    /// Row `row` of 128: controller `number` of `channel` turns `knob` from `from` to `to`, 0 to 1 of
    /// its travel. `mode` is 0 for a position, 1 for one in 14 bits, and 2 (64 is none) or 3 (two's
    /// complement) for steps.
    #[allow(clippy::too_many_arguments)]
    pub fn control(&mut self, row: usize, on: i32, number: u8, knob: u16, from: f32, to: f32, mode: u8) {
        if let Some(row) = self.map.controls.get_mut(row) {
            let mode = [Mode::Absolute, Mode::Fine, Mode::Offset, Mode::TwosComplement][usize::from(mode.min(3))];
            *row = Some(Control { channel: channel(on), number, knob, from, to, mode });
        }
    }

    /// Take up the table that was written. A key that is down and plays something else now is let
    /// go of; with `rebuilt`, none is: `engine` is a new one, to which the old one's keys went
    /// ([`Engine::migrate_from`]) or which starts over, and the table is the same with its numbers.
    pub fn use_map(&mut self, engine: &mut Engine, rebuilt: bool) {
        let play = |event| {
            engine.inner.schedule(0, event);
        };
        if rebuilt {
            self.midi.rebuilt(0, self.map.clone(), play);
        } else {
            self.midi.set_map(0, self.map.clone(), play);
        }
    }

    /// Play one MIDI message, its bytes or as many of `a` and `b` as it has, on sample `at`. `now` is
    /// the first sample of the block to be rendered next, on the same clock (`currentFrame` in a
    /// worklet; `at` is a fraction rounded down). Whether it is on time, and moved nothing that waits:
    /// `ArrangementEngine::schedule`. One of 2 bytes or a System message may have anything after it.
    pub fn feed(&mut self, engine: &mut Engine, now: f64, at: f64, status: u8, a: u8, b: u8) -> bool {
        let len = match status {
            0xC0..=0xDF => 2,
            0xF0.. => 1,
            _ => 3,
        };
        let mut on_time = true;
        let turned = &mut self.turned;
        self.midi.feed(at as u64, &[status, a, b][..len], |event| {
            if let Event::Knob { knob, position } = event.event {
                *turned = i32::from(knob) << 14 | (position * 16383.0).round() as i32;
            }
            on_time &= engine.inner.schedule(now as u64, event);
        });
        on_time
    }

    /// The knob that [`Midi::feed`] turned last, as `knob << 14 | position`, the position 0 to 16383 of
    /// its travel, or -1 if none has since this was asked: for a page to show. One the score drives is
    /// told of too, and did not turn (`manifest.knobs[knob].driven`).
    pub fn turned(&mut self) -> i32 {
        core::mem::replace(&mut self.turned, -1)
    }

    /// The controller that moved last, as `channel << 14 | number << 7 | value`, or -1 if none
    /// has since this was asked: for a "learn" button.
    pub fn last_moved(&mut self) -> i32 {
        self.midi.last_moved().map_or(-1, |m| i32::from(m.channel) << 14 | i32::from(m.number) << 7 | i32::from(m.value))
    }

    /// Say where a knob is, 0 to 1 of its travel, for a controller that sends steps.
    pub fn knob_at(&mut self, knob: u16, position: f32) {
        self.midi.knob_at(knob, position);
    }
}

/// The page's limiter ([`fugue_eval::limiter`]) over its two channels. The
/// worklet runs it as the last node before the speakers, the page over a WAV bounce.
#[wasm_bindgen]
pub struct Limiter {
    inner: fugue_eval::limiter::Limiter,
    /// The left channel's block, then the right's.
    buf: Vec<f32>,
}

#[wasm_bindgen]
impl Limiter {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Limiter {
        Limiter { inner: fugue_eval::limiter::Limiter::new(SAMPLE_RATE as f32, 2), buf: vec![0.0; 2 * BLOCK] }
    }

    /// Address in wasm memory of a buffer for `frames` left samples, then as
    /// many right ones. Allocates only for a larger block than any before.
    pub fn buffer(&mut self, frames: usize) -> *mut f32 {
        let len = 2 * frames.min(MAX_BLOCK);
        if self.buf.len() < len {
            self.buf.resize(len, 0.0);
        }
        self.buf.as_mut_ptr()
    }

    /// Limit the block in the buffer, in place. No more than [`Limiter::buffer`]
    /// made room for.
    pub fn run(&mut self, frames: usize) {
        let frames = frames.min(self.buf.len() / 2);
        let (left, right) = self.buf.split_at_mut(frames);
        for (l, r) in left.iter_mut().zip(right) {
            let mut frame = [*l, *r];
            self.inner.step(&mut frame);
            [*l, *r] = frame;
        }
    }

    /// Frames from in to out.
    pub fn latency(&self) -> usize {
        self.inner.latency()
    }

    /// The most the level was turned down since the last call, in dB.
    pub fn reduction_db(&mut self) -> f32 {
        self.inner.reduction_db()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod playground;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// Smallest possible patch — a constant output. Tests that the wasm
    /// shim can construct an engine and step a block on a native target.
    /// Browser tests live in `tests/playground`.
    const HELLO_FUGUE: &str = r#"
        process main { out = 0.5 }
        main -> out
    "#;

    #[test]
    fn constructs_engine_and_steps_block() {
        let mut engine = Engine::try_new(HELLO_FUGUE).expect("compile + build");
        let out_arity = engine.output_arity();
        assert!(out_arity >= 1);
        let mut buf = vec![0.0_f32; 128 * out_arity];
        engine.step_block(&mut buf);
        // The patch outputs a constant 0.5; every frame should hold it.
        for &x in &buf {
            assert!((x - 0.5).abs() < 1e-6, "expected 0.5, got {x}");
        }
    }

    #[test]
    fn compile_failure_returns_error_string() {
        let r = Engine::try_new("process k(trig) {\n  out = sine(440\n}\n");
        let msg = r.err().expect("unclosed call should fail to compile");
        // The error carries the rendered diagnostic (message + line:col + caret):
        // the playground shows it verbatim.
        assert!(msg.starts_with("error:"), "{msg}");
        assert!(msg.contains("--> line"), "{msg}");
        assert!(msg.contains('^'), "{msg}");
    }

    #[test]
    fn hot_swap_replaces_engine() {
        let mut engine = Engine::try_new(HELLO_FUGUE).expect("initial build");
        let new_src = r#"
            process main { out = -0.25 }
            main -> out
        "#;
        engine.try_hot_swap(new_src).expect("hot swap succeeds");
        let mut buf = vec![0.0_f32; 16];
        engine.step_block(&mut buf);
        for &x in &buf {
            assert!((x + 0.25).abs() < 1e-6, "expected -0.25, got {x}");
        }
    }

    #[test]
    fn build_successor_carries_state_and_leaves_self_steppable() {
        // The playground crossfade renders the *old* engine alongside the
        // new one for one block, so `try_build_successor` must not disturb
        // `self` — it stays fully steppable. `migrate_from` then carries the
        // knobs, as it does in `try_hot_swap`.
        let src = r#"
            process main {
                level = param.lin(0.0, 1.0) 0.1
                out = level
            }
            main -> out
        "#;
        let mut engine = Engine::try_new(src).expect("compile + build");
        engine.set_param("main.level", 0.6).expect("set_param");

        let new_src = r#"
            // a trivial comment edit
            process main {
                level = param.lin(0.0, 1.0) 0.1
                out = level
            }
            main -> out
        "#;
        let mut next = engine
            .try_build_successor(new_src)
            .expect("successor builds");

        // `self` is untouched: still renders its set value, so it can
        // carry its half of the crossfade.
        let mut buf = vec![0.0_f32; 4];
        engine.step_block(&mut buf);
        assert!(
            (buf[0] - 0.6).abs() < 1e-6,
            "old engine still steppable at 0.6 (got {})",
            buf[0]
        );

        // The commit carries the knob forward.
        next.migrate_from(&mut engine);
        let mut buf2 = vec![0.0_f32; 4];
        next.step_block(&mut buf2);
        assert!(
            (buf2[0] - 0.6).abs() < 1e-6,
            "successor carried param 0.6 (got {})",
            buf2[0]
        );
    }

    #[test]
    fn hot_swap_carries_user_set_params_forward() {
        // A knob set by hand survives an edit elsewhere in the text.
        let src = r#"
            process main {
                level = param.lin(0.0, 1.0) 0.1
                out = level
            }
            main -> out
        "#;
        let mut engine = Engine::try_new(src).expect("compile + build");

        engine.set_param("main.level", 0.7).expect("set level");
        let mut buf = vec![0.0_f32; 4];
        engine.step_block(&mut buf);
        assert!((buf[0] - 0.7).abs() < 1e-6, "pre-swap param honoured");

        // Comment-only edit; declared default unchanged.
        let new_src = r#"
            // a trivial comment edit
            process main {
                level = param.lin(0.0, 1.0) 0.1
                out = level
            }
            main -> out
        "#;
        engine.try_hot_swap(new_src).expect("hot swap succeeds");

        let mut buf = vec![0.0_f32; 4];
        engine.step_block(&mut buf);
        assert!(
            (buf[0] - 0.7).abs() < 1e-6,
            "post-swap param must keep the slider value 0.7 (got {})",
            buf[0]
        );
    }

    #[test]
    fn hot_swap_preserves_transport_position() {
        // The scheduler's `sample_n` drives the cycle position. If it
        // resets to 0 on every hot_swap, every voice's beat-1 event
        // re-fires on every keystroke — live coding turns into an
        // unintentional re-trigger machine.
        let src = r#"
            tempo = 120bpm
            process k = drums.kick { freq = 55Hz; decay = 50ms; drive = 1.4; level = 0.32 }
            "1 ~ ~ ~" -> k
            k -> out
        "#;
        let mut engine = Engine::try_new(src).expect("compile + build");

        // Render a half-second (the kick fires at sample 0; the rest of
        // the buffer is the kick's tail decay or the gap before the
        // next event at 0.5s).
        let oa = engine.output_arity();
        let mut buf = vec![0.0_f32; 24_000 * oa];
        engine.step_block(&mut buf);

        // Hot-swap with an identical source (a comment edit).
        let new_src = r#"
            // edit
            tempo = 120bpm
            process k = drums.kick { freq = 55Hz; decay = 50ms; drive = 1.4; level = 0.32 }
            "1 ~ ~ ~" -> k
            k -> out
        "#;
        engine.try_hot_swap(new_src).expect("hot swap succeeds");

        // Render the *next* 24000 samples (sec 0.5 to 1.0). At 120 BPM a
        // cycle is 2 sec and only its first step is a strike, so the kick
        // strikes at 0 and 2 sec and this window holds none. If sample_n
        // had reset to 0, the kick at 0 would strike at sample 0 of this
        // buffer.
        let mut buf2 = vec![0.0_f32; 24_000 * oa];
        engine.step_block(&mut buf2);

        // So the first 100 ms should be quiet: the kick at 0 is over.
        let early_rms: f32 = buf2[..4_800]
            .iter()
            .map(|x| x * x)
            .sum::<f32>()
            / 4_800.0;
        // Without transport-restore, sample 0 of buf2 hosts a fresh
        // kick attack at full level. Asserting < 0.05 rules that out.
        assert!(
            early_rms.sqrt() < 0.05,
            "transport reset on hot_swap: a kick fired at sample 0 of the post-swap render (early-RMS {})",
            early_rms.sqrt()
        );
    }

    #[test]
    fn hot_swap_migrates_oscillator_phase() {
        // A structural (comment-only) edit must carry DSP state across the swap
        // — the successor continues the oscillator mid-cycle instead of
        // restarting at phase 0 (which clicks). docs/DESIGN.md "Hot-swap DSP
        // state migration".
        let src = "process main { out = saw_naive(220Hz) * 0.5 }\nmain -> out";
        let edited = "// retune-free edit\nprocess main { out = saw_naive(220Hz) * 0.5 }\nmain -> out";

        // Two identical engines stepped in lockstep: one is the migration donor,
        // the other an uninterrupted reference for the continued waveform.
        let mut donor = Engine::try_new(src).expect("build donor");
        let mut reference = Engine::try_new(src).expect("build reference");
        let mut warm = vec![0.0_f32; 100];
        donor.step_block(&mut warm);
        reference.step_block(&mut warm);

        // The comment edit preserves every node identity ⇒ structural swap.
        let mut successor = donor.try_build_successor(edited).expect("successor");
        assert!(
            successor.swap_is_structural(),
            "a comment-only edit must diff as structural (all nodes matched)"
        );

        // Migrate the donor's phase into the successor, then step the successor
        // and the uninterrupted reference one sample each: a carried phase makes
        // them agree to the sample.
        successor.migrate_from(&mut donor);
        let (mut a, mut b) = ([0.0_f32; 1], [0.0_f32; 1]);
        successor.step_block(&mut a);
        reference.step_block(&mut b);
        assert!(
            (a[0] - b[0]).abs() < 1e-6,
            "migrated phase must continue the waveform: successor {} vs reference {}",
            a[0],
            b[0]
        );

        // A fresh build at the same transport (no migration) restarts at phase 0
        // — so it must NOT match. This is what the migration buys.
        let mut fresh = Engine::try_new(edited).expect("fresh build");
        let mut c = [0.0_f32; 1];
        fresh.step_block(&mut c);
        assert!(
            (a[0] - c[0]).abs() > 1e-6,
            "a phase-0 restart should differ from the carried phase: {} vs {}",
            a[0],
            c[0]
        );
    }

    #[test]
    fn hot_swap_keeps_a_tremolos_phase() {
        // An edit that leaves a `tremolo` in place leaves its LFO in place: the
        // successor agrees with an uninterrupted reference to the sample. (An
        // edit of its rate: `tests/sessions/swap-constant.session`.)
        let src = "process main { out = saw_naive(110Hz) |> tremolo(3Hz, 0.9) }\nmain -> out";
        let edited = "// retune-free edit\nprocess main { out = saw_naive(110Hz) |> tremolo(3Hz, 0.9) }\nmain -> out";

        let mut donor = Engine::try_new(src).expect("build donor");
        let mut reference = Engine::try_new(src).expect("build reference");
        // Warm well past the LFO's first quarter-cycle (3 Hz ⇒ 4000 samples to a
        // quarter) so a phase-0 restart is unmistakably different from the
        // continued phase.
        let mut warm = vec![0.0_f32; 5_000];
        donor.step_block(&mut warm);
        reference.step_block(&mut warm);

        let mut successor = donor.try_build_successor(edited).expect("successor");
        successor.migrate_from(&mut donor);

        let (mut a, mut b) = ([0.0_f32; 1], [0.0_f32; 1]);
        successor.step_block(&mut a);
        reference.step_block(&mut b);
        assert!(
            (a[0] - b[0]).abs() < 1e-6,
            "the LFO must go on: successor {} vs reference {}",
            a[0],
            b[0]
        );

        // Negative control: a cold build starts both phases at 0. It must differ.
        let mut fresh = Engine::try_new(edited).expect("fresh build");
        let mut c = [0.0_f32; 1];
        fresh.step_block(&mut c);
        assert!(
            (a[0] - c[0]).abs() > 1e-6,
            "a cold restart should differ from the carried phases: {} vs {}",
            a[0],
            c[0]
        );
    }

    #[test]
    fn structural_flag_false_when_a_node_is_added() {
        // Adding a stage to the chain re-paths the downstream nodes and adds a
        // node, so the diff is non-structural — the worklet keeps the masking
        // fade rather than hard-cutting.
        let src = "process main { out = saw_naive(220Hz) * 0.5 }\nmain -> out";
        let added = "process main { out = saw_naive(220Hz) * 0.5 |> lpf(1kHz, 0.7) }\nmain -> out";
        let engine = Engine::try_new(src).expect("build");
        let successor = engine.try_build_successor(added).expect("successor builds");
        assert!(
            !successor.swap_is_structural(),
            "adding a node must diff as non-structural"
        );
    }

    #[test]
    fn hot_swap_migrates_held_poly_chord() {
        // A held / ringing poly chord must survive a structural edit: the pool
        // slots + per-slot engine state carry, so the notes keep sounding. A
        // plain rebuild (transport carried but pool empty) would drop them — the
        // onset already passed, so no slot re-allocates this block.
        let src = r#"
            tempo = 120bpm
            process pad(note, gate, trig) voices 4 {
                out = saw_naive(note) * adsr(1ms, 10ms, 0.8, 5s, gate, trig) * 0.3
            }
            "c3 e3 g3" -> pad
            pad -> out
        "#;
        let edited = r#"
            // comment edit — structural
            tempo = 120bpm
            process pad(note, gate, trig) voices 4 {
                out = saw_naive(note) * adsr(1ms, 10ms, 0.8, 5s, gate, trig) * 0.3
            }
            "c3 e3 g3" -> pad
            pad -> out
        "#;
        // Step ~1/12 cycle (8000 samples @ 120bpm/48k): mid-way through the
        // first note, which spans [0, 1/3 cycle). Its onset is now in the past.
        let mut donor = Engine::try_new(src).expect("build");
        let oa = donor.output_arity();
        let mut warm = vec![0.0_f32; 8_000 * oa];
        donor.step_block(&mut warm);

        // Two successors off the same donor: one migrated, one left fresh. Both
        // carry transport (so neither re-onsets the first note this block); only
        // the migrated one carries the sounding pool.
        let mut migrated = donor.try_build_successor(edited).expect("migrated successor");
        let mut fresh = donor.try_build_successor(edited).expect("fresh successor");
        assert!(migrated.swap_is_structural(), "comment edit on a poly voice is structural");
        migrated.migrate_from(&mut donor);

        let peak = |e: &mut Engine| -> f32 {
            let mut buf = vec![0.0_f32; 256 * oa];
            e.step_block(&mut buf);
            buf.iter().fold(0.0_f32, |m, x| m.max(x.abs()))
        };
        let migrated_peak = peak(&mut migrated);
        let fresh_peak = peak(&mut fresh);
        assert!(
            migrated_peak > 0.02,
            "the held chord must keep sounding after migration (peak {migrated_peak})"
        );
        assert!(
            fresh_peak < 0.005,
            "a plain rebuild loses the held chord — the onset already passed (peak {fresh_peak})"
        );
    }

    #[test]
    fn hot_swap_carries_value_mod_hold() {
        // The S&H `carry` of a value-pattern mod must migrate. A mono melodic
        // voice's pitch (`{proc}_note`) is a value mod; during a rest — or a
        // held note, whose continuation fragments are not onsets — the block
        // query returns no onset and the hold falls back to `carry`. Without
        // the migration every swap re-seeds carry at 0.0, snapping the ringing
        // release tail to a 0 Hz oscillator until the pattern's next onset.
        let src = r#"
            tempo = 120bpm
            process lead(note, gate, trig) {
                out = saw_naive(note) * adsr(1ms, 10ms, 0.8, 2s, gate, trig) * 0.3
            }
            "c3 ~ ~ ~" -> lead
            lead -> out
        "#;
        let edited = r#"
            // retune-free edit
            tempo = 120bpm
            process lead(note, gate, trig) {
                out = saw_naive(note) * adsr(1ms, 10ms, 0.8, 2s, gate, trig) * 0.3
            }
            "c3 ~ ~ ~" -> lead
            lead -> out
        "#;
        // 120 bpm ⇒ one cycle = 2 s = 96 000 samples; the note gates over
        // [0, 0.25). Warm to sample 30 000 — inside the rest, tail ringing.
        let mut donor = Engine::try_new(src).expect("build donor");
        let mut reference = Engine::try_new(src).expect("build reference");
        let mut blk = [0.0_f32; 128];
        for _ in 0..(30_000 / 128) {
            donor.step_block(&mut blk);
            reference.step_block(&mut blk);
        }

        let mut successor = donor.try_build_successor(edited).expect("successor");
        successor.migrate_from(&mut donor);

        // With note-carry + env/phase migration the successor's tail matches
        // the uninterrupted reference sample-for-sample. Without the carry the
        // saw collapses to 0 Hz (DC at the frozen phase) and diverges at once.
        let (mut a, mut b) = ([0.0_f32; 512], [0.0_f32; 512]);
        successor.step_block(&mut a);
        reference.step_block(&mut b);
        for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
            assert!(
                (x - y).abs() < 1e-5,
                "migrated tail must keep its pitch through the rest: sample {i}, successor {x} vs reference {y}"
            );
        }
    }

    #[test]
    fn fade_path_does_not_double_allocate_onsets() {
        // The worklet's non-structural path renders the outgoing engine's
        // fade-out block FIRST (allocating pool slots for any onset in it),
        // then migrates — carrying those slots — then re-renders the same
        // block on the successor, whose transport still points at its start.
        // Without the resume guard the successor re-allocates the same onsets:
        // the note doubles (~+6 dB) and burns a second slot.
        let base = r#"
            tempo = 120bpm
            process pad(note, gate, trig) voices 4 {
                out = saw_naive(note) * adsr(1ms, 10ms, 0.8, 1s, gate, trig) * 0.3
            }
            "~ c3 ~ ~" -> pad
            pad -> out
        "#;
        // Adding a (silent) voice makes the diff non-structural — the fade
        // path — while leaving `pad` matched so its pool carries.
        let edited = r#"
            tempo = 120bpm
            process pad(note, gate, trig) voices 4 {
                out = saw_naive(note) * adsr(1ms, 10ms, 0.8, 1s, gate, trig) * 0.3
            }
            process extra(gate, trig) { out = sine(2kHz) * adsr(1ms, 10ms, 0.5, 50ms, gate, trig) * 0.0 }
            "~ c3 ~ ~" -> pad
            "1 ~ ~ ~" -> extra
            pad -> out
            extra -> out
        "#;
        // The onset lands at 0.25 cycle = sample 24 000; warm to 23 936 so it
        // falls 64 samples into the swap block.
        let mut donor = Engine::try_new(base).expect("build donor");
        let mut reference = Engine::try_new(base).expect("build reference");
        let mut blk = [0.0_f32; 128];
        for _ in 0..(23_936 / 128) {
            donor.step_block(&mut blk);
            reference.step_block(&mut blk);
        }

        let mut successor = donor.try_build_successor(edited).expect("successor");
        assert!(!successor.swap_is_structural(), "added voice must diff non-structural");

        // Worklet fade order: old renders the swap block, then migrate, then
        // the successor re-renders that block as its fade-in half.
        donor.step_block(&mut blk);
        successor.migrate_from(&mut donor);
        successor.step_block(&mut blk);

        // Settle past the attack on both sides and compare peaks: a doubled
        // allocation sums two same-pitch saws (~2×); a single carried slot
        // tracks the reference.
        let peak = |e: &mut Engine, blocks: usize| -> f32 {
            let mut m = 0.0_f32;
            let mut buf = [0.0_f32; 128];
            for _ in 0..blocks {
                e.step_block(&mut buf);
                m = buf.iter().fold(m, |acc, x| acc.max(x.abs()));
            }
            m
        };
        reference.step_block(&mut blk); // the swap block, uninterrupted
        let m = peak(&mut successor, 40);
        let r = peak(&mut reference, 40);
        assert!(
            m < r * 1.25,
            "onset in the swap block must not double-allocate: migrated peak {m} vs reference {r}"
        );
        assert!(
            m > r * 0.5,
            "the resume guard must not swallow the genuine note: migrated peak {m} vs reference {r}"
        );
    }

    #[test]
    fn live_voiced_slots_survive_pool_shrink() {
        // The keys that are down are carried across a swap; if the edit shrank
        // `voices N`, the newest take the voices there are.
        let src = r#"
            tempo = 120bpm
            process pad(note, gate, trig) voices 4 {
                out = saw_naive(note) * adsr(1ms, 10ms, 0.8, 200ms, gate, trig) * 0.2
            }
            "c3 e3 g3" -> pad
            pad -> out
        "#;
        let edited = r#"
            tempo = 120bpm
            process pad(note, gate, trig) voices 2 {
                out = saw_naive(note) * adsr(1ms, 10ms, 0.8, 200ms, gate, trig) * 0.2
            }
            "c3 e3 g3" -> pad
            pad -> out
        "#;
        let mut donor = Engine::try_new(src).expect("build donor");
        donor.arm(0, false);
        donor.note_on(60);
        donor.note_on(64);
        donor.note_on(67);
        let mut blk = [0.0_f32; 128];
        donor.step_block(&mut blk); // the three keys take three voices

        let mut successor = donor.try_build_successor(edited).expect("successor");
        donor.step_block(&mut blk); // worklet fade order
        successor.migrate_from(&mut donor);
        successor.step_block(&mut blk);

        // Release everything and keep stepping.
        successor.all_notes_off();
        for _ in 0..20 {
            successor.step_block(&mut blk);
        }
    }

    #[test]
    fn tempo_edit_preserves_bar_position() {
        // A tempo edit changes cycle_per_sample; carrying the raw sample count
        // would teleport the playhead within the bar. The transport restore
        // must preserve the *musical* position — and stay bit-exact when the
        // tempo is unchanged (idle-swap byte-identity).
        let src_120 = r#"
            tempo = 120bpm
            process k = drums.kick
            "1 ~ ~ ~" -> k
            k -> out
        "#;
        let src_60 = r#"
            tempo = 60bpm
            process k = drums.kick
            "1 ~ ~ ~" -> k
            k -> out
        "#;
        let mut donor = Engine::try_new(src_120).expect("build");
        let mut blk = [0.0_f32; 128];
        for _ in 0..100 {
            donor.step_block(&mut blk);
        }
        let at = donor.inner.transport_snapshot();

        let halved = donor.try_build_successor(src_60).expect("tempo successor");
        let bt = halved.inner.transport_snapshot();
        let pos_a = at.sample_n as f64 * at.cycle_per_sample;
        let pos_b = bt.sample_n as f64 * bt.cycle_per_sample;
        assert!(
            (pos_a - pos_b).abs() < 1e-9,
            "tempo edit must keep the bar position: {pos_a} cycles vs {pos_b} cycles"
        );

        let same = donor.try_build_successor(src_120).expect("idle successor");
        assert_eq!(
            same.inner.transport_snapshot().sample_n,
            at.sample_n,
            "unchanged tempo must carry sample_n verbatim (byte-identity)"
        );
    }

    #[test]
    fn voice_reorder_keeps_signal_carry_structural() {
        // Signal mods match by (voice name, param name), not indices — so
        // reordering voice declarations keeps every carry (state, LFO phase)
        // and the swap stays structural (hard-cut, no masking fade needed).
        let src = r#"
            tempo = 120bpm
            m1 = sine(0.3Hz)
            m2 = sine(0.7Hz)
            process va(gate, trig) {
                cut = param.log(300Hz, 5kHz) 1kHz |> smooth(10ms)
                out = (noise(31) |> bpf(cut, 3.0)) * adsr(1ms, 50ms, 0.0, 10ms, gate, trig) * 0.3
            }
            process vb(gate, trig) {
                cut = param.log(300Hz, 5kHz) 1.5kHz |> smooth(10ms)
                out = (noise(7) |> bpf(cut, 1.1)) * adsr(1ms, 50ms, 0.0, 10ms, gate, trig) * 0.3
            }
            "1 ~ 1 ~" -> va
            "~ 1 ~ 1" -> vb
            500Hz + m1*200Hz -> va.cut
            900Hz + m2*300Hz -> vb.cut
            va -> out
            vb -> out
        "#;
        let reordered = r#"
            tempo = 120bpm
            m1 = sine(0.3Hz)
            m2 = sine(0.7Hz)
            process vb(gate, trig) {
                cut = param.log(300Hz, 5kHz) 1.5kHz |> smooth(10ms)
                out = (noise(7) |> bpf(cut, 1.1)) * adsr(1ms, 50ms, 0.0, 10ms, gate, trig) * 0.3
            }
            process va(gate, trig) {
                cut = param.log(300Hz, 5kHz) 1kHz |> smooth(10ms)
                out = (noise(31) |> bpf(cut, 3.0)) * adsr(1ms, 50ms, 0.0, 10ms, gate, trig) * 0.3
            }
            "1 ~ 1 ~" -> va
            "~ 1 ~ 1" -> vb
            500Hz + m1*200Hz -> va.cut
            900Hz + m2*300Hz -> vb.cut
            vb -> out
            va -> out
        "#;
        let mut donor = Engine::try_new(src).expect("build donor");
        let mut blk = [0.0_f32; 128];
        for _ in 0..50 {
            donor.step_block(&mut blk);
        }
        let successor = donor.try_build_successor(reordered).expect("successor");
        assert!(
            successor.swap_is_structural(),
            "a pure voice reorder carries everything by name — it must stay structural"
        );
    }

    #[test]
    fn hot_swap_carry_over_snaps_smoothed_params() {
        // Smoothed params have a `target` (where set_param writes) and a
        // `current` (the interpolated audio-rate sample). Naïvely
        // carrying the target across hot_swap would leave `current` at
        // the build-time default, and the smoother would audibly glide
        // from default to user value over `smooth_seconds` on every
        // keystroke. The migration snaps both.
        let src = r#"
            process main {
                level = param.lin(0.0, 1.0) 0.0 |> smooth(100ms)
                out = level
            }
            main -> out
        "#;
        let mut engine = Engine::try_new(src).expect("compile + build");

        engine.set_param("main.level", 0.7).expect("set level");
        // Drain the smoothing — give the smoother long enough that
        // current reaches target.
        let mut buf = vec![0.0_f32; 48_000];
        engine.step_block(&mut buf);
        assert!(
            (buf.last().copied().unwrap_or(0.0) - 0.7).abs() < 1e-3,
            "pre-swap smoother converged to target",
        );

        let new_src = r#"
            // edit
            process main {
                level = param.lin(0.0, 1.0) 0.0 |> smooth(100ms)
                out = level
            }
            main -> out
        "#;
        engine.try_hot_swap(new_src).expect("hot swap succeeds");

        // First sample after swap must already be at 0.7 (no glide
        // from 0.0). If snap is missing, the smoother starts at
        // current=0 and the first sample would be coef*0 + (1-coef)*0.7
        // ≈ 1e-4 at 100ms smoothing — far from 0.7.
        let mut buf = vec![0.0_f32; 4];
        engine.step_block(&mut buf);
        assert!(
            (buf[0] - 0.7).abs() < 1e-3,
            "post-swap first sample must skip the glide (got {})",
            buf[0]
        );
    }

    #[test]
    fn hot_swap_honours_changed_declared_default() {
        // Counter-bug: when the user edits the source's *declared
        // default* for a param they HAVEN'T dragged, the new engine
        // must pick up the new default. Naively carrying every value
        // across hot_swap would lock the engine to the original
        // default forever — defeating the whole point of "edit and
        // hear it" hot-reload.
        let src = r#"
            process main {
                level = param.lin(0.0, 1.0) 0.1
                out = level
            }
            main -> out
        "#;
        let mut engine = Engine::try_new(src).expect("compile + build");

        // User does NOT touch the slider. Param sits at its declared
        // default 0.1.
        let mut buf = vec![0.0_f32; 4];
        engine.step_block(&mut buf);
        assert!((buf[0] - 0.1).abs() < 1e-6);

        // User edits the declared default in the source.
        let new_src = r#"
            process main {
                level = param.lin(0.0, 1.0) 0.8
                out = level
            }
            main -> out
        "#;
        engine.try_hot_swap(new_src).expect("hot swap succeeds");

        let mut buf = vec![0.0_f32; 4];
        engine.step_block(&mut buf);
        assert!(
            (buf[0] - 0.8).abs() < 1e-6,
            "new declared default must take effect (got {})",
            buf[0]
        );
    }

    #[test]
    fn hot_swap_keeps_old_engine_on_compile_failure() {
        let mut engine = Engine::try_new(HELLO_FUGUE).expect("initial build");
        let r = engine.try_hot_swap("garbage that won't parse !!!");
        assert!(r.is_err(), "bad source must surface as error");
        // Old engine keeps running.
        let mut buf = vec![0.0_f32; 16];
        engine.step_block(&mut buf);
        for &x in &buf {
            assert!((x - 0.5).abs() < 1e-6, "old engine kept running");
        }
    }

    /// The tap through the exports, the way the page reads it.
    #[test]
    fn the_exports_hand_over_the_engines_tap() {
        let src = "process a() { out = 0.5 }\nprocess b() {\n k = param.log(20Hz, 2kHz) 110Hz\n out = k / 440Hz\n}\n\"110 ~\" -> b.k\na -> out\nb -> out\n";
        let mut engine = Engine::try_new(src).expect("compile + build");
        let m: serde_json::Value = serde_json::from_str(&engine.manifest()).unwrap();
        assert_eq!(m["voices"][1]["address"], "b");
        assert_eq!(
            m["knobs"][0],
            serde_json::json!({
                "address": "b.k", "voice": 1, "span": {"start": 41, "end": 72}, "slot": 10,
                "driven": true, "name": "b.k", "type": "quantity", "unit": "Hz", "default": 110.0,
                "range": [20.0, 2000.0], "smooth_seconds": null, "taper": "log",
            })
        );
        assert_eq!(m["routes"][0]["kind"], "knob");
        assert_eq!(m["tap_len"], 12);
        let span = serde_json::json!({"start": src.find("110 ~").unwrap(), "end": src.find(" ~\"").unwrap()});
        let events: serde_json::Value = serde_json::from_str(&engine.events(0, 0.0, 96_000.0)).unwrap();
        assert_eq!(events[0]["span"], span);
        assert_eq!(events[0]["value"], 110.0);
        assert_eq!(engine.events(9, 0.0, 1.0), "[]", "no such route");

        engine.render(128, false);
        engine.set_voice_mute(0, true);
        engine.render(128, false);
        let at = engine.tap();
        engine.render(128, false);
        assert_eq!(engine.tap(), at, "the buffer never moves");
        let tap = engine.inner.tap();
        assert_eq!((tap[0], tap[4], tap[7], tap[10]), (384.0, 0.0, 0.25, 110.0), "{tap:?}");
    }

    #[test]
    fn hot_swap_carries_voice_mixer_state() {
        // Mixer-strip analogue of `hot_swap_carries_user_set_params_forward`:
        // a mute set before the edit must survive the rebuild.
        let src = r#"
            process a() {
                freq = param.lin(20Hz, 2000Hz) 110Hz
                out = saw_naive(freq)
            }
            process b() {
                freq = param.lin(20Hz, 2000Hz) 110Hz
                out = saw_naive(freq)
            }
            a -> out
            b -> out
        "#;
        let mut engine = Engine::try_new(src).expect("compile + build");
        engine.set_voice_mute(1, true);

        let new_src = r#"
            // a trivial comment edit
            process a() {
                freq = param.lin(20Hz, 2000Hz) 110Hz
                out = saw_naive(freq)
            }
            process b() {
                freq = param.lin(20Hz, 2000Hz) 110Hz
                out = saw_naive(freq)
            }
            a -> out
            b -> out
        "#;
        engine.try_hot_swap(new_src).expect("hot swap succeeds");

        let oa = engine.output_arity();
        let mut buf = vec![0.0_f32; 2048 * oa];
        engine.step_block(&mut buf);
        let tap = engine.inner.tap();
        assert!(tap[7] < 1e-6, "voice b mute must carry across hot_swap: {}", tap[7]);
        assert!(tap[4] > 0.01, "voice a still audible after swap: {}", tap[4]);
    }

    #[test]
    fn dynamic_position_clamp_hard_clamps_overshoot() {
        // `clamp_unit` guards dynamic pan/binaural positions. In range it is
        // a bit-exact pass-through (pinned end-to-end by K-Golden: the
        // binaural render hashes do not move with it); out of range it
        // must hard-clamp, so az = +2 renders byte-identically to az = +1.
        // The position is `0·sine + K` to stay a dynamic node — a literal K
        // const-folds and never reaches the in-graph clamp.
        let src = |k: &str| {
            format!(
                r#"
                process main {{
                    out = sine(220Hz) * 0.2 |> binaural(0.0 * sine(440Hz) + {k}, 0)
                }}
                main -> out
                "#
            )
        };
        let render = |src: &str| {
            let mut e = Engine::try_new(src).expect("compile + build");
            let oa = e.output_arity();
            let mut buf = vec![0.0_f32; 512 * oa];
            e.step_block(&mut buf);
            buf
        };
        let over = render(&src("2.0"));
        let edge = render(&src("1.0"));
        let mid = render(&src("0.5"));
        assert_eq!(over, edge, "az=+2 must clamp to the az=+1 render");
        assert_ne!(mid, edge, "sanity: az=0.5 must differ from az=+1");
    }

    #[test]
    fn render_writes_what_step_block_writes() {
        // The worklet reads `render`'s own buffer through a view of wasm
        // memory; it must hold exactly what `step_block` would have written,
        // block after block, for a mono and a stereo patch.
        for src in [
            "process main { out = saw_naive(110Hz) * 0.3 }\nmain -> out",
            "process main { out = (saw_naive(110Hz), sine(220Hz)) * 0.3 }\nmain -> out",
        ] {
            let mut a = Engine::try_new(src).expect("build a");
            let mut b = Engine::try_new(src).expect("build b");
            let oa = a.output_arity();
            let mut want = vec![0.0_f32; 128 * oa];
            for _ in 0..4 {
                a.render(128, false);
                b.step_block(&mut want);
                assert_eq!(&a.rendered()[..128 * oa], &want[..], "{src}");
            }
        }
    }

    #[test]
    fn render_live_reads_the_live_buffer() {
        let mut e = Engine::try_new("process main(in: audio) { out = in * 0.5 }\nlive -> main -> out").expect("build");
        for (i, x) in e.live.iter_mut().enumerate() {
            *x = i as f32 / 128.0;
        }
        e.render(128, true);
        for i in 0..128 {
            assert!((e.rendered()[i] - 0.5 * i as f32 / 128.0).abs() < 1e-6, "frame {i}");
        }
        // Not live: the buffer is ignored.
        e.render(128, false);
        assert!(e.rendered()[..128].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn render_never_reallocates_its_buffers_at_the_block_size() {
        // The worklet keeps one view per engine: the addresses must not move
        // while blocks stay at 128 frames.
        let mut e = Engine::try_new("process main { out = sine(220Hz) }\nmain -> out").expect("build");
        let (out, live) = (e.out_ptr(), e.live_ptr() as *const f32);
        for _ in 0..100 {
            e.render(128, true);
            e.tap();
        }
        assert_eq!(e.out_ptr(), out);
        assert_eq!(e.live_ptr() as *const f32, live);
    }

    #[test]
    fn a_bad_pattern_atom_points_at_its_line_and_column() {
        let src = "process k(note, gate) { out = saw(note) * ar(1ms, 10ms, gate) }\n\"c3 zz9 e3\" -> k\n";
        let err = Engine::try_new(src).err().expect("zz9 is not a note");
        assert!(err.contains("`zz9`"), "{err}");
        assert!(err.contains("--> line 2, col 5"), "{err}");
        assert!(err.contains("^^^"), "the caret underlines the atom: {err}");
        assert!(!err.contains("source byte"), "{err}");
        // The same through a hot swap.
        let mut e = Engine::try_new(HELLO_FUGUE).expect("build");
        let err = e.try_hot_swap(src).expect_err("swap refuses");
        assert!(err.contains("--> line 2, col 5"), "{err}");
    }

    #[test]
    fn a_panic_leaves_its_message_for_the_page() {
        install_panic_hook();
        let _ = take_panic();
        let r = std::panic::catch_unwind(|| panic!("the engine fell over"));
        assert!(r.is_err());
        let msg = take_panic().expect("the hook kept the message");
        assert!(msg.contains("the engine fell over"), "{msg}");
        assert_eq!(take_panic(), None, "cleared on read");
    }
}
