// The worklet (processor.js) and the wasm engine, driven in Node block by
// block: what a song switch, an edit, the meters, the live input and the
// sample rate do to the samples. No browser; see worklet-harness.ts.

import { readFileSync } from "node:fs";
import * as path from "node:path";
import { test, expect } from "@playwright/test";
import { STATIC, worklet, limiter, example, rms, db, zeroCrossHz } from "./worklet-harness";

const PARAM_A = `process v() {
    level = param.lin(0.0, 1.0) 0.1
    out = sine(330Hz) * level
}
v -> out
`;
const PARAM_B = `tempo = 120bpm
process v(trig) {
    level = param.lin(0.0, 1.0) 0.1
    out = karplus(220Hz, 0.9, trig) * level
}
"1 ~ 1 ~" -> v -> out
`;

// Blocks of the incoming engine after a switch, once the outgoing one has
// faded out (512 frames: 4 blocks).
const FADE_BLOCKS = 4;

test("a different file starts a fresh engine: no carried params, transport at zero", async () => {
  // The playing file had its knob turned and ran for a while.
  const w = await worklet(PARAM_A);
  w.send({ set_param: { address: "v.level", value: 0.9 } });
  w.render(300);
  w.send({ load: PARAM_B });
  expect(w.last((m) => m.ok)?.ok).toBe("loaded");
  const [switched] = w.render(40);

  // The same file loaded on its own, from scratch.
  const fresh = await worklet(PARAM_B);
  const [alone] = fresh.render(40);
  const from = FADE_BLOCKS * 128;
  expect(Array.from(switched.subarray(from))).toEqual(Array.from(alone.subarray(from)));

  // A hot swap to the same file carries the turned knob (shared name)
  // and the transport, so it does not match the file on its own.
  const h = await worklet(PARAM_A);
  h.send({ set_param: { address: "v.level", value: 0.9 } });
  h.render(300);
  h.send({ hot_swap: PARAM_B });
  const [swapped] = h.render(40);
  expect(Array.from(swapped.subarray(from))).not.toEqual(Array.from(alone.subarray(from)));
});

test("switching between two real songs lands at the new song's own level", async () => {
  // Measured with the songs the Playground ships: the level of slipstream's
  // first 4 s after a switch from undertow, against slipstream alone.
  const blocks = Math.round((4 * 48000) / 128);
  const alone = await worklet(example("songs/slipstream.fugue"));
  const [ref] = alone.render(blocks);
  const w = await worklet(example("songs/undertow.fugue"));
  w.render(1000);
  w.send({ load: example("songs/slipstream.fugue") });
  const [got] = w.render(blocks);
  const off = FADE_BLOCKS * 128;
  const delta = db(rms(got.subarray(off))) - db(rms(ref.subarray(off)));
  expect(Math.abs(delta), `level after the switch is ${delta.toFixed(2)} dB off`).toBeLessThan(0.01);
});

test("the old song fades out without a step", async () => {
  // A loud sine replaced by silence: the samples across the switch move no
  // more than the sine itself moves from one sample to the next.
  const w = await worklet("process main { out = sine(220Hz) * 0.8 }\nmain -> out");
  const [before] = w.render(37);
  w.send({ load: "process main { out = 0.0 }\nmain -> out" });
  const [after] = w.render(8);
  const all = new Float32Array([...before, ...after]);
  let worst = 0;
  for (let i = before.length - 4; i < all.length; i++) worst = Math.max(worst, Math.abs(all[i] - all[i - 1]));
  const sineStep = 0.8 * 2 * Math.PI * 220 / 48000;
  expect(worst, "largest sample-to-sample move across the switch").toBeLessThanOrEqual(sineStep * 1.01);
  // A cut would have dropped straight from the last sine sample to zero.
  expect(Math.abs(before[before.length - 1])).toBeGreaterThan(sineStep * 3);
  expect(Math.max(...after.subarray(4 * 128).map(Math.abs))).toBe(0);
});

test("an edit of the playing file still hot-swaps and keeps its knobs", async () => {
  const w = await worklet(PARAM_A);
  w.send({ set_param: { address: "v.level", value: 0.6 } });
  w.render(10);
  w.send({ hot_swap: "// an edit\n" + PARAM_A });
  expect(w.last((m) => m.ok)?.ok).toBe("swapped");
  const [x] = w.render(100);
  expect(Math.max(...x.subarray(128 * 50))).toBeCloseTo(0.6, 2);
});

test("a source that does not build is an error and the old sound keeps playing", async () => {
  const w = await worklet(PARAM_A);
  w.render(5);
  w.send({ hot_swap: 'process k(note, gate) { out = saw(note) * ar(1ms, 10ms, gate) }\n"c3 zz9" -> k\n' });
  const err = w.last((m) => m.error)?.error as string;
  expect(err).toContain("--> line 2, col 5");
  expect(err).toContain("^^^");
  const [x] = w.render(20);
  expect(rms(x)).toBeGreaterThan(0.05);
  w.send({ load: "process main { out = sine(" });
  expect(w.last((m) => m.error)?.error).toContain("--> line 1");
  const [y] = w.render(20);
  expect(rms(y)).toBeGreaterThan(0.05);
});

// A patch whose build takes several blocks, at a level its knob sets.
const SLOW = (gain: number) => `process v(gate) voices 64 {
    level = param.lin(0.0, 1.0) 0.5
    out = (sine(330Hz) |> lpf(5kHz, 0.7) |> hpf(20Hz, 0.7) |> delay(500ms)) * level * ${gain}
}
"1" -> v -> out
`;

test("while the next engine is built, what plays goes on to the sample", async () => {
  for (const kind of ["load", "hot_swap"]) {
    const [w, alone] = [await worklet(PARAM_A), await worklet(PARAM_A)];
    w.render(100);
    alone.render(100);
    w.send({ [kind]: SLOW(1) }, true);
    let blocks = 0;
    for (; !w.last((m) => m.ok && m !== w.posted[0]) && blocks < 1000; blocks++) {
      expect(Array.from(w.render(1)[0]), `${kind}, block ${blocks}`).toEqual(Array.from(alone.render(1)[0]));
    }
    expect(blocks, "the build was spread over blocks").toBeGreaterThan(4);
    expect(blocks).toBeLessThan(200);
  }
});

test("what is sent while an engine is built reaches it", async () => {
  // A knob of the new file, moved after it is asked for and before it is heard.
  const moved = await worklet(PARAM_A);
  moved.render(100);
  moved.send({ load: SLOW(1) }, true);
  moved.render(2);
  expect(moved.proc.wanted.length, "it is still being built").toBe(1);
  moved.send({ set_param: { address: "v.level", value: 0.9 } });
  moved.render(200);
  const knob = (w: any, address: string) => {
    const m = w.last((p: any) => p.ok).manifest, tap = w.last((p: any) => p.tap).tap;
    return tap[m.knobs.find((k: any) => k.address === address).slot];
  };
  expect(knob(moved, "v.level")).toBeCloseTo(0.9, 5);
});

test("of edits that come faster than they are built, the first and the last are heard", async () => {
  const w = await worklet(SLOW(1));
  w.render(20);
  for (const gain of [0.9, 0.8, 0.7]) {
    w.send({ hot_swap: SLOW(gain) }, true);
    w.render(1);
  }
  w.render(600);
  expect(w.posted.filter((m) => m.ok === "swapped").length).toBe(2);
  expect(w.posted.filter((m) => m.error || m.fatal)).toEqual([]);
});

test("a page that is paused half-way through a build has the engine at once", async () => {
  const w = await worklet(PARAM_A);
  w.render(20);
  w.send({ hot_swap: SLOW(1) }, true);
  w.render(2);
  expect(w.last((m) => m.ok === "swapped")).toBeUndefined();
  w.send({ finish: true });
  expect(w.last((m) => m.ok === "swapped")).toBeDefined();
});

test("the render loop allocates nothing once running", async () => {
  // Counted: typed arrays made and wasm memory grown while 2,000 blocks
  // render, with the meters posting and the live input connected.
  const w = await worklet("process vox(in: audio) { out = in * 0.5 + sine(220Hz) * 0.1 }\nlive -> vox -> out");
  w.render(50, (f) => Math.sin(f * 0.01));
  const made = { n: 0 };
  const F = Float32Array, D = Float64Array;
  const TA = Object.getPrototypeOf(F.prototype);
  const subarray = TA.subarray;
  const counting = (T: any) => new Proxy(T, { construct(t, a) { made.n++; return Reflect.construct(t, a); } });
  (globalThis as any).Float32Array = counting(F);
  (globalThis as any).Float64Array = counting(D);
  TA.subarray = function (...a: any[]) { made.n++; return subarray.apply(this, a); };
  const mem = w.proc.memory.buffer.byteLength;
  const outL = new F(128), outR = new F(128), inp = new F(128).fill(0.25);
  try {
    for (let i = 0; i < 2000; i++) w.proc.process([[inp]], [[outL, outR]]);
  } finally {
    (globalThis as any).Float32Array = F;
    (globalThis as any).Float64Array = D;
    TA.subarray = subarray;
  }
  expect(made.n, "typed arrays made per block").toBe(0);
  // The engine calls made per block pass no arrays, so the generated glue
  // makes no copy in wasm memory (it would call __wbindgen_malloc).
  const Engine = w.proc.cur.engine.constructor;
  for (const f of ["render", "tap", "out_ptr", "live_ptr"]) {
    expect(Engine.prototype[f].toString(), `Engine.${f}`).not.toMatch(/malloc|passArray/);
  }
  expect(Engine.prototype.step_block.toString(), "the probe can see a copy").toMatch(/passArray/);
  expect(w.proc.memory.buffer.byteLength, "wasm memory grew").toBe(mem);
  expect(w.posted.filter((m) => m.tap).length).toBeGreaterThan(300);
});

test("the player and the limiter make no iterator once running", async () => {
  // Every `for..of`, spread and `[a, b] =` over an array asks it for one, a small object a block or more.
  const w = await worklet(PARAM_A), lim = await limiter();
  const made = { player: 0, limiter: 0 }, block = () => [new Float32Array(128), new Float32Array(128)];
  const out = [block()], held = [block()];
  const run = () => {
    w.proc.process([[]], out);
    made.player += count();
    lim.proc.process(out, held);
    made.limiter += count();
  };
  let n = 0, seen = 0;
  const count = () => { const was = n; n = 0; return was; };
  const { values } = Array.prototype;
  for (let i = 0; i < 50; i++) run();
  Array.prototype[Symbol.iterator] = function () { n++; return values.call(this); } as any;
  try {
    [seen] = [seen];
    seen = count();
    made.player = made.limiter = 0;
    for (let i = 0; i < 600; i++) run();
  } finally {
    Array.prototype[Symbol.iterator] = values as any;
  }
  expect(seen, "the probe can see one").toBe(1);
  expect(w.posted.filter((m) => m.tap).length).toBeGreaterThan(90);
  expect(made).toEqual({ player: 0, limiter: 0 });
});

test("the tap is posted in one object, for all the engines that play", async () => {
  const w = await worklet(PARAM_A);
  const { port } = w.proc, post = port.postMessage, objects = new Set();
  port.postMessage = (m: any) => { if (m.tap) objects.add(m); post(m); };
  w.render(60);
  w.send({ hot_swap: PARAM_B });
  w.render(60);
  expect(w.posted.filter((m) => m.tap).length, "taps posted").toBe(20);
  expect(objects.size, "objects made for them").toBe(1);
});

test("what is connected to the node is the source's `live`, across an edit too", async () => {
  const fx = "process vox(in: audio) { out = in * 0.5 }\nprocess dc() { out = 0.0 }\n";
  const w = await worklet(`${fx}live -> vox\nvox -> out`);
  expect(w.last((m) => m.ok)?.manifest.live).toBe(true);
  expect(w.render(4, () => 0.5)[0][300]).toBeCloseTo(0.25, 6);
  expect(w.render(4)[0][300], "nothing connected").toBe(0);
  w.send({ hot_swap: `${fx}live -> vox -> out` });
  expect(w.render(4, () => 0.5)[0][300]).toBeCloseTo(0.25, 6);
  w.send({ hot_swap: `${fx}dc -> vox -> out` });
  expect(w.last((m) => m.ok)?.manifest.live).toBe(false);
  expect(w.render(4, () => 0.5)[0][300], "no line takes it").toBe(0);
});

test("of two input channels the first is heard, at its own level", async () => {
  const w = await worklet("process vox(in: audio) { out = in * 0.5 }\nlive -> vox -> out");
  const out = [new Float32Array(128), new Float32Array(128)];
  const jacks = (a: number, b: number) => {
    for (let i = 0; i < 4; i++) w.proc.process([[new Float32Array(128).fill(a), new Float32Array(128).fill(b)]], [out]);
    return out[0][64];
  };
  expect(jacks(0.5, 0)).toBeCloseTo(0.25, 6);
  expect(jacks(0, 0.5)).toBe(0);
});

test("a knob the score drives refuses the page, and says so", async () => {
  const w = await worklet(`${PARAM_A}"0.3" -> v.level`);
  w.send({ set_param: { address: "v.level", value: 0.9 } });
  expect(w.last((m) => m.warning)?.warning).toBe("v.level: a line of the score drives this knob; delete the line to set it by hand");
  w.send({ set_param: { address: "v.gone", value: 0.9 } });
  expect(w.posted.filter((m) => m.warning).length, "a knob an edit took away is not news").toBe(1);
  expect(Math.max(...w.render(100)[0])).toBeCloseTo(0.3, 2);
});

test("a 440 Hz patch plays 440 Hz at the rate the pages ask for", async () => {
  const w = await worklet("process main { out = sine(440Hz) * 0.5 }\nmain -> out");
  const [x] = w.render(375);
  const asked = Number(/SAMPLE_RATE = (\d+);/.exec(readFileSync(path.join(STATIC, "engine-core.js"), "utf8"))?.[1]);
  expect(Math.abs(zeroCrossHz(x, asked) - 440)).toBeLessThan(0.01);
});

test("the meters report each voice and the master", async () => {
  const w = await worklet(example("songs/undertow.fugue"));
  w.render(400);
  const { tap } = w.last((p) => p.tap);
  const { manifest } = w.last((p) => p.ok);
  expect(tap.length).toBe(manifest.tap_len);
  // 66 posts of 6 blocks: the playhead is on the last block posted.
  expect(tap[0]).toBe(66 * 6 * 128);
  expect(tap[1]).toBeCloseTo(tap[0] / manifest.samples_per_cycle, 12);
  expect(tap[2]).toBeGreaterThan(0.01); // master peak
  for (const v of manifest.voices) expect(tap[v.slot], v.address).toBeGreaterThanOrEqual(0);
});

// The page's limiter (`fugue-limiter`), the last node before the speakers.
const CEILING = 0.89125097;

test("the limiter leaves a song under its ceiling bit for bit, 47 samples late", async () => {
  const w = await worklet(example("songs/undertow.fugue"));
  const [l, r] = w.render(3000);
  const lim = await limiter();
  const [yl, yr] = lim.run(l, r);
  expect(Array.from(yl.subarray(47))).toEqual(Array.from(l.subarray(0, -47)));
  expect(Array.from(yr.subarray(47))).toEqual(Array.from(r.subarray(0, -47)));
  expect(lim.posted).toEqual([]);
});

test("the limiter holds a loud song, and a crossfade of two, at its ceiling and says so", async () => {
  const loud = (hz: number) => `process main { out = sine(${hz}Hz) * 3.0 }\nmain -> out`;
  const w = await worklet(loud(220));
  const [a] = w.render(100);
  w.send({ hot_swap: loud(330) + "\nprocess more() { out = sine(110Hz) }\nmore -> out\n" });
  const [b] = w.render(100);
  w.send({ load: loud(440) });
  const [c] = w.render(100);
  const x = new Float32Array([...a, ...b, ...c]);
  const lim = await limiter();
  const [y] = lim.run(x, x);
  expect(Math.max(...x)).toBeGreaterThan(3);
  expect(Math.max(...y.map(Math.abs))).toBeLessThanOrEqual(CEILING);
  expect(lim.posted.length).toBe(300 / 6);
  expect(Math.max(...lim.posted.map((m) => m.limited))).toBeGreaterThan(20 * Math.log10(3 / CEILING));
  // The player's own meters are before the limiter.
  expect(w.last((m) => m.tap).tap[2]).toBeCloseTo(3, 2);
});

test("a limiter with nothing connected is silent, and one channel is both", async () => {
  const { proc } = await limiter();
  const out = [new Float32Array(128).fill(9), new Float32Array(128).fill(9)];
  proc.process([[]], [out]);
  expect(out.map((x) => Math.max(...x.map(Math.abs)))).toEqual([0, 0]);
  proc.process([[new Float32Array(128).fill(0.5)]], [out]);
  expect(out.map((x) => x[127])).toEqual([0.5, 0.5]);
});
