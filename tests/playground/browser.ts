// What the suite must know about the browser it runs on, in one place. The page
// itself is held to the same assertions on all three.

import { test, expect, Browser, Page } from "@playwright/test";

const browserName = () => test.info().project.use.browserName ?? test.info().project.use.defaultBrowserType;

// Playwright drives Firefox through its debugger, and a page under a debugger gets
// wasm from Firefox's baseline compiler alone: the engine takes about eleven times
// as long as in a Firefox started by hand (undertow, main thread: 1.9 ms a block
// against 0.17). So a wait for a render, and only such a wait, is this many times
// longer there. How fast the engine is in Firefox, these tests cannot say.
export const slow = () => (browserName() === "firefox" ? 6 : 1);

// A page that may use the clipboard. Only headless Chromium has to be told; the
// others know no such permission, and allow a write that a click asked for.
export async function clipboardPage(browser: Browser): Promise<Page> {
  const context = await browser.newContext(browserName() === "chromium" ? { permissions: ["clipboard-read", "clipboard-write"] } : {});
  return context.newPage();
}

// What a person who pastes now gets: read with the key, which no browser refuses.
export async function pasted(page: Page): Promise<string> {
  await page.evaluate(() => {
    const box = document.body.appendChild(document.createElement("textarea"));
    box.id = "pasted";
    box.focus();
  });
  await page.keyboard.press("ControlOrMeta+v");
  await page.waitForFunction(() => (document.getElementById("pasted") as HTMLTextAreaElement).value !== "");
  const text = await page.inputValue("#pasted");
  await page.evaluate(() => document.getElementById("pasted")!.remove());
  return text;
}

// Open a song of the set as a person does: from the browse panel, which then closes.
export async function openSong(page: Page, file: string) {
  await page.click("#browse-btn");
  await page.click(`#browse-list [data-song="${file}"]`);
}

// Listen to what the page's engine answers, from the page's next load on: every build ("loaded" or "swapped", with
// its manifest) and its latest tap. The text on the page says "running" all through a swap, so only
// the answer tells that one is done.
export async function hearEngine(page: Page) {
  await page.addInitScript(() => {
    const w = window as any, Node = window.AudioWorkletNode;
    w.__engine = { builds: [], tap: null };
    w.AudioWorkletNode = class extends Node {
      constructor(c: any, name: string, o: any) {
        super(c, name, o);
        if (name !== "fugue-processor") return;
        this.port.addEventListener("message", ({ data }: MessageEvent) => {
          if (data.ok) {
            w.__engine.builds.push({ ok: data.ok, ...JSON.parse(new TextDecoder().decode(data.manifest)) });
            w.__engine.tap = null; // laid out for the engine before
          }
          if (data.tap) w.__engine.tap = data.tap;
        });
      }
    };
  });
}

// Do `act`, and wait until the engine has answered with one more build: "swapped" for an edit, "loaded" where
// all of the text was replaced.
export async function answered(page: Page, how: "swapped" | "loaded", act: () => Promise<unknown>) {
  const builds = () => page.evaluate(() => (window as any).__engine.builds.map((b: any) => b.ok) as string[]);
  const before = await builds();
  await act();
  await expect.poll(builds, { message: "what the engine has built", timeout: 15_000 * slow() }).toEqual([...before, how]);
}

// Where the engine that plays has the knob `address` now, by its own tap.
export async function knobInEngine(page: Page, address: string): Promise<number> {
  await page.waitForFunction(() => (window as any).__engine.tap);
  return page.evaluate((address) => {
    const { builds, tap } = (window as any).__engine;
    return tap[builds.at(-1).knobs.find((k: any) => k.address === address).slot];
  }, address);
}

// A microphone with a tone in it, on every browser: in place of `getUserMedia`, before the page's
// own scripts, and on the prototype, since WebKit makes `navigator.mediaDevices` anew when it likes. Two
// channels, silent until playIn().
export async function toneMic(page: Page) {
  await page.addInitScript(() => {
    MediaDevices.prototype.getUserMedia = async () => {
      const ctx = new AudioContext(), both = ctx.createChannelMerger(2), out = ctx.createMediaStreamDestination();
      const tones = [0, 1].map((channel) => {
        const tone = ctx.createOscillator(), level = ctx.createGain();
        level.gain.value = 0;
        tone.connect(level).connect(both, 0, channel);
        tone.start();
        return { tone, level };
      });
      both.connect(out);
      (window as any).__mic = tones;
      return out.stream;
    };
  });
}

// What toneMic() plays from now on: `hz` in its first channel (0 is silence), and `second` in the other.
export const playIn = (page: Page, hz: number, second = 0) => page.evaluate((all) => {
  (window as any).__mic.forEach(({ tone, level }: any, channel: number) => {
    level.gain.value = all[channel] ? 0.3 * (channel + 1) : 0;
    if (all[channel]) tone.frequency.value = all[channel];
  });
}, [hz, second]);

// Count what the tuner in the input button costs: the timers that run, the analysers that hang on
// the live input, and how often one of these was read. From the page's next load on.
export async function watchTuner(page: Page) {
  await page.addInitScript(() => {
    const timers = new Set<number>(), ears = new Set<unknown>();
    const w = window as any;
    w.__tuner = { timers, ears, reads: 0 };
    const { setInterval, clearInterval } = w;
    w.setInterval = (...a: unknown[]) => { const id = setInterval(...a); timers.add(id); return id; };
    w.clearInterval = (id: number) => { timers.delete(id); clearInterval(id); };
    const { connect, disconnect } = AudioNode.prototype as any;
    (AudioNode.prototype as any).connect = function (to: any, ...a: any[]) {
      if (this instanceof MediaStreamAudioSourceNode && to instanceof AnalyserNode) ears.add(to);
      return connect.call(this, to, ...a);
    };
    (AudioNode.prototype as any).disconnect = function (...a: any[]) {
      if (this instanceof MediaStreamAudioSourceNode) a.length ? ears.delete(a[0]) : ears.clear();
      return disconnect.apply(this, a);
    };
    const read = AnalyserNode.prototype.getFloatTimeDomainData;
    AnalyserNode.prototype.getFloatTimeDomainData = function (into) {
      if (ears.has(this)) w.__tuner.reads++;
      return read.call(this, into);
    };
  });
}

// What watchTuner() counts now, and the readings of the next half second.
export const tunerCost = (page: Page) => page.evaluate(async () => {
  const t = (window as any).__tuner, before = t.reads;
  await new Promise((r) => setTimeout(r, 500));
  return { timers: t.timers.size, analysers: t.ears.size, reads: t.reads - before };
});
export const NO_TUNER = { timers: 0, analysers: 0, reads: 0 };
