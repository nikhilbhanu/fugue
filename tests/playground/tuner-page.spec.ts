// The input button as a tuner, in a real browser. Most of it hears a tone the test
// turns (toneMic); one test hears Chromium's fake microphone play a plucked string.
// The detector itself is held in tuner.spec.ts, the phone in mobile-tuner.spec.ts.

import { test, expect, Page } from "@playwright/test";
import { mkdtempSync, writeFileSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { toneMic, playIn, watchTuner, tunerCost, NO_TUNER } from "./browser";

// Six seconds of a plucked A2: harmonics 1 to 6 that decay, plucked again every 2 s.
function pluckWav(): string {
  const sr = 48000, n = sr * 6;
  const data = Buffer.alloc(44 + n * 2);
  data.write("RIFF", 0); data.writeUInt32LE(36 + n * 2, 4); data.write("WAVEfmt ", 8);
  data.writeUInt32LE(16, 16); data.writeUInt16LE(1, 20); data.writeUInt16LE(1, 22);
  data.writeUInt32LE(sr, 24); data.writeUInt32LE(sr * 2, 28); data.writeUInt16LE(2, 32); data.writeUInt16LE(16, 34);
  data.write("data", 36); data.writeUInt32LE(n * 2, 40);
  for (let i = 0; i < n; i++) {
    const t = (i % (2 * sr)) / sr;
    let x = 0;
    for (let k = 1; k <= 6; k++) x += (1 / k) * Math.exp(-t / (1.5 / (1 + 0.5 * k))) * Math.sin(2 * Math.PI * 110 * k * t);
    data.writeInt16LE(Math.round(Math.max(-1, Math.min(1, 0.3 * x)) * 32000), 44 + i * 2);
  }
  const file = path.join(mkdtempSync(path.join(os.tmpdir(), "fugue-mic-")), "pluck-a2.wav");
  writeFileSync(file, data);
  return file;
}

test.use({
  launchOptions: async ({ launchOptions, browserName }, use) => use(browserName !== "chromium" ? launchOptions : {
    args: [...(launchOptions.args ?? []), "--use-fake-ui-for-media-stream", "--use-fake-device-for-media-stream",
      `--use-file-for-fake-audio-capture=${pluckWav()}`],
  }),
});

const plug = (page: Page) => page.locator("#plug");
const says = (page: Page) => page.locator("#tuner-says");
const cents = (hz: number, by: number) => hz * Math.pow(2, by / 1200);

// On a patch that takes next to nothing: under Playwright, Firefox mutes a song now and then as too heavy (browser.ts).
const THROUGH = "process main(in: audio) { out = in * 0.1 }\nlive -> main -> out\n";

async function pluggedIn(page: Page) {
  await watchTuner(page);
  await page.addInitScript((text) => localStorage.setItem("fugue.files",
    JSON.stringify({ version: 2, active: "through.fugue", files: { "through.fugue": text }, dirty: {} })), THROUGH);
  await page.goto("/", { waitUntil: "networkidle" });
  expect(await tunerCost(page), "before the input is in").toEqual(NO_TUNER);
  await plug(page).click();
  await expect(plug(page)).toHaveAttribute("aria-pressed", "true", { timeout: 10_000 });
  await expect(plug(page)).toHaveClass(/\btunes\b/, { timeout: 10_000 });
}

test("a plucked string from the browser's microphone shows its note, in tune", async ({ page, browserName }) => {
  const why = "only Chromium's fake microphone plays a file";
  if (browserName !== "chromium") console.log(`SKIPPED on ${browserName}: ${why}`);
  test.skip(browserName !== "chromium", why);
  await page.context().grantPermissions(["microphone"]);
  await pluggedIn(page);
  await expect(plug(page)).toHaveText("A2", { timeout: 10_000 });
  await expect(plug(page)).toHaveClass(/\bin-tune\b/);
  await expect(says(page)).toHaveText("A2, in tune", { timeout: 10_000 });
});

test("the button shows the note and how far off it is, and reads `input` in silence", async ({ page }) => {
  await toneMic(page);
  await pluggedIn(page);
  await page.waitForTimeout(500);
  await expect(plug(page), "silence").toHaveText("input");
  const mark = plug(page).locator(".cents i");
  await expect(mark).toBeHidden();
  const middle = async () => {
    await page.waitForTimeout(300); // the mark slides
    const [m, scale] = [(await mark.boundingBox())!, (await plug(page).locator(".cents").boundingBox())!];
    return m.x + m.width / 2 - scale.x - scale.width / 2;
  };

  await playIn(page, cents(110, -20));
  await expect(plug(page)).toHaveText("A2");
  await expect(plug(page)).not.toHaveClass(/\bin-tune\b/);
  expect(await middle(), "20 cents of the 50 that are 31px").toBeCloseTo(-12.4, 0);
  await expect(says(page)).toHaveText("A2, 20 cents flat", { timeout: 5000 });
  const signal = await plug(page).evaluate((b) => getComputedStyle(b).backgroundColor);

  await playIn(page, 110);
  await expect(plug(page)).toHaveClass(/\bin-tune\b/);
  expect(await middle()).toBeCloseTo(0, 0);
  await expect(says(page)).toHaveText("A2, in tune", { timeout: 5000 });
  expect(signal).toBe("rgb(255, 85, 29)");
  await expect(plug(page)).toHaveCSS("background-color", "rgb(20, 20, 20)");

  await playIn(page, cents(1108.73, 30));
  await expect(plug(page)).toHaveText("C♯6");
  await expect(plug(page)).toHaveAccessibleName("input");
  await expect(plug(page)).toHaveAttribute("aria-pressed", "true");

  await playIn(page, 0);
  await expect(plug(page)).toHaveText("input", { timeout: 5000 });
  await expect(plug(page)).not.toHaveClass(/\b(in-tune|note)\b/);
  await expect(says(page)).toHaveText("");
});

// The worklet takes the first channel. An analyser as it comes takes the mean, where the second, twice as loud, wins.
test("the tuner hears the channel the engine hears", async ({ page }) => {
  await toneMic(page);
  await pluggedIn(page);
  await playIn(page, 110, 311.13);
  await expect(plug(page)).toHaveText("A2");
  await page.waitForTimeout(500);
  await expect(plug(page)).toHaveText("A2");
  await playIn(page, 0, 311.13);
  await expect(plug(page), "the second alone is not heard").toHaveText("input", { timeout: 5000 });
});

test("nothing of the tuner runs unless the input is in, the audio runs and the page is seen", async ({ page }) => {
  await toneMic(page);
  await pluggedIn(page);
  await playIn(page, 110);
  await expect(plug(page)).toHaveText("A2");
  const on = await tunerCost(page);
  expect(on).toMatchObject({ timers: 1, analysers: 1 });
  expect(on.reads).toBeGreaterThan(1);
  expect(on.reads, "a dozen times a second, not at every frame").toBeLessThan(9);

  const off = async (when: string) => {
    expect(await tunerCost(page), when).toEqual(NO_TUNER);
    await expect(plug(page), when).toHaveText("input");
    await expect(plug(page), when).not.toHaveClass(/\btunes\b/);
  };
  const back = () => expect(plug(page)).toHaveText("A2", { timeout: 5000 });
  const hide = (hidden: boolean) => page.evaluate((hidden) => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
    document.dispatchEvent(new Event("visibilitychange"));
  }, hidden);

  await hide(true);
  await off("hidden");
  await hide(false);
  await back();
  await page.setViewportSize({ width: 900, height: 800 });
  await off("made as narrow as a phone's layout");
  await page.setViewportSize({ width: 901, height: 800 });
  await back();
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("paused");
  await off("paused");
  await page.click("#play");
  await back();
  await plug(page).click();
  await off("unplugged");
  await plug(page).click();
  await expect(plug(page)).toHaveClass(/\btunes\b/, { timeout: 10_000 });
  await page.click("#stop");
  await off("stopped");
});

test("the bar has room for the tuner at every width of the desktop layout", async ({ page }) => {
  await toneMic(page);
  await pluggedIn(page);
  await playIn(page, 116.54);
  await expect(plug(page)).toHaveText("A♯2");
  const widths = [1179, 1180, 1320, 1321, 1330];
  for (let w = 901; w < 1330; w += 11) widths.push(w);
  for (const width of widths) {
    await page.setViewportSize({ width, height: 800 });
    const cut = await page.evaluate(() => {
      const out: string[] = [];
      const bar = document.querySelector(".chrome")!, plug = document.querySelector("#plug")!;
      if (bar.scrollWidth > bar.clientWidth) out.push(`the bar is ${bar.scrollWidth} in ${bar.clientWidth}`);
      const right = (el: Element) => el.getBoundingClientRect().right, left = (el: Element) => el.getBoundingClientRect().left;
      for (const el of bar.querySelectorAll("*")) if (el.getBoundingClientRect().width > 0 && right(el) > innerWidth + 0.5) out.push(`${el.tagName}.${el.getAttribute("class")} ends at ${right(el)}`);
      const next = document.querySelector(".theme-toggle")!;
      if (left(next) < right(plug) - 0.5) out.push("the theme switch lies over the button");
      const seen = [...bar.children].filter((el) => el.getBoundingClientRect().width > 0);
      seen.slice(1).forEach((el, i) => { if (left(el) < right(seen[i]) - 0.5) out.push(`${el.className} lies over ${seen[i].className}`); });
      for (const el of plug.querySelectorAll(".word, .cents")) if (left(el) < left(plug) || right(el) > right(plug)) out.push(`${el.className} is out of the button`);
      return out;
    });
    expect(cut, `${width}px`).toEqual([]);
  }
});
