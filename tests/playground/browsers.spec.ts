// What the page stands on in each browser: the rate, the block, the memory, a
// swap that goes on, and a render that is the same bits everywhere. Each test
// prints what it measured. The page's ways out are elsewhere and run on all three
// too: another rate, a patch over the limit, an engine that stops (audio.spec.ts).
//
// These are Playwright's builds, on this machine's output. WebKit is not Safari:
// what a real device at 44.1 kHz does, iOS, its silent switch and its memory
// limits are not measured here.

import { test, expect, Page } from "@playwright/test";
import { copyFileSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import * as os from "node:os";
import * as path from "node:path";
import { pathToFileURL } from "node:url";
import { slow, openSong } from "./browser";
import { STATIC, example, heavy } from "./worklet-harness";

const says = (what: string) => console.log(`[${test.info().project.name}] ${what}`);

// A page where a click has let audio start.
async function open(page: Page) {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content");
  await page.click("#wordmark");
}

// A node that posts what it is given, every block of it.
const TAP = `registerProcessor("tap", class extends AudioWorkletProcessor {
  process([input]) { this.port.postMessage({ at: currentFrame, rate: sampleRate, x: input[0]?.slice() }); return true; }
});`;

// How many blocks are not there, by the frame each says it starts at. Now and then Chromium says that of the block
// before, and is right again at the next (`clock()` in processor.js): nothing is missing then.
function missed(at: number[]): number {
  let n = 0;
  for (let i = 1, due = at[0] + 128; i < at.length; i++, due += 128) {
    if (at[i] === due || at[i] === due - 128) continue;
    n += Math.abs(at[i] - due) / 128;
    due = at[i];
  }
  return n;
}

for (const rate of [48000, 44100]) {
  test(`a context asked for ${rate} Hz runs at it, in blocks of 128`, async ({ page }) => {
    await open(page);
    const got = await page.evaluate(async ([rate, tap]) => {
      const device = new AudioContext(), ctx = new AudioContext({ sampleRate: rate as number });
      await ctx.resume();
      await ctx.audioWorklet.addModule(URL.createObjectURL(new Blob([tap as string], { type: "text/javascript" })));
      const osc = ctx.createOscillator(), node = new AudioWorkletNode(ctx, "tap");
      osc.connect(node).connect(ctx.destination);
      osc.start();
      const seen: any[] = [];
      node.port.onmessage = (e) => { if (e.data.x) seen.push(e.data); };
      await new Promise((r) => setTimeout(r, 500));
      const [c, t] = [ctx.currentTime, performance.now()];
      await new Promise((r) => setTimeout(r, 2000));
      const pace = (ctx.currentTime - c) / ((performance.now() - t) / 1000);
      seen.splice(0, 40); // while a context starts, WebKit may skip a block or two
      const out = {
        rate: ctx.sampleRate, inside: seen[0]?.rate, device: device.sampleRate, pace,
        blocks: [...new Set(seen.map((s) => s.x.length))],
        at: seen.map((s) => s.at),
      };
      await Promise.all([ctx.close(), device.close()]);
      return out;
    }, [rate, TAP]);
    const { at, ...said } = got;
    says(`asked ${rate}: ${JSON.stringify(said)}`);
    expect([got.rate, got.inside, got.blocks, missed(at)]).toEqual([rate, rate, [128], 0]);
    // The browser resamples: a second of sound still lasts a second.
    expect(Math.abs(got.pace - 1)).toBeLessThan(0.05);
  });
}

// An edit of the level alone: the tone goes on in the same phase, and no block is lost or repeated. What is waited on is sound,
// counted in blocks as they come out of the engine: enough of it before the edit, the engine's answer, and
// enough after. How long that takes is the machine's affair.
test("the page's engine runs at 48 kHz, and an edit goes on from where the sound is", async ({ page }) => {
  await open(page);
  const got = await page.evaluate(async (tap) => {
    const { EngineCore } = await import("/engine-core.js" as string);
    const core = new EngineCore();
    const seen: any[] = [];
    let swapped = false;
    core.onReady = (ack: any) => { swapped ||= ack.ok === "swapped"; };
    const until = async (what: string, done: () => boolean) => {
      const end = performance.now() + 25_000;
      while (!done()) {
        if (performance.now() > end) throw new Error(`waited 25 s for ${what}; ${seen.length} blocks came`);
        await new Promise((r) => setTimeout(r, 10));
      }
    };
    await core.start("process main { out = sine(220Hz) * 0.3 }\nmain -> out");
    await core.audioCtx.audioWorklet.addModule(URL.createObjectURL(new Blob([tap], { type: "text/javascript" })));
    const node = new AudioWorkletNode(core.audioCtx, "tap");
    node.port.onmessage = (e) => { if (e.data.x) seen.push(e.data); };
    core.masterGainNode.connect(node).connect(core.audioCtx.destination);
    // 40 are thrown away below, and the two windows before the edit end 131.25 blocks on.
    await until("the sound before the edit", () => seen.length >= 40 + 132);
    core.hotSwap("process main { out = sine(220Hz) * 0.2 }\nmain -> out");
    await until("the engine's answer to the edit", () => swapped);
    // The answer may overtake blocks that were sent before it: more than the last window needs.
    const then = seen.length;
    await until("the sound after the edit", () => seen.length >= then + 100);
    const rate = core.audioCtx.sampleRate;
    await core.stop();
    seen.splice(0, 40); // as above
    return { rate, at: seen.map((s) => s.at), x: seen.flatMap((s) => [...s.x]) };
  }, TAP);
  // Level and phase of 220 Hz in 2,400 samples (eleven cycles) from `at`.
  const tone = (at: number) => {
    let re = 0, im = 0;
    for (let i = at; i < at + 2400; i++) {
      const w = (2 * Math.PI * 220 * i) / 48000;
      re += (got.x[i] * Math.sin(w)) / 1200;
      im += (got.x[i] * Math.cos(w)) / 1200;
    }
    return { level: Math.hypot(re, im), phase: Math.atan2(im, re) };
  };
  // The oscillator is a few parts in a million off 220 Hz, in f32: so the phase after is held to the
  // line through two before, in the first window that is all of the new level.
  const early = tone(0), before = tone(14400), end = got.x.length - 2400;
  let edited = 16800;
  while (edited < end && Math.abs(tone(edited).level - 0.2) >= 0.0005) edited += 128;
  const after = tone(edited);
  const due = before.phase + (Math.asin(Math.sin(before.phase - early.phase)) * (edited - 14400)) / 14400;
  let step = 0;
  for (let i = 1; i < got.x.length; i++) step = Math.max(step, Math.abs(got.x[i] - got.x[i - 1]));
  says(`level ${before.level.toFixed(4)} → ${after.level.toFixed(4)}, phase ${after.phase.toFixed(4)} where ${due.toFixed(4)} is due, largest step ${step.toFixed(4)}`);
  expect([got.rate, missed(got.at)]).toEqual([48000, 0]);
  expect(before.level).toBeCloseTo(0.3, 3);
  expect(after.level).toBeCloseTo(0.2, 3);
  expect(tone(end).level, "and stays there").toBeCloseTo(0.2, 3);
  expect(Math.abs(Math.sin((after.phase - due) / 2)), "the phase goes on").toBeLessThan(0.001);
  // The steepest a 220 Hz sine at 0.3 gets is 0.00864 a sample.
  expect(step, "and no sample jumps").toBeLessThan(0.0095);
});

// The songs with the most to differ in: the fitted drums' noise bands, and long
// reverbs. Node's render is V8's, so Chromium's.
test("a WAV bounce is the same file in every browser", async ({ page }) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "fugue-bounce-"));
  writeFileSync(path.join(dir, "package.json"), '{"type":"module"}');
  for (const f of ["bounce.js", "fugue_wasm.js"]) copyFileSync(path.join(STATIC, f), path.join(dir, f));
  const { renderWav } = await import(pathToFileURL(path.join(dir, "bounce.js")).href);
  const wasm = await import(pathToFileURL(path.join(dir, "fugue_wasm.js")).href);
  const { memory } = await wasm.default({ module_or_path: readFileSync(path.join(STATIC, "fugue_wasm_bg.wasm")) });
  await page.addInitScript(() => {
    const make = URL.createObjectURL.bind(URL);
    (window as any).__wavs = [];
    URL.createObjectURL = (b: any) => { if (b.type === "audio/wav") (window as any).__wavs.push(b); return make(b); };
  });
  await page.goto("/index.html", { waitUntil: "networkidle" });
  for (const [k, song] of ["songs/batteries", "songs/stillwater"].entries()) {
    const engine = new wasm.Engine(example(`${song}.fugue`));
    const frames = Math.round(JSON.parse(engine.manifest()).samples_per_cycle);
    const node = await renderWav(engine, new wasm.Limiter(), memory, { frames, gain: 1, rate: 48000, pause: () => {} });
    const samples = new Int16Array(node.buffer ?? node, (node.byteOffset ?? 0) + 44);
    expect(samples.reduce((a: number, v: number) => Math.max(a, Math.abs(v)), 0), `${song} sounds: over -40 dB, of 32767`).toBeGreaterThan(328);
    const want = createHash("sha256").update(Buffer.from(node)).digest("hex");
    await openSong(page, `${path.basename(song)}.fugue`);
    await page.click("#rec");
    await page.click('[data-bars="1"]');
    await page.waitForFunction((k) => (window as any).__wavs.length > k, k, { timeout: 20_000 * slow() });
    const got = await page.evaluate(async (k) => {
      const hash = await crypto.subtle.digest("SHA-256", await (window as any).__wavs[k].arrayBuffer());
      return [...new Uint8Array(hash)].map((b) => b.toString(16).padStart(2, "0")).join("");
    }, k);
    says(`${song}, one bar, ${node.byteLength} bytes: sha256 ${got}`);
    expect(got, song).toBe(want);
  }
});

test("a patch near the limit gets its memory, and plays", async ({ page }) => {
  await open(page);
  const got = await page.evaluate(async (source) => {
    const { EngineCore } = await import("/engine-core.js" as string);
    const errors: string[] = [], core = new EngineCore({ onError: (m: string) => errors.push(m), onFatal: (m: string) => errors.push(m) });
    await core.start(source);
    await new Promise((r) => setTimeout(r, 1000));
    const x = new Float32Array(2048);
    core.analyser.getFloatTimeDomainData(x);
    await core.stop();
    return { errors, peak: Math.max(...x) };
  }, heavy(240));
  says(`240 MB of delay lines: ${JSON.stringify(got)}`);
  expect(got.errors).toEqual([]);
  expect(got.peak).toBeCloseTo(0.5, 1);
});
