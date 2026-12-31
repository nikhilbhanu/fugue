// What an edit, or another song, costs the audio thread, on the page's real worklet: the longest that
// thread is away from the sound, message and block together, from the edit until
// nothing of it is left to do. Milliseconds, against 2.67 for a block of 128 frames.
//
//   node tests/sessions/edit_cost.mjs [--rounds N] [file.fugue…]
//
// `same` and `add` are edits of the file while it plays, `load` is the file opened over
// undertow. Without files: the examples that take longest to build, worst-swap.fugue, and four
// patches at the limits of the language that no one would write (`limits`).
// "a block" is the patch playing by itself; "a part" and "the swap" are the
// longest block of each kind (a load has four where the old song fades), as the median and the most of the rounds.

import { readFileSync } from "node:fs";
import { basename } from "node:path";

const REPO = new URL("../../", import.meta.url);
const STATIC = new URL("host/web/static/", REPO);
const file = (path) => readFileSync(new URL(path, REPO), "utf-8");

const args = process.argv.slice(2);
const at = args.indexOf("--rounds");
const rounds = at >= 0 ? +args.splice(at, 2)[1] : 30;

// 32,768 nodes is the most a file may have, and 256 MB the most an engine may take.
const lines = (n, f) => Array.from({ length: n }, (_, i) => f(i)).join("\n");
const chain = (n, first) => lines(n, (i) => `  a${i} = ${i ? `a${i - 1}` : first} * ${(0.9 + i * 1e-6).toFixed(7)} + ${(i * 1e-7 + 1e-7).toFixed(8)}`);
const limits = {
  "32,400 nodes": `process main(in: audio) {\n${chain(8100, "in")}\n  out = a8099\n}\nlive -> main -> out\n`,
  "1,000 feedback loops": `process main(in: audio) {\n${lines(1000, (i) => `  feedback a${i} = ${i ? `a${i - 1}` : "in"} * 0.9 + a${i} * ${(i * 1e-7 + 1e-7).toFixed(8)}`)}\n  out = a999\n}\nlive -> main -> out\n`,
  "240 MB of delays": `process main(in: audio) { out = in + 0.0 * (${Array.from({ length: 30 }, (_, i) => `@${2097151 - i}(in)`).join(" + ")}) }\nlive -> main -> out\n`,
  "64 voices of 4,000 nodes": `process p(note, gate) voices 64 {\n${chain(1000, "saw(note)")}\n  out = a999 * ar(1ms, 10ms, gate)\n}\n"c3" -> p -> out\n`,
};
const patches = args.length ? args.map((path) => [basename(path, ".fugue"), readFileSync(path, "utf-8")]) : [
  ...["songs/undertow", "songs/batteries", "songs/funk-break", "guitar/play-along"].map((name) => [name, file(`examples/${name}.fugue`)]),
  ["worst-swap", file("tests/sessions/worst-swap.fugue")],
  ...Object.entries(limits),
];

globalThis.sampleRate = 48000;
let said = [];
globalThis.AudioWorkletProcessor = class { port = { postMessage: (m) => said.push(m) }; };
const made = {};
globalThis.registerProcessor = (name, processor) => { made[name] = processor; };
await import(new URL("processor.js", STATIC));
// A second copy of the bindings, for the page's own thread.
const page = await import(new URL("fugue_wasm.js?page", STATIC));
const wasmModule = new WebAssembly.Module(readFileSync(new URL("fugue_wasm_bg.wasm", STATIC)));
await page.default({ module_or_path: wasmModule });

const out = [new Float32Array(128), new Float32Array(128)];
const timed = (fn) => { const from = performance.now(); fn(); return performance.now() - from; };
const sorted = (ms) => ms.sort((a, b) => a - b);
const middle = (ms) => sorted(ms)[ms.length >> 1];
const cell = (ms) => `${middle(ms).toFixed(2)}/${ms.at(-1).toFixed(2)}`.padStart(16);

// One worklet for all, as on the page: the first edits also warm the engine.
const player = new made["fugue-processor"]({ processorOptions: { wasmModule, patch: page.prepare(patches[0][1]) } });
while (!said.length) await new Promise((r) => setTimeout(r, 1));
const send = (data) => player.port.onmessage({ data });
const block = () => timed(() => player.process([[]], [out]));
const busy = () => player.wanted.length > 0 || player.gone.length > 0 || player.next || player.old;
const play = (kind, source, now) => {
  const patch = page.prepare(source);
  return timed(() => send({ [kind]: patch, now }));
};
const settle = () => { while (busy()) block(); };

console.log(`${"median/most, ms".padEnd(26)} edit${["a block", "a part", "the swap", "page's thread"].map((s) => s.padStart(16)).join("")}    blocks`);
for (const [name, source] of patches) {
  const edits = {
    same: ["hot_swap", source, `// an edit\n${source}`],
    add: ["hot_swap", source, `${source}\nprocess edit_probe { out = sine(220Hz) * 0.001 }\nedit_probe -> out\n`],
    load: ["load", file("examples/songs/undertow.fugue"), source],
  };
  for (const [edit, [kind, from, to]] of Object.entries(edits)) {
    const [alone, part, swap, page_, blocks] = [[], [], [], [], []];
    for (let round = -3; round < rounds; round++) {
      play("load", from, true);
      settle();
      const ms = Array.from({ length: 50 }, block), here = [];
      said = [];
      let patch, n = 0, swapped = 0;
      const prepared = timed(() => { patch = page.prepare(to); });
      here.push(timed(() => send({ [kind]: patch })));
      do {
        const swaps = !!(player.next || player.old), took = block();
        if (swaps) swapped = Math.max(swapped, took); else here.push(took);
        if (!said.some((m) => m.ok)) n++;
      } while (busy());
      const wrong = said.find((m) => m.error || m.fatal);
      if (wrong) throw new Error(`${name}, ${edit}: ${wrong.error ?? wrong.fatal}`);
      if (round < 0) continue;
      alone.push(middle(ms));
      part.push(Math.max(...here));
      swap.push(swapped);
      page_.push(prepared);
      blocks.push(n);
    }
    console.log(`${name.padEnd(26)} ${edit.padStart(4)}${[alone, part, swap, page_].map(cell).join("")}${String(middle(blocks)).padStart(10)}`);
  }
}
