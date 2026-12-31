// Learn-page integration test — every lesson drives the REAL engine.
//
// Unlike the playground DOM tests, these actually boot the engine: clicking a
// lesson's Play creates the AudioContext + AudioWorklet and builds the lesson's
// generated `.fugue` source through the WASM `Engine`. The worklet posts
// {ok, manifest} on node creation (independent of audio rendering), so even
// headless — where the render thread may not tick — we can confirm each
// lesson's source COMPILES + BUILDS in the browser, the module paths resolve
// (../engine-core.js → ../processor.js → ../fugue_wasm_bg.wasm), and a live
// edit hot-swaps without error.
//
// Run, from tests/playground: npx playwright test learn
// Needs the static dir served at PLAYGROUND_URL (default http://localhost:8765).

import { test, expect, Page } from "@playwright/test";
import { readdirSync, readFileSync } from "node:fs";
import * as path from "node:path";
import { answered, hearEngine } from "./browser";

const LESSONS = path.resolve(__dirname, "../../examples/learn/curriculum");

type Errs = { console: string[]; page: string[] };

async function loadLearn(page: Page): Promise<Errs> {
  const errs: Errs = { console: [], page: [] };
  page.on("console", (m) => { if (m.type() === "error") errs.console.push(m.text()); });
  page.on("pageerror", (e) => errs.page.push(String(e)));
  await page.goto("/learn/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector("#p1");
  // No unlock overlay — the learn page has no splash; iOS unlock runs inside
  // engine-core.js on the first play-button click (a real user gesture).
  return errs;
}

// Click a lesson's play button and wait until its step cursor moves: the
// cursor is driven by the engine's meter posts, so a moving cursor means the
// lesson's generated source compiled, built and is rendering. A lesson that
// cannot play shows an error under its rig.
async function play(page: Page, btn: string) {
  await page.click(btn);
  const rig = page.locator(btn).locator("xpath=ancestor::div[contains(@class,'rig')]");
  await expect(rig.locator(".cursor").first()).toBeAttached({ timeout: 15_000 });
  await expect(rig.locator(".err")).toHaveCount(0);
}

async function stop(page: Page, btn: string) {
  await page.click(btn); // button toggles off
  await page.waitForTimeout(120);
}

test("every lesson boots the real engine with the right voices", async ({ page }) => {
  const errs = await loadLearn(page);

  for (let i = 1; i <= 8; i++) {
    await play(page, `#p${i}`);
    await stop(page, `#p${i}`);
  }
  // Lesson 8 plays slipstream.fugue: its mute chips list its processes.
  await expect(page.locator("#mute8 .chip", { hasText: "epiano" })).toHaveCount(1);

  expect(errs.page, "no uncaught page errors").toEqual([]);
  expect(errs.console, "no console errors").toEqual([]);
});

test("every lesson is heard as it opens, and after a change of each kind it offers", async ({ page }) => {
  test.setTimeout(120_000);
  await loadLearn(page);
  await page.waitForSelector("#mute8 .chip");
  // Two bars of what a code panel shows: does a line send to `out`, and how loud is it?
  const check = async (what: string, code: string) => {
    const { heard, peak } = await page.evaluate(async (id) => {
      const wasm = await import(new URL("/fugue_wasm.js", location.href).href);
      await wasm.default();
      const engine = new wasm.Engine(document.querySelector(id)!.textContent!);
      const { heard, samples_per_cycle } = JSON.parse(engine.manifest());
      const out = new Float32Array(128 * engine.output_arity());
      let peak = 0;
      for (let n = 0; n < 2 * samples_per_cycle; n += 128) {
        engine.step_block(out);
        for (const x of out) peak = Math.max(peak, Math.abs(x));
      }
      engine.free();
      return { heard, peak };
    }, code);
    expect.soft(heard, `${what} sends to out`).toBe(true);
    expect.soft(peak, `${what} is heard`).toBeGreaterThan(0.01);
    expect.soft(peak, `${what} does not clip`).toBeLessThan(1);
  };
  for (let i = 1; i <= 8; i++) await check(`lesson ${i}`, `#c${i}`);
  // Then every chip, and two steps or knobs of each row: they write the code, and it still sounds.
  for (const [lesson, controls] of [
    [1, "#g1 .cell"], [2, "#g2 .cell:enabled"], [2, "#k2 .dial"], [3, "#g3 .nstep"], [4, "#ch0 .chip"], [4, "#ch1 .chip"],
    [5, "#g5 .nstep"], [5, "#tf5 .chip"], [6, "#g6 .cell"], [6, "#k6 .dial"], [6, "#sc6 .chip"], [7, "#g7 .cell"],
  ] as [number, string][]) {
    const was = await page.locator(`#c${lesson}`).textContent();
    const all = page.locator(controls), last = (await all.count()) - 1;
    const some = controls.endsWith(".chip") ? Array(last + 1).keys() : [1, last];
    for (const at of some) {
      const control = all.nth(at);
      if (controls.endsWith(".dial")) await control.press("ArrowUp");
      else await control.click();
      await check(`lesson ${lesson} with ${controls} ${at} changed`, `#c${lesson}`);
    }
    expect.soft(await page.locator(`#c${lesson}`).textContent(), `${controls} writes the code`).not.toBe(was);
  }
});

test("a live edit hot-swaps without error", async ({ page }) => {
  await hearEngine(page);
  const errs = await loadLearn(page);
  await play(page, "#p1");
  // A kick cell: the engine that plays answers with a swap.
  const firstCell = page.locator("#g1 .cells").first().locator(".cell").nth(2);
  await answered(page, "swapped", () => firstCell.click());
  await expect(firstCell).toHaveAttribute("aria-pressed", "true");
  // Still playing, no error.
  await expect(page.locator("#p1")).toHaveClass(/on/);
  await expect(page.locator(".err")).toHaveCount(0);
  await stop(page, "#p1");
  expect(errs.page).toEqual([]);
  expect(errs.console).toEqual([]);
});

test("each lesson's code panel shows real, non-empty fugue", async ({ page }) => {
  await loadLearn(page);
  for (let i = 1; i <= 8; i++) {
    const text = await page.locator(`#c${i}`).innerText();
    expect(text.length, `lesson ${i} code panel non-empty`).toBeGreaterThan(10);
    // Every panel should contain a route arrow or a tempo/process line.
    expect(/->|tempo|process/.test(text), `lesson ${i} looks like fugue`).toBe(true);
  }
});

test("each lesson opens with the text of its file, and lesson 8 with the song", async ({ page }) => {
  await loadLearn(page);
  await page.waitForSelector("#mute8 .chip");
  const files = readdirSync(LESSONS).sort();
  expect(files.map((f) => f.slice(0, 3))).toEqual(["01-", "02-", "03-", "04-", "05-", "06-", "07-"]);
  // A file starts with what the page says in prose.
  for (const [i, f] of files.entries()) {
    const text = readFileSync(path.join(LESSONS, f), "utf8").replace(/^(\/\/.*\n)+/, "").trimEnd();
    expect.soft(await page.locator(`#c${i + 1}`).textContent(), f).toBe(text);
  }
  const song = readFileSync(path.resolve(LESSONS, "../../songs/slipstream.fugue"), "utf8").trimEnd();
  expect.soft(await page.locator("#c8").textContent(), "slipstream").toBe(song);
});

test("lesson 8 has a mute for every process, and its step row is full", async ({ page }) => {
  await loadLearn(page);
  await page.waitForSelector("#mute8 .chip");
  const song = await (await page.request.get("/patches/slipstream.fugue")).text();
  const names = [...song.matchAll(/^process (\w+)/gm)].map((m) => m[1]);
  expect(names).toContain("kick");
  expect.soft(await page.locator("#mute8 .chip").allInnerTexts()).toEqual(names);
  // The last step ends where the row does.
  const [cell, row] = await page.evaluate(() => [
    document.querySelector("#g8 .cell:last-child")!.getBoundingClientRect().right,
    document.querySelector("#g8")!.getBoundingClientRect().right,
  ]);
  expect(Math.abs(cell - row)).toBeLessThan(1);
});

test("lesson 8's mutes reach the engine, the kick's too", async ({ page }) => {
  await page.addInitScript(() => {
    const w = window as any;
    w.__voices = [];
    const Node = window.AudioWorkletNode;
    w.AudioWorkletNode = class extends Node {
      constructor(c: any, n: string, o: any) {
        super(c, n, o);
        const post = this.port.postMessage.bind(this.port);
        this.port.postMessage = (m: any, ...rest: any[]) => { if (m.set_voice) w.__voices.push(m.set_voice); return (post as any)(m, ...rest); };
      }
    };
  });
  await loadLearn(page);
  await page.waitForSelector("#mute8 .chip");
  await play(page, "#p8");
  await page.locator("#mute8 .chip", { hasText: "kick" }).click();
  const sent = await page.evaluate(() => (window as any).__voices);
  expect(sent).toHaveLength(1);
  expect(sent[0].mute).toBe(true);
  expect(sent[0].index).toBeGreaterThanOrEqual(0);
});

// ── What is pressed while the engine still loads ────────────────────────────

// The worklet takes a second and a half to load, as on a slow connection. What plays is told by
// the voices of the last engine built, and whether it sounds by the state of the last context.
async function slowLearn(page: Page, url = "/learn/index.html") {
  await page.addInitScript(() => {
    const w = window as any;
    w.__voices = [];
    const add = AudioWorklet.prototype.addModule;
    AudioWorklet.prototype.addModule = async function (url: string, o?: any) {
      if (String(url).endsWith("processor.js")) { w.__loading = true; await new Promise((r) => setTimeout(r, 1500)); }
      return add.call(this, url, o);
    };
    const AC = window.AudioContext;
    w.AudioContext = class extends AC { constructor(o?: any) { super(o); (w.__contexts ??= []).push(this); }
      createAnalyser() { return (w.__analyser = super.createAnalyser()); }
    };
    const Node = window.AudioWorkletNode;
    w.AudioWorkletNode = class extends Node {
      constructor(c: any, n: string, o: any) {
        super(c, n, o);
        this.port.addEventListener("message", ({ data }: MessageEvent) => {
          if (data.ok) w.__voices = JSON.parse(new TextDecoder().decode(data.manifest)).voices.map((v: any) => v.address);
        });
      }
    };
  });
  await page.goto(url, { waitUntil: "domcontentloaded" });
}
const sounding = () => ((window as any).__contexts ?? []).filter((c: AudioContext) => c.state === "running").length;
const peak = () => {
  const a = (window as any).__analyser as AnalyserNode, x = new Float32Array(a.fftSize);
  a.getFloatTimeDomainData(x);
  return Math.max(...x.map(Math.abs));
};
const loading = () => !!(window as any).__loading;

test("play on a second lesson while the engine loads plays the second", async ({ page }) => {
  await slowLearn(page);
  await page.click("#p1");
  await page.waitForFunction(loading);
  await page.click("#p3");
  await expect(page.locator("#p1")).not.toHaveClass(/\bon\b/);
  await expect(page.locator("#p3")).toHaveClass(/\bon\b/);
  await expect(page.locator("#g3 .cursor")).toBeAttached({ timeout: 15_000 });
  await expect.poll(() => page.evaluate(() => (window as any).__voices)).toEqual(["bass"]);
  await expect.poll(() => page.evaluate(peak), "it is heard").toBeGreaterThan(0.05);
  expect(await page.evaluate(sounding)).toBe(1);
  await expect(page.locator("button.play.on")).toHaveCount(1);
  await expect(page.locator(".err")).toHaveCount(0);
  await page.click("#p3");
  await expect.poll(() => page.evaluate(sounding)).toBe(0);
});

test("stop while the engine loads leaves it silent, and play plays again", async ({ page }) => {
  await slowLearn(page);
  await page.click("#p1");
  await page.waitForFunction(loading);
  await page.click("#p1");
  await expect(page.locator("#p1")).not.toHaveClass(/\bon\b/);
  await page.waitForTimeout(3000);
  expect(await page.evaluate(sounding), "nothing sounds").toBe(0);
  await expect(page.locator("button.play.on")).toHaveCount(0);
  await expect(page.locator("#g1 .cursor")).toHaveCount(0);
  await page.click("#p1");
  await expect(page.locator("#g1 .cursor").first()).toBeAttached({ timeout: 15_000 });
  expect(await page.evaluate(sounding)).toBe(1);
});

test("stop and play again while the engine loads plays, once", async ({ page }) => {
  await slowLearn(page);
  await page.click("#p1");
  await page.waitForFunction(loading);
  await page.click("#p1");
  await page.click("#p1");
  await expect(page.locator("#p1")).toHaveClass(/\bon\b/);
  await expect(page.locator("#g1 .cursor").first()).toBeAttached({ timeout: 15_000 });
  await page.waitForTimeout(2000);
  expect(await page.evaluate(sounding)).toBe(1);
  await expect(page.locator("#p1")).toHaveClass(/\bon\b/);
});

test("closing the modal while the engine loads leaves it silent", async ({ page }) => {
  await slowLearn(page, "/index.html");
  await page.waitForSelector(".cm-content");
  await page.click("#learn-btn");
  const learn = page.frameLocator("#learn-frame");
  await learn.locator("#p1").click();
  const frame = page.frames().find((f) => f.url().includes("/learn/"))!;
  await frame.waitForFunction(loading);
  await learn.locator(".m-close").click();
  await expect(page.locator("#learn-overlay")).toBeHidden();
  await page.waitForTimeout(3000);
  expect(await frame.evaluate(sounding), "nothing sounds").toBe(0);
});

test("a step changed while the engine loads is heard", async ({ page }) => {
  await slowLearn(page);
  await page.click("#p1");
  await page.waitForFunction(loading);
  const sent = page.evaluate(() => new Promise<string>((done) => {
    const post = MessagePort.prototype.postMessage;
    MessagePort.prototype.postMessage = function (m: any, ...rest: any[]) {
      if (m?.load) done(new TextDecoder().decode(m.load));
      return (post as any).call(this, m, ...rest);
    };
  }));
  await page.locator("#g1 .cell").nth(1).click();
  expect(await sent, "the code as it is now goes to the engine").toBeTruthy();
  await expect(page.locator("#g1 .cursor").first()).toBeAttached({ timeout: 15_000 });
  await expect(page.locator(".err")).toHaveCount(0);
});
