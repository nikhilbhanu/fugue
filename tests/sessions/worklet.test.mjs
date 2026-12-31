// What the audio thread pays for engines, on the real processor.js and the
// built wasm, with the AudioWorklet's globals stood in for: every engine is
// freed, wasm memory stays bounded, and a build leaves the sound its time.
// `node --test`; run.sh runs it. The limits are from a study of the engine in
// the browser (docs/CHANGELOG.md, "Memory and build time are checked in Node").

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const STATIC = new URL("../../host/web/static/", import.meta.url);
const example = (name) => readFileSync(new URL(`../../examples/${name}.fugue`, import.meta.url), "utf-8");
const song = (name) => example(`songs/${name}`);

globalThis.sampleRate = 48000;
let said = [];
globalThis.AudioWorkletProcessor = class { port = { postMessage: (m) => said.push(m) }; };
const made = {};
globalThis.registerProcessor = (name, processor) => { made[name] = processor; };
await import(new URL("processor.js", STATIC));
const { Build, Engine, Remains } = await import(new URL("fugue_wasm.js", STATIC));
// The page's own copy, which compiles what the worklet is sent (engine-core.js).
const page = await import(new URL("fugue_wasm.js?page", STATIC));

const wasmModule = new WebAssembly.Module(readFileSync(new URL("fugue_wasm_bg.wasm", STATIC)));
await page.default({ module_or_path: wasmModule });
const player = new made["fugue-processor"]({ processorOptions: { wasmModule, patch: page.prepare(song("undertow")) } });
while (!said.length) await new Promise((r) => setTimeout(r, 1));

const out = [new Float32Array(128), new Float32Array(128)];
const play = (blocks) => { for (let i = 0; i < blocks; i++) player.process([[]], [out]); };
const ms = (fn) => { const from = performance.now(); fn(); return performance.now() - from; };
// `now` builds at once, as when the page is paused; else a part a block. What the
// audio thread took over the message, in ms.
const send = (kind, source, now = false) => {
  let patch;
  try { patch = page.prepare(source); } catch (err) { said.push({ error: err.message }); return; }
  return ms(() => player.port.onmessage({ data: { [kind]: patch, now } }));
};
const busy = () => player.wanted.length > 0 || player.gone.length > 0 || player.next || player.old;
const settle = () => { while (busy()) play(1); };
const failed = () => said.filter((m) => m.error || m.fatal);

test("90 loads and 20 swaps leave one engine", () => {
  assert.deepEqual(failed(), []);
  let [engines, swaps] = [1, 0];
  let loads = 0;
  const { engine } = Build.prototype, { successor } = Engine.prototype, { free } = Remains.prototype;
  Build.prototype.engine = function () { engines++; loads++; return engine.call(this); };
  Engine.prototype.successor = function (build) { engines++; swaps++; return successor.call(this, build); };
  Remains.prototype.free = function () { engines--; return free.call(this); };
  const load = (name, now) => send("load", song(name), now);
  play(10);
  for (let i = 0; i < 60; i++) {
    load(["slipstream", "undertow", "stillwater"][i % 3]);
    settle();
  }
  // Messages with no block between them: a load over a fading engine, a swap
  // over a waiting one, a load over that, and a source that does not build.
  for (let i = 0; i < 10; i++) {
    load("undertow", true);
    load("slipstream", true);
    send("hot_swap", song("slipstream"), true);
    send("hot_swap", `${song("slipstream")}\n//\n`, true);
    load("stillwater", true);
    send("hot_swap", "process main {", true);
    settle();
  }
  Object.assign(Build.prototype, { engine });
  Object.assign(Engine.prototype, { successor });
  Object.assign(Remains.prototype, { free });
  assert.deepEqual([loads, swaps, failed().length], [90, 20, 10], "only the source that does not build is refused");
  assert.equal(engines, 1, "engines made and not freed");
});

// The most that walk ever has live is 14.05 MB: stillwater and undertow at
// once, and a build's scratch. The limit is 1.5 times that. Memory never
// shrinks and the allocator leaves gaps: 1.18 times was the worst of five
// builds, at a switch that differs from build to build. A leak too small to
// show here is host/web/tests/live_bytes.rs's to find.
test("wasm memory after that walk is at most 21.1 MB", (t) => {
  const mb = player.memory.buffer.byteLength / 1e6;
  t.diagnostic(`${mb.toFixed(2)} MB`);
  assert.ok(mb <= 21.1, `${mb.toFixed(2)} MB of wasm memory`);
});

// A song that starts, and one built over a paused page, is built in one go. Against
// undertow's build in the same process, so the machine's speed cancels.
test("no song takes five times as long to build as undertow", (t) => {
  const median = (source) => {
    const ms = Array.from({ length: 9 }, () => {
      const from = performance.now(), engine = new Engine(source), took = performance.now() - from;
      engine.free();
      return took;
    });
    return ms.sort((a, b) => a - b)[4];
  };
  const undertow = song("undertow");
  median(undertow); // wasm is compiled on first use
  const unit = median(undertow), slow = [];
  for (const name of ["songs/undertow", "songs/slipstream", "songs/stillwater",
    "songs/batteries", "guitar/play-along", "../crates/fugue-compiler/library/rig/op_amp_distortion"]) {
    const times = median(example(name)) / unit;
    t.diagnostic(`${name}: ${times.toFixed(1)}`);
    if (times > 5) slow.push(`${name} ${times.toFixed(1)}`);
  }
  assert.deepEqual(slow, [], "times undertow's build");
});

// While a song plays, the next one is built in what its blocks leave over. The sound
// stops when one call into the worklet, a message or a block, outlasts what the browser
// has in hand. These three were heard to crackle at the switch, when the message built
// all of the engine. (`edit_cost.mjs` has the figures.)
test("a song that starts over another, or an edit, never holds the audio thread for a build", (t) => {
  const median = (list) => list.sort((a, b) => a - b)[list.length >> 1];
  const bad = [];
  for (const name of ["songs/batteries", "songs/funk-break", "guitar/play-along"]) {
    const source = example(name), whole = [], longest = { load: [], hot_swap: [] };
    for (let round = 0; round < 9; round++) {
      whole.push(ms(() => new Engine(source).free()));
      for (const kind of ["load", "hot_swap"]) {
        send("load", song("undertow"), true);
        settle();
        play(50);
        said = [];
        const calls = [send(kind, source)];
        do calls.push(ms(() => play(1))); while (busy());
        assert.deepEqual(said.filter((m) => m.ok).length, 1);
        longest[kind].push(Math.max(...calls));
      }
    }
    const build = median(whole);
    for (const [kind, list] of Object.entries(longest)) {
      const most = median(list);
      t.diagnostic(`${kind} ${name}: ${most.toFixed(2)} ms at the longest, the whole build ${build.toFixed(2)}`);
      if (most > build / 2 || most > 128 / 48) bad.push(`${kind} ${name}: ${most.toFixed(2)} ms`);
    }
  }
  assert.deepEqual(bad, [], `half a build, or a block of ${(128 / 48).toFixed(2)} ms`);
});

// What an edit carries is moved, not copied, however long the buffers are: a
// reverb, sixteen delays and a tape. Only what the edit makes longer is copied,
// so that says how fast this machine copies (`swap_cost.mjs` has the figures).
test("a swap costs the audio thread no copy of what plays, and less than a block when it must copy", (t) => {
  const from = readFileSync(new URL("worst-swap.fugue", import.meta.url), "utf-8");
  const migrate = (to) => {
    const ms = Array.from({ length: 9 }, () => {
      const old = new Engine(from), next = old.build_successor(to);
      old.render(128, false);
      const at = performance.now();
      next.migrate_from(old);
      const took = performance.now() - at;
      old.free();
      next.free();
      return took;
    });
    return ms.sort((a, b) => a - b)[4];
  };
  const longer = from.replace("0.6s)", "1.3s)").replace("21s)", "43s)");
  const [same, grown] = [migrate(`// an edit\n${from}`), migrate(longer)];
  t.diagnostic(`${same.toFixed(3)} ms moved, ${grown.toFixed(3)} ms with nine buffers made longer`);
  assert.ok(same * 10 < grown, "an edit that changes no buffer copied some");
  assert.ok(grown < 128 / 48, `${grown.toFixed(2)} ms to lengthen the buffers`);
});
