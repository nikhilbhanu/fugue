// What the Playground does when it is started, stopped or switched at an awkward moment: while the engine
// loads, while the browser asks for the microphone, with a text that does not compile, after the engine
// has stopped for good. A stand-in holds back what the page waits for, until the test lets it go.

import { test, expect, Page } from "@playwright/test";
import { openSong } from "./browser";

type Hold = { worklet?: boolean; mic?: boolean };

// The page with the engine's answers, taps and contexts in `__p`. Held back, if asked for: the worklet's module, until
// `__p.load()`, and the microphone, until `__p.answer()` or `__p.refuse()`. While `__p.holding` is set
// the engine's answers to builds wait for `__p.release()`.
async function open(page: Page, hold: Hold = {}) {
  await page.addInitScript((hold) => {
    const p: any = (window as any).__p = { contexts: [], builds: [], tap: null, taps: 0, sent: [], tracks: [], asks: [], holding: false, held: [] };
    const AC = window.AudioContext;
    (window as any).AudioContext = class extends AC { constructor(o?: any) { super(o); p.contexts.push(this); } };
    const add = AudioWorklet.prototype.addModule, loaded = new Promise<void>((r) => { p.load = r; });
    AudioWorklet.prototype.addModule = async function (url: string, o?: any) {
      if (hold.worklet && String(url).endsWith("processor.js")) await loaded;
      return add.call(this, url, o);
    };
    const Node = window.AudioWorkletNode;
    (window as any).AudioWorkletNode = class extends Node {
      constructor(c: any, name: string, o: any) {
        super(c, name, o);
        if (name !== "fugue-processor") return;
        p.node = this;
        let page: ((e: MessageEvent) => void) | null = null;
        const hear = (e: MessageEvent) => {
          if (e.data.ok) { p.builds.push({ ok: e.data.ok, ...JSON.parse(new TextDecoder().decode(e.data.manifest)) }); p.tap = null; p.taps = 0; }
          if (e.data.tap) { p.tap = e.data.tap; p.taps++; }
          page?.(e);
        };
        const port = this.port, post = port.postMessage.bind(port);
        port.addEventListener("message", (e) => {
          if (p.holding && e.data.ok) p.held.push(() => hear(e)); else hear(e);
        });
        port.start();
        Object.defineProperty(port, "onmessage", { set: (f) => { page = f; } });
        port.postMessage = (m: any, ...rest: any[]) => { p.sent.push(m); return (post as any)(m, ...rest); };
      }
    };
    p.release = () => { p.holding = false; for (const go of p.held.splice(0)) go(); };
    MediaDevices.prototype.getUserMedia = async () => {
      const give = () => {
        const ctx = new AC(), tone = ctx.createOscillator(), out = ctx.createMediaStreamDestination();
        tone.connect(out);
        tone.start();
        p.tracks.push(...out.stream.getTracks());
        return out.stream;
      };
      if (!hold.mic) return give();
      return new Promise((yes, no) => p.asks.push({ answer: () => yes(give()), refuse: () => no(new DOMException("Permission denied", "NotAllowedError")) }));
    };
    p.answer = () => p.asks.shift().answer();
    p.refuse = () => p.asks.shift().refuse();
  }, hold);
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await expect(page.locator(".file-tab.active")).toBeVisible();
  await expect(page.locator("#boot-splash")).toBeHidden({ timeout: 15_000 });
}

const state = (page: Page) => page.locator("#engine-state");
const strip = (page: Page) => page.locator("#boot-error");
const does = (page: Page, what: string) => page.evaluate((what) => { (window as any).__p[what](); }, what);
const contexts = (page: Page) => page.evaluate(() => (window as any).__p.contexts.map((c: AudioContext) => c.state) as string[]);
const tracks = (page: Page) => page.evaluate(() => (window as any).__p.tracks.map((t: MediaStreamTrack) => t.readyState) as string[]);
const channel = (page: Page, name: string) => page.locator(".channel-strip", { has: page.locator(".label .key", { hasText: new RegExp(`^${name}$`) }) });
const running = (page: Page) => expect(state(page)).toHaveText("running", { timeout: 20_000 });

// The peak of process `name` in the engine that plays, from a tap 20 after its build: some 0.4 s of sound.
async function level(page: Page, name: string): Promise<number> {
  await page.evaluate(() => { (window as any).__p.taps = 0; });
  await page.waitForFunction(() => (window as any).__p.taps >= 20, undefined, { timeout: 20_000 });
  return page.evaluate((name) => {
    const { builds, tap } = (window as any).__p;
    return tap[builds.at(-1).voices.find((v: any) => v.address === name).slot];
  }, name);
}

// All of the text but for its last character is replaced, so that it is an edit and not another piece.
async function write(page: Page, text: string) {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Shift+ArrowLeft");
  await page.keyboard.insertText(text.trimEnd());
}
const swap = (page: Page) => page.keyboard.press("ControlOrMeta+Enter");
async function edit(page: Page, text: string) { await write(page, text); await swap(page); }

const TWO = "process low { out = sine(110Hz) * 0.2 }\nprocess high { out = sine(880Hz) * 0.2 }\nlow -> out\nhigh -> out\n";
const BROKEN = "process low { out = nonsense }\nlow -> out\n";

test("a mute is kept over a stop and a first text that does not compile", async ({ page }) => {
  await open(page);
  await write(page, TWO);
  await page.click("#play");
  await running(page);
  await channel(page, "low").locator(".mute").click();
  expect(await level(page, "low")).toBe(0);
  await edit(page, BROKEN);
  await expect(state(page)).toHaveText("error");
  await page.click("#stop");
  await page.click("#play");
  await expect(state(page)).toHaveText("error", { timeout: 20_000 });
  await edit(page, TWO);
  await running(page);
  await expect(channel(page, "low")).toHaveClass(/\bmuted\b/);
  expect(await level(page, "low"), "the strip says muted").toBe(0);
  expect(await level(page, "high"), "the other sounds").toBeGreaterThan(0.1);
});

test("Stop while the engine loads: nothing plays, and Play plays", async ({ page }) => {
  await open(page, { worklet: true });
  await write(page, TWO);
  await page.click("#play");
  await expect(state(page)).toHaveText("loading");
  await page.click("#stop");
  await does(page, "load");
  await expect.poll(() => contexts(page), { timeout: 20_000 }).toEqual(["closed"]);
  await expect(state(page)).toHaveText("idle");
  await page.click("#play");
  await running(page);
  expect(await contexts(page)).toEqual(["closed", "running"]);
});

test("Stop, an edit and Play while the engine loads: the edit plays", async ({ page }) => {
  await open(page, { worklet: true });
  await page.click("#play");
  await expect(state(page)).toHaveText("loading");
  await page.click("#stop");
  await expect(state(page)).toHaveText("idle");
  await write(page, TWO);
  await page.click("#play");
  await expect(state(page)).toHaveText("loading");
  await does(page, "load");
  await expect.poll(() => page.evaluate(() => (window as any).__p.builds.at(-1)?.voices.map((v: any) => v.address)), { timeout: 20_000 }).toEqual(["low", "high"]);
  await running(page);
  expect(await contexts(page)).toEqual(["running"]);
});

// By the scrim: a key would go to the lesson's own frame.
const closeLearn = (page: Page) => page.locator("#learn-overlay").click({ position: { x: 4, y: 4 } });

test("Learn opened while the engine loads: the song waits until it is closed", async ({ page }) => {
  await open(page, { worklet: true });
  await page.click("#play");
  await expect(state(page)).toHaveText("loading");
  await page.click("#learn-btn");
  await does(page, "load");
  await page.waitForFunction(() => (window as any).__p.builds.length > 0, undefined, { timeout: 20_000 });
  await expect.poll(() => contexts(page), "under the lesson").toEqual(["suspended"]);
  await expect(state(page)).toHaveText("paused");
  await closeLearn(page);
  await expect(page.locator("#learn-overlay")).toBeHidden();
  await running(page);
  expect(await contexts(page)).toEqual(["running"]);
});

const plug = (page: Page) => page.locator("#plug");
const isOn = (page: Page, on: boolean) => expect(plug(page)).toHaveAttribute("aria-pressed", String(on), { timeout: 20_000 });

test("Stop lets the microphone go, and the next press asks for it again", async ({ page }) => {
  await open(page);
  await openSong(page, "play-along.fugue");
  await plug(page).click();
  await isOn(page, true);
  await running(page);
  expect(await tracks(page)).toEqual(["live"]);
  await page.click("#stop");
  await expect(state(page)).toHaveText("idle");
  expect(await tracks(page)).toEqual(["ended"]);
  await isOn(page, false);
  await page.click("#play");
  await running(page);
  expect(await tracks(page), "Play alone opens nothing").toEqual(["ended"]);
  await plug(page).click();
  await isOn(page, true);
  expect(await tracks(page)).toEqual(["ended", "live"]);
});

// The prompt is up while the page moves on.
for (const [what, move] of [
  ["Stop", async (page: Page) => { await page.click("#stop"); }],
  ["another file", async (page: Page) => { await openSong(page, "undertow.fugue"); }],
  ["another file that takes an input too", async (page: Page) => {
    await openSong(page, "undertow.fugue");
    await openSong(page, "play-along.fugue");
    await expect(page.locator("#log-msg")).toHaveText("playing play-along.fugue", { timeout: 20_000 });
  }],
] as [string, (page: Page) => Promise<void>][]) {
  for (const how of ["answer", "refuse"]) test(`a microphone prompt that gets its ${how} after ${what} opens nothing`, async ({ page }) => {
    await open(page, { mic: true });
    await openSong(page, "play-along.fugue");
    await plug(page).click();
    await page.waitForFunction(() => (window as any).__p.asks.length === 1);
    await running(page);
    await move(page);
    await does(page, how);
    await page.waitForTimeout(300);
    expect(await tracks(page)).toEqual(how === "answer" ? ["ended"] : []);
    await isOn(page, false);
    await expect(strip(page)).toBeHidden();
  });
}

test("Stop while the engine loads and the browser asks for the microphone: neither stays open", async ({ page }) => {
  await open(page, { worklet: true, mic: true });
  await openSong(page, "play-along.fugue");
  await plug(page).click();
  await expect(state(page)).toHaveText("loading");
  await page.click("#stop");
  await does(page, "answer");
  await does(page, "load");
  await expect.poll(async () => (await contexts(page))[0], { timeout: 20_000 }).toBe("closed");
  expect(await tracks(page)).toEqual(["ended"]);
  await isOn(page, false);
});

test("an input that works takes away the message that there was none", async ({ page }) => {
  await open(page, { mic: true });
  await openSong(page, "play-along.fugue");
  await plug(page).click();
  await does(page, "refuse");
  await expect(page.locator("#boot-error-head")).toHaveText("no input", { timeout: 20_000 });
  await plug(page).click();
  await does(page, "answer");
  await isOn(page, true);
  await expect(strip(page)).toBeHidden();
});

test("the answer to an earlier edit does not hide that the last one fails", async ({ page }) => {
  await open(page);
  await write(page, TWO);
  await page.click("#play");
  await running(page);
  await page.evaluate(() => { (window as any).__p.holding = true; });
  await edit(page, TWO.replace("880Hz", "660Hz"));
  await page.waitForFunction(() => (window as any).__p.held.length === 1);
  await edit(page, BROKEN);
  await expect(state(page)).toHaveText("error");
  await does(page, "release");
  expect(await level(page, "high"), "the edit that compiled plays").toBeGreaterThan(0.1);
  await expect(state(page)).toHaveText("error");
  await expect(strip(page)).toBeVisible();
  await expect(page.locator("#update-btn"), "the text is not what plays").toHaveAttribute("aria-description", "the text has changed");
  await edit(page, TWO);
  await running(page);
  await expect(strip(page)).toBeHidden();
});

for (const [what, away, back] of [
  ["Pause and Play", (page: Page) => page.click("#play"), (page: Page) => page.click("#play")],
  ["Learn", (page: Page) => page.click("#learn-btn"), closeLearn],
] as [string, (page: Page) => Promise<void>, (page: Page) => Promise<void>][]) {
  test(`after a failed edit, ${what} leave the error shown`, async ({ page }) => {
    await open(page);
    await page.click("#play");
    await running(page);
    await edit(page, BROKEN);
    await expect(state(page)).toHaveText("error");
    await away(page);
    await expect.poll(() => contexts(page)).toEqual(["suspended"]);
    await back(page);
    await expect.poll(() => contexts(page)).toEqual(["running"]);
    await expect(page.locator("#play")).toHaveClass(/\bon\b/);
    await page.waitForTimeout(200);
    await expect(state(page)).toHaveText("error");
    await expect(strip(page)).toBeVisible();
    await edit(page, TWO);
    await running(page);
  });
}

test("after a first text that does not compile, Learn leaves the error shown", async ({ page }) => {
  await open(page);
  await write(page, BROKEN);
  await page.click("#play");
  await expect(state(page)).toHaveText("error", { timeout: 20_000 });
  await page.click("#learn-btn");
  await expect.poll(() => contexts(page)).toEqual(["suspended"]);
  await closeLearn(page);
  await expect.poll(() => contexts(page)).toEqual(["running"]);
  await expect(state(page)).toHaveText("error");
});

test("Play after Stop on a text that does not compile is silent and says why", async ({ page }) => {
  await open(page);
  await page.click("#play");
  await running(page);
  await edit(page, BROKEN);
  await expect(state(page)).toHaveText("error");
  await page.click("#stop");
  await expect(state(page)).toHaveText("idle");
  await page.click("#play");
  await expect(state(page)).toHaveText("error", { timeout: 20_000 });
  await expect(page.locator("#boot-error-head")).toHaveText("compile error");
  await expect(strip(page)).toBeVisible();
  await expect(page.locator("#play")).toHaveAttribute("title", "Play");
  expect(await contexts(page)).toEqual(["closed", "running"]);
  expect(await page.evaluate(() => (window as any).__p.builds.length), "nothing was built for it").toBe(1);
  // What leaves the worklet, over half a second.
  const peak = await page.evaluate(async () => {
    const { node } = (window as any).__p, ear = node.context.createAnalyser(), x = new Float32Array(ear.fftSize);
    node.connect(ear);
    let most = 0;
    for (const from = node.context.currentTime; node.context.currentTime < from + 0.5;) {
      await new Promise((r) => setTimeout(r, 20));
      ear.getFloatTimeDomainData(x);
      most = Math.max(most, ...x.map(Math.abs));
    }
    return most;
  });
  expect(peak).toBe(0);
});

// A file whose process and knob have the names of those in the file that plays.
const KNOB = (amp: string) => `process low {\n    amp = param.lin(0, 1) ${amp}\n    out = sine(110Hz) * amp\n}\nlow -> out\n`;
const knob = (page: Page) => page.locator('.cm-param-knob[title^="low.amp"]');
const drag = async (page: Page, by: number) => {
  const box = (await knob(page).boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2 + by, { steps: 4 });
  await page.mouse.up();
};
// The page with `files` open, the first in front.
async function openWith(page: Page, files: Record<string, string>) {
  await page.addInitScript((files) => {
    if (!sessionStorage.getItem("kept")) localStorage.setItem("fugue.files", files);
    sessionStorage.setItem("kept", "1");
  }, JSON.stringify({ version: await keptVersion(page), active: Object.keys(files)[0], files, dirty: {} }));
  await open(page);
  await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", Object.keys(files)[0]);
}
const keptVersion = async (page: Page) => +/KEPT_VERSION = (\d+)/.exec(await (await page.request.get("/main.js")).text())![1];
const tab = (page: Page, file: string) => page.locator(`.file-tab[data-file="${file}"] .tab-open`).click();

test("a file that does not compile, opened over one that plays: that one plays on, and stays in hand", async ({ page }) => {
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  await openWith(page, { "a.fugue": KNOB("0.2"), "b.fugue": KNOB("0.6").replace("sine", "nonsense"), "c.fugue": KNOB("0.3") });
  await page.click("#play");
  await running(page);
  await tab(page, "b.fugue");
  await expect(strip(page)).toBeVisible();
  await expect(page.locator("#boot-error-head")).toHaveText("compile error");
  await expect(state(page)).toHaveText("error · a.fugue plays on");
  await expect(page.locator("#log-msg")).toHaveText("compile error: a.fugue plays on");
  expect(await level(page, "low")).toBeCloseTo(0.2, 2);

  // Its strip still does what it says.
  const mute = channel(page, "low").locator(".mute"), solo = channel(page, "low").locator(".solo");
  await mute.click();
  expect(await level(page, "low"), "muted").toBe(0);
  await mute.click();
  await solo.click();
  await expect(solo).toHaveClass(/\bon\b/);
  await solo.click();
  const fader = (await channel(page, "low").locator(".gain-slider .track").boundingBox())!;
  await page.mouse.click(fader.x + fader.width / 2, fader.y + fader.height / 2);
  expect(await level(page, "low"), "the fader is down").toBeLessThan(0.1);
  await mute.click();
  await mute.click();

  // A knob of the file in front is not one of the file that plays.
  const sent = () => page.evaluate(() => (window as any).__p.sent.filter((m: any) => m.set_param).length as number);
  await drag(page, 40);
  expect(await sent(), "the other file's knob").toBe(0);

  // Pause and Play are still that file's, and the error stays.
  await page.click("#play");
  await expect.poll(() => contexts(page)).toEqual(["suspended"]);
  await page.click("#play");
  await expect.poll(() => contexts(page)).toEqual(["running"]);
  await expect(state(page)).toHaveText("error · a.fugue plays on");

  // Back at it, it goes on: no start from the top, the mixer as it was.
  const builds = () => page.evaluate(() => (window as any).__p.builds.map((b: any) => b.ok) as string[]);
  await tab(page, "a.fugue");
  await running(page);
  await expect.poll(builds).toEqual(["loaded", "swapped"]);
  await expect(strip(page)).toBeHidden();
  expect(await level(page, "low"), "the fader is where it was").toBeLessThan(0.1);
  await drag(page, -40);
  expect(await sent()).toBeGreaterThan(0);

  // Mended, the other file plays, with a mixer of its own.
  await tab(page, "b.fugue");
  await expect(state(page)).toHaveText("error · a.fugue plays on");
  await edit(page, KNOB("0.6"));
  await running(page);
  await expect.poll(builds).toEqual(["loaded", "swapped", "loaded"]);
  expect(await level(page, "low")).toBeCloseTo(0.6, 2);
  expect(errors).toEqual([]);
});

test("a file that does not compile, opened over one that plays, then Stop: the next to play has a mixer of its own", async ({ page }) => {
  await openWith(page, { "a.fugue": KNOB("0.2"), "b.fugue": BROKEN });
  await page.click("#play");
  await running(page);
  await channel(page, "low").locator(".mute").click();
  await tab(page, "b.fugue");
  await expect(state(page)).toHaveText("error · a.fugue plays on");
  await page.click("#stop");
  await expect(state(page)).toHaveText("idle");
  await page.click("#play");
  await expect(state(page)).toHaveText("error", { timeout: 20_000 });
  await edit(page, KNOB("0.6"));
  await running(page);
  await expect(channel(page, "low")).not.toHaveClass(/\bmuted\b/);
  expect(await level(page, "low")).toBeCloseTo(0.6, 2);
});

test("a good file and then a bad one, before the good is built: the good one plays, and the page says which", async ({ page }) => {
  await openWith(page, { "a.fugue": KNOB("0.2"), "b.fugue": KNOB("0.4"), "c.fugue": BROKEN });
  await page.click("#play");
  await running(page);
  await page.evaluate(() => { (window as any).__p.holding = true; });
  await tab(page, "b.fugue");
  await tab(page, "c.fugue");
  await page.waitForFunction(() => (window as any).__p.held.length === 1);
  await does(page, "release");
  expect(await level(page, "low")).toBeCloseTo(0.4, 2);
  await expect(state(page)).toHaveText("error · b.fugue plays on");
  await expect(strip(page)).toBeVisible();
});

// No text is known to stop the engine, so the test does: told to `die`, its next block throws, as a trap would. Told
// `heavy`, it is muted as one that takes that much of its time.
const mortal = (page: Page) => page.addInitScript(() => {
  const fault = `const register = registerProcessor;
    globalThis.registerProcessor = (name, Processor) => {
      const handle = Processor.prototype.handle;
      if (handle) Processor.prototype.handle = function (m) {
        if (m.heavy) { this.muted = true; this.port.postMessage({ overload: m.heavy }); return; }
        if (!m.die) return handle.call(this, m);
        this.cur.engine.render = () => { throw new WebAssembly.RuntimeError("unreachable"); };
      };
      register(name, Processor);
    };`;
  const add = AudioWorklet.prototype.addModule;
  AudioWorklet.prototype.addModule = async function (url: string, o?: any) {
    if (String(url).endsWith("processor.js")) await add.call(this, URL.createObjectURL(new Blob([fault], { type: "text/javascript" })));
    return add.call(this, url, o);
  };
});
async function openMortal(page: Page, files: Record<string, string>) {
  await mortal(page);
  await openWith(page, files);
  await page.click("#play");
  await running(page);
  await page.evaluate(() => (window as any).__p.node.port.postMessage({ die: true }));
  await expect(page.locator("#boot-error-head")).toHaveText("audio stopped", { timeout: 20_000 });
}
const restart = (page: Page) => page.locator("#boot-error-retry");

test("after the engine has stopped, a hot-swap starts it again", async ({ page }) => {
  await openMortal(page, { "a.fugue": KNOB("0.2") });
  await edit(page, KNOB("0.4"));
  await running(page);
  expect(await level(page, "low")).toBeCloseTo(0.4, 2);
  await expect(strip(page)).toBeHidden();
  expect(await contexts(page)).toEqual(["closed", "running"]);
});

test("after the engine has stopped, a text that does not compile leaves a way on", async ({ page }) => {
  await openMortal(page, { "a.fugue": KNOB("0.2"), "b.fugue": BROKEN });
  await tab(page, "b.fugue");
  await expect(page.locator("#boot-error-head")).toHaveText("compile error");
  await expect(restart(page)).toBeVisible();
  await edit(page, BROKEN);
  await expect(state(page)).toHaveText("error", { timeout: 20_000 });
  await edit(page, KNOB("0.4"));
  await running(page);
  expect(await level(page, "low")).toBeCloseTo(0.4, 2);
});

test("after the engine has stopped, the input starts it again", async ({ page }) => {
  await openMortal(page, { "a.fugue": "process low(x: audio) { out = x * 0.5 }\nlive -> low\nlow -> out\n" });
  await plug(page).click();
  await isOn(page, true);
  await running(page);
  expect(await level(page, "low"), "the input is heard").toBeGreaterThan(0.1);
});

// `y` comes back louder than it went, and is past any number in a few milliseconds.
const LOOP = (by: string) => `process low {\n    feedback y = sine(110Hz) * 0.1 + y * ${by}\n    out = y\n}\nlow -> out\n`;
const ranAway = (page: Page) => expect(page.locator("#boot-error-head")).toHaveText("the sound ran away", { timeout: 20_000 });

test("a feedback loop that ran away is said so, and a restart mends it", async ({ page }) => {
  await openWith(page, { "a.fugue": LOOP("1.5") });
  await page.click("#play");
  await ranAway(page);
  await expect(restart(page)).toBeVisible();
  // The mended text takes the state over, and is as silent.
  await edit(page, LOOP("0.5"));
  await page.waitForFunction(() => (window as any).__p.builds.length === 2);
  await ranAway(page);
  await expect(restart(page)).toBeVisible();
  // A text that does not compile does not take the button away.
  await edit(page, BROKEN);
  await expect(page.locator("#boot-error-head")).toHaveText("compile error");
  await expect(restart(page)).toBeVisible();
  await edit(page, LOOP("0.5"));
  await ranAway(page);
  await restart(page).click();
  await running(page);
  expect(await level(page, "low")).toBeGreaterThan(0.1);
  await expect(strip(page)).toBeHidden();
});

test("Stop takes away what was said of a sound that ran away", async ({ page }) => {
  await openWith(page, { "a.fugue": LOOP("1.5").replace("out = y", "out = y - y") }); // not a number at all
  await page.click("#play");
  await ranAway(page);
  await page.click("#stop");
  await expect(strip(page)).toBeHidden();
  await expect(state(page)).toHaveText("idle");
});

test("an edit without the loop that ran away is heard, and the message goes", async ({ page }) => {
  await openWith(page, { "a.fugue": LOOP("1.5") });
  await page.click("#play");
  await ranAway(page);
  await edit(page, TWO);
  await expect(strip(page)).toBeHidden();
  expect(await level(page, "high")).toBeGreaterThan(0.1);
  await expect(strip(page)).toBeHidden();
});

test("Stop just after Pause ends as stopped", async ({ page }) => {
  await open(page);
  await page.evaluate(() => {
    const p = (window as any).__p, suspend = AudioContext.prototype.suspend, held = new Promise<void>((r) => { p.settle = r; });
    AudioContext.prototype.suspend = async function () { await suspend.call(this).catch(() => {}); await held; };
  });
  await page.click("#play");
  await running(page);
  await page.click("#play");
  await page.click("#stop");
  await expect(state(page)).toHaveText("idle");
  await does(page, "settle");
  await page.waitForTimeout(200);
  await expect(state(page)).toHaveText("idle");
});

test("a press that hurried the first load does not swallow a Pause after a later one", async ({ page }) => {
  await open(page, { worklet: true });
  await page.click("#play");
  await expect(state(page)).toHaveText("loading");
  await page.click("#play");
  await does(page, "load");
  await running(page);
  await page.waitForTimeout(1500); // that burst is over
  await openSong(page, "scratch-jam.fugue");
  await expect(page.locator("#log-msg")).toHaveText("playing scratch-jam.fugue", { timeout: 20_000 });
  await page.click("#play");
  await expect(state(page)).toHaveText("paused");
});

for (const [what, m, says] of [
  ["the system took", null, null],
  ["is too heavy", { heavy: 1.5 }, "This patch takes 150%"],
  ["stopped for good", { die: true }, "the audio engine stopped"],
] as const) {
  test(`a lesson whose audio ${what} shows play, and plays again`, async ({ page }) => {
    await mortal(page);
    await page.addInitScript(() => {
      const Node = window.AudioWorkletNode;
      (window as any).AudioWorkletNode = class extends Node { constructor(c: any, name: string, o: any) { super(c, name, o); if (name === "fugue-processor") (window as any).__node = this; } };
    });
    await page.goto("/learn/index.html", { waitUntil: "domcontentloaded" });
    const play = page.locator("#p1"), cursor = page.locator("#g1 .cursor").first(), now = () => page.evaluate(() => (window as any).__node.context.state);
    await play.click();
    await expect(cursor).toBeAttached({ timeout: 20_000 });
    await page.evaluate((m) => m ? (window as any).__node.port.postMessage(m) : dispatchEvent(new Event("pagehide")), m);
    await expect.poll(now).toBe("suspended");
    await expect(play).not.toHaveClass(/\bon\b/);
    if (says) await expect(page.locator(".err")).toContainText(says);
    await play.click();
    await expect(play).toHaveClass(/\bon\b/);
    await expect(cursor).toBeAttached({ timeout: 20_000 });
    expect(await now()).toBe("running");
    await expect(page.locator(".err")).toHaveCount(0);
  });
}
