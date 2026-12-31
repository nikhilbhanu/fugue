// What the steps of a live edit cost in the browser's engine, each done in one go.
// The page does the first of them on its own thread and in parts: edit_cost.mjs has
// what is left for the audio thread. host/native/examples/swap_cost.rs is the native half, and says
// what the edits are. Milliseconds, as median/most of the rounds, against a
// block of 128 frames, 2.67 ms, and the 8 ms after which Chrome goes silent.
//
//   node tests/sessions/swap_cost.mjs [--rounds N] <file.fugue>…
//   node tests/sessions/swap_cost.mjs --builds [--rounds N] <file.fugue>…
//
// `--builds` times only a build of each file, and lists the slowest first.

import { readFileSync } from "node:fs";
import { basename } from "node:path";

const STATIC = new URL("../../host/web/static/", import.meta.url);
const { Engine, default: init } = await import(new URL("fugue_wasm.js", STATIC));
await init({ module_or_path: readFileSync(new URL("fugue_wasm_bg.wasm", STATIC)) });

const args = process.argv.slice(2);
const flag = (name) => { const at = args.indexOf(name); return at >= 0 && args.splice(at, 1).length > 0; };
const builds = flag("--builds");
const at = args.indexOf("--rounds");
const rounds = at >= 0 ? +args.splice(at, 2)[1] : 100;

const timed = (into, fn) => {
  const from = performance.now(), out = fn();
  into.push(performance.now() - from);
  return out;
};
const cell = (ms) => {
  ms.sort((a, b) => a - b);
  return `${ms[ms.length >> 1].toFixed(3)}/${ms.at(-1).toFixed(2)}`.padStart(13);
};
const source = (file) => readFileSync(file, "utf-8");
for (let i = 0; i < 30; i++) new Engine(source(args[0])).free(); // V8 compiles what runs often, once

if (builds) {
  const rows = args.map((file) => {
    const ms = [], text = source(file);
    for (let i = 0; i < rounds; i++) timed(ms, () => new Engine(text)).free();
    return [cell(ms), ms[ms.length >> 1], file];
  });
  for (const [text, , file] of rows.sort((a, b) => b[1] - a[1])) console.log(`${text}  ${file}`);
  process.exit();
}

console.log(`${"median/most, ms".padEnd(30)}  edit ${["build + plan", "migrate", "free", "a block", "swap block", "next nine"].map((s) => s.padStart(13)).join("")}`);
for (const file of args) {
  const from = source(file);
  const edits = { same: `// an edit\n${from}`, add: `${from}\nprocess swap_probe { out = sine(220Hz) * 0.001 }\nswap_probe -> out\n` };
  if (file.endsWith("worst-swap.fugue")) edits.grow = from.replace("0.6s)", "1.3s)").replace("21s)", "43s)");
  for (const [edit, to] of Object.entries(edits)) {
    const [built, moved, freed, block, swap, next] = [[], [], [], [], [], []];
    for (let round = 0; round < rounds; round++) {
      const old = new Engine(from);
      for (let i = 0; i < 100; i++) old.render(128, false);
      for (let i = 0; i < 100; i++) timed(block, () => old.render(128, false));
      const e = timed(built, () => old.build_successor(to));
      if (e.swap_is_structural() !== (edit !== "add")) throw new Error(`${file}, ${edit}: another kind of swap`);
      // As processor.js does it: a crossfade renders both engines in the block.
      timed(swap, () => {
        if (edit === "add") old.render(128, false);
        timed(moved, () => e.migrate_from(old));
        e.render(128, false);
        timed(freed, () => old.free());
      });
      for (let i = 0; i < 9; i++) timed(next, () => e.render(128, false));
      e.free();
    }
    console.log(`${basename(file, ".fugue").padEnd(30)} ${edit.padStart(5)}  ${[built, moved, freed, block, swap, next].map(cell).join("")}`);
  }
}
