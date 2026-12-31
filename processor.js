// AudioWorklet processors — run on Web Audio's render thread. The player,
// `fugue-processor`, is most of this file; `fugue-limiter`, at the end, stands
// between the page's master fader and the speakers.
//
// The player holds the fugue engine and renders one block per `process()` call. The page
// talks to it through `port.postMessage` (engine-core.js):
//
//   {load}      a different file: build a fresh engine (params at the file's
//               defaults, transport at zero) and fade the old one out over a
//               few blocks.
//   {hot_swap}  an edit of the playing file: build the successor, which carries
//               params, transport, mixer and DSP state. A structural swap
//               (every node carries) hard-cuts with a one-block declicker; any
//               other swap crossfades old→new over one block.
//   {finish}    the page is paused: do now what waits for blocks.
//   {wake}      play a muted patch again.
//   {set_param} {set_voice}
//   {arm, midi_only}  the keyboard plays the process called `arm`, or with null none.
//   {midi, at}  the bytes of one MIDI message, to be played `at` seconds of the context's
//               time, or with 0 at once (docs/DESIGN.md §24).
//
// A {load} or {hot_swap} holds what the page's thread made of the source (`prepare`
// in host/web). The engine has to be made here, since the memory of a wasm
// instance is its own, but not at once: after each block work() does one small part,
// and what plays goes on until the last. With `now` there is no block to be late for,
// and all of it is done in the message.
//
// What is connected to the node's input (a microphone or interface) is the
// source's `live`.
//
// Replies: {ok: "loaded"|"swapped", manifest} after a build (the manifest as
// the UTF-8 of its JSON: reading it is the page's work), {error} for a
// source that does not build (the old engine keeps playing), {tap, cpu, late, turned}
// about 62 times a second (the playhead, levels and knob values, indexed by
// the manifest's slots: crates/fugue-eval/src/arrangement/tap.rs; how many MIDI messages
// have come after their time; and the knobs that controllers turned since the last,
// [index, 0 to 1 of its travel] each, or nothing), {warning},
// {overload: load} when the patch is muted because it takes longer to render than to
// play (watch()), and
// {fatal} when the engine cannot run at all: wasm failed to load, or a call
// into it trapped (a Rust panic; a patch too large for memory is an {error}). After a
// trap the wasm instance is not trusted again; the page offers a restart,
// which builds a new AudioContext and with it a new instance.
//
// In the steady state no block makes a buffer: the engine renders into its own, read through
// views of wasm memory that are rebuilt only when that memory grows (an engine build, never
// a render). What is allocated here all the same is in docs/DESIGN.md, "In the browser".

import init, { Build, Limiter, Midi, take_panic } from "./fugue_wasm.js";

// Both processors run on one wasm instance.
let instance = null;
const boot = (wasmModule) => (instance ??= init({ module_or_path: wasmModule }));
let trapped = false; // a call into it trapped: nothing may call it again

// Post the tap every 6 render quanta: 62.5 times a second, about the page's
// frame rate.
const TAP_POST_INTERVAL = 6;

// A different file fades the old engine out over this many frames while the
// new one starts from silence (512 frames: 10.7 ms at 48 kHz).
const FADE_OUT_FRAMES = 512;

// DSP-load metering. The worklet scope has no high-resolution clock
// (`performance` is absent in Chrome's worklet scope; `currentTime` advances
// by the block duration whatever the render cost). `Date.now()` is integer
// milliseconds, so one block's delta is mostly 0 and sometimes 1, but its
// expectation is the true render time; a slow average (a time constant of
// about 100 blocks, 270 ms) recovers the mean.
const CPU_EMA_ALPHA = 0.01;

// A patch is too heavy when this many stretches of sound in a row, of this many ms,
// each took longer to render than to play: about half a second. One slow block, however
// slow, is in one stretch.
const OVERLOAD_MS = 64, OVERLOAD_STRETCHES = 8;

// A trap (`unreachable` from a panic or an allocation failure, a wasm stack
// overflow) leaves the instance in an unknown state.
const isTrap = (err) =>
  err instanceof WebAssembly.RuntimeError ||
  (err instanceof RangeError && /call stack/i.test(err.message));

const message = (err) => (err && err.message) || String(err);

class FugueProcessor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    this.memory = null;   // wasm memory, for the buffer views
    this.dead = false;    // a trap happened: render silence until the page restarts
    this.cur = null;      // the playing engine (a slot, see slot())
    this.next = null;     // a same-file successor, rendered and committed next block
    this.structural = false;
    this.old = null;      // the engine a {load} replaced, fading out
    this.oldPos = 0;      // frames of its fade already rendered
    // The engines asked for, {load, patch, build, made, manifest, later}: the first is
    // the one being built. `later` is what the page sent since, for the engine to come.
    this.wanted = [];
    this.gone = [];       // engines that will not play again, being dropped
    this.tapTick = 0;
    this.report = { tap: null, cpu: 0, late: 0, turned: undefined }; // the one post of the tap: a post copies it
    this.cpuLoad = 0;
    this.midi = null;     // what the MIDI devices said, and what it is for: it outlives the engines
    this.armed = null;    // the process the keys play, by name
    this.late = 0;        // messages that came after their time
    this.last = 0;        // the frame of the last message: none after it is played before it
    this.passed = 0;      // frames gone by in process(),
    this.before = 0;      // and those of the context before them: see clock()
    this.turned = new Map(); // knob -> where a controller put it since the last tap was posted
    this.turns = new Map();  // controller -> the message that did, until the text can have it
    this.nonFiniteWarned = false;
    this.muted = false;   // too heavy: nothing is rendered until an edit or {wake}
    this.waking = false;  // the next block is the first after that
    this.watched = { due: 0, spent: 0, over: 0, load: 0 }; // see watch()

    // One-block equal-power crossfade for a non-structural swap.
    this.fadeOld = new Float32Array(128);
    this.fadeNew = new Float32Array(128);
    this.fadeLen = 0;
    this.buildFadeRamp(128);
    // A raised-cosine fade-out for the engine a {load} replaced.
    this.fadeOut = new Float32Array(FADE_OUT_FRAMES);
    for (let i = 0; i < FADE_OUT_FRAMES; i++) {
      this.fadeOut[i] = 0.5 * (1 + Math.cos((Math.PI * (i + 1)) / FADE_OUT_FRAMES));
    }
    // Declicker for the structural hard cut. Migrated state keeps phase and
    // tails continuous, but a constant edit (a gain, a cutoff) still steps
    // at the first sample. The step is measured against a linear prediction
    // from the previous block's last two samples (2·last − prev), so a
    // continuous signal's own slope is not mistaken for a step, and a
    // correction ramping 1→0 over the block removes it.
    this.lastOut = new Float32Array(2);
    this.prevOut = new Float32Array(2);

    this.port.onmessage = (e) => this.guard(() => this.handle(e.data));
    this.bootstrap(options.processorOptions);
  }

  // `patch` is the first file, prepared; without one it did not compile, and
  // `error` says why.
  async bootstrap({ wasmModule, patch, error }) {
    try {
      this.memory = (await boot(wasmModule)).memory;
      this.midi = new Midi();
    } catch (err) {
      this.dead = true;
      this.port.postMessage({ fatal: `the audio engine did not load: ${message(err)}` });
      return;
    }
    if (patch) this.guard(() => this.want(patch, true, true));
    else this.port.postMessage({ error });
  }

  // Run `fn`; a trap kills the instance and tells the page, anything else
  // (a JsError from Rust: a source that does not build) is reported as is.
  guard(fn) {
    if (this.dead) return;
    try {
      fn();
    } catch (err) {
      if (isTrap(err)) this.crash(err);
      else this.port.postMessage({ error: message(err) });
    }
  }

  crash(err) {
    this.dead = trapped = true;
    let panic = null;
    try { panic = take_panic(); } catch { /* the instance is gone */ }
    this.cur = this.next = this.old = null;
    this.wanted = [];
    this.gone = [];
    this.port.postMessage({
      fatal: panic
        ? `the audio engine stopped: ${panic}`
        : `the audio engine stopped (${message(err)}); the patch may need more memory than the browser gives it`,
    });
  }

  // Everything the render loop needs about one engine, gathered once.
  // Views onto its buffers are made by views().
  slot(engine) {
    const s = {
      engine, arity: Math.max(engine.output_arity(), 1), tapPtr: engine.tap(), frames: 0, buf: null,
      armed: -1, // the number of the armed process in it: armedIn()
      // A copy for the post: posting a view of wasm memory would clone all of
      // wasm memory.
      tapOut: new Float64Array(engine.tap_len()),
    };
    this.views(s, 128); // the usual block size: the render path then makes none
    return s;
  }

  // (Re)make the views of a slot's buffers when the block size changed or wasm
  // memory grew (which detaches every view of the old buffer). Neither
  // happens in the steady state, so this allocates nothing per block.
  views(s, frames) {
    if (s.frames === frames && s.buf === this.memory.buffer) return;
    const e = s.engine, buf = this.memory.buffer;
    s.out = new Float32Array(buf, e.out_ptr(), frames * s.arity);
    s.live = new Float32Array(buf, e.live_ptr(), frames);
    s.tap = new Float64Array(buf, s.tapPtr, s.tapOut.length);
    s.frames = frames;
    s.buf = buf;
  }

  // Ask for an engine. One that is being built is finished first; of those not begun, a
  // new file does away with all, and an edit with an edit.
  want(patch, load, now) {
    const waiting = this.wanted.splice(this.wanted[0]?.build ? 1 : 0);
    const edit = load ? null : waiting.find((w) => !w.load);
    if (!load) this.wanted.push(...waiting.filter((w) => w.load));
    this.wanted.push({ load, patch, build: null, made: false, manifest: null, later: edit?.later ?? [] });
    if (now || !this.cur || this.muted) this.finish();
  }

  // One small part of what there is to do beside playing: drop an engine that is
  // done, or build the one that is wanted. `now` does not wait for the last engine
  // built to have taken over.
  work(now) {
    const gone = this.gone[0], w = this.wanted[0];
    if (gone) {
      if (!gone.drop_some()) this.gone.shift().free();
    } else if (!w || (!now && (this.next || this.old))) {
      return;
    } else if (!w.build) {
      const { patch } = w;
      w.patch = null;
      w.build = this.building(() => new Build(patch));
    } else if (!w.made) {
      w.made = this.building(() => w.build.step());
    } else if (!w.manifest) {
      w.manifest = w.build.manifest();
    } else {
      this.wanted.shift();
      this.adopt(w);
    }
  }

  // All of it, whether each part goes well or not.
  finish() {
    while (this.gone.length > 0 || this.wanted.length > 0) this.guard(() => this.work(true));
  }

  // `fn`, a part of the first build wanted, which goes if that fails.
  building(fn) {
    try {
      return fn();
    } catch (err) {
      if (!isTrap(err)) this.wanted.shift().build?.free();
      throw err;
    }
  }

  // The engine is built: it takes over at the next block.
  adopt(w) {
    if (this.next) { this.retire(this.next); this.next = null; }
    let s;
    if (w.load || !this.cur) {
      s = this.slot(w.build.engine());
      // The replaced engine fades out over the next few blocks.
      if (this.old) this.retire(this.old);
      this.old = this.cur;
      this.oldPos = 0;
      this.cur = s;
      this.nonFiniteWarned = false;
      this.armed = null; // until the page says so again
      this.turned.clear();
      this.turns.clear();
      this.keyboard(s, false);
      for (const msg of w.later) this.control(msg, [s]);
    } else {
      s = this.next = this.slot(this.cur.engine.successor(w.build));
      s.armed = this.armedIn(s.engine);
      // The rest it takes from the engine that plays, which was sent it too. A knob the
      // edit made or gave another default, it does not.
      for (const msg of w.later) if (msg.set_param) this.control(msg, [s]);
      this.structural = s.engine.swap_is_structural();
    }
    this.wake();
    this.port.postMessage({ ok: w.load ? "loaded" : "swapped", manifest: w.manifest }, [w.manifest.buffer]);
  }

  // `took` ms went into rendering `due` ms of sound. Mute a patch that cannot be played:
  // the browser gives out stutter, and the thread has no time left for the page's messages.
  watch(took, due) {
    const w = this.watched;
    w.spent += took;
    w.due += due;
    if (w.due < OVERLOAD_MS) return;
    w.over = w.spent > w.due ? w.over + 1 : 0;
    w.load = w.over > 0 ? w.load + w.spent / w.due : 0;
    w.spent = w.due = 0;
    if (w.over < OVERLOAD_STRETCHES) return;
    this.muted = true;
    this.port.postMessage({ overload: w.load / w.over });
  }

  // Play again. The engine is where it was when it was muted.
  wake() {
    this.waking ||= this.muted;
    this.muted = false;
    this.watched = { due: 0, spent: 0, over: 0, load: 0 };
  }

  retire(s) { this.gone.push(s.engine.retire()); }

  // Each message applies to the playing engine, to a successor waiting for its
  // first block, and to those still to be built, so nothing sent in that window is
  // lost at the commit.
  handle(msg) {
    if (msg.load !== undefined) this.want(msg.load, true, msg.now);
    else if (msg.hot_swap !== undefined) this.want(msg.hot_swap, false, msg.now);
    else if (msg.finish) this.finish();
    else if (msg.wake) this.wake();
    else if (msg.midi) {
      // For the engine that plays alone: at a swap the next one takes over the keys that are down
      // and what still waits for its sample.
      // The engine goes by time, and a key's way up that went before its way down would leave the key down. So
      // what comes first is played first, whatever the stamps, over all devices.
      msg.frame = this.last = Math.max(this.last, Math.round(msg.at * sampleRate) || 0);
      if (this.cur && !this.play(msg, this.cur.engine) && msg.at > 0) this.late++;
    }
    else {
      for (const w of this.wanted) w.later.push(msg);
      this.control(msg, [this.cur, this.next].filter(Boolean));
    }
  }

  // Do what `msg` asks on the engines of `slots`, the latest last.
  control(msg, slots) {
    const each = (fn) => slots.forEach((s) => fn(s.engine));
    if (msg.set_param) {
      // A knob nudged before an edit that renamed it: an unknown address is
      // not worth reporting. A knob that is there and refuses (the score
      // drives it, the value is out of its range) is.
      const { address, value } = msg.set_param;
      each((e) => {
        try { e.set_param(address, value); } catch (err) {
          if (isTrap(err)) throw err;
          if (e === slots.at(-1).engine && e.has_knob(address)) {
            this.port.postMessage({ warning: `${address}: ${message(err)}` });
          }
        }
      });
    } else if (msg.set_voice) {
      const v = msg.set_voice;
      each((e) => {
        if (v.gain !== undefined) e.set_voice_gain(v.index, v.gain);
        if (v.mute !== undefined) e.set_voice_mute(v.index, v.mute);
        if (v.solo !== undefined) e.set_voice_solo(v.index, v.solo);
      });
    } else if (msg.arm !== undefined) {
      this.armed = msg.arm;
      for (const s of slots) {
        s.armed = this.armedIn(s.engine);
        s.engine.arm(s.armed, !!msg.midi_only);
      }
      if (this.cur) this.keyboard(this.cur, false);
    }
  }

  // The number of the armed process in `engine`, or -1. The name is copied into wasm memory, so it is
  // asked between blocks and kept in the slot.
  armedIn(engine) { return this.armed === null ? -1 : engine.voice(this.armed); }

  // Keys and controllers are for the armed process, and pads for the drums, as `Map::simple` in crates/fugue-midi has it. With
  // `rebuilt`, the engine of slot `s` has taken over from another and has the keys that are down, so none is let go.
  keyboard(s, rebuilt) {
    if (s.armed < 0) this.midi.clear(false, 2);
    else this.midi.simple(s.engine, s.armed);
    this.midi.use_map(s.engine, rebuilt && s.armed >= 0);
  }

  // The first frame of the block to come. Chromium says that of the block before in 25 of 438,000
  // blocks, and a message played by it is a block late.
  clock() {
    this.before = Math.max(this.before, currentFrame - this.passed);
    return this.before + this.passed;
  }

  // Give `engine` one MIDI message, and note which knob it turned. Whether it was in time.
  play(msg, engine) {
    const { midi: [status, a, b], frame } = msg;
    const inTime = this.midi.feed(engine, this.clock(), frame, status, a, b);
    const turned = this.midi.turned();
    if (turned >= 0) {
      this.turned.set(turned >> 14, (turned & 16383) / 16383);
      this.turns.set((status << 8) | a, msg);
    }
    return inTime;
  }

  // The keyboard goes over to a successor with the rest. A knob whose default was edited starts from the
  // text there, which may be older than what a controller did since; and knobs have new numbers.
  handOver(s) {
    this.keyboard(s, true);
    this.turned.clear();
    for (const msg of this.turns.values()) this.play(msg, s.engine);
  }

  buildFadeRamp(n) {
    this.fadeOld = new Float32Array(n);
    this.fadeNew = new Float32Array(n);
    for (let i = 0; i < n; i++) {
      const t = ((i + 1) / n) * (Math.PI / 2);
      this.fadeOld[i] = Math.cos(t);
      this.fadeNew[i] = Math.sin(t);
    }
    this.fadeLen = n;
  }

  // Render one engine for this block, from the first input channel when there
  // is one: the first jack of an audio interface, as in fugue-play.
  renderSlot(s, frames, ins) {
    this.views(s, frames);
    if (ins) s.live.set(ins[0]);
    s.engine.render(frames, !!ins);
  }

  process(inputs, outputs) {
    const out = outputs[0];
    this.passed += 128;
    if (this.dead || !this.cur || this.muted || !out || out.length === 0) {
      if (out) for (const ch of out) ch.fill(0);
      if (this.muted) this.finish(); // an edit that was being built: nothing plays to be late for
      return true;
    }
    const frames = out[0].length;
    // No channels while nothing is connected: then `live` is silent.
    const ins = inputs[0]?.length > 0 ? inputs[0] : null;
    const swaps = !!this.next;
    try {
      this.render(out, frames, ins);
    } catch (err) {
      for (const ch of out) ch.fill(0);
      if (isTrap(err)) this.crash(err);
      else { this.dead = true; this.port.postMessage({ fatal: `the audio engine stopped: ${message(err)}` }); }
      return true;
    }
    this.guardNonFinite(out);
    // Down over the block that muted it, and up over the first one after.
    if (this.muted || this.waking) {
      for (const ch of out) for (let i = 0; i < frames; i++) ch[i] *= (this.muted ? frames - 1 - i : i) / frames;
      this.waking = false;
    }
    for (let ch = 0; ch < out.length && ch < 2; ch++) {
      this.prevOut[ch] = frames >= 2 ? out[ch][frames - 2] : this.lastOut[ch];
      this.lastOut[ch] = out[ch][frames - 1];
    }
    // The block of a swap has work enough.
    if (!swaps && (this.gone.length > 0 || this.wanted.length > 0)) this.guard(() => this.work(false));
    return true;
  }

  // Copy a slot's interleaved block to the host channels: engine output c
  // goes to channel c, and a mono patch feeds every channel.
  // With `gain`, each frame is scaled and added to what is there.
  copyOut(s, out, frames, gain) {
    const v = s.out, k = s.arity;
    for (let ch = 0; ch < out.length; ch++) {
      const dst = out[ch], c = ch < k ? ch : 0;
      if (gain) for (let i = 0; i < frames; i++) dst[i] += v[i * k + c] * gain[i];
      else for (let i = 0; i < frames; i++) dst[i] = v[i * k + c];
    }
  }

  render(out, frames, ins) {
    const t0 = Date.now();
    if (this.next && this.structural) {
      // Structural swap: move the DSP state across first, render only the
      // successor, and subtract the decaying step at the cut.
      const n = this.next;
      n.engine.migrate_from(this.cur.engine);
      this.handOver(n);
      this.renderSlot(n, frames, ins);
      for (let ch = 0; ch < out.length; ch++) {
        const dst = out[ch], c = ch < n.arity ? ch : 0, h = Math.min(ch, 1);
        const step = n.out[c] - (2 * this.lastOut[h] - this.prevOut[h]);
        for (let i = 0; i < frames; i++) dst[i] = n.out[i * n.arity + c] - step * (1 - (i + 1) / frames);
      }
      this.commit();
    } else if (this.next) {
      // Any other swap: the outgoing engine renders its half first, then the
      // matched state moves (so free-running phases stay continuous) and the
      // successor renders its half; one block of equal-power crossfade masks
      // what was added or removed.
      if (frames !== this.fadeLen) this.buildFadeRamp(frames);
      for (const ch of out) ch.fill(0);
      this.renderSlot(this.cur, frames, ins);
      this.copyOut(this.cur, out, frames, this.fadeOld);
      this.next.engine.migrate_from(this.cur.engine);
      this.handOver(this.next);
      this.renderSlot(this.next, frames, ins);
      this.copyOut(this.next, out, frames, this.fadeNew);
      this.commit();
    } else {
      this.renderSlot(this.cur, frames, ins);
      this.copyOut(this.cur, out, frames, null);
    }
    if (this.old) this.fadeOutOld(out, frames);
    const took = Date.now() - t0, due = (frames / sampleRate) * 1000;
    this.cpuLoad += (took / due - this.cpuLoad) * CPU_EMA_ALPHA;
    this.watch(took, due);

    if (++this.tapTick >= TAP_POST_INTERVAL) {
      this.tapTick = 0;
      const s = this.cur;
      s.engine.tap();
      s.tapOut.set(s.tap);
      const { report } = this;
      report.tap = s.tapOut;
      report.cpu = this.cpuLoad;
      report.late = this.late;
      report.turned = this.turned.size > 0 ? [...this.turned] : undefined;
      this.port.postMessage(report);
      this.turned.clear();
      if (this.wanted.length === 0) this.turns.clear();
    }
  }

  // The engine a {load} replaced keeps playing under a fade until it is
  // silent, then goes. The new engine starts from silence, so the sum has no
  // step in it.
  fadeOutOld(out, frames) {
    const o = this.old;
    this.renderSlot(o, frames, null);
    const k = o.arity;
    for (let ch = 0; ch < out.length; ch++) {
      const dst = out[ch], c = ch < k ? ch : 0;
      for (let i = 0; i < frames; i++) {
        const p = this.oldPos + i;
        if (p >= FADE_OUT_FRAMES) break;
        dst[i] += o.out[i * k + c] * this.fadeOut[p];
      }
    }
    this.oldPos += frames;
    if (this.oldPos >= FADE_OUT_FRAMES) { this.retire(o); this.old = null; }
  }

  // The successor plays; the outgoing engine is dropped over the next blocks.
  commit() {
    this.retire(this.cur);
    this.cur = this.next;
    this.next = null;
    this.nonFiniteWarned = false;
  }

  // The last step before the speakers: a non-finite sample (NaN, ±inf)
  // becomes silence, and the page hears about it once per engine. The engine
  // itself is not guarded, so a test can still see a broken patch render NaN.
  guardNonFinite(out) {
    let bad = false;
    for (let c = 0; c < out.length; c++) { // for..of makes an object a turn, and this is each block
      const ch = out[c];
      for (let i = 0; i < ch.length; i++) {
        if (!Number.isFinite(ch[i])) { ch[i] = 0; bad = true; }
      }
    }
    if (bad && !this.nonFiniteWarned) {
      this.nonFiniteWarned = true;
      this.port.postMessage({
        warning: "the patch output a non-finite sample (NaN or inf); the speakers got silence in its place",
      });
    }
  }
}

registerProcessor("fugue-processor", FugueProcessor);

// The last node before the speakers, after the master fader: a limiter
// that holds the true peak at −1 dBTP (crates/fugue-eval/src/limiter.rs), 1 ms behind its input
// and bit for bit its input while that stays half a dB below. It outlives every load and
// swap, so a crossfade between two loud engines is held too. Nothing measured
// passes through it: the tap and the analyser are before it. The WAV bounce has
// its own, of the same code (bounce.js).
//
// While it turns the level down it posts {limited}, the most in dB since the
// last post, as often as the player posts its tap.
class FugueLimiter extends AudioWorkletProcessor {
  constructor(options) {
    super();
    this.limiter = this.memory = this.view = null;
    this.tick = 0;
    boot(options.processorOptions.wasmModule).then(({ memory }) => {
      this.memory = memory;
      this.limiter = new Limiter();
    }, () => { /* the player reports that the wasm did not load */ });
  }

  process(inputs, outputs) {
    if (!this.limiter || trapped) return true; // the outputs come as silence
    const input = inputs[0], out = outputs[0]; // as parameters, [input] and [out] make an iterator each
    const n = out[0].length;
    if (this.view?.length !== 2 * n || this.view.buffer !== this.memory.buffer) {
      this.view = new Float32Array(this.memory.buffer, this.limiter.buffer(n), 2 * n);
      // Growing the buffer may have grown the memory under the view.
      if (this.view.buffer !== this.memory.buffer) return true;
    }
    // An input with no channels is silence; one channel is both.
    if (input.length === 0) this.view.fill(0);
    else for (let ch = 0; ch < 2; ch++) this.view.set(input[ch] ?? input[0], ch * n);
    this.limiter.run(n);
    for (let ch = 0; ch < out.length; ch++) for (let i = 0; i < n; i++) out[ch][i] = this.view[(ch & 1) * n + i];
    if (++this.tick >= TAP_POST_INTERVAL) {
      this.tick = 0;
      const limited = this.limiter.reduction_db();
      if (limited > 0) this.port.postMessage({ limited });
    }
    return true;
  }
}

registerProcessor("fugue-limiter", FugueLimiter);
