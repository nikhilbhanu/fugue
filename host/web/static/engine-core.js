// engine-core.js — the audio core every page shares (Playground, Learn).
//
// Wraps the WASM-on-AudioWorklet pipeline behind one class: compile the wasm
// once, build an AudioContext and the worklet (processor.js), send it sources
// and controls, read back the tap. Asset URLs resolve relative to this module,
// so a page in a subdirectory (learn/) loads the same files.

const asset = (rel) => new URL(rel, import.meta.url).href;

// The engine's wasm, compiled once per page. The promise is cached, so callers
// that arrive while the fetch is in flight share it; a failure is not cached,
// so the next call retries.
let compiled = null;
export function compileWasmOnce() {
  if (!compiled) {
    compiled = (async () => {
      let r;
      try {
        r = await fetch(asset("./fugue_wasm_bg.wasm"));
      } catch (err) {
        throw new Error(`could not fetch the audio engine (${err.message}); check the connection and try again`);
      }
      if (!r.ok) throw new Error(`could not fetch the audio engine (HTTP ${r.status})`);
      try {
        return await WebAssembly.compileStreaming(r.clone());
      } catch {
        // A server that does not send application/wasm defeats streaming.
        return WebAssembly.compile(await r.arrayBuffer());
      }
    })();
    compiled.catch(() => { compiled = null; });
  }
  return compiled;
}

// The engine on the main thread (compiling for the audio thread, the version string, the
// library, the formatter, the lit steps, the WAV bounce), from the same compiled module: one
// fetch per page.
let mainThread = null;
let traps = 0; // each spoils an instance, and the bindings make one for each address
export function wasmOnMainThread() {
  if (!mainThread) {
    mainThread = (async () => {
      const m = await import(`./fugue_wasm.js${traps ? `?${traps}` : ""}`);
      // The key is `module_or_path`: wasm-bindgen ignores an unknown key and
      // would fetch the module a second time.
      const { memory } = await m.default({ module_or_path: await compileWasmOnce() });
      return { ...m, memory };
    })();
    mainThread.catch(() => { mainThread = null; });
  }
  return mainThread;
}

// iOS mutes Web Audio while the hardware silent switch is on: its audio
// session defaults to "ambient". An HTMLMediaElement that is playing, even
// silence, moves the session to "playback". So the first start plays a short
// silent WAV on a loop for the life of the page. Harmless elsewhere. Must
// start inside the user's tap.
let unlockEl = null;
function unlockIosAudioSession() {
  if (unlockEl) { unlockEl.play().catch(() => {}); return; }
  const sr = 22050, frames = Math.floor(sr / 20); // 50 ms
  const buf = new ArrayBuffer(44 + frames);
  const dv = new DataView(buf);
  const tag = (off, s) => { for (let i = 0; i < s.length; i++) dv.setUint8(off + i, s.charCodeAt(i)); };
  tag(0, "RIFF"); dv.setUint32(4, 36 + frames, true); tag(8, "WAVE");
  tag(12, "fmt "); dv.setUint32(16, 16, true);
  dv.setUint16(20, 1, true); dv.setUint16(22, 1, true);   // PCM, mono
  dv.setUint32(24, sr, true); dv.setUint32(28, sr, true);  // rate, byte rate
  dv.setUint16(32, 1, true); dv.setUint16(34, 8, true);    // block align, 8-bit
  tag(36, "data"); dv.setUint32(40, frames, true);
  for (let i = 0; i < frames; i++) dv.setUint8(44 + i, 0x80); // 8-bit silence
  unlockEl = new Audio(URL.createObjectURL(new Blob([buf], { type: "audio/wav" })));
  unlockEl.loop = true;
  unlockEl.playsInline = true;
  unlockEl.play().catch(() => {});
}

// iOS keeps an AudioContext (and the unlock element) playing after the tab is
// closed or navigated away from. `pagehide` fires on both and on entering the
// back-forward cache: silence everything; `pageshow` from that cache re-arms
// the unlock.
const live = new Set();
addEventListener("pagehide", () => {
  try { unlockEl?.pause(); } catch {}
  for (const core of live) core.suspend().catch(() => {});
});
addEventListener("pageshow", (e) => {
  if (e.persisted) unlockEl?.play().catch(() => {});
});

const START_TIMEOUT_MS = 15000;

// The one rate fugue runs at (fugue_module::SAMPLE_RATE), and so every page's
// AudioContext: the browser resamples to the speakers where they differ.
export const SAMPLE_RATE = 48000;

// Every MIDI message is played this long after its stamp, in ms. A message takes a while to reach the
// audio thread, never the same: later than this for 2 or 3 of 45,000 messages (Chromium 148, a
// machine under load), and then it is played at once. Less would
// make more of them late, by a random part of a block; more only makes the keys slower.
const MIDI_DELAY = 6;
// One stamped further ahead than this is not played: it would keep its place in the engine's queue
// of 128. A device stamps what has been.
const MIDI_AHEAD = 2000;

// An iPhone or an iPad, which calls itself a Mac: there the system refuses a browser the microphone before the browser can ask.
const onApplePhone = () => /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);

export class EngineCore {
  // opts: callbacks onReady({ok, manifest}) after each build, onError(message) for
  // a source that does not build, onFatal(message) when the engine stops for
  // good (the page offers a restart), onOverload(message) when what plays was muted
  // because it is too heavy (an edit, a load or wake() plays again), onMeter({tap, cpu}), onWarning(message),
  // onTurned([knob of the manifest, 0 to 1 of its travel][]) when controllers turned knobs,
  // onInput(on) when the live input is plugged in or goes, onNoInput(message)
  // when what was plugged in cannot be used, onState() when the audio began or
  // stopped running, by the page or by the system (a call, the lock screen).
  constructor(opts = {}) {
    this.audioCtx = null;
    this.workletNode = null;
    this.masterGainNode = null;
    this.analyser = null;
    this.stream = null;      // the input's MediaStream while it is plugged in
    this.asking = null;      // the request for it that counts, while the browser asks
    this.inputSource = null; // and its node, while the engine runs too
    this.inputEar = null;    // an analyser on that, while someone listens beside the worklet
    // What the playing engine offers, and its latest tap: playhead, levels
    // and knob values, indexed by the manifest's slots.
    this.manifest = null;
    this.tap = null;
    // MIDI messages that reached the worklet after their time.
    this.midiLate = 0;
    this.clock = { most: -Infinity, before: -Infinity, since: 0, heard: 0, at: 0 }; // see #ahead()
    // The last time the limiter turned the speakers down: {db, at}, `at` on
    // performance.now()'s clock. Null when it has not.
    this.limited = null;
    this.onReady = opts.onReady || (() => {});
    this.onError = opts.onError || (() => {});
    this.onFatal = opts.onFatal || (() => {});
    this.onOverload = opts.onOverload || ((m) => this.onWarning(m));
    this.onMeter = opts.onMeter || (() => {});
    this.onTurned = opts.onTurned || (() => {});
    this.onInput = opts.onInput || (() => {});
    this.onNoInput = opts.onNoInput || (() => {});
    this.onState = opts.onState || (() => {});
    this.onWarning = opts.onWarning || ((m) => console.warn(`fugue: ${m}`));
    this.muted = false; // too heavy to play
    this.dead = false;  // the engine stopped for good: only a new start plays
    this.starting = null;
    this.firstReply = null;
    this.wasm = null; // the engine on this thread, once started
  }

  get running() { return this.audioCtx?.state === "running"; }
  get voices() { return this.manifest?.voices.map((v) => v.address) ?? []; }
  get started() { return !!this.audioCtx; }
  // Something is built and its audio runs.
  get sounding() { return this.running && !!this.manifest && !this.muted && !this.dead; }

  // Build the audio graph and load `source`. Call it straight from a click or
  // tap: the AudioContext is made and resumed before the first await, while
  // the gesture still counts. Resolves once the worklet has answered (the
  // source built, or did not build and the error went to onError); rejects,
  // leaving nothing half-built, when the engine could not start. Calling it
  // again while it runs joins the same start.
  start(source) {
    if (this.audioCtx) return Promise.resolve();
    if (this.starting) return this.starting;
    unlockIosAudioSession();
    const Ctx = window.AudioContext || window.webkitAudioContext;
    let ctx;
    try {
      ctx = new Ctx({ latencyHint: "interactive", sampleRate: SAMPLE_RATE });
    } catch (err) {
      return Promise.reject(new Error(wrongRate(startMessage(err))));
    }
    ctx.resume().catch(() => {});
    this.starting = this.#boot(ctx, source).finally(() => { this.starting = null; });
    return this.starting;
  }

  async #boot(ctx, source) {
    let node = null, first = null;
    try {
      // Another rate would play everything at the wrong pitch and tempo.
      if (ctx.sampleRate !== SAMPLE_RATE) throw new Error(wrongRate(`it gave ${ctx.sampleRate} Hz`));
      // The polyfill gives the worklet scope the TextDecoder/TextEncoder the
      // wasm glue needs; it must be registered first.
      await ctx.audioWorklet.addModule(asset("./worklet-polyfill.js"));
      await ctx.audioWorklet.addModule(asset("./processor.js"));
      const wasmModule = await compileWasmOnce();
      this.wasm = await wasmOnMainThread();
      const reply = new Promise((resolve) => { this.firstReply = resolve; });
      node = new AudioWorkletNode(ctx, "fugue-processor", {
        numberOfInputs: 1,
        numberOfOutputs: 1,
        outputChannelCount: [2],
        processorOptions: { wasmModule, ...this.#prepare(source) },
      });
      node.port.onmessage = (e) => this.#handle(e.data);
      first = await Promise.race([
        reply,
        new Promise((r) => setTimeout(() => r({ fatal: "the audio engine did not answer" }), START_TIMEOUT_MS)),
      ]);
      if (first.fatal) throw new Error(first.fatal);
      const gain = ctx.createGain();
      const analyser = ctx.createAnalyser();
      analyser.fftSize = 2048;
      analyser.smoothingTimeConstant = 0;
      analyser.minDecibels = -120;
      analyser.maxDecibels = 0;
      // Last, so that nothing measured is limited and the fader is.
      const limiter = new AudioWorkletNode(ctx, "fugue-limiter", { outputChannelCount: [2], processorOptions: { wasmModule } });
      limiter.port.onmessage = (e) => { this.limited = { db: e.data.limited, at: performance.now() }; };
      node.connect(gain).connect(analyser).connect(limiter).connect(ctx.destination);
      this.audioCtx = ctx;
      this.workletNode = node;
      // Paused, by the page or by the system: what is being built waits for no block.
      ctx.onstatechange = () => {
        if (ctx.state !== "running") node.port.postMessage({ finish: true });
        if (this.audioCtx === ctx) this.onState();
      };
      this.masterGainNode = gain;
      this.analyser = analyser;
      live.add(this);
    } catch (err) {
      this.firstReply = null;
      try { node?.port.close(); } catch {}
      try { await ctx.close(); } catch {}
      throw new Error(startMessage(err));
    }
    // The first reply is handed on only now, so a callback sees a started core.
    this.#handle(first);
    this.#connectInput();
  }

  // Feed a microphone or an audio interface to the source's `live`: asks the
  // browser for it (a prompt the first time), with the browser's voice
  // processing off, which is built for speech and would gate and level a
  // guitar. Rejects with a message to show. An answer that comes after unplug(),
  // or after a later plugIn(), is let go in silence.
  async plugIn() {
    if (this.stream) return;
    const asking = this.asking = {};
    if (!navigator.mediaDevices?.getUserMedia) throw new Error("This browser gives pages no audio input.");
    let stream;
    try {
      // Two channels: asked for one, a browser may average an interface's two jacks.
      stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false, channelCount: { ideal: 2 } },
      });
    } catch (err) {
      if (this.asking !== asking) return;
      throw new Error(err?.name === "NotAllowedError" || err?.name === "SecurityError"
        ? (onApplePhone()
          ? "The browser was not allowed to use the microphone. On an iPhone or iPad, turn on Microphone for this browser in Settings, then press input again."
          : "The browser was not allowed to use an input. Allow the microphone for this site (the icon at the left of the address bar), then press input again.")
        : `No input: ${err?.message || err}`);
    }
    if (this.asking !== asking) {
      for (const t of stream.getTracks()) t.stop();
      return;
    }
    this.stream = stream;
    // The device was pulled out, or the browser took it back.
    stream.getAudioTracks()[0].onended = () => { if (this.stream === stream) this.unplug(); };
    this.#connectInput();
    if (this.stream) this.onInput(true);
  }

  unplug() {
    this.asking = null;
    if (!this.stream) return;
    for (const t of this.stream.getTracks()) t.stop();
    this.stream = null;
    this.#disconnectInput();
    this.onInput(false);
  }

  #connectInput() {
    this.#disconnectInput();
    if (!this.audioCtx || !this.stream) return;
    try {
      this.inputSource = this.audioCtx.createMediaStreamSource(this.stream);
    } catch (err) {
      // Older Firefox does not resample a device to the page's rate.
      this.unplug();
      this.onNoInput(`This browser cannot bring the input to ${SAMPLE_RATE / 1000} kHz: ` +
        `set the device to ${SAMPLE_RATE / 1000} kHz, or update the browser. (${err.message})`);
      return;
    }
    this.inputSource.connect(this.workletNode);
  }

  #disconnectInput() {
    try { this.inputSource?.disconnect(); } catch {}
    this.inputSource = this.inputEar = null;
  }

  // The dry input, to be read beside the engine: an analyser that nothing follows, made at the
  // first call. Null while no input runs.
  hearInput() {
    if (this.inputSource && !this.inputEar) {
      // The first channel alone, as the worklet reads it: by its defaults an analyser takes the mean of the two.
      this.inputEar = new AnalyserNode(this.audioCtx, {
        fftSize: 4096, channelCount: 1, channelCountMode: "explicit", channelInterpretation: "discrete",
      });
      this.inputSource.connect(this.inputEar);
    }
    return this.inputEar;
  }

  unhearInput() {
    if (this.inputEar) this.inputSource.disconnect(this.inputEar);
    this.inputEar = null;
  }

  #post(msg, transfer = []) { this.workletNode?.port.postMessage(msg, transfer); }

  // The half of a build that is done here, so that the audio thread need not: {patch},
  // bytes for the worklet, or {error} for a source that does not compile.
  #prepare(source) {
    try {
      return { patch: this.wasm.prepare(source) };
    } catch (err) {
      if (!(err instanceof WebAssembly.RuntimeError || err instanceof RangeError)) return { error: err.message };
      // A trap: this instance is not to be used again, the audio's is another.
      const panic = this.wasm.take_panic();
      mainThread = null;
      traps++;
      wasmOnMainThread().then((m) => { this.wasm = m; }, () => {});
      return { error: `error: the compiler stopped: ${panic ?? err.message}` };
    }
  }

  // The worklet builds between blocks, a part at a time; with the context not running
  // there are none, and it builds at once. False if `source` does not compile: then nothing is
  // sent, and an answer that still comes is to what was sent before.
  #build(kind, source) {
    if (!this.audioCtx) return false;
    const { patch, error } = this.#prepare(source);
    if (patch) this.#post({ [kind]: patch, now: !this.running }, [patch.buffer]);
    else queueMicrotask(() => this.onError(error));
    return !!patch;
  }

  // A different file: a fresh engine (params at their defaults, the
  // transport at zero), the old one faded out.
  load(source) { return this.#build("load", source); }
  // An edit of the playing file: params, transport, mixer and DSP state carry.
  hotSwap(source) { return this.#build("hot_swap", source); }
  // A knob by its address: `bass.cut`.
  setParam(address, value) { this.#post({ set_param: { address, value } }); }
  setVoice(index, patch) { this.#post({ set_voice: { index, ...patch } }); }
  muteVoice(name, mute) {
    const index = this.voices.indexOf(name);
    if (index >= 0) this.setVoice(index, { mute });
  }
  // The keyboard plays one armed process, controllers turn its knobs and pads strike the drums (null: none of it);
  // `midiOnly` mutes its pattern while armed.
  arm(address, midiOnly = false) { this.#post({ arm: address, midi_only: midiOnly }); }
  // Play one MIDI message, its bytes, `stamp` being when it came on performance.now()'s clock. This is
  // the one way in for anything played by hand.
  midi(bytes, stamp = performance.now()) {
    if (!this.audioCtx || stamp > performance.now() + MIDI_AHEAD) return;
    // Paused, there is no clock to be on.
    this.#post({ midi: bytes, at: this.running ? Math.max(0, stamp + this.#ahead() + MIDI_DELAY) / 1000 : 0 });
  }
  // How far the audio that is rendered is ahead of performance.now(), in ms. `currentTime` stands still and
  // jumps, a batch of blocks at a time, so the most of the last 2 to 4 seconds is just after a batch. It is read
  // with each tap. What is heard is behind that by a time nobody tells exactly, but it is steady, so it
  // shows at once when the audio stood still.
  #ahead() {
    const read = this.audioCtx.currentTime * 1000 - performance.now(), now = performance.now(), c = this.clock;
    const { contextTime, performanceTime } = this.audioCtx.getOutputTimestamp(), heard = contextTime * 1000 - performanceTime;
    const most = Math.max(c.before, c.most);
    // The audio stands still, and nobody knows for how long: what comes now is played as the sound goes on.
    if (performanceTime === c.at && read < most - 15) return -Infinity;
    // Firefox makes `heard` of `currentTime`, so there it is `read` and steps with it: no news of the device.
    const told = read - heard > 2, step = told ? heard - c.heard : 0;
    // It stood still, and all that is rendered is behind by so much from now on.
    if (step < -1) { c.before += step; c.most += step; }
    // Another device, or a pause that Firefox does not tell of: what was read says nothing now.
    else if (step > 1 || read < most - (told ? 15 : 50)) c.before = c.most = -Infinity;
    if (told) c.heard = heard;
    c.at = performanceTime;
    if (now - c.since > 2000) this.clock = { ...c, most: read, before: c.most, since: now };
    else c.most = Math.max(c.most, read);
    return Math.max(this.clock.before, this.clock.most);
  }
  setMasterGain(g) { if (this.masterGainNode) this.masterGainNode.gain.value = g; }

  // Call it from a click or tap too: the system may have stopped the unlock element.
  async resume() {
    if (!this.audioCtx) return;
    unlockIosAudioSession();
    await this.audioCtx.resume();
  }
  // Play what was muted, from where it was.
  wake() { this.muted = false; this.#post({ wake: true }); }
  async suspend() { if (this.audioCtx) await this.audioCtx.suspend(); }

  // Stop for good: close the context, which ends the worklet and frees its
  // engine. The next start() builds everything again.
  async stop() {
    const ctx = this.audioCtx;
    live.delete(this);
    this.#disconnectInput();
    try { this.workletNode?.port.close(); } catch {}
    this.audioCtx = this.workletNode = this.masterGainNode = this.analyser = null;
    this.manifest = this.tap = this.limited = null;
    this.muted = this.dead = false;
    try { await ctx?.close(); } catch {}
  }

  #handle(data) {
    if (this.firstReply && (data.ok || data.error || data.fatal)) {
      const resolve = this.firstReply;
      this.firstReply = null;
      resolve(data); // #boot hands it on once the core is started
      return;
    }
    if (data.tap) {
      this.tap = data.tap;
      this.midiLate = data.late;
      if (this.running) this.#ahead();
      this.onMeter(data);
      if (data.turned && this.manifest) this.onTurned(data.turned.map(([k, position]) => [this.manifest.knobs[k], position]));
    } else if (data.ok) {
      data.manifest = JSON.parse(new TextDecoder().decode(data.manifest));
      this.manifest = data.manifest;
      this.muted = false;
      this.tap = null; // laid out for the engine before
      this.onReady(data);
    } else if (data.error) {
      this.onError(data.error);
    } else if (data.overload) {
      this.muted = true;
      this.onOverload(tooHeavy(data.overload));
    } else if (data.fatal) {
      this.dead = true;
      this.onFatal(data.fatal);
    } else if (data.warning) {
      this.onWarning(data.warning);
    }
  }
}

const wrongRate = (why) =>
  `fugue runs at ${SAMPLE_RATE} Hz and this browser will not play at that rate (${why}). ` +
  "Try a current Chrome, Safari or Firefox, or set the audio device to 48 kHz.";

const tooHeavy = (load) =>
  `This patch takes ${Math.round(load * 100)}% of the time there is to play it, so it was muted.\n` +
  "Make it lighter (fewer voices, fewer effects) and evaluate it again,\nor press play to try once more.";

// A start failure in words a person can act on.
function startMessage(err) {
  const m = (err && err.message) || String(err);
  if (/addModule|Unable to load a worklet|AbortError/i.test(m) || err?.name === "AbortError") {
    return `the audio worklet did not load (${m}). The page needs a recent browser, served over http(s).`;
  }
  return m;
}
