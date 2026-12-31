// A MIDI device played through the page as it ships: each message sounds a fixed time after its stamp,
// and does what MIDI says. The device is a stand-in for `navigator.requestMIDIAccess`; what is
// measured is the sound that leaves the page's worklet, sample by sample, by a recorder beside it.
//
// The limits are for a player: a key sounds a steady time after it is struck, and as loud and as much
// in tune as it was meant. The stream of keys and the stop each have a twin of the page that breaks
// their limit. With MIDI_TIMING naming a file, what is measured is appended to it, a line of JSON each.

import { test, expect, Page } from "@playwright/test";
import { appendFileSync, readFileSync } from "node:fs";
import { EXAMPLES, worklet, zeroCrossHz } from "./worklet-harness";

// Where a limit says "measured", that is what 20 runs of the test gave on one machine (Apple silicon, macOS, headless Chromium 148,
// other work running): it says how far the limit is, not why it is there.

const DELAY = 6; // ms: MIDI_DELAY in engine-core.js
const RATE = 48000;

test.skip(({ browserName }) => browserName !== "chromium", "the limits are for Chromium's clocks");

const figures = (what: Record<string, unknown>) => {
  if (process.env.MIDI_TIMING) appendFileSync(process.env.MIDI_TIMING, JSON.stringify(what) + "\n");
};
const db = (x: number) => 20 * Math.log10(x);
const cents = (f: number, ref: number) => 1200 * Math.log2(f / ref);

// What each voice is told and nothing else: its strength while its key is down.
const GATE = "process v(note, gate, vel) voices 4 { out = gate * vel }\nv -> out\n";
const TONE = "process v(note, gate) { out = sine(note) * gate * 0.5 }\nv -> out\n";
const KNOBS = `process v(gate) {
    cut = param.log(100Hz, 10kHz) 2kHz
    amp = param.lin(0, 1) 0.5
    out = sine(cut) * amp * gate
}
v -> out
"0.5" -> v.amp
`;
const LEVEL = "process v(gate) {\n    k = param.lin(0, 1) 0.5\n    out = gate * k\n}\nv -> out\n";

// The page playing `source` with `armed` armed, its pattern off, and the recorder on. The known-bad twins:
// with "no times" every message is played as it arrives, and with "keeps" the page does not look
// whether the audio stood still, but goes on with the highest reading of 2 to 4 seconds.
async function open(page: Page, source: string, twin?: "no times" | "keeps", armed = "v") {
  if (twin === "keeps") await page.route("**/engine-core.js", async (route) => {
    const body = await (await route.fetch()).text(), looks = "read - heard > 2";
    expect(body.split(looks).length, "what the twin leaves out").toBe(2);
    await route.fulfill({ contentType: "text/javascript", body: body.replace(looks, "false") });
  });
  await page.addInitScript((ignoreTimes) => {
    const w = window as any;
    w.t = { input: { onmidimessage: null }, acks: [], late: 0, clock: [], peaks: [] };
    (navigator as any).requestMIDIAccess = async () => ({ inputs: new Map([["one", w.t.input]]), outputs: new Map(), onstatechange: null });
    // `bytes` from the device, that came at `stamp`.
    w.t.send = (bytes: number[], stamp = performance.now()) => { w.t.input.onmidimessage({ data: new Uint8Array(bytes), timeStamp: stamp }); return stamp; };
    // The stamp of a message that comes now: up to 2 ms ago, and 6 ms after the one before or more. The page has it then with 4 ms
    // left to play it, however long this thread was held up, and no key is so short that it does not sound.
    let last = 0;
    w.t.came = () => (last = Math.max(performance.now() - 2 * Math.random(), last + 6));
    const Node = window.AudioWorkletNode;
    w.AudioWorkletNode = class extends Node {
      constructor(c: any, name: string, o: any) {
        super(c, name, o);
        if (name !== "fugue-processor") return;
        w.t.node = this;
        this.port.addEventListener("message", ({ data }: MessageEvent) => {
          if (data.ok) {
            w.t.acks.push(data.ok);
            w.t.voices = JSON.parse(new TextDecoder().decode(data.manifest)).voices;
          }
          if (data.tap) {
            w.t.late = data.late;
            // The most each strip's meter has shown since `peaks` was emptied.
            w.t.voices.forEach((v: any, i: number) => { w.t.peaks[i] = Math.max(w.t.peaks[i] ?? 0, data.tap[v.slot]); });
          }
        });
        const post = this.port.postMessage.bind(this.port);
        if (ignoreTimes) this.port.postMessage = (m: any, x: any) => post(m.midi ? { ...m, at: 0 } : m, x);
      }
    };
  }, twin === "no times");
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content");
  await page.waitForTimeout(800);
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(source);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 30_000 }); // the machine's output can take over 10 s to begin
  const arm = armButton(page, armed);
  await arm.click();
  await arm.click();
  await expect(arm).toHaveClass(/\bonly\b/);
  await page.waitForFunction(() => !!(window as any).t.input.onmidimessage);
  await page.evaluate(async () => {
    const t = (window as any).t, ctx = t.node.context;
    const code = `registerProcessor("recorder", class extends AudioWorkletProcessor {
      constructor() { super(); this.block = new Float32Array(8192); this.n = 0; }
      process([[x]]) {
        // For one block in tens of thousands \`currentFrame\` is that of the block before, and then right again.
        if (this.n === 0) this.from = Math.max(currentFrame, (this.from ?? -Infinity) + 8192);
        if (x) this.block.set(x, this.n); else this.block.fill(0, this.n, this.n + 128);
        this.n += 128;
        if (this.n === 8192) { this.port.postMessage([this.from, this.block]); this.n = 0; }
        return true;
      } })`;
    await ctx.audioWorklet.addModule(URL.createObjectURL(new Blob([code], { type: "text/javascript" })));
    const recorder = new AudioWorkletNode(ctx, "recorder");
    recorder.port.onmessage = (e: MessageEvent) => t.sound.push(e.data);
    t.sound = [];
    t.node.connect(recorder).connect(ctx.destination);
    // The render clock against performance.now(), read all along: what the stamps are held to is worked
    // out from this afterwards, not by the page's own code.
    setInterval(() => { const at = ctx.currentTime * 1000; const now = performance.now(); t.clock.push([now, at - now]); }, 3);
  });
  await page.waitForTimeout(4500); // the page's own reading of the clock has settled
  // From here on: the recorder can miss two blocks as it is plugged in. Of the clock the last second is kept: a hole of
  // 400 ms as the audio began bent the line through all of it, and a key 0.1 ms off read as 25.
  await page.evaluate(() => { const { sound, clock } = (window as any).t; sound.length = 0; clock.splice(0, clock.findIndex(([t]: [number, number]) => t > performance.now() - 1000)); });
}

const armButton = (page: Page, name: string) => page.locator(".channel-strip", { has: page.locator(".label .key", { hasText: new RegExp(`^${name}$`) }) }).locator(".arm");
const send = (page: Page, ...bytes: number[]) => page.evaluate((b) => (window as any).t.send(b) as number, bytes);
const wait = (page: Page, ms: number) => page.waitForTimeout(ms);
const text = (page: Page) => page.locator(".cm-content").evaluate((el) => [...el.querySelectorAll(".cm-line")].map((l) => l.textContent).join("\n"));
const angle = (page: Page, address: string) => page.locator(`.cm-param-knob[title^="${address} "] .ind`)
  .evaluate((el) => +/rotate\((.*)deg\)/.exec((el as HTMLElement).style.transform)![1]);

type Reading = [number, number]; // performance.now(), and how far `currentTime` was ahead of it, in ms
// Where the audio stood still: from when, and how much sound the clock lost by it. `currentTime` moves by batches,
// so a reading is up to 5.3 ms short, and the most of 400 ms is not. That falls by what was lost and stays there. In 152
// recordings this found every hole that `getOutputTimestamp` shows, of 14 to 850 ms, and one more, which a recording ended
// in; at 1 ms the noise of a page that is busy came too.
type Stop = { at: number; by: number };
function stops(clock: Reading[]): Stop[] {
  const out: Stop[] = [], within = (from: number, to: number) => clock.filter(([t]) => t > from && t <= to).map(([, d]) => d);
  let before: number | null = null; // the most before the hole that `t` is in
  for (const [t] of clock) {
    const a = within(t - 400, t), b = within(t, t + 400);
    if (a.length < 40 || b.length < 40) continue; // the page was held up, or here it begins or ends
    const next = Math.max(...b), lost = (before ?? Math.max(...a)) - next;
    if (before === null && lost > 3) out.push({ at: t, by: lost }), before = lost + next;
    else if (before !== null && Math.max(...a) - next <= 3) before = null;
    else if (before !== null) out.at(-1)!.by = Math.max(out.at(-1)!.by, lost);
  }
  return out;
}

// The audio of this machine stood still when no test held it: what was measured says nothing of the page.
class StoodStill extends Error {}
// A test of what is `recorded`. Where the audio stood still by itself, all of it is measured again on a fresh page, twice
// at most, and then the test is skipped: what was not played cannot be in time, and it is the machine that did
// not play it. Only that is done again: an assertion that fails fails at once.
function measured(title: string, body: (page: Page) => Promise<void>) {
  test(title, async ({ context }) => {
    test.setTimeout(240_000);
    for (let k = 1; ; k++) {
      const page = await context.newPage();
      try {
        return await body(page);
      } catch (e) {
        if (!(e instanceof StoodStill)) throw e;
        figures({ stood: `${title}: ${e.message}` });
        console.log(`measurement ${k}: ${e.message}`);
        test.skip(k === 3, e.message);
      }
      await page.close();
    }
  });
}

// Wait until the recorder has the sound of `stamp`, whatever the machine is doing.
const recordedTo = (page: Page, stamp: number) => page.waitForFunction((stamp) => {
  const { sound, clock } = (window as any).t, ahead = Math.max(...clock.slice(-300).map(([, d]: Reading) => d));
  return sound.length > 0 && sound.at(-1)[0] + 8192 > (stamp + ahead) * 48;
}, stamp);

type Sound = { x: Float32Array; ms: (i: number) => number; at: (stamp: number) => number; stood: Stop[] };
// All that was recorded. `ms(i)` is when sample `i` was rendered, on the clock of the stamps, and `at` the sample of a
// stamp: from a straight line through the highest readings of each half second. Where the audio stood still, one line
// ends and another begins. If it did so by itself it is StoodStill, but in the test of the stops, which holds it `held` times:
// a stop of the machine's own is one more there.
async function recorded(page: Page, held = 0): Promise<Sound> {
  await wait(page, 400);
  const { sound, clock } = await page.evaluate(() => {
    const { sound, clock } = (window as any).t;
    const bytes = new Uint8Array(sound.length * 32768);
    sound.forEach(([, x]: [number, Float32Array], i: number) => bytes.set(new Uint8Array(x.buffer, x.byteOffset, 32768), i * 32768));
    let b = "";
    for (let i = 0; i < bytes.length; i += 32768) b += String.fromCharCode(...bytes.subarray(i, i + 32768));
    return { sound: { from: sound.map((s: any) => s[0]) as number[], x: btoa(b) }, clock: clock as Reading[] };
  });
  const raw = Buffer.from(sound.x, "base64");
  const x = new Float32Array(raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.length));
  sound.from.forEach((f, i) => expect(f, "the recording has no gap").toBe(sound.from[0] + i * 8192));
  const all = stops(clock), rendered = clock.findIndex(([t, d]) => (t + d) * 48 >= sound.from[0]);
  const stood = all.filter(({ at }) => at >= clock[rendered][0]);
  if (held ? stood.length < held : stood.length > 0) {
    const said = stood.map(({ at, by }) => `${by.toFixed(1)} ms at ${((at - clock[rendered][0]) / 1000).toFixed(1)} s`).join(", ") || "never";
    if (held) throw new StoodStill(`it was held ${held} times, and stood still for ${said}`);
    throw new StoodStill(`the audio of this machine stood still by itself: ${said}`);
  }
  const lines = [{ at: -Infinity, by: 0 }, ...all].map(({ at, by }, k) => {
    const from = at + by, to = all[k]?.at ?? Infinity, tops = new Map<number, Reading>();
    for (const [t, d] of clock) if (t >= from && t < to) { const k = Math.floor(t / 500); if (d > (tops.get(k)?.[1] ?? -Infinity)) tops.set(k, [t, d]); }
    // The first and the last half second are not whole.
    const p = tops.size > 2 ? [...tops.values()].slice(1, -1) : [...tops.values()], n = p.length;
    const mt = p.reduce((s, [t]) => s + t, 0) / n, md = p.reduce((s, [, d]) => s + d, 0) / n;
    // Over less than 3 s the slope would be that of the noise: the two clocks part by less than 0.1 ms in that.
    const slope = n < 6 ? 0 : p.reduce((s, [t, d]) => s + (t - mt) * (d - md), 0) / p.reduce((s, [t]) => s + (t - mt) ** 2, 0);
    return { from, md, ahead: (t: number) => md + slope * (t - mt) };
  });
  const line = (t: number) => lines.findLast(({ from }) => t >= from) ?? lines[0];
  return {
    x, stood,
    ms: (i) => {
      const at = (sound.from[0] + i) / 48, { md, ahead } = lines.findLast(({ from, md }) => at - md >= from - 1) ?? lines[0];
      return at - ahead(at - md);
    },
    at: (stamp) => Math.round((stamp + line(stamp).ahead(stamp)) * 48 - sound.from[0]),
  };
}
// Where the sound first is `level` or more, from sample `i` on; and where it is under it.
const rises = (x: Float32Array, i: number, level: number) => { while (i < x.length && !(x[i] >= level)) i++; return i; };
const falls = (x: Float32Array, i: number, level: number) => { while (i < x.length && !(x[i] < level)) i++; return i; };

// 200 keys, one at a time, at random times that another thread keeps: where each starts, in ms after its stamp, which is
// made as the message comes (`came`).
async function stream(page: Page, twin: boolean) {
  await open(page, GATE, twin ? "no times" : undefined);
  const stamps = await page.evaluate(async () => {
    const t = (window as any).t, downs: number[] = [];
    // Down 6 to 26 ms and up 6 to 46: about 25 keys a second.
    const device = new Worker(URL.createObjectURL(new Blob([`let n = 0; (function next() {
      postMessage(0);
      if (++n < 400) setTimeout(next, 6 + Math.random() * (n % 2 ? 20 : 40));
    })()`], { type: "text/javascript" })));
    let n = 0;
    await new Promise<void>((done) => {
      device.onmessage = () => {
        const down = n++ % 2 === 0, stamp = t.came();
        t.send([down ? 0x90 : 0x80, 60, 127], stamp);
        if (down) downs.push(stamp);
        if (n === 400) done();
      };
    });
    return downs;
  });
  const { x, ms } = await recorded(page);
  const after: number[] = [];
  let i = 0;
  for (const stamp of stamps) { i = rises(x, i, 0.5); after.push(ms(i) - stamp); i = falls(x, i, 0.5); }
  expect(rises(x, i, 0.5), "a key for each stamp, and no more").toBe(x.length);
  const mean = after.reduce((s, v) => s + v, 0) / after.length;
  const sd = Math.sqrt(after.reduce((s, v) => s + (v - mean) ** 2, 0) / after.length);
  const worst = Math.max(...after.map((v) => Math.abs(v - mean)));
  const late = await page.evaluate(() => (window as any).t.late as number);
  figures({ [twin ? "twin" : "stream"]: { mean, sd, worst, late, stamps: stamps.map((s) => s - stamps[0]), after } });
  return { mean, sd, worst, late };
}

measured("200 keys at random times each start 6 ms after their stamp", async (page) => {
  const { mean, sd, worst, late } = await stream(page, false);
  const said = `mean ${mean.toFixed(3)} ms, sd ${sd.toFixed(3)}, worst ${worst.toFixed(3)}, late ${late}`;
  console.log(said);
  // Measured: a mean of 5.98 to 6.15 ms, a deviation of 0.014 to 0.041, the worst key 0.04 to 0.11 off the mean, none late.
  expect(Math.abs(mean - DELAY), said).toBeLessThanOrEqual(1);
  expect(sd, said).toBeLessThanOrEqual(0.3);
  expect(worst, said).toBeLessThanOrEqual(1);
  expect(late, said).toBe(0);
});

measured("the known-bad twin, which plays each key as it arrives, limps", async (page) => {
  const { mean, sd, worst } = await stream(page, true);
  const said = `mean ${mean.toFixed(3)} ms, sd ${sd.toFixed(3)}, worst ${worst.toFixed(3)}`;
  console.log(said);
  expect(sd, said).toBeGreaterThan(0.3);
  expect(worst, said).toBeGreaterThan(1);
});

// Keys at random times over three stops of the sound: the browser's audio is a process of its own, and here it is
// held for 20, 40 and 200 ms. What is judged is the page's reading of the clock, so each key is stamped as it comes to the page:
// one that came after its time could not be in time, whatever the clock. Each key has a strength of its own, so that it is known by its level however late.
const HELD = [20, 40, 200];
async function stopped(page: Page, twin: boolean) {
  await open(page, "process v(note, gate, vel) { out = gate * vel }\nv -> out\n", twin ? "keeps" : undefined);
  const { processInfo } = await (await page.context().browser()!.newBrowserCDPSession()).send("SystemInfo.getProcessInfo");
  const audio = processInfo.find((p) => p.type === "audio.mojom.AudioService")!.id;
  const keys = page.evaluate(async () => {
    const t = (window as any).t, keys: [number, number][] = [];
    const device = new Worker(URL.createObjectURL(new Blob([`const from = performance.now(); let n = 0; (function next() {
      const now = performance.now(), over = n % 2 === 0 && now > from + 10000;
      postMessage(over);
      if (!over) setTimeout(next, 6 + Math.random() * (++n % 2 ? 20 : 40));
    })()`], { type: "text/javascript" })));
    let n = 0;
    await new Promise<void>((done) => {
      device.onmessage = (e) => {
        if (e.data) return done();
        const stamp = t.came(), k = n >> 1, down = n++ % 2 === 0, strength = 28 + (k % 100);
        t.send([down ? 0x90 : 0x80, 60 + (k % 4), strength], stamp);
        if (down) keys.push([stamp, strength]);
      };
    });
    return keys;
  });
  for (const ms of HELD) {
    await wait(page, 2200);
    process.kill(audio, "SIGSTOP");
    try { await new Promise((r) => setTimeout(r, ms)); } finally { process.kill(audio, "SIGCONT"); }
  }
  const struck = await keys;
  const { x, ms, stood } = await recorded(page, HELD.length);
  const heard: [number, number][] = []; // when each strike starts, and its strength
  for (let i = 1; i < x.length; i++) if (x[i] !== x[i - 1] && x[i] > 0) heard.push([ms(i), Math.round(127 * Math.sqrt(x[i]))]);
  // The nearest of its strength: the next one of the same is 3 seconds away. One that is not heard is a second off.
  const after = struck.map(([stamp, v]) => heard.reduce((best, [t, u]) => (u === v && Math.abs(t - stamp - 6) < Math.abs(best - 6) ? t - stamp : best), DELAY + 1000));
  const ends = stood.map(({ at, by }) => at + by);
  // For each key the last stop before it: how long after its end was it struck?
  const since = struck.map(([stamp]) => { const k = ends.findLastIndex((e) => stamp >= e); return k < 0 ? Infinity : stamp - ends[k]; });
  // Nor one between two stops of the machine's own that are half a second apart or less: the clock's line is drawn through half seconds.
  const between = struck.map(([stamp]) => (stood.find(({ at }) => at > stamp)?.at ?? Infinity) - (ends.findLast((e) => stamp >= e) ?? -Infinity));
  const judged = struck.map(([stamp], i) => since[i] >= 100 && between[i] > 500 && !stood.some(({ at, by }) => stamp > at - 20 && stamp < at + by));
  expect(judged.filter(Boolean).length, `keys judged of ${struck.length}`).toBeGreaterThan(100);
  const off = after.map((v) => Math.abs(v - DELAY));
  const worst = Math.max(...off.filter((_, i) => judged[i]));
  // How long after a stop the last key was that is more than 1 ms off.
  const back = Math.max(0, ...since.filter((s, i) => s < Infinity && off[i] > 1 && !stood.some(({ at, by }) => struck[i][0] > at - 20 && struck[i][0] < at + by)));
  figures({ [twin ? "stoppedTwin" : "stopped"]: { stood: stood.map(({ by }) => by), keys: judged.filter(Boolean).length, worst, back, stamps: struck.map(([s]) => s - struck[0][0]), after } });
  console.log(`stood still for ${stood.map(({ by }) => by.toFixed(1))} ms: ${judged.filter(Boolean).length} keys of ${struck.length} judged, worst ${worst.toFixed(3)} ms, the last off ${back.toFixed(0)} ms after a stop`);
  return worst;
}

measured("after the sound stood still the keys are in time again within 100 ms", async (page) => {
  // The page takes a step of its clock over 1 ms for a stop (docs/DESIGN.md §24, "On the page"), and lets a smaller one be.
  // Measured, the worst key of a run: 0.06 to 0.55 ms.
  expect(await stopped(page, false)).toBeLessThanOrEqual(1);
});

measured("the known-bad twin, which keeps its reading of the clock over a stop, is late", async (page) => {
  expect(await stopped(page, true)).toBeGreaterThan(1);
});

// The second key comes some 10 ms after the first, or later where the page is held up: each has its own stamp, as it comes, and
// the sound is held to those.
measured("two keys start as far apart as they were struck, and a key is as loud as it was struck", async (page) => {
  await open(page, GATE);
  const pairs = await page.evaluate(async () => {
    const t = (window as any).t, stamps: [number, number][] = [];
    const until = async (ms: number) => { while (performance.now() < ms) await new Promise((r) => setTimeout(r)); };
    for (let k = 0; k < 20; k++) {
      const first = t.send([0x90, 60, 127], t.came());
      await until(first + 10);
      const second = t.send([0x91, 64, 127], t.came()); // another channel is another player of the same process
      await until(second + 30);
      t.send([0x80, 60, 0]);
      t.send([0x81, 64, 0]);
      await until(second + 80 + 20 * Math.random());
      stamps.push([first, second]);
    }
    return stamps;
  });
  const levels: Record<number, number> = {};
  const struck: [number, number][] = [];
  for (const v of [127, 64, 1]) {
    struck.push([v, await send(page, 0x90, 60, v)]);
    await wait(page, 100);
    await send(page, 0x90, 60, 0); // which is an up
    await wait(page, 100);
  }
  const { x, at } = await recorded(page);
  const apart: number[] = [];
  let i = 0;
  for (const [one, other] of pairs) {
    const first = rises(x, i, 0.5), second = rises(x, first, 1.5);
    apart.push((second - first) / 48 - (other - one)); // against how far apart they were struck
    i = falls(x, second, 0.5);
  }
  for (const [v, stamp] of struck) levels[v] = x[at(stamp + 50)];
  const off = Math.max(...apart.map(Math.abs));
  const level = Object.fromEntries([127, 64, 1].map((v) => [v, db(levels[v]) - 2 * db(v / 127)]));
  figures({ pairs: { apart, off }, level });
  console.log(`pairs: ${off.toFixed(3)} ms off at worst; levels off by`, level);
  // 0.2 ms, to which the page's reading of the clock is right (docs/DESIGN.md §24, "On the page"), and one sample. Measured: 0.013 to 0.055.
  expect(off, `ms further apart than struck: ${apart}`).toBeLessThanOrEqual(0.221);
  // What an audible magnitude is held to against Faust (CLAUDE.md, principle 1). Measured: under 0.000001 dB.
  for (const v of [127, 64, 1]) expect(Math.abs(level[v]), `velocity ${v}, dB off`).toBeLessThanOrEqual(0.1);
});

measured("the wheel bends by 2 semitones, or by what the device says", async (page) => {
  await open(page, TONE);
  const from: [string, number, number][] = [];
  const hear = async (what: string, semitones: number) => { await wait(page, 100); from.push([what, semitones, await page.evaluate(() => performance.now())]); await wait(page, 600); };
  await send(page, 0x90, 69, 127);
  await hear("the middle", 0);
  await send(page, 0xe0, 127, 127);
  await hear("up", (2 * 8191) / 8192);
  for (const [number, value] of [[101, 0], [100, 0], [6, 12]]) await send(page, 0xb0, number, value);
  await hear("up, of 12", (12 * 8191) / 8192);
  await send(page, 0xe0, 0, 0);
  await hear("down, of 12", -12);
  const { x, at } = await recorded(page);
  const off = Object.fromEntries(from.map(([what, semitones, t]) =>
    [what, cents(zeroCrossHz(x.subarray(at(t), at(t + 500)), RATE), 440 * 2 ** (semitones / 12))]));
  figures({ bend: off });
  console.log("cents off:", off);
  // Measured: 0.0004 to 0.0042 cents.
  for (const [what, c] of Object.entries(off)) expect(Math.abs(c), what).toBeLessThanOrEqual(1);
});

measured("a controller turns the first knob, in the sound, in the text and on the page", async (page) => {
  await open(page, KNOBS);
  await send(page, 0x90, 60, 127);
  await wait(page, 200);
  const still = { angle: await angle(page, "v.amp"), text: (await text(page)).split("\n")[2] };
  await send(page, 0xb1, 0, 127); // a Midi Fighter Twister's push of the encoder: another channel, 127 and 0
  await send(page, 0xb1, 0, 0);
  await send(page, 0xb0, 0, 64); // a value between those is a knob's, and it has the first from now on
  const rows: { value: number; t: number; hz: number; written: number; digit: number; angle: number }[] = [];
  for (const value of [0, 64, 127]) {
    await send(page, 0xb0, 0, value);
    await wait(page, 150);
    const [, number] = /cut = param\.log\(100Hz, 10kHz\) (\S+)kHz/.exec(await text(page))!;
    rows.push({ value, t: await page.evaluate(() => performance.now()), hz: 100 * 100 ** (value / 127), written: +number * 1000, digit: 1000 * 10 ** -(number.split(".")[1]?.length ?? 0), angle: await angle(page, "v.cut") });
    await wait(page, 500);
  }
  await send(page, 0xb0, 1, 64); // the second knob, which the score drives
  await send(page, 0xb0, 1, 127);
  await wait(page, 200);
  const last = await page.evaluate(() => performance.now());
  await wait(page, 300);
  expect({ angle: await angle(page, "v.amp"), text: (await text(page)).split("\n")[2] }, "a knob the score drives").toEqual(still);
  const { x, at } = await recorded(page);
  const out = rows.map((r) => ({
    value: r.value,
    cents: cents(zeroCrossHz(x.subarray(at(r.t), at(r.t + 450)), RATE), r.hz),
    written: r.written, digits: Math.abs(r.written - r.hz) / r.digit,
    degrees: r.angle - (-135 + (270 * Math.log(r.written / 100)) / Math.log(100)), // it is drawn from the text
  }));
  const peak = Math.max(...x.subarray(at(last), at(last + 250)));
  figures({ knob: out, driven: peak });
  console.log(out, "the score's amp:", peak);
  for (const r of out) {
    // Measured: 0.0001 to 0.011 cents. The text is rounded to its last digit, and the knob is drawn to a tenth of a degree.
    expect(Math.abs(r.cents), `cents off at ${r.value}`).toBeLessThanOrEqual(1);
    expect(r.digits, `the text at ${r.value}, in its last digit`).toBeLessThanOrEqual(0.5 + 1e-6);
    expect(Math.abs(r.degrees), `the drawn knob at ${r.value}, degrees off`).toBeLessThanOrEqual(0.05 + 1e-6);
  }
  // It is at 10 kHz, the same 24 samples over and over, and they can all miss its peak: by 0.0043 at most. Measured: up to 0.0042.
  expect(Math.abs(peak - 0.5), "the score's knob in the sound").toBeLessThan(0.01);
});

measured("a key let go under the pedal sounds until the pedal lifts", async (page) => {
  await open(page, GATE);
  const down = await send(page, 0x90, 60, 127);
  await wait(page, 50);
  await send(page, 0xb0, 64, 127);
  await wait(page, 50);
  await send(page, 0x80, 60, 0);
  await wait(page, 400);
  const lift = await send(page, 0xb0, 64, 0);
  await wait(page, 200);
  const { x, ms } = await recorded(page);
  const start = rises(x, 0, 0.5), end = falls(x, start, 0.5);
  const pedal = { start: ms(start) - down, end: ms(end) - lift };
  figures({ pedal });
  console.log(pedal);
  // Measured: 0.004 to 0.17 ms off.
  expect(Math.abs(pedal.end - DELAY)).toBeLessThanOrEqual(1);
  expect(rises(x, end, 0.5), "and never again").toBe(x.length);
});

// What a device sent first is played first. The engine goes by time, and an up that went before its down would leave the key on.
measured("a key up stamped before its key down comes after it", async (page) => {
  await open(page, GATE);
  const stamp = await page.evaluate(() => {
    const t = (window as any).t, now = performance.now();
    t.send([0x90, 60, 127], now + 300);
    t.send([0x80, 60, 0], now);
    t.send([0x90, 64, 127], now + 400); // and what follows is played
    return now;
  });
  await wait(page, 700);
  await send(page, 0x80, 64, 0);
  await wait(page, 500);
  const { x, at } = await recorded(page);
  const early = x.subarray(at(stamp), at(stamp + 250)), stuck = x[at(stamp + 350)], next = x[at(stamp + 600)], end = x[at(stamp + 1100)];
  figures({ order: { stuck, next, end } });
  console.log({ stuck, next, end });
  expect(Math.max(...early), "nothing sounds before its time").toBe(0);
  expect(stuck, "50 ms after its time the key that was let go").toBe(0);
  expect(next, "the key after it").toBe(1);
  expect(end, "all keys up").toBe(0);
});

// A Launchkey Mini as it comes: keys on channel 1, pads on channel 10 from 36, knobs 21 to 28, buttons 104 to 109.
measured("a small keyboard plays a whole patch: its keys the synth, each pad a drum, each knob its own", async (page) => {
  // Its score is a rest in each line, so that what sounds is what is struck.
  const source = readFileSync(`${EXAMPLES}/synths/midi-controller.fugue`, "utf8").replace(/^"[^"]*"/gm, '"~"');
  await open(page, source, undefined, "keys");
  const voices = await page.evaluate(() => (window as any).t.voices.map((v: any) => v.address) as string[]);
  const peaks = async (ms: number) => {
    await page.evaluate(() => { (window as any).t.peaks = []; });
    await wait(page, ms);
    return page.evaluate(() => (window as any).t.peaks as number[]);
  };
  // What sounds while a key is down: the strip that is loudest, and how far under it the next one is.
  const strike = async (status: number, key: number) => {
    await send(page, status, key, 100);
    const now = await peaks(250), order = now.map((p, i) => [p, i]).sort((a, b) => b[0] - a[0]);
    await send(page, status - 0x10, key, 0);
    await expect.poll(async () => Math.max(...await peaks(100)), { timeout: 20_000 }).toBeLessThan(1e-6);
    return { name: voices[order[0][1]], peak: order[0][0], next: order[1][0] / order[0][0] };
  };
  const written = async () => (await text(page)).split("\n").map((l) => /^\s+(\w+)\s+= param\.(log|lin)\((\S+), (\S+)\)\s+(\S+)/.exec(l)).filter(Boolean).slice(0, 8)
    .map((m) => ({ name: m![1], log: m![2] === "log", lo: number(m![3]), hi: number(m![4]), at: number(m![5]), digit: digit(m![5]) }));
  const UNITS: Record<string, number> = { "": 1, Hz: 1, kHz: 1000, ms: 1e-3, s: 1 };
  const parts = (s: string) => /^([\d.]+)(\w*)$/.exec(s)!;
  const number = (s: string) => +parts(s)[1] * UNITS[parts(s)[2]];
  const digit = (s: string) => 10 ** -(parts(s)[1].split(".")[1]?.length ?? 0) * UNITS[parts(s)[2]];

  const before = await text(page);
  for (let n = 104; n < 110; n++) { await send(page, 0xb0, n, 127); await send(page, 0xb0, n, 0); }
  await wait(page, 300);
  const buttons = (await text(page)) === before;
  const struck = [];
  for (const key of [36, 37, 38, 39]) struck.push(await strike(0x99, key));
  struck.push(await strike(0x90, 60));
  const knobs = [];
  for (let i = 0; i < 8; i++) {
    const was = (await text(page)).split("\n");
    await send(page, 0xb0, 21 + i, 64);
    await send(page, 0xb0, 21 + i, 30 + 10 * i);
    await wait(page, 300);
    const now = (await text(page)).split("\n"), k = (await written())[i], t = (30 + 10 * i) / 127;
    const want = k.log ? k.lo * (k.hi / k.lo) ** t : k.lo + (k.hi - k.lo) * t;
    const changed = now.flatMap((l, n) => (l === was[n] ? [] : [l.trim().split(/\s/)[0]]));
    knobs.push({ name: k.name, changed, digits: Math.abs(k.at - want) / k.digit });
  }
  await recorded(page); // a knob's text comes with the sound, so this is SKIPPED too if that stood still
  figures({ launchkey: { buttons, struck, knobs } });
  console.log(struck, knobs);
  expect(buttons, "buttons turn nothing").toBe(true);
  expect(struck.map((s) => s.name)).toEqual(["kick", "snare", "hat", "clap", "keys"]);
  // Measured: a peak of 0.117 to 0.233, and the next strip under 1e-36 of it.
  for (const s of struck) { expect(s.peak, s.name).toBeGreaterThan(0.01); expect(s.next, `with ${s.name}`).toBeLessThan(1e-4); }
  expect(knobs.map((k) => k.name)).toEqual((await written()).map((k) => k.name));
  for (const k of knobs) { expect(k.changed).toEqual([k.name]); expect(k.digits, k.name).toBeLessThanOrEqual(0.5 + 1e-6); }
});

measured("after a pause the keys are in time again", async (page) => {
  await open(page, GATE);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("paused");
  await wait(page, 1500);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running");
  await wait(page, 500);
  await page.evaluate(() => { const { sound, clock } = (window as any).t; sound.length = clock.length = 0; });
  await wait(page, 500);
  const stamp = await send(page, 0x90, 60, 127);
  await wait(page, 2500);
  const { x, ms } = await recorded(page);
  const pause = ms(rises(x, 0, 0.5)) - stamp;
  figures({ pause });
  console.log("after a pause:", pause);
  // Measured: 0.004 to 0.21 ms off.
  expect(Math.abs(pause - DELAY)).toBeLessThanOrEqual(1);
});

test("a key lands on its sample though the browser tells the frame of the block before", async () => {
  const w = await worklet(LEVEL), block = (frame: number) => { (globalThis as any).currentFrame = frame; return w.render(1)[0]; };
  w.send({ arm: "v", midi_only: true });
  (globalThis as any).currentFrame = 0;
  w.send({ midi: [0xb0, 0, 127], at: 0 });
  for (let k = 0; k < 6; k++) block(k * 128);
  // As Chromium has it now and then: 640, 640, 896. So the key comes before frame 768 is rendered, and reads 640.
  w.send({ midi: [0x90, 60, 127], at: (768 + 100) / 48000 });
  const x = block(640);
  expect(x.findIndex((v) => v > 0), "the sample of the block that starts at 768").toBe(100);
});

test("a knob turned just before a swap is told of by its new number, and a key is no knob", async () => {
  (globalThis as any).currentFrame = 0;
  const w = await worklet(LEVEL);
  w.send({ arm: "v", midi_only: true });
  w.render(6);
  w.send({ midi: [0xb0, 0, 32], at: 0 });
  w.send({ hot_swap: "process a(gate) { k = param.lin(0, 1) 0.3\n out = gate * k }\na -> out\n" + LEVEL });
  w.render(1);
  w.send({ midi: [0x90, 60, 127], at: 0 });
  expect([...w.proc.turns.keys()], "what the next engine is played again").toEqual([0xb000]);
  w.posted.length = 0;
  w.render(6);
  expect(w.posted.filter((m) => m.turned).map((m) => m.turned)).toEqual([[[1, (32 * 129) / 16383]]]);
  expect(w.render(1)[0][127]).toBeCloseTo(32 / 127, 6);
});

test("the armed process is looked up by name between blocks, never while one is rendered", async () => {
  (globalThis as any).currentFrame = 0;
  const w = await worklet(LEVEL), { proc } = w;
  const Engine = proc.cur.engine.constructor.prototype, voice = Engine.voice, render = proc.render;
  const asked = { rendering: 0, between: 0 };
  let rendering = false;
  proc.render = function (...a: any[]) { rendering = true; try { return render.apply(this, a); } finally { rendering = false; } };
  Engine.voice = function (name: string) { asked[rendering ? "rendering" : "between"]++; return voice.call(this, name); };
  try {
    w.send({ arm: "v", midi_only: true });
    w.render(6);
    // The silent process before it moves `v` from place 0 to 1; then an edit that moves nothing, and back.
    const before = "process a(gate) { out = gate * 0.0 }\na -> out\n";
    for (const source of [before + LEVEL, before + LEVEL + "\n", LEVEL]) {
      w.send({ hot_swap: source });
      w.render(1);
      w.send({ midi: [0x90, 60, 127], at: 0 });
      expect(w.render(1)[0][127], "the key is heard").toBeGreaterThan(0);
      w.send({ midi: [0x80, 60, 0], at: 0 });
      expect(w.render(1)[0][127], "and let go").toBe(0);
    }
  } finally {
    Engine.voice = voice;
  }
  expect(asked.between, "the probe sees the lookups").toBeGreaterThan(0);
  expect(asked.rendering).toBe(0);
});

// The editor's text but for its last character, so that it is an edit and not another piece.
async function edit(page: Page, source: string) {
  const { length } = await page.evaluate(() => (window as any).t.acks);
  await page.click(".cm-content");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Shift+ArrowLeft");
  await page.keyboard.insertText(source.trimEnd());
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect.poll(() => page.evaluate(() => (window as any).t.acks.length)).toBe(length + 1);
  expect((await page.evaluate(() => (window as any).t.acks)).at(-1)).toBe("swapped");
}

measured("an edit under a held key lets it sound, and the controller stays on its knob", async (page) => {
  await open(page, LEVEL);
  const now = () => page.evaluate(() => performance.now());
  const held = await send(page, 0x90, 60, 127);
  await wait(page, 300);
  // Another process first, with a knob: `v` is the second now, and `v.k` the second knob. What is read of the time
  // before it is recorded first: a quick swap is there within 50 ms.
  const before = await now();
  await recordedTo(page, before + 50);
  const FIRST = "process a(gate) {\n    k = param.lin(0, 1) 0.3\n    out = gate * k\n}\na -> out\n";
  await edit(page, FIRST + LEVEL);
  await wait(page, 300);
  const after = await now();
  await send(page, 0xb0, 0, 32);
  await wait(page, 200);
  const turned = await now(), turnedText = await text(page);
  await wait(page, 100);
  // The text has a new number, so the build starts `v.k` from that; the controller moves on in the
  // same turn of the page, when the text has been sent.
  await page.evaluate(() => {
    (document.activeElement as HTMLElement).blur();
    dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true }));
    (window as any).t.send([0xb0, 0, 96]);
  });
  await expect.poll(() => page.evaluate(() => (window as any).t.acks.length)).toBe(3);
  await wait(page, 300);
  const during = await now(), duringText = await text(page);
  await wait(page, 100);
  await send(page, 0x80, 60, 0); // the hand lifts from a key that was struck two engines ago
  await wait(page, 100);
  const lifted = await now();
  await wait(page, 100);
  await send(page, 0x90, 60, 127);
  await wait(page, 100);
  await edit(page, (FIRST + LEVEL).replaceAll("v", "w").replace("0.5", "0.76"));
  await wait(page, 300);
  const renamed = await now();
  await wait(page, 100);
  const armed = await page.locator(".channel-strip .arm.on").count();
  const { x, at } = await recorded(page);
  const level = (t: number) => x[at(t + 50)];
  const swap = {
    least: Math.min(...x.subarray(at(held + 100), at(after))), lifted: level(lifted), before: level(before),
    turned: level(turned), during: level(during), duringText: +/v\(gate\) \{\s+k = param\.lin\(0, 1\) (\S+)/.exec(duringText)![1], renamed: level(renamed), armed,
  };
  figures({ swap });
  console.log(swap);
  expect(turnedText).toMatch(/a\(gate\) \{\s+k = param\.lin\(0, 1\) 0\.3\s/);
  expect(turnedText).toMatch(/v\(gate\) \{\s+k = param\.lin\(0, 1\) 0\.25\s/);
  expect(swap.before).toBe(0.5);
  expect(swap.least, "the least the held key sounds over the swap").toBeGreaterThanOrEqual(0.5);
  expect(Math.abs(swap.turned - 32 / 127)).toBeLessThan(1e-6);
  expect(Math.abs(swap.during - 96 / 127), "what a controller did while the edit was built").toBeLessThan(1e-6);
  // Half of the last digit that the text has.
  expect(Math.abs(swap.duringText - 96 / 127)).toBeLessThanOrEqual(0.005);
  expect(swap.lifted, "a key let go after the swaps").toBe(0);
  expect(swap.renamed, "the key of a process that is gone").toBe(0);
  expect(armed, "and its arm").toBe(0);
});
