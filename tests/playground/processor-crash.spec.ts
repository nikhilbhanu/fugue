// A call into the engine that traps stops the worklet cleanly: the page hears
// why, and the speakers get silence instead of a dead node. No source is known
// to trap (one too large for memory is refused: processor-memory.spec.ts), so
// the fault is put in where JS calls the engine. A trap marks the file's
// shared wasm instance as dead, hence the file of its own.

import { test, expect } from "@playwright/test";
import { worklet, rms, Worklet } from "./worklet-harness";

const trap = () => { throw new WebAssembly.RuntimeError("unreachable"); };

function stopped(w: Worklet) {
  expect(w.last((m) => m.fatal)?.fatal, "the page is told the engine stopped").toMatch(/audio engine stopped.*unreachable/);
  expect(w.posted.some((m) => m.error), "a trap is not a compile error").toBe(false);
  const [after] = w.render(10);
  expect(Math.max(...after.map(Math.abs))).toBe(0);
  // Further messages are ignored, not thrown.
  w.send({ set_param: { address: "main.x", value: 1 } });
  w.send({ load: "process main { out = 0.1 }\nmain -> out" });
  expect(w.posted.filter((m) => m.fatal).length).toBe(1);
  expect(w.posted.filter((m) => m.ok).length, "nothing is built after it").toBe(1);
}

for (const [where, call, poke] of [
  ["a render", "render", () => {}],
  // After the block is written: what it holds must not be heard.
  ["a meter reading", "tap", () => {}],
  ["a build", "successor", (w: Worklet) => w.send({ hot_swap: "process main { out = sine(330Hz) * 0.5 }\nmain -> out" })],
] as const) {
  test(`a trap in ${where} reports itself and leaves silence`, async () => {
    const w = await worklet("process main { out = sine(220Hz) * 0.5 }\nmain -> out");
    expect(rms(w.render(10)[0])).toBeGreaterThan(0.1);
    w.proc.cur.engine[call] = trap;
    poke(w);
    let [during] = w.render(1);
    for (let i = 0; i < 10 && !w.posted.some((m) => m.fatal); i++) [during] = w.render(1);
    expect(Math.max(...during.map(Math.abs)), "the block it happens in is silent").toBe(0);
    stopped(w);
  });
}
