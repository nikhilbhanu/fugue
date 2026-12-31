// fugue.fm — the Playground page.
//
//   - Fetch the song set (patches/index.json) and drive the file tabs and the
//     browse drawer.
//   - Mount CodeMirror 6 (vendor/codemirror.js) with a small fugue
//     StreamLanguage; ⌘↵ evaluates the file, ⇧⌥F formats it.
//   - Drive the shared EngineCore (engine-core.js): Play starts the active
//     file, an edit hot-swaps it, another file loads a fresh engine.
//   - Build the mixer from each build's list of processes; the meters, the spectrum
//     and the scope read the engine's meter posts and an AnalyserNode.

import {
  EditorState, StateField, StateEffect, Transaction, ChangeSet, MapMode,
  EditorView, keymap, lineNumbers, highlightActiveLine,
  highlightActiveLineGutter, drawSelection, Decoration, WidgetType,
  defaultKeymap, history, historyKeymap, indentWithTab,
  StreamLanguage, syntaxHighlighting, HighlightStyle, bracketMatching, autocompletion, tags,
} from "./vendor/codemirror.js";
import { EngineCore, SAMPLE_RATE, wasmOnMainThread } from "./engine-core.js";
import { Steps } from "./steps.js";
import { parseParams, paramFrac, turned, typedBack, completions, useItem } from "./knobs.js";
import { gapEdits } from "./format.js";
import { replacesAll, FromTop } from "./piece.js";
import { WAV_LIMIT, wavBytes, renderWav } from "./bounce.js";
import { renderNav, REPO_URL } from "./nav.js";
import { detectPitch, nearestNote, Reading } from "./tuner.js";

const $ = (sel) => document.querySelector(sel);

/* ───────────────────────────────────────────────────────────────────
   store.js — a ~12-line Zustand-shaped store. Zero dependencies.
   One source of truth for discrete UI state; components subscribe.
   (Per-frame render scratch — meter peak-hold, FFT accumulators — and
   file contents are NOT in here; they stay as plain module locals.)
   ─────────────────────────────────────────────────────────────────── */
function createStore(init) {
  let state = init;
  const subs = new Set();
  return {
    get: () => state,
    set: (patch) => {
      state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
      subs.forEach((fn) => fn(state));
    },
    subscribe: (fn) => { subs.add(fn); return () => subs.delete(fn); },
  };
}

// The page's own master among the processes: with a space in it, it is no process's name.
const MASTER = "the master";

const store = createStore({
  activeFile: null,        // filename string
  figTab: "spectrum",      // spectrum | scope
  frozen: false,
  specInteg: 200,          // ms — temporal averaging
  specSmooth: 20,          // %  — spectral smoothing
  specFloor: -96,          // dB — display floor
  scopeWindow: 14,         // ms — scope display window (post-trigger)
  voices: {},              // name -> { gain, mute, solo }; plus MASTER
  voiceOrder: [],          // index -> process name (from the worklet ack)
  armable: new Set(),      // names of the processes that can take live MIDI
  armedVoice: null,        // the process the keyboard plays, or null
  armedMode: "override",   // "override" (pattern + live) | "midi-only" (live only)
  engineState: "idle",     // idle | loading | running | paused | muted | error
  bouncing: false,         // offline WAV bounce in progress (transient — set by bounceToWav)
  mview: "code",           // mobile single-pane view: code | panels (desktop ignores it)
});

// File contents + dirty flags live outside the reactive store — they
// change on every keystroke and don't need to fan out to syncUI.
let fileContents = {};     // name -> source string
let fileDirty = {};        // name -> bool
let mountedFile = null;    // which file CodeMirror currently holds

function logEvent(msg) {
  $("#log-msg").textContent = msg;
  $("#log-ts").textContent = new Date().toTimeString().slice(0, 8);
}

// What the log says of a patch that no line sends to `out`, of which nothing is played.
function unheard() {
  const { heard, voices } = core.manifest;
  return heard ? null : `nothing is sent to out: add \`${voices[0]?.address ?? "name"} -> out\``;
}

// `#engine-state` carries a leading status dot (the orange/grey bullet);
// rewriting its textContent would blow that span away on every update.
function setEngineState(label, kind /* "running" | "idle" | "err" */) {
  const el = $("#engine-state");
  if (!el) return;
  el.classList.remove("idle", "err");
  if (kind === "idle" || kind === "err") el.classList.add(kind);
  el.innerHTML = `<span class="dot"></span>`;
  el.append(label); // it may have a file's name in it
}

const setVoice = (name, patch) => {
  store.set((s) => ({ voices: { ...s.voices, [name]: { ...s.voices[name], ...patch } } }));
  pushVoiceToEngine(name, patch);
};

/* ───────────────────────────────────────────────────────────────────
   Song set — fetch the manifest build.sh generated, then each source.
   ─────────────────────────────────────────────────────────────────── */
const NEW_FILE_SOURCE = "process main { out = sine(220Hz) * 0.2 }\nmain -> out\n";
let songs = {};            // name -> the song as shipped, in the order they are listed

async function loadPatches() {
  try {
    const r = await fetch("./patches/index.json");
    if (r.ok) {
      const names = await r.json();
      if (Array.isArray(names) && names.length) {
        const entries = await Promise.all(names.map(async (n) => {
          const fr = await fetch("./patches/" + n);
          return [n, fr.ok ? await fr.text() : `// failed to load ${n}\n`];
        }));
        return Object.fromEntries(entries);
      }
    }
  } catch { /* reported below */ }
  // Without the song set the page still works, on one new file.
  logEvent("could not load the songs");
  return { "untitled-1.fugue": NEW_FILE_SOURCE };
}

// Open a song in a tab, or show its tab if it is open.
function openSong(name) {
  if (!songs[name]) return;
  if (fileContents[name] === undefined) {
    fileContents[name] = songs[name];
    fileDirty[name] = false;
    renderFileTabs();
  }
  switchFile(name);
}

/* ───────────────────────────────────────────────────────────────────
   Audio — the shared EngineCore (engine-core.js) owns the AudioContext,
   the worklet and the wasm. This page sends it sources, mixer moves and
   MIDI messages, and reads back meters for the mixer, the figures and the
   pattern-step highlight.
   ─────────────────────────────────────────────────────────────────── */
const TOO_HEAVY = "too heavy to play";
const core = new EngineCore({
  onReady: (ack) => onEngineReady(ack),
  onError: (msg) => onEngineError(msg),
  onFatal: (msg) => onEngineFatal(msg),
  onOverload: (msg) => {
    store.set({ engineState: "muted" });
    showBootError(msg, TOO_HEAVY);
    logEvent(`muted: ${TOO_HEAVY}`);
  },
  // What the button says is what sounds, also when the system took the audio.
  onState: () => {
    const { engineState } = store.get();
    if (engineState === "running" && !core.running) store.set({ engineState: "paused" });
    else if (engineState === "paused" && core.sounding) store.set({ engineState: broken ? "error" : "running" });
    else syncUI(store.get()); // after a failed edit the state stays "error"
  },
  onMeter: ({ cpu, tap }) => { latestCpu = cpu; if (!Number.isFinite(tap[2] + tap[3])) soundRanAway(); },
  onTurned: (turns) => turnedByController(turns),
  onWarning: (msg) => { console.warn(`fugue: ${msg}`); logEvent(msg); },
  onInput: (on) => { logEvent(on ? "input plugged in" : "input unplugged"); refreshPlug(); },
  onNoInput: (msg) => showBootError(msg, NO_INPUT),
});
let playingFile = null;  // the file the engine was last loaded with
let broken = false;      // the last text sent does not compile: what plays is one before it
const handSent = new Map(); // knob address -> the value a drag or a controller last gave it
// Where the engine that plays has a knob by hand and not by its text, for Record: address -> value.
const knobsByHand = new Map();
const knobsSinceSent = new Set(); // those turned since a text was last sent
let knobDefaults = new Map();     // address -> the default in the text that plays
const fromTop = new FromTop(); // whether the next build starts at the beginning
let freqData = null;     // Float32Array — analyser frequency bins (dB)
let timeData = null;     // Float32Array — analyser time-domain samples
// DSP load (render time / block budget, 0..1), null until the first report.
let latestCpu = null;

// Paint the header version pill from the wasm `version()` export.
function paintVersionPill(m) {
  const pill = $("#version-pill");
  const txt = $("#version-text");
  if (!pill || !txt) return;
  txt.textContent = `v${m.version()}`;
  pill.classList.remove("cold");
}

// `msg` is the full rendered diagnostic (message + line:col + caret block) —
// shown verbatim in the monospace strip. `head` labels the context. `retry`
// shows the restart button (the engine stopped and needs a new start).
function showBootError(msg, head = "compile error", retry = false) {
  const el = $("#boot-error");
  if (!el) return;
  const headEl = $("#boot-error-head");
  if (headEl) headEl.textContent = head;
  // The split puts each character NOT_AN_ARROW matched at an odd index.
  $("#boot-error-msg").replaceChildren(...msg.split(new RegExp(`(${NOT_AN_ARROW.source})`)).map((part, i) => {
    if (i % 2 === 0) return part;
    const span = document.createElement("span");
    span.className = "no-liga";
    span.textContent = part;
    return span;
  }));
  $("#boot-error-retry").hidden = !retry;
  el.hidden = false;
  // Pane is on screen → the status-bar "show" affordance isn't needed.
  setErrorToggle(false);
}

// Collapse the pane but keep the error addressable: the status-bar "show"
// button re-surfaces it. Distinct from hideBootError, which fully clears on a
// successful build.
function collapseBootError() {
  const el = $("#boot-error");
  if (el) el.hidden = true;
  setErrorToggle(true);
}

function hideBootError() {
  const el = $("#boot-error");
  if (el) el.hidden = true;
  setErrorToggle(false);
}

// The status-bar "show" button is visible only while a compile error is
// collapsed (error still active, pane hidden by the user).
function setErrorToggle(visible) {
  const btn = $("#error-toggle");
  if (btn) btn.hidden = !visible;
}

// wasm-bindgen's `String(jsError)` prepends its own "Error: " wrapper around
// our rendered diagnostic (which already starts with "error:"). Strip the
// wrapper so the strip reads `error: parse: …`, not `Error: error: parse: …`.
function unwrapErr(e) {
  return String(e?.message ?? e).replace(/^Error:\s*/, "");
}

let sentWhileLoading = null; // the last text sent since the engine began to load
let stopWhenLoaded = false;  // Stop was pressed since then, and Play was not

// Boot the engine on the active file. Called straight from a click or key
// press (the AudioContext needs the gesture). A failed start leaves nothing
// behind, so the next press tries again.
async function startEngine() {
  if (core.starting) {
    if (stopWhenLoaded) {
      stopWhenLoaded = false;
      sentWhileLoading = fileContents[store.get().activeFile];
      store.set({ engineState: "loading" });
    }
    return core.starting.catch(() => {}); // the first caller tells of a failure
  }
  sentWhileLoading = null;
  stopWhenLoaded = broken = ranAway = false;
  hurriedAt = -Infinity;
  const name = store.get().activeFile;
  const source = fileContents[name] ?? NEW_FILE_SOURCE;
  store.set({ engineState: "loading" });
  sentSource(source);
  playingFile = name;
  handSent.clear();
  fromTop.ask(); // owed until something is built: this text may not compile
  fromTop.send();
  const startP = core.start(source);
  try {
    await startP;
  } catch (err) {
    playingFile = null;
    store.set({ engineState: "error" });
    showBootError(unwrapErr(err), "audio did not start", true);
    logEvent("audio did not start");
    return;
  }
  if (stopWhenLoaded) { await stopEngine(); return; }
  freqData = new Float32Array(core.analyser.frequencyBinCount);
  timeData = new Float32Array(core.analyser.fftSize);
  pushVoiceToEngine(MASTER, {});
  // What was turned and sent while it loaded, which there was no engine to take.
  for (const address of knobsSinceSent) core.setParam(address, knobsByHand.get(address));
  if (sentWhileLoading !== null) sendToEngine(sentWhileLoading);
}

// A tap while the engine loads asks for sound again, and so does the next one of
// the same burst: it may land just after the sound began, and must not pause it.
// The burst runs from that tap, and again from where the sound begins, however long the load.
const BURST_MS = 1000;
let hurriedAt = -Infinity;

async function toggle() {
  const now = performance.now();
  if (core.starting) { hurriedAt = now; startEngine(); return; }
  if (!core.started) { await startEngine(); return; }
  if (core.dead) { await restartEngine(); return; }
  if (core.sounding) {
    if (now - hurriedAt < BURST_MS) { hurriedAt = -Infinity; return; }
    const ctx = core.audioCtx;
    await core.suspend();
    if (core.audioCtx !== ctx) return; // Stop was pressed meanwhile
    store.set({ engineState: "paused" });
    logEvent("paused");
    return;
  }
  const resumed = core.resume(); // in the tap
  if (!core.manifest) evaluate(); // nothing has been built yet: try the text again
  else if (core.muted) {
    core.wake();
    if ($("#boot-error-head").textContent === TOO_HEAVY) hideBootError();
  }
  await resumed;
  if (!core.sounding) return;
  store.set({ engineState: broken ? "error" : "running" });
  logEvent(unheard() ?? "playing");
}

// Stop for good: the context closes, the worklet and its engine go. Play
// starts the file again from the top. The live input is let go, so that the
// browser's recording light goes out, and is asked for again when it is next pressed.
async function stopEngine() {
  core.unplug();
  if (core.starting) { // there is nothing to close before it is there
    stopWhenLoaded = true;
    store.set({ engineState: "idle" });
    logEvent("stopped");
    return;
  }
  if (!core.started) return;
  if (core.muted || $("#boot-error-head").textContent === RAN_AWAY) hideBootError();
  const stopped = core.stop();
  if (playingFile !== store.get().activeFile) mixerStartsOver();
  playingFile = null;
  latestCpu = null;
  dropSteps();
  store.set({ engineState: "idle" });
  logEvent("stopped");
  await stopped; // Play may be pressed before the context has closed
}

// The live input's button is there while the open file routes `live`. What
// plays says so in its manifest; a file not played yet, in its text, where
// `live` can be nothing else.
function refreshPlug() {
  const name = store.get().activeFile;
  const takes = playingFile === name && core.manifest ? core.manifest.live
    : /\blive\b/.test((fileContents[name] ?? "").replace(/\/\/.*|"[^"\n]*"/g, ""));
  if (!takes) core.unplug();
  const btn = $("#plug"), on = !!core.stream;
  btn.hidden = !takes;
  btn.classList.toggle("on", on);
  btn.setAttribute("aria-pressed", String(on));
  btn.title = on ? "Stop using the input" : "Play through this file from a guitar, a microphone or an audio interface";
  refreshTuner();
}

// While the input is in and the audio runs, its button is a tuner: it shows the note that comes in.
// Not in the phone layout (mqMobile), to spare a phone the work: there the button stays a button, and
// neither the timer nor the analyser is there. Nor are they while the page is hidden.
const TUNER_MS = 80;
const reading = new Reading();
const heard = new Float32Array(4096);
let tunerTimer = null;
function refreshTuner() {
  const on = !!core.stream && core.running && !document.hidden && !mqMobile.matches;
  if (on === (tunerTimer !== null)) return;
  $("#plug").classList.toggle("tunes", on);
  if (on) { tunerTimer = setInterval(readTuner, TUNER_MS); return; }
  clearInterval(tunerTimer);
  tunerTimer = null;
  core.unhearInput();
  reading.clear();
  showReading();
}

function readTuner() {
  const ear = core.hearInput();
  if (!ear) return;
  ear.getFloatTimeDomainData(heard);
  const hz = detectPitch(heard, SAMPLE_RATE);
  reading.hear(hz && nearestNote(hz), performance.now());
  showReading();
}

function showReading() {
  const { note, inTune, said } = reading, btn = $("#plug"), word = btn.querySelector(".word");
  btn.classList.toggle("note", !!note);
  btn.classList.toggle("in-tune", inTune);
  const text = note ? note.name + note.octave : "input";
  if (word.textContent !== text) {
    word.textContent = note ? note.name : text;
    if (note) word.append(Object.assign(document.createElement("sub"), { textContent: note.octave }));
  }
  // The scale is 62px wide, for 100 cents.
  if (note) btn.querySelector(".cents i").style.transform = `translateX(${(note.cents * 0.62).toFixed(1)}px)`;
  if ($("#tuner-says").textContent !== said) $("#tuner-says").textContent = said;
}

const NO_INPUT = "no input";
async function togglePlug() {
  if (core.stream) { core.unplug(); return; }
  const started = core.running && !core.dead ? null : toggle(); // in the same tap
  try {
    await core.plugIn();
    if (core.stream && $("#boot-error-head").textContent === NO_INPUT) hideBootError();
  } catch (err) {
    await started; // a build clears the strip
    showBootError(err.message, NO_INPUT);
  }
}

// Remember the source the engine is about to compile: the pattern-step
// highlight reads its steps from this exact string (promoted to
// `engineSource` on the worklet's ack). Live doc === src at every send site.
function sentSource(src) {
  pendingEngineSource = src;
  editsSincePending = ChangeSet.empty(src.length);
  knobsSinceSent.clear();
}

function turnedByHand(address, value) {
  knobsByHand.set(address, value);
  knobsSinceSent.add(address);
}

// Another engine plays. A loaded one has its knobs where its text says, and so has a
// swapped one those whose default was edited; what was turned while it was built, it was told.
function knobsOfNewEngine({ ok, manifest }) {
  const defaults = new Map(manifest.knobs.map((k) => [k.address, k.default]));
  for (const address of knobsByHand.keys()) {
    if (knobsSinceSent.has(address)) continue;
    if (ok === "loaded" || defaults.get(address) !== knobDefaults.get(address)) knobsByHand.delete(address);
  }
  knobDefaults = defaults;
}

// The active file to the engine: an edit of the playing file hot-swaps
// (params, transport, mixer and DSP state carry); another file, or one whose
// text was replaced whole (piece.js), loads a fresh engine, which starts at the
// beginning. Before the first Play there is nothing to send to; while the engine
// loads, the last text is kept for it (startEngine).
function sendToEngine(src) {
  if (!core.started) {
    if (core.starting) sentWhileLoading = src;
    return false;
  }
  const before = [pendingEngineSource, editsSincePending];
  sentSource(src);
  const name = store.get().activeFile, other = name !== playingFile;
  if (other || fromTop.owed) {
    broken = !core.load(src);
    // A text that does not compile leaves the file that plays as it is, with its mixer and its knobs.
    if (!broken) {
      handSent.clear();
      if (other) {
        playingFile = name;
        engineSource = ""; // the editor no longer shows what plays
        dropSteps();
        mixerStartsOver();
        fromTop.ask();
      }
      fromTop.send();
    }
  } else {
    for (const p of typedBack(parseParams(src, library), handSent, core.manifest?.knobs ?? [])) {
      handSent.set(p.address, p.value);
      core.setParam(p.address, p.value);
      turnedByHand(p.address, p.value);
    }
    broken = !core.hotSwap(src);
  }
  if (broken) [pendingEngineSource, editsSincePending] = before; // an answer still to come is to that one
  return true;
}

function pushVoiceToEngine(name, patch) {
  if (name === MASTER) {
    // Master is a Web Audio GainNode, not a process of the engine.
    const m = store.get().voices[MASTER];
    if (m) core.setMasterGain(m.mute ? 0 : m.gain);
    return;
  }
  const idx = store.get().voiceOrder.indexOf(name);
  if (idx >= 0) core.setVoice(idx, patch);
}

// A different file is a different piece: its strips are at unity, and none is armed.
function mixerStartsOver() {
  store.set({ voices: { [MASTER]: store.get().voices[MASTER] }, armedVoice: null });
}

// Replay the mixer to a freshly built engine of the same file (Play after
// Stop): a fresh engine starts with every strip at unity.
function replayMixer() {
  const s = store.get();
  s.voiceOrder.forEach((name, idx) => {
    const v = s.voices[name];
    if (v && (v.gain !== 1 || v.mute || v.solo)) {
      core.setVoice(idx, { gain: v.gain, mute: v.mute, solo: v.solo });
    }
  });
}

/* ───────────────────────────────────────────────────────────────────
   MIDI — a playground input device, not a language feature. The keys
   play the *armed* process and controllers turn its knobs; what a
   message does is the worklet's to say, so this module only connects Web
   MIDI, forwards every message with its time and drives the status-bar
   chunk. The arm control lives on each mixer strip (makeStrip / toggleArm).

   Web MIDI is Chromium and Firefox only; Safari and iOS have none, so the
   chunk reads `n/a` there. Access is requested only when the user clicks
   the chunk or arms a strip.
   ─────────────────────────────────────────────────────────────────── */
let midiAccess = null;

const midiSupported = () => typeof navigator !== "undefined" && !!navigator.requestMIDIAccess;

async function enableMidi() {
  if (!midiSupported() || midiAccess) return;
  try {
    midiAccess = await navigator.requestMIDIAccess({ sysex: false });
  } catch (err) {
    setMidiStatus("denied", "idle");
    logEvent("MIDI access was refused");
    console.warn("requestMIDIAccess failed:", err);
    return;
  }
  attachMidiInputs();
  // Hot-plugged keyboards: re-attach + re-count as devices come and go.
  midiAccess.onstatechange = () => {
    attachMidiInputs();
    refreshMidiUI();
  };
  refreshMidiUI();
}

function attachMidiInputs() {
  if (!midiAccess) return;
  for (const input of midiAccess.inputs.values()) input.onmidimessage = onMidiMessage;
}

const onMidiMessage = (e) => core.midi(e.data, e.timeStamp);

// The MIDI status chunk carries a leading dot (like `#engine-state`); writing
// textContent would blow that span away, so rebuild it and toggle the kind on
// the chunk button. kind: "idle" (grey dot) | "on" (signal dot) | "na" (no dot).
function setMidiStatus(label, kind /* "idle" | "on" | "na" */) {
  const el = $("#midi-status");
  const chunk = $("#midi-enable");
  if (el) el.innerHTML = `<span class="dot"></span>${label}`;
  if (chunk) {
    chunk.classList.remove("idle", "on", "na");
    chunk.classList.add(kind);
  }
}

function refreshMidiUI() {
  const enableBtn = $("#midi-enable");
  if (!enableBtn) return;
  if (!midiSupported()) {
    enableBtn.disabled = true;
    setMidiStatus("n/a", "na");
    return;
  }
  if (!midiAccess) {
    setMidiStatus("off", "idle");
  } else {
    const n = midiAccess.inputs.size;
    setMidiStatus(n === 0 ? "no device" : n === 1 ? "1 device" : `${n} devices`, "on");
  }
}

function bindMidi() {
  $("#midi-enable")?.addEventListener("click", enableMidi);
  refreshMidiUI();
}

// ── Per-process arm ─────────────────────────────────────────────────────────
// The keyboard drives exactly one process at a time. A strip's arm button cycles
// off → override → MIDI-only → off; arming is exclusive, connects MIDI on
// first use, and is re-sent to the engine after every build.
//   override  — the pattern plays; live preempts while a key is held.
//   MIDI-only — the pattern is muted; only the keyboard sounds.

function toggleArm(name) {
  const s = store.get();
  let { armedVoice, armedMode } = s;
  if (armedVoice !== name) {
    armedVoice = name;            // off → override
    armedMode = "override";
  } else if (armedMode === "override") {
    armedMode = "midi-only";      // override → MIDI-only
  } else {
    armedVoice = null;            // MIDI-only → off
    armedMode = "override";
  }
  store.set({ armedVoice, armedMode });
  if (armedVoice) enableMidi();
  applyArm();
  refreshArmUI();
}

// Push the current arm to the engine: the process (or null to disarm) + the mode.
function applyArm() {
  const s = store.get();
  core.arm(s.armedVoice, s.armedMode === "midi-only");
}

// Light the armed process's arm button: override fills half the button,
// MIDI-only fills it (it mutes the pattern, like Mute).
function refreshArmUI() {
  const armed = store.get().armedVoice;
  const midiOnly = store.get().armedMode === "midi-only";
  for (const [name, rec] of Object.entries(channels)) {
    if (rec.isMaster) continue;
    const on = name === armed;
    rec.armBtn?.classList.toggle("on", on);
    rec.armBtn?.classList.toggle("only", on && midiOnly);
    rec.armBtn?.setAttribute("aria-pressed", String(on));
  }
}

function onEngineReady(ack) {
  // A successful build clears any lingering compile-error strip, but not one that
  // a later text has put there.
  if (!broken) {
    ranAway = false; // its first levels say whether it has
    hideBootError();
    // In the strip as well as the log, which a phone cuts short.
    if (unheard()) showBootError(unheard(), "nothing is heard");
  }
  // Adopt the compiled source as the highlight's coordinate frame.
  promoteEngineSource();
  knobsOfNewEngine(ack);
  editor?.dispatch({ effects: engineBuilt.of(null) });
  onVoiceList(ack.manifest.voices);
  if (ack.ok === "loaded") {
    fromTop.loaded();
    replayMixer();
    // A tap that hurried the start: its burst is counted from here, where the sound begins.
    if (core.starting && hurriedAt > -Infinity) hurriedAt = performance.now();
  }
  // A swap doesn't change transport — a swap while paused stays paused.
  store.set({ engineState: broken ? "error" : core.running ? "running" : "paused" });
  if (!broken) logEvent(unheard() ?? (ack.ok === "loaded" ? `playing ${playingFile ?? ""}`.trim() : "hot-swapped"));
}

// What is heard while the file in front is another, which does not compile.
const playsOn = () => core.sounding && playingFile !== store.get().activeFile ? `${playingFile} plays on` : null;

function onEngineError(msg) {
  // The strip shows the full diagnostic; the old engine keeps playing.
  store.set({ engineState: "error" });
  showBootError(unwrapErr(msg), "compile error", core.dead || ranAway);
  logEvent(playsOn() ? `compile error: ${playsOn()}` : "compile error");
}

// The master's level, peak or RMS, is not a number any more: a feedback loop grew without end, and the speakers
// get silence. What goes round the loop outlives an edit of it, so a fresh engine is offered.
const RAN_AWAY = "the sound ran away";
let ranAway = false; // the engine that plays did, and the strip has said so
function soundRanAway() {
  if (ranAway) return;
  ranAway = true;
  // In lines that a phone shows whole: the strip does not wrap.
  showBootError("What this patch puts out is not a number\nany more, and the speakers get silence.\n" +
    "Most often a feedback loop comes back louder\nthan it went. Mend it, then restart: an edit\nalone may not bring the sound back.", RAN_AWAY, true);
  logEvent(RAN_AWAY);
}

function onEngineFatal(msg) {
  store.set({ engineState: "error" });
  showBootError(unwrapErr(msg), "audio stopped", true);
  logEvent("audio stopped");
}

// Restart after the engine stopped: a new context, a new engine, the active
// file from the top.
async function restartEngine() {
  core.stop(); // not awaited: the new start must be in the tap
  if (playingFile !== store.get().activeFile) mixerStartsOver();
  playingFile = null;
  hideBootError();
  await startEngine();
}

// The worklet reports the processes' names on every (re)build. Reconcile the store
// by name so gain/mute/solo survive an edit, then rebuild the strips.
function onVoiceList(list) {
  const names = list.map((v) => v.address);
  const prev = store.get().voices;
  const voices = {};
  for (const n of names) voices[n] = prev[n] || { gain: 1, mute: false, solo: false };
  voices[MASTER] = prev[MASTER] || { gain: 1, mute: false, solo: false };
  const armableSet = new Set(list.filter((v) => v.armable).map((v) => v.address));
  // A rebuild may drop or un-arm the previously-armed process.
  let armed = store.get().armedVoice;
  if (armed && !armableSet.has(armed)) armed = null;
  store.set({ voiceOrder: names, voices, armable: armableSet, armedVoice: armed });
  buildMixer(names);
  refreshArmUI();
  applyArm(); // re-assert the arm to the freshly-(re)built engine
}

/* ───────────────────────────────────────────────────────────────────
   CodeMirror 6 — editorial theme + a small fugue StreamLanguage. The
   eval-flash is a line Decoration driven by a StateField (a CodeMirror idiom).
   ─────────────────────────────────────────────────────────────────── */
// Surface keywords (crates/fugue-compiler/src/token.rs::Keyword): the block words,
// and `tempo`, the one top-level setting a patch writes, with `bar`, its reader.
const FUGUE_KEYWORDS = /^(?:process|feedback|out|param)\b/;
const FUGUE_CONFIG   = /^(?:tempo|bar)\b/;
// A function given a name at the start of a line: `warm(x, amount) = …` or `warm(x) { … }`.
const FUGUE_FUNCTION = /^[A-Za-z_]\w*(?=\([^()]*\)\s*(?:=(?!=)|\{))/;
// Built-in names: the stdlib stages and math functions, the bank helpers and
// the pattern transforms. host/web/src/playground.rs checks this
// list against the generated cheat sheet.
const FUGUE_STDLIB = new Set([
  // sources
  "saw", "saw_naive", "square", "tri", "pulse", "sine", "phasor", "noise", "noise_pink",
  // filters
  "lpf", "hpf", "bpf", "ladder", "onepole_lp", "allpass_fc", "peak", "dc_block",
  // envelopes
  "ar", "adsr", "env_follow", "smooth",
  // saturation, dynamics
  "tanh", "tape_sat", "comp_gain",
  // delay and reverb
  "delay", "delay_fb", "delay_thiran", "delay_mod", "scan", "tape", "allpass_1", "fdn8",
  // modulation, stereo
  "tremolo", "vibrato", "chorus", "flanger", "phaser", "pan", "binaural",
  // composite voices
  "karplus",
  // math
  "sin", "cos", "exp", "ln", "tan", "sqrt", "pow", "abs", "floor", "min", "max",
  // written in fugue
  "clamp", "lerp", "mod", "fract", "ceil", "sign", "round", "latch", "comb_ff", "bit_crush", "up", "down", "rc_low", "rc_high", "diodes", "rails",
  // banks and matrices
  "par", "sum", "mix", "fan", "hadamard", "householder",
  // pattern transforms
  "chunk", "degrade", "degrade_by", "early", "every", "fast", "iter", "late", "legato", "n",
  "octave", "off", "palindrome", "rev", "scale", "slow", "swing", "swing_by", "voicing",
]);

const fugueLang = StreamLanguage.define({
  name: "fugue",
  token(stream) {
    if (stream.eatSpace()) return null;
    if (stream.match("//")) { stream.skipToEnd(); return "comment"; }
    if (stream.match(/^"(?:[^"\\]|\\.)*"/)) return "string";        // mini-notation
    if (stream.match(/^[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?/)) { // number + unit
      stream.match(/^(?:kHz|Hz|ms|us|s|dB|bpm)\b/);
      return "number";
    }
    if (stream.match(FUGUE_KEYWORDS)) return "keyword";
    if (stream.match(FUGUE_CONFIG))   return "meta";                // top-level config
    if (stream.sol() && stream.match(FUGUE_FUNCTION)) return "variableName.definition";
    if (stream.match(/^(?:\|>|->)/)) return "operator";            // |> compose, -> route
    const ident = stream.match(/^[A-Za-z_][A-Za-z0-9_]*/);
    if (ident) {
      const word = ident[0];
      if (FUGUE_STDLIB.has(word)) return "builtin";
      // dotted stdlib: param.lin / param.log / param.step
      const dot = stream.match(/^\.[A-Za-z_][A-Za-z0-9_]*/);
      if (dot && word === "param") return "builtin";
      // A library item: `process kick = drums.kick`.
      if (dot && /^\s*process\s+\w+\s*=\s*$/.test(stream.string.slice(0, stream.start))) return "builtin";
      return "variableName";
    }
    if (stream.match(/^[-+*/=!<>().,;:{}\[\]@]/)) return "operator"; // `@3(x)`: x, three samples ago
    stream.next();
    return null;
  },
  languageData: { commentTokens: { line: "//" } },
});

const fugueHighlight = HighlightStyle.define([
  { tag: tags.comment, color: "var(--ink-3)", fontStyle: "italic" },
  { tag: tags.keyword, color: "var(--ink)", fontWeight: "700" },
  { tag: tags.meta, color: "var(--signal)", fontWeight: "700" },
  { tag: tags.string, color: "var(--ink)", backgroundColor: "var(--signal-soft)" },
  { tag: tags.number, color: "var(--ink)", fontWeight: "500" },
  { tag: tags.variableName, color: "var(--ink)" },
  { tag: tags.definition(tags.variableName), color: "var(--ink)", fontWeight: "700" },
  { tag: tags.standard(tags.variableName), color: "var(--ink-2)" },
  { tag: tags.operator, color: "var(--ink-2)" },
]);

const editorialTheme = EditorView.theme({
  "&": { height: "100%", backgroundColor: "var(--paper)", color: "var(--ink)" },
  ".cm-scroller": {
    fontFamily: "var(--mono)", fontSize: "13px", lineHeight: "1.85",
    overflow: "auto",
  },
  ".cm-content": { padding: "20px 0 40px", caretColor: "var(--signal)" },
  ".cm-line": { padding: "0 28px" },
  ".cm-gutters": {
    backgroundColor: "var(--paper)", color: "var(--ink-4)", border: "none",
    fontFamily: "var(--mono)", fontStyle: "italic", fontSize: "11px",
  },
  ".cm-lineNumbers .cm-gutterElement": { padding: "0 16px 0 14px", minWidth: "52px" },
  ".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--signal)", fontWeight: "700", fontStyle: "normal" },
  ".cm-activeLine": { backgroundColor: "rgba(255, 85, 29, 0.05)", boxShadow: "inset 3px 0 0 var(--signal)" },
  "&.cm-focused .cm-cursor": { borderLeftColor: "var(--signal)", borderLeftWidth: "2px" },
  // The selection is drawn over the text, not behind it as CM has it, so that it
  // shows on a pattern's opaque backing; and translucent (`--signal-sel`, set
  // per accent in applyAccentVars), so that the text reads through it. CM's base
  // theme wins over plain values here, hence `!important`. Without
  // `pointerEvents: none` the layer would take the clicks and drags of the
  // `param` knobs under it.
  ".cm-selectionLayer": { zIndex: "1 !important", pointerEvents: "none" },
  ".cm-selectionBackground, &.cm-focused .cm-selectionBackground": {
    backgroundColor: "var(--signal-sel) !important",
  },
  ".cm-tooltip": { backgroundColor: "var(--surface)", border: "1px solid var(--hairline)" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul": { fontFamily: "var(--mono)", fontSize: "12px", maxHeight: "18em" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li": { padding: "3px 10px" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > completion-section": { padding: "3px 10px", borderBottom: "1px solid var(--hairline-2)", color: "var(--ink-3)", opacity: "1" },
  ".cm-tooltip-autocomplete ul li[aria-selected]": { background: "var(--signal-soft)", color: "var(--ink)" },
  ".cm-completionDetail": { color: "var(--ink-3)", fontStyle: "normal" },
}, { dark: false });

// Eval flash — a line Decoration set over the evaluated range, cleared on
// a timer once the CSS animation has run.
const setFlash = StateEffect.define();
const clearFlash = StateEffect.define();
const flashLine = Decoration.line({ class: "cm-eval-flash" });
const flashField = StateField.define({
  create: () => Decoration.none,
  update(deco, tr) {
    deco = deco.map(tr.changes);
    for (const e of tr.effects) {
      if (e.is(setFlash)) {
        const { from, to } = e.value;
        const ranges = [];
        let pos = from;
        while (pos <= to) {
          const line = tr.state.doc.lineAt(pos);
          ranges.push(flashLine.range(line.from));
          if (line.to >= to) break;
          pos = line.to + 1;
        }
        deco = Decoration.set(ranges, true);
      } else if (e.is(clearFlash)) {
        deco = Decoration.none;
      }
    }
    return deco;
  },
  provide: (f) => EditorView.decorations.from(f),
});

// JetBrains Mono joins `<~`, `~>` and `<-` into arrows, and in fugue they are a
// bracket beside a rest or a minus (`"<~ 1>"`, `"<-7 0>"`). Ligatures form
// across element boundaries, so the second character gets an element that
// turns them off (`.no-liga`); `|>` and `->` stay joined.
const NOT_AN_ARROW = /(?<=<)[~-]|(?<=~)>/g;
const noLiga = Decoration.mark({ class: "no-liga" });
const noLigaMarks = (doc) =>
  Decoration.set([...doc.toString().matchAll(NOT_AN_ARROW)].map((m) => noLiga.range(m.index, m.index + 1)));
const noLigaField = StateField.define({
  create: (state) => noLigaMarks(state.doc),
  update: (deco, tr) => (tr.docChanged ? noLigaMarks(tr.newDoc) : deco),
  provide: (f) => EditorView.decorations.from(f),
});

// Pattern-step highlight — a mark Decoration over what steps.js says is lit
// (the live-coding step-highlight idiom). The rAF loop maps it onto live-doc
// positions and pushes a fresh set through `setPatternHl` whenever that
// changes. A pulsing route's mark only names the CSS variable that carries its
// level, so its brightness moves with no transaction.
const setPatternHl = StateEffect.define();
const patternHlMark = (how) => Decoration.mark(
  how === "step" ? { class: "cm-pattern-active" }
  : how === "glow" ? { class: "cm-pattern-glow" }
  : { class: "cm-pattern-pulse", attributes: { style: `--pulse: var(--pulse-${how})` } });
const patternHlField = StateField.define({
  create: () => Decoration.none,
  update(deco, tr) {
    // Map through edits so a highlight set just before a keystroke
    // doesn't land on the wrong offsets for the one frame before the
    // rAF loop notices the buffer went dirty and clears it.
    deco = deco.map(tr.changes);
    for (const e of tr.effects) {
      if (e.is(setPatternHl)) deco = e.value;
    }
    return deco;
  },
  provide: (f) => EditorView.decorations.from(f),
});

/* ───────────────────────────────────────────────────────────────────
   Inline `param` knobs — the mixer's rotary control, rendered as a
   CodeMirror widget right after each `param`'s value, and after each
   value in a library item's braces. Dragging rewrites the numeric
   literal in the source (so the value stays visible and survives a
   save/eval) AND pushes a live `set_param` to the engine (so it's
   audible without a re-eval) — the mixer-knob contract, applied to
   declared parameters.

   The knob is a function of the document text: parse the value, draw the
   arc. A drag and a MIDI controller write it; typing a number just re-renders. A knob
   the score drives is the score's, and does not turn. Bool params (gates)
   get no knob — they're driven by the pattern score, and a two-state "knob"
   reads as noise.
   ─────────────────────────────────────────────────────────────────── */

// The widget: a tiny knob, mounted as an inline element at the end of
// each `param` value token. The indicator angle is a pure function of
// the fraction, so `eq` lets CodeMirror reuse the DOM until the value
// visibly moves.
class ParamKnobWidget extends WidgetType {
  constructor(p, driven) {
    super();
    this.address = p.address;
    this.frac = paramFrac(p);
    this.driven = driven;
  }
  eq(o) {
    return o.address === this.address && o.driven === this.driven &&
           Math.abs(o.frac - this.frac) < 1e-4;
  }
  ignoreEvent() { return true; }
  turn() { return `translate(-50%, 0) rotate(${(-135 + this.frac * 270).toFixed(1)}deg)`; }
  // The same knob, turned: its element stays, for the pointer that holds it.
  updateDOM(dom, view, was) {
    if (was.address !== this.address || was.driven !== this.driven) return false;
    dom.querySelector(".ind").style.transform = this.turn();
    return true;
  }
  toDOM() {
    const span = document.createElement("span");
    span.className = this.driven ? "cm-param-knob driven" : "cm-param-knob";
    span.title = this.driven
      ? `${this.address} — a line of the score drives it; delete the line to set it by hand`
      : `${this.address} — drag to set`;
    span.innerHTML = `
      <span class="ring"></span>
      <span class="ind" style="transform: ${this.turn()}"></span>
      <span class="dot"></span>`;
    if (!this.driven) span.addEventListener("pointerdown", (e) => beginParamDrag(e, this.address));
    return span;
  }
}

// Knob turns are a control surface, not typing — keep them out of
// the undo history so one drag isn't dozens of ⌘Z steps. The value
// is in the text either way; the updateListener still marks dirty.
function writeKnobs(changes) {
  editor.dispatch({ changes, annotations: Transaction.addToHistory.of(false) });
}

// What MIDI controllers did to knobs that the engine has turned already: the same in the text.
// A knob the score drives did not turn, nor did one with no range, and one that is not written has nothing to show.
function turnedByController(turns) {
  if (playingFile !== store.get().activeFile) return;
  const written = writtenKnobs(editor.state), changes = [];
  for (const [{ address, driven, range, taper }, position] of turns) {
    if (driven || !range) continue;
    const [lo, hi] = range;
    turnedByHand(address, taper === "log" ? lo * (hi / lo) ** position : lo + (hi - lo) * position);
    const p = written.find((w) => w.address === address);
    if (!p) continue;
    const { text, value } = turned(p, position);
    changes.push({ from: p.valFrom, to: p.valTo, insert: text });
    handSent.set(address, value);
  }
  if (changes.length) writeKnobs(changes);
}

// Vertical drag → rewrite the literal + push a live set_param. The
// pointer's y delta from pointerdown sets the new fraction (relative,
// like a real knob — not a click-to-jump). The param's range stays put
// across re-parses — the `(lo, hi)` call args are fixed text that a value
// rewrite never touches.
//
// The knob is found again by its address on every move: writing the literal
// shifts everything after it.
function beginParamDrag(e, address) {
  e.preventDefault();
  e.stopPropagation();
  const knobEl = e.currentTarget;
  knobEl.classList.add("dragging");
  const find = () => writtenKnobs(editor.state).find((p) => p.address === address);
  const start = find();
  if (!start) { knobEl.classList.remove("dragging"); return; }
  const y0 = e.clientY;
  const f0 = paramFrac(start);
  const move = (ev) => {
    const p = find();
    if (!p) return;
    const f = Math.min(1, Math.max(0, f0 + (y0 - ev.clientY) * 0.005));
    const { text, value } = turned(p, f);
    writeKnobs([{ from: p.valFrom, to: p.valTo, insert: text }]);
    // What plays may be another file.
    if (playingFile !== store.get().activeFile) return;
    handSent.set(address, value);
    core.setParam(address, value);
    turnedByHand(address, value);
  };
  const up = () => {
    knobEl.classList.remove("dragging");
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("pointercancel", up);
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  // A touch-scroll takeover cancels the pointer without a pointerup — end the
  // drag instead of leaving it live (values kept changing on the next move).
  window.addEventListener("pointercancel", up);
}

// Rebuild the knob widget set whenever the document changes, and when a new
// engine says which knobs its score drives — small docs, one pass, positions
// always fresh. parseParams walks lines top-down so the ranges are already
// sorted by offset.
const engineBuilt = StateEffect.define();
// The built-in library: the range and taper of a value in its braces, and
// what completion offers. It is the engine's, so it comes once its code has loaded.
let library = [];
wasmOnMainThread().then((m) => {
  library = JSON.parse(m.library());
  if (!$("#browse").hidden) renderBrowse();
  editor?.dispatch({ effects: engineBuilt.of(null) });
}).catch(() => {});
const writtenKnobs = (state) => parseParams(state.doc.toString(), library).filter((p) => !p.unset);
function buildParamKnobs(state) {
  const knobs = playingFile === store.get().activeFile ? core.manifest?.knobs ?? [] : [];
  const driven = new Set(knobs.filter((k) => k.driven).map((k) => k.address));
  return Decoration.set(writtenKnobs(state).map((p) =>
    Decoration.widget({ widget: new ParamKnobWidget(p, driven.has(p.address)), side: 1 }).range(p.tokEnd)));
}
const paramKnobField = StateField.define({
  create: (state) => buildParamKnobs(state),
  update: (deco, tr) => (tr.docChanged || tr.effects.some((e) => e.is(engineBuilt)) ? buildParamKnobs(tr.state) : deco),
  provide: (f) => EditorView.decorations.from(f),
});

// Right after `{` or `;`, Enter is a new line and not the first name of a list.
const completeLibrary = ({ state, pos, explicit }) =>
  !explicit && /[{;]/.test(state.sliceDoc(pos - 1, pos)) ? null : completions(state.doc.toString(), pos, library);

let editor = null;
let newEditorState = null;      // text -> an EditorState of it, with nothing to undo
const editorStates = new Map(); // file name -> its state while another file is shown: its undo history is in it

function evaluate() {
  if (!editor) return;
  // ⌘↵ during the boot window (listener wired before loadPatches resolves) has
  // no active file yet — bail rather than key fileContents on `null`.
  if (!store.get().activeFile) return;
  const sel = editor.state.selection.main;
  editor.dispatch({ effects: setFlash.of({ from: sel.from, to: sel.to }) });
  setTimeout(() => { if (editor) editor.dispatch({ effects: clearFlash.of(null) }); }, 520);
  // The eval is always whole-file: a .fugue source compiles to one
  // patch/scene, so "evaluate a line" is cosmetic feedback only — the
  // engine rebuild is always from the full document.
  const src = editor.state.doc.toString();
  const name = store.get().activeFile;
  fileContents[name] = src;
  markDirty(name, false);
  // Before the first Play, and after the engine has stopped for good, ⌘↵ starts the
  // audio (the key press is a gesture).
  if (core.dead) restartEngine();
  else if (!sendToEngine(src)) startEngine();
  logEvent(`evaluated ${name}`);
}

// Lay the file out in the canonical form (crates/fugue-compiler/src/fmt.rs). Only white
// space changes, so nothing is sent to the engine: what plays goes on, and the
// lit steps follow the edits like any others, through `editsSinceCompile`. The
// next ⌘↵ swaps in a patch that compiles to the same thing.
const NOT_FORMATTED = "not formatted";
async function formatFile() {
  if (!editor || !store.get().activeFile) return;
  try {
    const { format } = await wasmOnMainThread();
    const src = editor.state.doc.toString();
    const changes = gapEdits(src, format(src));
    if (changes.length) editor.dispatch({ changes, userEvent: "format" });
    if ($("#boot-error-head").textContent === NOT_FORMATTED) hideBootError();
    logEvent(changes.length ? "formatted" : "already formatted");
  } catch (err) {
    showBootError(unwrapErr(err), NOT_FORMATTED);
    logEvent(NOT_FORMATTED);
  }
}

function mountEditor() {
  const evalKeymap = keymap.of([
    { key: "Mod-Enter", preventDefault: true, run: () => { evaluate(); return true; } },
    indentWithTab,
  ]);
  newEditorState = (doc) =>
    EditorState.create({
      doc,
      extensions: [
        lineNumbers(),
        highlightActiveLine(),
        highlightActiveLineGutter(),
        drawSelection(),
        history(),
        bracketMatching(),
        // In the library's order, not the alphabet's: an item's main knobs come first.
        autocompletion({ override: [completeLibrary], icons: false, compareCompletions: () => 0 }),
        evalKeymap,
        keymap.of([...defaultKeymap, ...historyKeymap]),
        fugueLang,
        syntaxHighlighting(fugueHighlight),
        editorialTheme,
        flashField,
        noLigaField, // before the step marks, so a lit step stays one box
        patternHlField,
        paramKnobField,
        // Track user edits → file content + dirty dot (outside the
        // store). A tab switch sets another state, which is no update.
        // The same listener updates the cursor readout in the editor
        // head — selection changes always fire even when the doc didn't.
        EditorView.updateListener.of((u) => {
          if (u.docChanged) {
            followEdit(u.changes);
            if (u.transactions.some(replacesAll)) fromTop.ask();
            const name = store.get().activeFile;
            fileContents[name] = u.state.doc.toString();
            markDirty(name, true);
            dropStaleLink(u.state.doc.toString());
            showAhead();
          }
          if (u.docChanged || u.selectionSet) showCursor(u.state);
        }),
      ],
    });
  editor = new EditorView({ parent: $("#editor-mount"), state: newEditorState("") });
}

function showCursor(state) {
  const head = state.selection.main.head;
  const line = state.doc.lineAt(head);
  const pos = $("#editor-pos");
  if (pos) pos.textContent = `ln ${line.number} · ${head - line.from + 1}`;
}

// Fold EVERY change of what the editor shows, a tab switch too, into the
// compile→live maps, so the engine's byte spans (indexed against the *compiled*
// source) still resolve onto the live buffer before the next eval (e.g. while
// dragging a `param` knob). A change left out would make the next edit's
// compose() throw a RangeError; a full-doc replace maps cleanly (old spans
// TrackDel to −1).
function followEdit(changes) {
  if (editsSinceCompile) editsSinceCompile = editsSinceCompile.compose(changes);
  if (editsSincePending) editsSincePending = editsSincePending.compose(changes);
}

function loadIntoEditor(name) {
  const was = editor.state, text = fileContents[name] || "";
  if (mountedFile) editorStates.set(mountedFile, was);
  mountedFile = name;
  const kept = editorStates.get(name);
  editor.setState(kept?.doc.toString() === text ? kept : newEditorState(text));
  editorStates.delete(name);
  followEdit(ChangeSet.of({ from: 0, to: was.doc.length, insert: text }, was.doc.length));
  // What was lit when the file was left, and its knobs, may be out of date.
  lastHlKey = null;
  editor.dispatch({
    effects: [clearFlash.of(null), setPatternHl.of(Decoration.none), engineBuilt.of(null)],
    selection: { anchor: 0 },
  });
  showCursor(editor.state);
  dropStaleLink(text);
}

function markDirty(name, dirty) {
  fileDirty[name] = dirty;
  // Light-touch DOM update — no need to fan out through the store.
  const tab = document.querySelector(`.file-tab[data-file="${CSS.escape(name)}"] .dot`);
  if (tab) tab.classList.toggle("dirty", dirty);
}

/* ── Kept work ──────────────────────────────────────────────────────────
   The open files outlive a reload, in this browser's localStorage, which may be
   refused. Raise KEPT_VERSION when the language changes so that old text no
   longer builds: text kept by another version is dropped, and the shipped song
   opens. */
const KEPT_VERSION = 2;
const KEPT_KEY = "fugue.files";

function keepWork() {
  const files = {};
  // A song as shipped is kept by name, and comes back as it ships then.
  for (const [name, text] of Object.entries(fileContents)) files[name] = text === songs[name] ? null : text;
  try {
    if (Object.values(files).some((text) => text !== null)) {
      const kept = { version: KEPT_VERSION, active: store.get().activeFile, files, dirty: fileDirty };
      localStorage.setItem(KEPT_KEY, JSON.stringify(kept));
    } else {
      localStorage.removeItem(KEPT_KEY);
    }
  } catch {}
}

// What the last visit left, as {active, files, dirty}; null with nothing to bring back.
function keptWork() {
  try {
    const { version, active, files, dirty } = JSON.parse(localStorage.getItem(KEPT_KEY));
    if (version !== KEPT_VERSION) return null;
    for (const name of Object.keys(files)) {
      files[name] ??= songs[name];
      if (typeof files[name] !== "string") delete files[name]; // no longer shipped
    }
    const [first] = Object.keys(files);
    if (!first) return null;
    return { files, dirty: { ...dirty }, active: files[active] === undefined ? first : active };
  } catch { return null; }
}

/* ── File tabs ──────────────────────────────────────────────────────── */
function renderFileTabs() {
  const bar = $("#file-tabs");
  bar.innerHTML = "";
  const names = Object.keys(fileContents);
  const closable = names.length > 1; // never strip the last tab's only patch
  names.forEach((name, i) => {
    // A tab is the file's button plus, when it can close, a close button
    // beside it (a button inside a button is not keyboard-reachable).
    const tab = document.createElement("div");
    tab.className = "file-tab";
    tab.dataset.file = name;
    const open = document.createElement("button");
    open.type = "button";
    open.className = "tab-open";
    open.innerHTML =
      `<span class="idx">${String(i + 1).padStart(2, "0")}</span>` +
      `<span class="tab-name"></span>` +
      `<span class="dot${fileDirty[name] ? " dirty" : ""}" title="unsaved edits"></span>`;
    open.querySelector(".tab-name").textContent = name;
    open.addEventListener("click", () => switchFile(name));
    tab.appendChild(open);
    if (closable) {
      const x = document.createElement("button");
      x.type = "button";
      x.className = "close";
      x.title = `close ${name}`;
      x.setAttribute("aria-label", `close ${name}`);
      x.textContent = "×";
      x.addEventListener("click", () => closeFile(name));
      tab.appendChild(x);
    }
    bar.appendChild(tab);
  });
  const add = document.createElement("button");
  add.className = "tab-add";
  add.title = "new patch";
  add.setAttribute("aria-label", "new patch");
  add.textContent = "+";
  add.addEventListener("click", newFile);
  bar.appendChild(add);
  // Re-apply the active highlight: closing a background tab rebuilds the bar
  // without a store change, so syncUI never fires to restore it.
  const a = store.get().activeFile;
  bar.querySelectorAll(".file-tab").forEach((t) =>
    t.classList.toggle("active", t.dataset.file === a));
}

function switchFile(name) {
  if (name === store.get().activeFile) return;
  // Persist the current editor buffer before swapping it out.
  if (editor && mountedFile) fileContents[mountedFile] = editor.state.doc.toString();
  // A playing engine is replaced by a fresh one (sendToEngine → load), if the file compiles. The live input
  // stays in if the new file takes it (refreshPlug lets it go if not), so that it is not asked for at each file.
  store.set({ activeFile: name });
  if (!sendToEngine(fileContents[name] || "")) mixerStartsOver();
  logEvent(`switched to ${name}`);
}

function newFile() {
  let n = 1, name;
  do { name = `untitled-${n}.fugue`; n++; } while (fileContents[name] !== undefined);
  addFile(name, NEW_FILE_SOURCE);
}

function addFile(name, source) {
  fileContents[name] = source;
  fileDirty[name] = false;
  renderFileTabs();
  switchFile(name); // keeps the text of the file left, shows this one and loads it
}

function closeFile(name) {
  const list = Object.keys(fileContents);
  if (list.length <= 1) return; // never close the last tab
  if (fileDirty[name] && !confirm(`Discard unsaved edits to ${name}?`)) return;
  const wasActive = name === store.get().activeFile;
  const idx = list.indexOf(name);
  delete fileContents[name];
  delete fileDirty[name];
  editorStates.delete(name);
  if (mountedFile === name) mountedFile = null; // so switchFile won't re-persist a deleted file
  renderFileTabs();
  if (wasActive) {
    const rest = Object.keys(fileContents);
    const next = rest[idx] || rest[idx - 1] || rest[0]; // prefer right neighbor, else left
    switchFile(next);
  }
  logEvent(`closed ${name}`);
}

/* ───────────────────────────────────────────────────────────────────
   Mixer — one strip per process + a master strip. Each strip owns a VU
   meter, a rotary gain knob, mute/solo, and a dBFS readout. Strip state
   is read/written through the store; `channels` holds DOM refs + scratch.
   ─────────────────────────────────────────────────────────────────── */
const channels = {};
// Fader law: travel maps linearly in dB (a log gain taper), so the fader
// feels like a console fader instead of crowding every useful level into
// the bottom sliver of a linear ramp. Top of travel = +6 dB, floor = −60 dB,
// and the very bottom snaps to true silence. Unity (0 dB) lands at ~91%.
const FADER_DB_TOP = 6;
const FADER_DB_FLOOR = -60;
const FADER_DB_SPAN = FADER_DB_TOP - FADER_DB_FLOOR;

// Fader position fraction ∈ [0,1] → linear gain.
const faderToGain = (f) => {
  f = Math.max(0, Math.min(1, f));
  return f <= 0 ? 0 : Math.pow(10, (FADER_DB_FLOOR + f * FADER_DB_SPAN) / 20);
};
// Inverse: linear gain → the handle's left% along the travel.
const handlePct = (gain) => {
  if (gain <= 0) return 0;
  const f = (20 * Math.log10(gain) - FADER_DB_FLOOR) / FADER_DB_SPAN;
  return Math.max(0, Math.min(1, f)) * 100;
};
function renderHandle(rec) {
  const gain = store.get().voices[rec.name].gain;
  rec.handle.style.left = handlePct(gain).toFixed(2) + "%";
}

function makeStrip(name, idx, isMaster) {
  const strip = document.createElement("div");
  strip.className = "channel-strip" + (isMaster ? " master-strip" : "");
  strip.innerHTML = `
    <div class="idx">${idx}</div>
    <div class="label">
      <span class="key">${isMaster ? "master" : name}</span>
    </div>
    <div class="gain-slider">
      <div class="track">
        <div class="rms"></div>
        <div class="peak"></div>
        <div class="handle"></div>
      </div>
    </div>
    <div class="ms-buttons">
      <button class="mute" title="mute">M</button>
      ${isMaster ? '<span class="clip-lamp">CLIP</span>' : '<button class="solo" title="solo">S</button>'}
      ${!isMaster && store.get().armable.has(name)
        ? '<button class="arm" title="live MIDI — off → override → MIDI-only" aria-label="arm for MIDI keyboard"><svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M11.2 16.4V5.2c2.7.45 4.6 1.95 4.6 4.2" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/><ellipse cx="8.5" cy="16.6" rx="3.1" ry="2.4" fill="currentColor" transform="rotate(-22 8.5 16.6)"/></svg></button>'
        : ""}
    </div>
    <div class="db-readout">—</div>
  `;
  const slider = strip.querySelector(".gain-slider");
  const track = strip.querySelector(".gain-slider .track");
  const rec = {
    name, isMaster, el: strip,
    slider, track,
    rms: strip.querySelector(".gain-slider .rms"),
    peak: strip.querySelector(".gain-slider .peak"),
    handle: strip.querySelector(".gain-slider .handle"),
    readout: strip.querySelector(".db-readout"),
    muteBtn: strip.querySelector(".mute"),
    soloBtn: strip.querySelector(".solo"),
    clipLamp: strip.querySelector(".clip-lamp"),
    armBtn: strip.querySelector(".arm"),
    peakHold: 0, peakHoldT: 0,
    rmsBallistic: 0, lastFrame: 0,
  };
  channels[name] = rec;

  slider.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    slider.classList.add("dragging");
    // Cache the track rect at pointerdown — the user is dragging a
    // hardware fader, not picking pixels from a moving target. A page
    // reflow mid-drag would be misery either way.
    const rect = track.getBoundingClientRect();
    // A mouse takes the handle to where it is pressed. A finger moves it by its
    // drag: it may have come down here to scroll the panel.
    const touch = e.pointerType === "touch";
    const gain = store.get().voices[name].gain;
    const from = touch ? handlePct(gain) / 100 - (e.clientX - rect.left) / rect.width : 0;
    const apply = (clientX) => {
      setVoice(name, { gain: faderToGain((clientX - rect.left) / rect.width + from) });
    };
    if (!touch) apply(e.clientX);
    const move = (ev) => apply(ev.clientX);
    const up = (ev) => {
      if (touch && ev.type === "pointercancel") setVoice(name, { gain }); // it was a scroll
      slider.classList.remove("dragging");
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    // Touch-scroll takeover cancels the pointer with no pointerup — end the drag.
    window.addEventListener("pointercancel", up);
  });
  rec.muteBtn.addEventListener("click", () =>
    setVoice(name, { mute: !store.get().voices[name].mute }));
  rec.soloBtn?.addEventListener("click", () =>
    setVoice(name, { solo: !store.get().voices[name].solo }));
  rec.armBtn?.addEventListener("click", () => toggleArm(name));
  return strip;
}

function buildMixer(names) {
  const list = $("#channel-list");
  list.innerHTML = "";
  for (const k of Object.keys(channels)) delete channels[k];
  names.forEach((name, i) =>
    list.appendChild(makeStrip(name, String(i + 1).padStart(2, "0"), false)));
  list.appendChild(makeStrip(MASTER, "M", true));
  syncUI(store.get());
}

/* ───────────────────────────────────────────────────────────────────
   Figures — master-only. Spectrum + scope read an AnalyserNode on the
   post-master-gain signal. The spectrum keeps the Saike-derived Pareto
   core (log-freq, dB grid, exp-averaging, peak-hold, +3 dB/oct tilt).
   ─────────────────────────────────────────────────────────────────── */
const NS = "http://www.w3.org/2000/svg";
const svg = (tag, attrs) => {
  const el = document.createElementNS(NS, tag);
  for (const k in attrs) el.setAttribute(k, attrs[k]);
  return el;
};
function figFrame(id) {
  const host = $("#fig-" + id);
  host.innerHTML = "";
  // Match viewBox to the host's true pixel size so strokes and text render
  // 1:1 instead of being non-uniformly stretched on resize.
  const W = Math.max(1, host.clientWidth | 0);
  const H = Math.max(1, host.clientHeight | 0);
  const s = svg("svg", { class: "fig-svg", viewBox: `0 0 ${W} ${H}` });
  host.appendChild(s);
  s.dataset.w = W; s.dataset.h = H;
  return s;
}

const SPEC_PTS = 112, SPEC_REF = -120;
const specFreqs = new Float32Array(SPEC_PTS);
for (let i = 0; i < SPEC_PTS; i++) specFreqs[i] = 20 * Math.pow(1000, i / (SPEC_PTS - 1));
const specAvg = new Float32Array(SPEC_PTS);
const specPeak = new Float32Array(SPEC_PTS);
const specDisp = new Float32Array(SPEC_PTS);
const specPeakDisp = new Float32Array(SPEC_PTS);

function analyzeSpectrum(s) {
  const analyser = core.analyser;
  analyser.getFloatFrequencyData(freqData);            // dB per linear bin
  const binHz = core.audioCtx.sampleRate / analyser.fftSize;
  const alpha = s.specInteg <= 0 ? 1 : 1 - Math.exp(-16.7 / s.specInteg);
  for (let p = 0; p < SPEC_PTS; p++) {
    const bin = Math.min(freqData.length - 1, Math.max(0, Math.round(specFreqs[p] / binHz)));
    let db = freqData[bin];
    if (!isFinite(db)) db = SPEC_REF;
    db += 3 * Math.log2(specFreqs[p] / 20);            // +3 dB/oct tilt
    const v = Math.max(0, Math.min(1, (db - SPEC_REF) / -SPEC_REF));
    specAvg[p] += (v - specAvg[p]) * alpha;
    specPeak[p] = Math.max(specAvg[p], specPeak[p] - 0.004);
  }
}
function spectralSmooth(src, dst, pct) {
  const half = Math.round((pct / 100) * 6);
  if (half <= 0) { dst.set(src); return; }
  for (let i = 0; i < src.length; i++) {
    let acc = 0, cnt = 0;
    for (let k = -half; k <= half; k++) {
      const j = i + k;
      if (j >= 0 && j < src.length) { acc += src[j]; cnt++; }
    }
    dst[i] = acc / cnt;
  }
}
const specX = (f, x0, x1) => x0 + (Math.log10(f / 20) / 3) * (x1 - x0);
function floorMap(vn, floor) {
  const db = SPEC_REF + vn * -SPEC_REF;
  return Math.max(0, Math.min(1, (db - floor) / -floor));
}
function drawSpectrum(s) {
  spectralSmooth(specAvg, specDisp, s.specSmooth);
  spectralSmooth(specPeak, specPeakDisp, s.specSmooth);
  const fig = figFrame("spectrum");
  const W = +fig.dataset.w, H = +fig.dataset.h;
  const x0 = 4, x1 = W - 4, y0 = 16, y1 = H - 22;
  for (let db = 0; db >= s.specFloor; db -= 12) {
    const y = y0 + (db / s.specFloor) * (y1 - y0);
    fig.appendChild(svg("line", { class: "ax-soft", x1: x0, y1: y, x2: x1, y2: y }));
    const t = svg("text", { x: x0 + 2, y: y - 2 }); t.textContent = db + " dB";
    fig.appendChild(t);
  }
  [50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000].forEach((f) =>
    fig.appendChild(svg("line", { class: "ax-soft", x1: specX(f, x0, x1), y1: y0, x2: specX(f, x0, x1), y2: y1 })));
  [["100 Hz", 100], ["1 kHz", 1000], ["10 kHz", 10000]].forEach(([lbl, f]) => {
    const t = svg("text", { x: specX(f, x0, x1) + 2, y: y1 + 13 });
    t.textContent = lbl; fig.appendChild(t);
  });
  const pts = [];
  for (let p = 0; p < SPEC_PTS; p++) {
    const x = x0 + (p / (SPEC_PTS - 1)) * (x1 - x0);
    pts.push(`${x.toFixed(1)},${(y1 - floorMap(specDisp[p], s.specFloor) * (y1 - y0)).toFixed(1)}`);
  }
  fig.appendChild(svg("polygon", { class: "ink-fill", opacity: 0.15, points: `${x0},${y1} ${pts.join(" ")} ${x1},${y1}` }));
  fig.appendChild(svg("polyline", { class: "ink-line", points: pts.join(" "), "stroke-width": 1.3 }));
  const pk = [];
  for (let p = 0; p < SPEC_PTS; p++) {
    const x = x0 + (p / (SPEC_PTS - 1)) * (x1 - x0);
    pk.push(`${x.toFixed(1)},${(y1 - floorMap(specPeakDisp[p], s.specFloor) * (y1 - y0)).toFixed(1)}`);
  }
  fig.appendChild(svg("polyline", { class: "accent", points: pk.join(" "), "stroke-width": 1, opacity: 0.5 }));
  if (s.frozen) {
    const tg = svg("text", { class: "tag", x: x1, y: 14, "text-anchor": "end" });
    tg.textContent = "HOLD";
    fig.appendChild(tg);
  }
}
function drawScope(s) {
  const fig = figFrame("scope");
  const W = +fig.dataset.w, H = +fig.dataset.h, mid = H / 2;
  fig.appendChild(svg("line", { class: "ax-soft", x1: 0, y1: mid, x2: W, y2: mid }));
  fig.appendChild(svg("line", { class: "ax-soft", x1: 0, y1: 22, x2: W, y2: 22 }));
  fig.appendChild(svg("line", { class: "ax-soft", x1: 0, y1: H - 30, x2: W, y2: H - 30 }));
  for (let i = 1; i < 8; i++)
    fig.appendChild(svg("line", { class: "ax-soft dash", x1: (W * i) / 8, y1: 22, x2: (W * i) / 8, y2: H - 30 }));
  // Rising zero-cross trigger in the captured time-domain buffer.
  let t0 = 0;
  for (let k = 1; k < timeData.length - 1; k++) {
    if (timeData[k - 1] < 0 && timeData[k] >= 0) { t0 = k; break; }
  }
  const want = Math.round(core.audioCtx.sampleRate * s.scopeWindow / 1000);
  const span = Math.max(2, Math.min(want, timeData.length - t0 - 1));
  const N = 420;
  const pts = [];
  for (let i = 0; i <= N; i++) {
    const idx = t0 + Math.floor((i / N) * span);
    const v = timeData[idx] || 0;
    pts.push(`${((i / N) * W).toFixed(1)},${(mid - v * (mid - 34)).toFixed(1)}`);
  }
  fig.appendChild(svg("polyline", { class: "ink-line", points: pts.join(" "), "stroke-width": 1.4 }));
  if (s.frozen) {
    const lbl = svg("text", { class: "tag", x: 0, y: 14 });
    lbl.textContent = "HOLD";
    fig.appendChild(lbl);
  }
}

const FIG_CAP = {
  spectrum: "log-frequency magnitude.",
  scope:    "zero-cross triggered.",
};

/* ── Header controls ────────────────────────────────────────────────── */
function bindFigureControls() {
  $("#fig-tabs").addEventListener("click", (e) => {
    const btn = e.target.closest(".fig-tab");
    if (btn) store.set({ figTab: btn.dataset.fig });
  });
  $("#hold-btn").addEventListener("click", () => store.set((s) => ({ frozen: !s.frozen })));
  bindCtl("ctl-integ", "specInteg", 0, 2000, 4);
  bindCtl("ctl-smooth", "specSmooth", 0, 100, 0.5);
  bindCtl("ctl-floor", "specFloor", -120, -48, 0.5);
  bindCtl("ctl-window", "scopeWindow", 1, 40, 0.1);
}
function bindCtl(elId, key, lo, hi, step) {
  document.getElementById(elId).addEventListener("pointerdown", (e) => {
    e.preventDefault();
    const y0 = e.clientY, v0 = store.get()[key];
    const move = (ev) => store.set({ [key]: Math.min(hi, Math.max(lo, v0 + (y0 - ev.clientY) * step)) });
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    // Touch-scroll takeover cancels the pointer with no pointerup — end the drag.
    window.addEventListener("pointercancel", up);
  });
}

/* ───────────────────────────────────────────────────────────────────
   syncUI — the single store subscriber: discrete state → DOM. Per-frame
   animation (meters, figures) is the rAF loop below.
   ─────────────────────────────────────────────────────────────────── */
function syncUI(s) {
  // file tabs + editor
  document.querySelectorAll(".file-tab").forEach((t) =>
    t.classList.toggle("active", t.dataset.file === s.activeFile));
  if (s.activeFile && s.activeFile !== mountedFile && editor) {
    loadIntoEditor(s.activeFile);
    // On a phone the tabs are wider than their row.
    document.querySelector(".file-tab.active")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
  markOpenSong();

  // figure header
  document.querySelectorAll(".fig-tab").forEach((b) =>
    b.classList.toggle("active", b.dataset.fig === s.figTab));
  document.querySelectorAll(".fig-panel").forEach((p) =>
    p.classList.toggle("active", p.dataset.fig === s.figTab));
  $("#spec-ctls").classList.toggle("hidden", s.figTab !== "spectrum");
  $("#scope-ctls").classList.toggle("hidden", s.figTab !== "scope");
  $("#hold-btn").classList.toggle("on", s.frozen);
  $("#ctl-integ").querySelector(".cv").innerHTML = `${Math.round(s.specInteg)}<i>ms</i>`;
  $("#ctl-smooth").querySelector(".cv").innerHTML = `${Math.round(s.specSmooth)}<i>%</i>`;
  $("#ctl-floor").querySelector(".cv").innerHTML = `−${Math.abs(Math.round(s.specFloor))}<i>dB</i>`;
  $("#ctl-window").querySelector(".cv").innerHTML = `${s.scopeWindow.toFixed(1)}<i>ms</i>`;
  $("#cap-text").textContent = FIG_CAP[s.figTab];

  // transport / engine state
  const running = s.engineState === "running";
  // The Eng status dot is driven straight from the store, so pause /
  // resume / error / learn-open all stay honest — store.set is the single
  // source of truth (no scattered setEngineState() calls to forget).
  setEngineState(s.engineState === "error" && playsOn() ? `error · ${playsOn()}` : s.engineState, running ? "running" : s.engineState === "error" ? "err" : "idle");
  // The button says what sounds, not whether the last edit compiled.
  const loading = s.engineState === "loading";
  const sounds = running || (s.engineState === "error" && core.sounding);
  const play = $("#play");
  play.classList.toggle("on", sounds);
  play.classList.toggle("loading", loading);
  play.title = loading ? "Loading…" : sounds ? "Pause" : "Play";
  play.setAttribute("aria-busy", String(loading));
  refreshPlug();
  showAhead();
  // The play button is icon-only; rewrite just the glyph (play ⇄ pause).
  const glyph = $("#play-glyph");
  if (glyph) glyph.innerHTML = sounds
    ? `<svg width="15" height="15" viewBox="0 0 14 14" fill="none"><rect x="3" y="2" width="3" height="10" fill="currentColor"/><rect x="8" y="2" width="3" height="10" fill="currentColor"/></svg>`
    : `<svg width="15" height="15" viewBox="0 0 14 14" fill="none"><polygon points="3,2 12,7 3,12" fill="currentColor"/></svg>`;
  // Record → bounce: the dot breathes while an offline WAV render runs.
  $("#rec")?.classList.toggle("on", s.bouncing);
  $("#rec")?.setAttribute("title", s.bouncing
    ? "Bouncing to WAV…"
    : "Bounce a WAV — pick a length");
  // Once the engine has started for the first time, the splash hint and
  // the pulsing call-to-action are no longer needed; keep them off for
  // the rest of the session even if the user hits stop.
  if (running || s.engineState === "paused" || s.engineState === "muted") {
    $("#play").classList.remove("idle");
  }

  // mixer — knob + mute/solo per strip
  Object.values(channels).forEach((rec) => {
    const v = s.voices[rec.name];
    if (!v) return;
    rec.muteBtn.classList.toggle("on", v.mute);
    rec.soloBtn?.classList.toggle("on", v.solo);
    rec.el.classList.toggle("muted", v.mute);
    renderHandle(rec);
  });

  // mobile single-pane view — CSS keys off body[data-mview]; the bottom nav
  // highlights the live segment. (No-op on desktop, where the layout ignores it.)
  document.body.dataset.mview = s.mview;
  document.querySelectorAll(".mnav-btn").forEach((b) =>
    b.classList.toggle("on", b.dataset.mview === s.mview));
}
store.subscribe(syncUI);

// The hot-swap buttons are lit while the text is not what plays. Before anything
// plays, or once the audio has stopped, Play is the thing to press.
const hotSwapButtons = [$("#update-btn"), $("#hotswap-m")].map((el) => ({ el, title: el.title }));
function showAhead() {
  const ahead = !!editor && !!core.manifest && !core.dead
    && editor.state.doc.toString() !== engineSource;
  for (const { el, title } of hotSwapButtons) {
    if (el.classList.toggle("ahead", ahead)) el.setAttribute("aria-description", "the text has changed");
    else el.removeAttribute("aria-description");
    el.title = ahead ? "The text has changed. Hot-swap to hear it — ⌘↵, or Ctrl+Enter" : title;
  }
}

/* ───────────────────────────────────────────────────────────────────
   Animation loop — per-frame render scratch only: the meters, the
   active figure, the pattern-step highlight and the load readout.
   ─────────────────────────────────────────────────────────────────── */
// Ballistics for the RMS bar and the dB readout: a one-pole with a 50 ms
// attack and a 200 ms release, quicker than a classic 300/300 VU so
// percussion does not read sluggish. The peak tick holds 800 ms, then falls.
const VU_TAU_ATTACK_MS = 50;
const VU_TAU_RELEASE_MS = 200;

function meterStrip(rec, rms, peak) {
  const now = performance.now();
  // First frame: lastFrame=0 (falsy) → seed dt at a nominal 16 ms (~one 60 Hz
  // frame) so the one-pole starts smoothing from the first reading rather than
  // taking a giant first step.
  const dt = rec.lastFrame ? now - rec.lastFrame : 16;
  rec.lastFrame = now;

  const tauRms = rms > rec.rmsBallistic ? VU_TAU_ATTACK_MS : VU_TAU_RELEASE_MS;
  rec.rmsBallistic += (1 - Math.exp(-dt / tauRms)) * (rms - rec.rmsBallistic);

  const rmsPct = Math.min(100, rec.rmsBallistic * 140);
  const peakPct = Math.min(100, peak * 140);
  rec.rms.style.width = rmsPct + "%";
  if (peakPct > rec.peakHold) { rec.peakHold = peakPct; rec.peakHoldT = now; }
  else if (now - rec.peakHoldT > 800) rec.peakHold = Math.max(peakPct, rec.peakHold - 0.6);
  rec.peak.style.left = Math.min(99, rec.peakHold) + "%";
  if (rec.slider) rec.slider.classList.toggle("clip", peak >= 0.99);
  return rmsPct;
}

// The master's CLIP lamp: lit while the limiter turns the speakers down (the
// song at the master fader's level is near −1 dBTP or over), and for a moment after,
// so that a single hit is seen. The meter beside it stays the unlimited level.
const CLIP_HOLD_MS = 1000;
function clipLamp(lamp) {
  const { db, at } = core.limited ?? { at: -Infinity };
  const lit = performance.now() - at < CLIP_HOLD_MS;
  lamp.classList.toggle("on", lit);
  lamp.title = lit ? `too loud: the limiter took off ${db.toFixed(1)} dB` : "lights when the limiter holds the level down";
}
function dbfs(lin) {
  if (lin <= 0.0001) return "−∞";
  const db = 20 * Math.log10(lin);
  return (db >= 0 ? "+" : "−") + Math.abs(db).toFixed(1);
}

// ── Pattern-step highlight: engine-span → editor-position mapping ─────
//
// steps.js gives character ranges in the source the engine *compiled*. The
// live buffer runs ahead of it: a `param` knob's drag rewrites a numeric literal
// (shifting every later offset) without re-evaluating. `editsSinceCompile` (a
// ChangeSet of every edit since the compile) closes that gap, whether or not
// the buffer has unsaved edits.
let engineSource = "";        // exact source string the engine last compiled
let steps = null;             // Steps over engineSource, once its engine is built
let editsSinceCompile = null; // ChangeSet: engineSource → current editor doc
let pendingEngineSource = ""; // source sent to the worklet, promoted on ack
// ChangeSet: pendingEngineSource → current editor doc. Reset to identity at
// every send; becomes editsSinceCompile on ack, so a build that lands while
// the user is typing keeps the highlight aligned instead of resetting to empty.
let editsSincePending = null;

// Adopt the source the worklet just acked as the highlight's coordinate
// frame, build its steps, and reset edit tracking to empty (the buffer now
// matches the engine again).
function promoteEngineSource() {
  engineSource = pendingEngineSource;
  // Adopt the edits typed since this source was SENT, so a build that lands
  // mid-typing keeps the highlight aligned. With TWO swaps in flight the first
  // ack already consumed editsSincePending (→ null); the second ack must keep
  // the still-live editsSinceCompile — same engineSource, and its newLength
  // already tracks the live doc — rather than reset to empty(engineSource.length),
  // whose newLength ≠ the edited doc would make the next keystroke's compose()
  // throw a RangeError. Final fallback is identity for the first-ever build.
  editsSinceCompile = editsSincePending || editsSinceCompile || ChangeSet.empty(engineSource.length);
  editsSincePending = null;
  lastHlKey = null; // force the next frame to re-dispatch the highlight
  buildSteps(engineSource);
}

// The playing source built a second time, on the main thread: the highlight
// asks it which steps are due, since the worklet's engine may not allocate.
async function buildSteps(src) {
  dropSteps();
  try {
    const { Engine } = await wasmOnMainThread();
    // Another source was taken up, or this one built, while the wasm loaded.
    if (steps || src !== engineSource) return;
    steps = new Steps(new Engine(src), src, SAMPLE_RATE);
  } catch (err) {
    console.warn(`fugue: no step highlight: ${unwrapErr(err)}`);
  }
}

function dropSteps() {
  steps?.free();
  steps = null;
}

// Pattern-step highlight — what is lit under the worklet's playhead.
// Re-decorates only on an actual change (a few times a second at most); the
// pulses are CSS variables on the editor's mount, which CodeMirror does not
// watch (it does the lines themselves).
// `lastHlKey = null` forces a re-dispatch on the next frame.
let lastHlKey = null;
function updatePatternHighlight() {
  if (!editor) return;
  // "error" is a hot-swap compile failure: the *old* engine keeps playing, and
  // its spans still map onto the live buffer via `editsSinceCompile`, so keep
  // tracking it. (With no engine at all the `steps` guard below keeps it
  // dark.) Only a real stop — "paused" — blanks the highlight.
  const st = store.get().engineState;
  const running = st === "running" || st === "error";
  let ranges = [];
  if (running && steps && core.tap && editsSinceCompile) {
    const docLen = editor.state.doc.length;
    for (const [slot, level] of steps.levels(core.tap)) {
      $("#editor-mount").style.setProperty(`--pulse-${slot}`, level.toFixed(3));
    }
    for (const [a, b, how] of steps.at(core.tap)) {
      // Compiled source → live-doc position, mapped through every edit since
      // that compile. `TrackDel` returns -1 when the step itself was edited
      // away.
      const from = editsSinceCompile.mapPos(a, 1, MapMode.TrackDel);
      const to = editsSinceCompile.mapPos(b, -1, MapMode.TrackDel);
      if (from < 0 || to < 0 || from >= to || to > docLen) continue;
      ranges.push([from, to, how]);
    }
  }
  const key = ranges.map((r) => r.join(":")).join("|");
  if (key === lastHlKey) return; // no boundary crossed — nothing to do
  lastHlKey = key;
  const deco = ranges.length
    ? Decoration.set(ranges.map(([f, t, how]) => patternHlMark(how).range(f, t)))
    : Decoration.none;
  editor.dispatch({ effects: setPatternHl.of(deco) });
}

// Paint the DSP-load status chunk from latestCpu (a 0..1 budget fraction).
// Coalesced — only touches the DOM when the rounded reading or warn state
// changes, so the rAF loop never reflows the status bar for a number that
// only moves a few times a second. `—` until the first worklet report.
let loadLastText = null, loadLastWarn = false;
function renderLoad() {
  const el = $("#load-status");
  if (!el) return;
  let text, warn = false;
  if (latestCpu == null) {
    text = "—";
  } else {
    text = `${Math.min(999, Math.round(latestCpu * 100))}%`;
    warn = latestCpu >= 0.8; // ≥80% of budget → over-subscription risk
  }
  if (text !== loadLastText) { el.textContent = text; loadLastText = text; }
  if (warn !== loadLastWarn) { el.classList.toggle("warn", warn); loadLastWarn = warn; }
}

// On mobile in the Code view the mixer + figure are offscreen — their
// per-frame redraw is wasted work, so skip it (audio is untouched). The
// editor's pattern highlight and the status load readout stay live.
const mqMobile = matchMedia("(max-width: 900px)");
mqMobile.addEventListener("change", refreshTuner);
document.addEventListener("visibilitychange", refreshTuner);

function frame() {
  const s = store.get();
  const panelsVisible = !(mqMobile.matches && s.mview === "code");

  // The strips, from the worklet's tap (the master pair is at 2 and 3). With
  // nothing sounding they fall to silence; just after a build, whose first tap is
  // on its way, they wait.
  const tap = core.sounding ? core.tap : null;
  if (panelsVisible && (tap || !core.sounding)) {
    for (const rec of Object.values(channels)) {
      const slot = rec.isMaster ? 2 : core.manifest?.voices.find((v) => v.address === rec.name)?.slot;
      const heard = tap && slot !== undefined;
      meterStrip(rec, heard ? tap[slot + 1] : 0, heard ? tap[slot] : 0);
      rec.readout.innerHTML = `<span class="neg">${dbfs(rec.rmsBallistic)}</span>`;
    }
  }

  if (panelsVisible && channels[MASTER]) clipLamp(channels[MASTER].clipLamp);

  // Active figure — Hold gates the analysis (data capture), not the redraw.
  if (panelsVisible && core.analyser) {
    if (s.figTab === "spectrum") {
      if (!s.frozen) analyzeSpectrum(s);
      drawSpectrum(s);
    } else if (s.figTab === "scope") {
      if (!s.frozen) core.analyser.getFloatTimeDomainData(timeData);
      drawScope(s);
    }
  }

  // Pattern-step highlight — cheap (a key-string compare); only dispatches
  // a CodeMirror transaction on an actual step-boundary crossing.
  updatePatternHighlight();

  renderLoad();

  requestAnimationFrame(frame);
}

/* ───────────────────────────────────────────────────────────────────
   Chrome controls — theme, accent, zen. Stateless from the store's POV:
   they toggle classes / inline CSS vars on <body>; the panes restyle
   themselves from the new var values on the next paint.
   ─────────────────────────────────────────────────────────────────── */
// Shared accent + theme state. The accent dot's `--signal-soft` shade
// has to track the theme — a light tint (toward white) reads on cream
// paper, a dark tint (toward black) reads on the dark theme's recess.
// One source of truth, re-applied whenever either input changes.
let currentAccent = "#ff551d";
let currentTheme = "light";
// Cobalt is 2.0 : 1 on the dark page and 1.6 : 1 on its status bar; this one is
// 5.7 : 1 and 4.6 : 1 (WCAG 2 luminance; small text needs 4.5 : 1).
const ON_DARK = { "#0a2bd6": "#6f86ff" };
const accentOn = (theme) => (theme === "dark" && ON_DARK[currentAccent]) || currentAccent;
function applyAccentVars() {
  const signal = accentOn(currentTheme);
  document.body.style.setProperty("--signal", signal);
  document.body.style.setProperty("--signal-on-dark", accentOn("dark")); // the status bar is dark in both themes
  document.body.style.setProperty("--signal-deep", shadeHex(signal, -0.22));
  // Dark theme wants a *dark* tint of the accent for highlight backings;
  // light theme wants a *light* tint. Same code path either way.
  const softAmt = currentTheme === "dark" ? -0.72 : 0.6;
  document.body.style.setProperty("--signal-soft", shadeHex(signal, softAmt));
  // Text-selection wash — a translucent accent that rides in front of the text
  // (see the `.cm-selectionLayer` rule). Translucent, so one alpha reads on
  // both grounds; tracks the accent picker like every other signal var.
  document.body.style.setProperty("--signal-sel", rgbaHex(signal, 0.3));
}

function bindThemeToggle() {
  const light = $("#theme-light"), dark = $("#theme-dark");
  // The mobile sheet carries a mirror of the theme switch (data-theme buttons).
  const sheetBtns = document.querySelectorAll("#sheet-theme button[data-theme]");
  const apply = (mode) => {
    currentTheme = mode;
    document.body.classList.remove("theme-light", "theme-dark");
    document.body.classList.add("theme-" + mode);
    light.classList.toggle("on", mode === "light");
    dark.classList.toggle("on", mode === "dark");
    sheetBtns.forEach((b) => b.classList.toggle("on", b.dataset.theme === mode));
    applyAccentVars();
  };
  light.addEventListener("click", () => apply("light"));
  dark.addEventListener("click", () => apply("dark"));
  sheetBtns.forEach((b) => b.addEventListener("click", () => apply(b.dataset.theme)));
}

// hex + amt (-1..1) → tinted hex.
function shadeHex(hex, amt) {
  const h = hex.replace("#", "");
  const n = parseInt(h, 16);
  let r = (n >> 16) & 255, g = (n >> 8) & 255, b = n & 255;
  if (amt >= 0) {
    r = Math.round(r + (255 - r) * amt);
    g = Math.round(g + (255 - g) * amt);
    b = Math.round(b + (255 - b) * amt);
  } else {
    const a = 1 + amt;
    r = Math.round(r * a); g = Math.round(g * a); b = Math.round(b * a);
  }
  return "#" + ((1 << 24) | (r << 16) | (g << 8) | b).toString(16).slice(1);
}

// hex + alpha (0..1) → `rgba(r, g, b, a)`. Sibling of shadeHex for the
// translucent accent washes (text selection) that can't be a flat hex.
function rgbaHex(hex, alpha) {
  const n = parseInt(hex.replace("#", ""), 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${alpha})`;
}

function bindAccentPicker() {
  const dots = document.querySelectorAll(".accent-dot");
  const apply = (color) => {
    currentAccent = color;
    applyAccentVars();
    dots.forEach((d) => d.classList.toggle("on", d.dataset.color === color));
  };
  dots.forEach((d) => d.addEventListener("click", () => apply(d.dataset.color)));
}

/* ───────────────────────────────────────────────────────────────────
   Mobile chrome — the bottom nav, the overflow sheet, and the mobile
   hot-swap button. All no-ops on desktop (those elements are display:none),
   so this wires unconditionally at boot.
   ─────────────────────────────────────────────────────────────────── */
function bindMobileChrome() {
  // Bottom nav → switch the single visible pane.
  document.querySelectorAll(".mnav-btn").forEach((b) =>
    b.addEventListener("click", () => store.set({ mview: b.dataset.mview })));

  // Overflow sheet — open from the hamburger, dismiss via the scrim.
  const sheet = $("#sheet"), scrim = $("#sheet-scrim");
  const openSheet = () => { sheet?.classList.add("open"); scrim?.classList.add("open"); };
  const closeSheet = () => { sheet?.classList.remove("open"); scrim?.classList.remove("open"); };
  $("#menu-btn")?.addEventListener("click", openSheet);
  scrim?.addEventListener("click", closeSheet);

  // Sheet workspace actions reuse the existing chrome handlers, then close.
  document.querySelectorAll(".sheet-act").forEach((b) =>
    b.addEventListener("click", () => {
      const act = b.dataset.act;
      if (act === "ref") $("#cheat-btn")?.click();
      else if (act === "browse") $("#browse-btn").click();
      else if (act === "share") shareCurrentPatch();
      else if (act === "update") evaluate();
      else if (act === "format") formatFile();
      closeSheet();
    }));
  // The sheet's Learn link opens the modal, like the chrome's.
  $("#sheet-nav [data-page=learn]")?.addEventListener("click", closeSheet);

  // Mobile hot-swap — the touch equivalent of ⌘↵ (evaluate flashes the doc).
  $("#hotswap-m")?.addEventListener("click", () => evaluate());
}

function bindZen() {
  const btn = $("#zen-btn");
  const setZen = (on) => {
    document.body.classList.toggle("zen", on);
    btn.title = on ? "Exit zen (Esc)" : "Zen mode (Esc to exit)";
    // The drawers' buttons are hidden in zen, so close the drawers too: neither
    // must be stranded open behind hidden chrome.
    if (on) { $("#cheat-close").click(); closeBrowse(); }
  };
  btn.addEventListener("click", () => setZen(!document.body.classList.contains("zen")));
  window.addEventListener("keydown", (e) => {
    // Not one that closed the editor's completion list.
    if (e.key === "Escape" && !e.defaultPrevented && document.body.classList.contains("zen")) {
      setZen(false);
    }
  });
}

/* ───────────────────────────────────────────────────────────────────
   Learn modal — the 8-lesson primer, surfaced as an overlay <iframe> of
   learn/index.html?modal=1 over the live playground. The lesson page runs
   its own isolated engine, so opening Learn suspends the playground audio
   (and resumes it on close) to keep the two from overlapping. The iframe
   posts {type:"fugue-learn-close"} when the user closes from inside; we
   post {type:"fugue-learn-stop"} back so it suspends when closed from here.
   ─────────────────────────────────────────────────────────────────── */
function bindLearn() {
  const btn = $("#site-nav [data-page=learn]");
  const overlay = $("#learn-overlay");
  const frame = $("#learn-frame");
  if (!btn || !overlay || !frame) return;
  btn.id = "learn-btn";
  let wasRunning = false;
  // Where nothing was built, nothing pauses, and the state goes on saying why.
  const wait = () => { if (core.sounding) store.set({ engineState: "paused" }); core.suspend(); };

  const open = () => {
    if (!overlay.hidden) return;
    // Hand the modal the current theme/accent so its paper skin matches the
    // session. First open: as query params, so it paints right on frame one.
    // Reopen (the iframe is lazy-loaded once and persists): postMessage, since
    // the theme may have changed while it was closed.
    if (!frame.getAttribute("src")) {
      frame.src = `learn/index.html?modal=1&theme=${currentTheme}&accent=${encodeURIComponent(accentOn(currentTheme))}`;
    } else {
      try { frame.contentWindow.postMessage({ type: "fugue-theme", theme: currentTheme, accent: accentOn(currentTheme) }, "*"); } catch {}
    }
    wasRunning = core.running && !core.muted;
    if (wasRunning) wait();
    core.starting?.then(() => { // it was loading: it waits as soon as it is there
      if (overlay.hidden || !core.started) return;
      wasRunning = true;
      wait();
    }, () => {});
    overlay.hidden = false;
    requestAnimationFrame(() => { try { frame.contentWindow.focus(); } catch {} });
  };
  const close = () => {
    if (overlay.hidden) return;
    overlay.hidden = true;
    try { frame.contentWindow.postMessage({ type: "fugue-learn-stop" }, "*"); } catch {}
    if (wasRunning && core.started) core.resume().catch(() => {}); // onState says when it sounds
    wasRunning = false;
    btn.focus();
  };

  // The Learn links (chrome and sheet) open the modal; a modified click
  // (new tab, new window) still follows the link to the standalone page.
  for (const link of document.querySelectorAll("[data-page=learn]")) {
    link.addEventListener("click", (e) => {
      if (e.metaKey || e.ctrlKey || e.shiftKey || e.button) return;
      e.preventDefault();
      open();
    });
  }
  // Click the scrim (outside the centered frame) to dismiss.
  overlay.addEventListener("click", (e) => { if (e.target === overlay) close(); });
  window.addEventListener("keydown", (e) => { if (e.key === "Escape" && !overlay.hidden) close(); });
  window.addEventListener("message", (e) => {
    if (e.data && e.data.type === "fugue-learn-close") close();
  });
}

/* ───────────────────────────────────────────────────────────────────
   Bounce to WAV — an offline, deterministic render of the *currently
   playing* patch to a downloadable 16-bit WAV. Reuses the main-thread
   wasm `Engine` (already inited for the version pill): a fresh engine
   renders from t=0 — a clean downbeat, a seamless loop — faster than
   realtime, so the live worklet keeps playing untouched. The source is
   the one that plays; the knobs turned since it was sent and the mixer
   (gain/mute/solo + master) are not in it, so we replay them onto the
   fresh engine.

   This is an export bounce, not a live take — it captures current knob
   *values*, not their movement.
   ─────────────────────────────────────────────────────────────────── */

// Replay the mixer (per-process gain/mute/solo) onto a fresh offline engine
// — mirrors replayMixer()'s worklet path, but drives the Engine directly.
function replayMixerTo(eng) {
  const s = store.get();
  s.voiceOrder.forEach((name, idx) => {
    const v = s.voices[name];
    if (!v) return;
    if (v.gain !== 1) eng.set_voice_gain(idx, v.gain);
    if (v.mute) eng.set_voice_mute(idx, true);
    if (v.solo) eng.set_voice_solo(idx, true);
  });
}

// Replay `knobs`, [address, value] each, onto a fresh offline engine: before its
// first sample a knob is there at once. One that the engine that plays refused, or
// does not have yet, this one refuses too.
function replayKnobsTo(eng, knobs) {
  for (const [address, value] of knobs) {
    try { eng.set_param(address, value); } catch {}
  }
}

// Object-URL download of a Blob under `name`.
function downloadWav(blob, name) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

const TOO_LONG = "too long to bounce";

// Why `bars` of `framesPerBar` are refused, or null: a file past WAV_LIMIT would
// take the tab down on a small device.
function tooLong(bars, framesPerBar) {
  const bytes = (n) => wavBytes(Math.round(n * framesPerBar));
  if (bytes(bars) <= WAV_LIMIT) return null;
  const mb = (n) => `${Math.ceil(n / 2 ** 20)} MB`, some = (n) => `${n} bar${n === 1 ? "" : "s"}`;
  const most = REC_LENGTHS.filter((n) => bytes(n) <= WAV_LIMIT).pop();
  return `${some(bars)} of this file: ${Math.round((bars * framesPerBar) / SAMPLE_RATE / 60)} minutes, a WAV of ${mb(bytes(bars))}. ` +
    `A bounce may take ${mb(WAV_LIMIT)}. ` +
    (most ? `Pick ${some(most)} or fewer.` : "Not even one bar fits: raise the file's `tempo`.");
}

// Render `bars` of the currently-playing patch to a WAV and download it (bounce.js).
async function bounceToWav(bars) {
  if (store.get().bouncing) return;          // ignore re-entry mid-render
  // What is playing, or the active file when the engine plays something else.
  const active = store.get().activeFile;
  const plays = playingFile === active && !!engineSource;
  const src = plays ? engineSource : fileContents[active], knobs = plays ? [...knobsByHand] : [];
  if (!src) { logEvent("nothing to bounce"); return; }
  if ($("#boot-error-head").textContent === TOO_LONG) hideBootError();
  store.set({ bouncing: true });
  logEvent(`bouncing ${bars} bar${bars === 1 ? "" : "s"}…`);
  let eng = null, limiter = null;
  try {
    const { Engine, Limiter, memory } = await wasmOnMainThread();
    eng = new Engine(src);
    // Bars → frames via the engine's own cycle rate (1 cycle = 1 bar), so the
    // export is a whole number of cycles and loops seamlessly whatever the
    // patch's `tempo`. Fall back to a 120-bpm cycle if the rate is degenerate.
    const spc = JSON.parse(eng.manifest()).samples_per_cycle;
    const framesPerBar = Number.isFinite(spc) && spc > 0 ? spc : SAMPLE_RATE * 2;
    const why = tooLong(bars, framesPerBar);
    if (why) {
      showBootError(why, TOO_LONG);
      logEvent(TOO_LONG);
      return;
    }
    replayKnobsTo(eng, knobs);
    replayMixerTo(eng);
    const m = store.get().voices[MASTER]; // a JS node, not a process
    // The limiter is after the master fader, as live, so the file is what was
    // heard. On purpose not so in `fugue-play --render`: that is what levels,
    // goldens and the oracle are measured on.
    limiter = new Limiter();
    const frames = Math.round(bars * framesPerBar);
    const wav = await renderWav(eng, limiter, memory, {
      frames, gain: m ? (m.mute ? 0 : m.gain) : 1, rate: SAMPLE_RATE,
      pause: () => new Promise((r) => setTimeout(r, 0)),
    });
    const base = (active || "patch").replace(/\.fugue$/, "");
    const ts = new Date().toTimeString().slice(0, 8).replace(/:/g, "");
    downloadWav(new Blob([wav], { type: "audio/wav" }), `fugue-${base}-${bars}bar-${ts}.wav`);
    logEvent(`bounced ${bars} bar${bars === 1 ? "" : "s"} · ${(frames / SAMPLE_RATE).toFixed(1)}s`);
  } catch (err) {
    showBootError(unwrapErr(err), "bounce failed");
    logEvent("bounce failed");
    console.error("bounceToWav failed:", err);
  } finally {
    eng?.free();
    limiter?.free();
    store.set({ bouncing: false });
  }
}

/* Record button → bounce. Clicking opens a small length menu (1–32 bars);
   picking a length renders the patch to a WAV and downloads it. Bars, not
   seconds — the export is a whole number of cycles, so it loops seamlessly.
   The red dot breathes while the (faster-than-realtime) render runs. Last
   length sticks in localStorage. No playback needed — it renders the playing
   source from t=0 and never touches the live engine. */
const REC_LENGTHS = [1, 2, 4, 8, 16, 32];
function bindRecord() {
  const rec = $("#rec");
  const menu = $("#rec-menu");
  if (!rec || !menu) return;

  // localStorage throws SecurityError on any access when site data is blocked
  // (Chromium). This runs inside the un-guarded boot IIFE, so an unguarded throw
  // here would strand bindMidi / the transport listeners / loadPatches below —
  // a dead page. Default to 4 bars and move on.
  let pick = 4;
  try { pick = parseInt(localStorage.getItem("fugue:bounceBars") || "4", 10); } catch {}
  if (!REC_LENGTHS.includes(pick)) pick = 4;
  const mark = () => menu.querySelectorAll("button").forEach((b) =>
    b.classList.toggle("on", +b.dataset.bars === pick));
  mark();

  const onDoc = (e) => { if (!menu.contains(e.target) && !rec.contains(e.target)) closeMenu(); };
  const closeMenu = () => { menu.hidden = true; document.removeEventListener("click", onDoc, true); };
  const openMenu = () => {
    if (!menu.hidden) return;
    menu.hidden = false;
    document.addEventListener("click", onDoc, true);
  };

  rec.addEventListener("click", () => { menu.hidden ? openMenu() : closeMenu(); });
  menu.addEventListener("click", (e) => {
    const b = e.target.closest("button[data-bars]");
    if (!b) return;
    pick = +b.dataset.bars;
    try { localStorage.setItem("fugue:bounceBars", String(pick)); } catch {}
    mark();
    closeMenu();
    bounceToWav(pick);
  });
  window.addEventListener("keydown", (e) => { if (e.key === "Escape" && !menu.hidden) closeMenu(); });
}

/* ───────────────────────────────────────────────────────────────────
   About — a small modal opened by either "about" door (the
   wordmark or the version pill). On the first session the "about" cue
   reveals itself once (then it's hover-only), gated by localStorage.
   ─────────────────────────────────────────────────────────────────── */
function bindAbout() {
  const overlay = $("#about-overlay");
  if (!overlay) return;
  const pill = $("#version-pill");
  const word = $("#wordmark");
  const cue = $("#about-cue");

  const open = () => {
    if (!overlay.hidden) return;
    const v = $("#about-version");
    if (v) v.textContent = $("#version-text")?.textContent || "";
    overlay.hidden = false;
    $("#about-close")?.focus();
  };
  const close = () => {
    if (overlay.hidden) return;
    overlay.hidden = true;
    (pill || word)?.focus();
  };

  pill?.addEventListener("click", open);
  word?.addEventListener("click", open);
  word?.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") { e.preventDefault(); open(); }
  });
  $("#about-close")?.addEventListener("click", close);
  overlay.addEventListener("click", (e) => { if (e.target === overlay) close(); });
  window.addEventListener("keydown", (e) => { if (e.key === "Escape" && !overlay.hidden) close(); });

  $("#about-source").href = REPO_URL;

  // The card's links open the Learn modal and the reference drawer.
  $("#about-learn")?.addEventListener("click", () => { close(); $("#learn-btn")?.click(); });
  $("#about-ref")?.addEventListener("click", () => { close(); $("#cheat-btn")?.click(); });

  // First-run cue — teach the about door once, then retire to hover-only.
  if (cue) {
    let taught = false;
    try { taught = localStorage.getItem("fugue.aboutTaught") === "1"; } catch {}
    if (!taught) {
      setTimeout(() => {
        cue.classList.add("reveal");
        setTimeout(() => cue.classList.remove("reveal"), 3200);
      }, 900);
      try { localStorage.setItem("fugue.aboutTaught", "1"); } catch {}
    }
  }
}

/* ───────────────────────────────────────────────────────────────────
   Cheatsheet drawer — a non-modal reference that overlays the panels
   column. The editor stays live while it's open, so there's no
   click-outside / Esc dismissal: the "Ref" button toggles it, the ✕
   closes it. Content is fetched once from ./cheatsheet.html and cached.
   Click any `.cs-copy` token to copy it. The copy button copies another
   text, ./llm.md: the skill for language models and its reference files,
   put together by build.sh.
   ─────────────────────────────────────────────────────────────────── */

function bindCheatsheet() {
  const drawer = $("#cheat-drawer");
  const body = $("#cheat-body");
  if (!drawer || !body) return;
  // Fetch-once, shared promise; a failed load is tried again next time.
  const once = (url) => {
    let p = null;
    return () => (p ??= fetch(url).then((res) => {
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      return res.text();
    }).catch((err) => { p = null; throw err; }));
  };
  const sheet = once("./cheatsheet.html"), llmText = once("./llm.md");
  let loaded = false;
  const open = () => {
    closeBrowse();
    drawer.hidden = false;
    llmText().catch(() => {}); // here already when the copy button is pressed
    if (loaded) return;
    sheet().then((html) => { body.innerHTML = html; loaded = true; }, () => {
      body.innerHTML = '<div class="cheat-loading">couldn’t load the cheatsheet.</div>';
    });
  };
  const close = () => { drawer.hidden = true; };
  $("#cheat-btn")?.addEventListener("click", () => (drawer.hidden ? open() : close()));
  $("#cheat-close")?.addEventListener("click", close);

  // Copy as Markdown → the skill and its reference files, as Markdown.
  let copyResetT = null, title = null;
  $("#cheat-copyall")?.addEventListener("click", async (e) => {
    const btn = e.currentTarget;
    title ??= btn.title;
    let ok = false;
    try {
      await navigator.clipboard.writeText(await llmText());
      ok = true;
    } catch { /* load or clipboard failed */ }
    // CSS swaps the copy icon for a check on .copied; .failed tints it.
    btn.classList.toggle("copied", ok);
    btn.classList.toggle("failed", !ok);
    btn.title = ok ? "Copied to clipboard" : title;
    clearTimeout(copyResetT);
    copyResetT = setTimeout(() => {
      btn.classList.remove("copied", "failed");
      btn.title = title;
    }, 1500);
  });

  // Click a single snippet → clipboard, with a brief highlight (echoes the Share flash).
  let flashEl = null, flashT = null;
  body.addEventListener("click", async (e) => {
    const code = e.target.closest(".cs-copy");
    if (!code) return;
    try { await navigator.clipboard.writeText(code.textContent.trim()); } catch { /* insecure ctx */ }
    if (flashEl) flashEl.classList.remove("copied");
    clearTimeout(flashT);
    flashEl = code;
    code.classList.add("copied");
    flashT = setTimeout(() => { code.classList.remove("copied"); }, 900);
  });
}

/* ───────────────────────────────────────────────────────────────────
   Browse drawer — the songs, and the library as the engine has it
   (`library()`: names, first lines, sources). A song opens as a tab. An item
   shows its source, to use in the open file or to open as a file of its own.
   ─────────────────────────────────────────────────────────────────── */
let shownItem = null;  // the library item whose source is shown
let sourceView = null; // its read-only editor, made for the first one

function renderBrowse() {
  const list = $("#browse-list");
  list.replaceChildren();
  const shelf = (title, rows) => {
    const sec = document.createElement("section");
    sec.className = "cs-sec";
    const h3 = document.createElement("h3");
    h3.textContent = title;
    sec.append(h3, ...rows.map(({ data, name, about, pick }) => {
      const row = document.createElement("button"), b = document.createElement("b");
      row.type = "button";
      row.className = "browse-row";
      Object.assign(row.dataset, data);
      b.textContent = name;
      row.append(b, about);
      row.addEventListener("click", pick);
      return row;
    }));
    list.append(sec);
  };
  shelf("songs", Object.keys(songs).map((song) =>
    ({ data: { song }, name: song.replace(/\.fugue$/, ""), about: "", pick: () => { closeBrowse(); openSong(song); } })));
  for (const space of new Set(library.map((i) => i.name.split(".")[0]))) {
    shelf(space, library.filter((i) => i.name.startsWith(`${space}.`)).map((i) =>
      ({ data: { item: i.name }, name: i.name, about: i.about, pick: () => showItem(i) })));
  }
  const none = document.createElement("p");
  none.className = "cheat-loading";
  list.append(none);
  markOpenSong();
  filterBrowse();
}

function filterBrowse() {
  const list = $("#browse-list"), typed = $("#browse-find").value.trim(), want = typed.toLowerCase();
  let some = false;
  for (const sec of list.querySelectorAll("section")) {
    const rows = [...sec.querySelectorAll(".browse-row")];
    for (const r of rows) r.hidden = !r.querySelector("b").textContent.toLowerCase().includes(want);
    sec.hidden = rows.every((r) => r.hidden);
    some ||= !sec.hidden;
  }
  const none = list.querySelector(".cheat-loading");
  none.hidden = some;
  none.textContent = `nothing is called “${typed}”`;
}

function markOpenSong() {
  const { activeFile } = store.get();
  for (const row of document.querySelectorAll("#browse-list [data-song]")) {
    row.setAttribute("aria-current", String(row.dataset.song === activeFile));
  }
}

function showItem(item) {
  shownItem = item;
  $("#browse-all").hidden = !!item;
  $("#browse-item").hidden = !item;
  if (!item) return;
  $("#browse-name").textContent = item.name;
  $("#browse-what").textContent = item.about;
  sourceView ??= new EditorView({ parent: $("#browse-source") });
  sourceView.setState(EditorState.create({
    doc: item.source,
    extensions: [
      EditorState.readOnly.of(true), EditorView.editable.of(false),
      EditorView.contentAttributes.of({ tabindex: "0", "aria-label": `The source of ${item.name}` }),
      fugueLang, syntaxHighlighting(fugueHighlight), editorialTheme, noLigaField,
    ],
  }));
  $("#browse-back").focus();
}

function closeBrowse() {
  const drawer = $("#browse"), had = drawer.contains(document.activeElement);
  drawer.hidden = true;
  $("#browse-btn").setAttribute("aria-expanded", "false");
  if (had) $("#browse-btn").focus();
}

// The library item's line, as an edit like a typed one: ⌘↵ plays it.
function useShownItem() {
  const { at, insert, name, cursor } = useItem(editor.state.doc.toString(), shownItem);
  editor.dispatch({
    changes: { from: at, insert }, selection: { anchor: cursor }, userEvent: "input",
    effects: EditorView.scrollIntoView(cursor, { y: "center" }),
  });
  logEvent(`added ${name}: silent until the score plays it and sends it to out`);
  // On a phone the drawer covers the editor.
  if (matchMedia("(max-width: 900px)").matches) {
    store.set({ mview: "code" });
    closeBrowse();
  }
}

function copyShownItem() {
  const base = shownItem.name.split(".").pop();
  let name = `${base}.fugue`;
  for (let n = 2; fileContents[name] !== undefined || songs[name]; n++) name = `${base}-${n}.fugue`;
  closeBrowse();
  addFile(name, shownItem.source);
}

function bindBrowse() {
  const drawer = $("#browse"), find = $("#browse-find");
  const open = () => {
    $("#cheat-close").click();
    showItem(null);
    renderBrowse(); // by what the search still holds from last time
    drawer.hidden = false;
    $("#browse-btn").setAttribute("aria-expanded", "true");
    // On a phone it would raise the keyboard. Selected, so that typing starts a new search.
    if (matchMedia("(pointer: fine)").matches) { find.focus(); find.select(); }
  };
  $("#browse-btn").addEventListener("click", () => (drawer.hidden ? open() : closeBrowse()));
  $("#browse-close").addEventListener("click", closeBrowse);
  $("#browse-back").addEventListener("click", () => {
    const { name } = shownItem;
    showItem(null);
    document.querySelector(`#browse-list [data-item="${name}"]`)?.focus();
  });
  $("#browse-use").addEventListener("click", useShownItem);
  $("#browse-copy").addEventListener("click", copyShownItem);
  find.addEventListener("input", filterBrowse);
  window.addEventListener("keydown", (e) => {
    // Not one that closed the editor's completion list.
    if (e.key === "Escape" && !e.defaultPrevented && !drawer.hidden) closeBrowse();
  });
}

/* ───────────────────────────────────────────────────────────────────
   Share links — encode the live patch into the URL hash so any patch is
   a copy-pasteable permalink. Determinism makes the link exact: the same
   source rebuilds the same engine, so the URL *is* the patch.

   Hash format: `#<scheme><payload>`, the payload base64url without padding.
   Scheme `z.` = raw deflate of the UTF-8, what Share writes. Scheme `0` = the
   UTF-8 as it is, what it writes where the browser cannot compress. Both open.
   A link that does not open is told in the message strip, and changes nothing.
   ─────────────────────────────────────────────────────────────────── */
const SHARE_NAME = "shared.fugue"; // tab label for a URL-loaded patch

// UTF-8 bytes ⇄ base64url (no padding). btoa is Latin-1-only, and fugue
// sources carry Unicode (─, —, café, …).
const utf8 = (str) => new TextEncoder().encode(str);
const fromUtf8 = (bytes) => new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
function b64urlEncode(bytes) {
  let bin = "";
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
function b64urlDecode(token) {
  const b64 = token.replace(/-/g, "+").replace(/_/g, "/");
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

const through = async (bytes, stream) =>
  new Uint8Array(await new Response(new Blob([bytes]).stream().pipeThrough(stream)).arrayBuffer());

const plainToken = (src) => "0" + b64urlEncode(utf8(src));
async function encodeShareToken(src) {
  let packer;
  try { packer = new CompressionStream("deflate-raw"); } catch { return plainToken(src); }
  return "z." + b64urlEncode(await through(utf8(src), packer));
}

// The shared patch in the address, as `{ text }`; `{}` for a link that does not hold
// one whole; null for no link at all (a plain `#anchor`: a scheme is a digit or `z.`).
// A compressed link cut short does not decompress. A plain one is known by its text not
// encoding to it again; cut between two groups of four characters it cannot be known: it
// holds the start of the patch, and opens.
async function patchInAddress() {
  const hash = location.hash, token = hash.slice(1);
  if (!/^(\d|z\.)/.test(token)) return null;
  try {
    let text;
    if (token[0] === "z") {
      // Share writes none longer, and a few characters can hold a great deal.
      if (token.length > LINK_LIMIT) return {};
      text = fromUtf8(await through(b64urlDecode(token.slice(2)), new DecompressionStream("deflate-raw")));
    } else {
      text = fromUtf8(b64urlDecode(token.slice(1)));
      if (plainToken(text) !== token) return {};
    }
    if (!text) return {};
    if (location.hash === hash) linkKnown = { hash, text };
    return { text };
  } catch { return {}; }
}
let linkKnown = null; // the link last read from the address or put there, and its patch

const LINK_NOT_OPENED = "link not opened";
function linkNotOpened() {
  showBootError("The share link in the address is cut short or damaged, so its patch was not opened.\n" +
    "What you had is as it was. Copy the whole link again, or ask for it again.", LINK_NOT_OPENED);
  logEvent("the share link could not be opened");
}

// A link put into the address of the open page: its patch opens as a tab.
async function followLink() {
  const hash = location.hash;
  const link = await patchInAddress();
  if (!link || location.hash !== hash) return; // no link, or another by now
  if (!link.text) { linkNotOpened(); return; }
  if ($("#boot-error-head").textContent === LINK_NOT_OPENED) hideBootError();
  const open = Object.keys(fileContents).find((name) => fileContents[name] === link.text);
  let name = open ?? SHARE_NAME;
  for (let n = 2; !open && fileContents[name] !== undefined; n++) name = `shared-${n}.fugue`;
  if (open) switchFile(open);
  else addFile(name, link.text);
  logEvent("loaded shared patch");
}

// The address carries a shared patch only while the editor shows that patch: a
// reload brings back what was open, and not what was once shared.
function dropStaleLink(text) {
  if (linkKnown?.hash !== location.hash || linkKnown.text === text) return;
  try { window.history.replaceState(null, "", location.pathname + location.search); } catch {}
}

// Browsers bound an address: Chromium opened a link of 1.3 million characters and
// refused one of 2.1 million. A patch is held to the same, however small it packs.
const LINK_LIMIT = 1e6;
const NOT_SHARED = "not shared";

// Share button — encode the live editor doc into the hash + clipboard.
// The button is icon-only, so confirmation lives in the status log.
async function shareCurrentPatch() {
  if (!editor) return;
  const text = editor.state.doc.toString();
  const token = await encodeShareToken(text);
  if (Math.max(text.length, token.length) > LINK_LIMIT) {
    showBootError("This file is too long for a link.\nCopy the text and send that.", NOT_SHARED);
    logEvent("too long to share as a link");
    return;
  }
  if ($("#boot-error-head").textContent === NOT_SHARED) hideBootError();
  // Update the address bar in place — no new history entry, no reload.
  // NB: `window.history` — the bare `history` is CodeMirror's undo-history
  // extension, imported at the top of this module (it shadows the global).
  try { window.history.replaceState(null, "", "#" + token); } catch {}
  linkKnown = { hash: "#" + token, text };
  // Native OS share sheet where it exists (mobile, some desktops). A user
  // dismissal (AbortError) is not a failure — just stop, the URL is updated.
  if (navigator.share) {
    try {
      await navigator.share({ title: "fugue.fm patch", url: location.href });
      logEvent("shared patch");
      return;
    } catch (err) {
      if (err && err.name === "AbortError") return;
      /* anything else (no share target, permission) → clipboard fallback */
    }
  }
  let copied = false;
  try {
    await navigator.clipboard.writeText(location.href);
    copied = true;
  } catch { /* insecure context or no permission — link is in the URL bar */ }
  logEvent(copied ? "share link copied to clipboard" : "share link in address bar");
}

/* ───────────────────────────────────────────────────────────────────
   Boot splash — a full-page overlay (in the initial HTML, so it paints
   before this module runs) that lifts once the fonts have settled, the wasm
   engine is compiled and the song set is fetched. CodeMirror is a static
   import, so it has loaded before this body runs.
   ─────────────────────────────────────────────────────────────────── */
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Never trap the user behind a pathologically slow resource — after this the
// splash lifts regardless. Every leg settles on its own anyway (wasm errors are
// caught, loadPatches has its own fallback, document.fonts.ready always
// resolves), so this is a backstop, not the normal path.
const BOOT_MAX_MS = 7000;

// Progress bar: a monotonic width setter (0..1). No-op if the splash markup is
// absent.
function bootProgress(frac) {
  const bar = $("#boot-bar");
  if (bar) bar.style.width = Math.round(Math.max(0, Math.min(1, frac)) * 100) + "%";
}

// Lift the splash: fill to 100%, let it read for a beat, then fade + remove.
function bootDone() {
  bootProgress(1);
  const splash = $("#boot-splash");
  if (!splash) return;
  setTimeout(() => {
    splash.classList.add("done");
    setTimeout(() => splash.remove(), 460); // matches the CSS opacity transition
  }, 180);
}

// Warm the web fonts the UI is built on so text doesn't swap/reflow in after the
// splash lifts. We request the display + sans + mono faces explicitly (so they're
// in the in-flight set even before their glyphs render), then await
// document.fonts.ready — which resolves once loading settles (success OR
// failure), so it can't hang. No-op where the Font Loading API is absent.
async function warmFonts() {
  try {
    if (!document.fonts) return;
    await Promise.allSettled([
      document.fonts.load('italic 700 40px "Bricolage Grotesque"'),
      document.fonts.load('400 14px "Space Grotesk"'),
      document.fonts.load('400 13px "JetBrains Mono"'),
    ]);
    await document.fonts.ready;
  } catch { /* Font Loading API missing / restricted — proceed */ }
}

/* ───────────────────────────────────────────────────────────────────
   What a first screen needs (reel.js). It plays through this page's own tabs,
   editor and engine, so what it leaves behind is the page as if used by hand.
   ─────────────────────────────────────────────────────────────────── */
export const playground = {
  // Show `text`: its tab if one has it, else a new one, whose name is returned.
  open(name, text) {
    const same = Object.keys(fileContents).find((n) => fileContents[n] === text);
    if (same) { switchFile(same); return null; }
    const base = name.replace(/\.fugue$/, "");
    for (let n = 2; fileContents[name] !== undefined; n++) name = `${base}-${n}.fugue`;
    addFile(name, text);
    return name;
  },
  openSong,
  close: closeFile,
  // An edit of the open file, which nothing plays until swap(); false if it does not compile.
  change(changes) { editor.dispatch({ changes }); markDirty(store.get().activeFile, false); },
  swap() { evaluate(); return !broken; },
  // In the tap, like the button; what plays already plays on.
  play() { if (!core.running || core.dead) toggle(); },
  stop: stopEngine,
  get sounding() { return core.sounding; },
  get analyser() { return core.analyser; },
  // What is lit in the open file's text: "from:to:how|…".
  get lit() { return lastHlKey ?? ""; },
  watch(fn) { store.subscribe((s) => fn(s.engineState)); },
};

/* ───────────────────────────────────────────────────────────────────
   Boot.
   ─────────────────────────────────────────────────────────────────── */
export const ready = (async () => {
  // Safety net: the loader must ALWAYS lift, even if boot throws below. bootDone
  // is idempotent, so the normal ready-path call wins and this no-ops.
  setTimeout(bootDone, BOOT_MAX_MS + 1000);
  bootProgress(0.08);
  renderNav($("#site-nav"), "playground");
  renderNav($("#sheet-nav"), "playground");
  mountEditor();
  bindFigureControls();
  bindThemeToggle();
  bindAccentPicker();
  bindZen();
  bindCheatsheet();
  bindBrowse();
  bindLearn();
  bindAbout();
  bindRecord();
  bindMidi();
  bindMobileChrome();
  $("#play").classList.add("idle"); // pulse until first play
  $("#play").addEventListener("click", toggle);
  $("#stop").addEventListener("click", stopEngine);
  $("#plug").addEventListener("click", togglePlug);
  $("#boot-error-retry")?.addEventListener("click", restartEngine);
  $("#share")?.addEventListener("click", shareCurrentPatch);
  // Compile-error pane: collapse from the pane, re-surface from the status bar.
  $("#boot-error-collapse")?.addEventListener("click", collapseBootError);
  $("#error-toggle")?.addEventListener("click", () => {
    const el = $("#boot-error");
    if (el) el.hidden = false;
    setErrorToggle(false);
  });
  // ⌘↵ also works when the editor isn't focused. When it IS focused the
  // CodeMirror Mod-Enter keymap already ran evaluate() — that event still
  // bubbles here (the keymap preventDefaults but doesn't stopPropagation),
  // so bail on editor focus to avoid a double compile + mixer rebuild.
  window.addEventListener("keydown", (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !editor?.hasFocus) {
      e.preventDefault();
      evaluate();
    }
    // By the key's place, not its character: on a Mac ⇧⌥F types `Ï`, and
    // CodeMirror's keymap does not see past that.
    if (e.code === "KeyF" && e.shiftKey && e.altKey && !e.metaKey && !e.ctrlKey) {
      e.preventDefault();
      formatFile();
    }
  });
  $("#update-btn").addEventListener("click", () => { evaluate(); editor.focus(); });
  $("#format-btn").addEventListener("click", () => { formatFile(); editor.focus(); });
  bootProgress(0.2);

  // Warm everything a modern front-end waits on before it calls itself ready —
  // web fonts, the wasm engine, the patch set — all kicked in parallel. The
  // splash lifts only once they've all landed (or BOOT_MAX_MS trips).
  const fontsP = warmFonts();
  // The main-thread engine paints the version pill; Play and the bounce join
  // the same compiled module, so the wasm is fetched once.
  const wasmP = wasmOnMainThread()
    .then(paintVersionPill)
    .catch((err) => showBootError(unwrapErr(err), "engine load failed", true));
  const patchesP = loadPatches();

  // Advance the bar as each leg lands (order-independent — the small patch
  // fetch usually beats the wasm: ~1.64 MB as built, ~620 KB of it sent, gzipped).
  const legs = [fontsP, wasmP, patchesP];
  let landed = 0;
  legs.forEach((p) => Promise.resolve(p).then(() => bootProgress(0.2 + 0.72 * (++landed / legs.length))));

  await Promise.race([Promise.allSettled(legs), sleep(BOOT_MAX_MS)]);

  songs = await patchesP; // loadPatches never rejects (has its own fallback)
  // What the last visit left open comes back; else the first song opens, and the
  // browse drawer opens the rest. A shared link (#<token>) opens as its own tab, first,
  // unless it is the file that was open.
  const link = await patchInAddress(), shared = link?.text;
  const kept = keptWork();
  let first = Object.keys(songs)[0];
  fileContents = shared === undefined ? { [first]: songs[first] } : {};
  if (kept) ({ files: fileContents, dirty: fileDirty, active: first } = kept);
  if (shared !== undefined && fileContents[first] !== shared) {
    const { [SHARE_NAME]: before, ...rest } = fileContents;
    fileContents = { [SHARE_NAME]: shared, ...rest };
    // The shared file kept from another link steps aside.
    if (before !== undefined && before !== shared) {
      let n = 2;
      while (fileContents[`shared-${n}.fugue`] !== undefined) n++;
      fileContents[`shared-${n}.fugue`] = before;
      fileDirty[`shared-${n}.fugue`] = fileDirty[SHARE_NAME];
    }
    delete fileDirty[SHARE_NAME];
    first = SHARE_NAME;
  }
  renderFileTabs();
  store.set({ activeFile: first }); // syncUI loads it into the editor
  logEvent(shared !== undefined ? "loaded shared patch — press ▶" : "press ▶ to listen");
  if (link && shared === undefined) linkNotOpened();
  addEventListener("hashchange", followLink);
  requestAnimationFrame(frame);
  addEventListener("pagehide", keepWork);
  document.addEventListener("visibilitychange", keepWork); // a phone may give no pagehide
  // Everything the app waits on has landed and the first patch is in the editor
  // — lift the splash to a ready, populated page.
  bootDone();
})();
