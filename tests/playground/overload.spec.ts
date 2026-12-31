// A patch that takes longer to render than to play: after about half a second the
// worklet stops rendering it, the page says so, and an edit or play brings the sound
// back. The counting is tested in Node, where a clock of the test's own says how long a
// block took; the rest in a browser, on a patch no machine here can play.

import { test, expect, Page } from "@playwright/test";
import { worklet, rms } from "./worklet-harness";

const BLOCK = 128 / 48; // ms
const TONE = "process v { out = sine(330Hz) * 0.3 }\nv -> out\n";
const EDIT = "process v { out = sine(330Hz) * 0.2 }\nv -> out\n";

// A worklet whose blocks take `load(block)` of the time there is.
async function clocked(load: (block: number) => number) {
  const w = await worklet(TONE);
  let now = 0, n = 0;
  const render = w.proc.renderSlot;
  w.proc.renderSlot = function (...a: any[]) { now += load(n++) * BLOCK; return render.apply(this, a); };
  const real = Date.now;
  return {
    w,
    rendered: () => n,
    render(blocks: number) {
      Date.now = () => Math.floor(now);
      try { return w.render(blocks); } finally { Date.now = real; }
    },
    told: () => w.posted.filter((m) => m.overload),
  };
}

test("half a second over the limit mutes the patch, says how far over, and renders no more", async () => {
  const c = await clocked(() => 1.8);
  c.render(150); // 0.4 s
  expect(c.told()).toEqual([]);
  const [l] = c.render(100);
  expect(c.told().length).toBe(1);
  expect(c.told()[0].overload).toBeCloseTo(1.8, 1);
  expect(rms(l.subarray(-128))).toBe(0);
  const n = c.rendered();
  c.render(400);
  expect(c.rendered(), "the thread is left alone").toBe(n);
  expect(c.told().length, "it is said once").toBe(1);
  // Nothing in the way down is steeper than the tone is.
  const steepest = Math.max(...l.map((x, i) => (i ? Math.abs(x - l[i - 1]) : 0)));
  expect(steepest).toBeLessThan(0.3 * 2 * Math.PI * 330 / 48000 * 1.2);
});

test("slow blocks that are not a lasting overload mute nothing", async () => {
  const cases: [string, (n: number) => number][] = [
    ["one block of a second", (n) => (n === 200 ? 375 : 0.5)],
    ["a bad block every tenth of a second", (n) => (n % 37 === 0 ? 10 : 0.5)],
    ["a block of a tenth of a second twice a second", (n) => (n % 188 === 0 ? 40 : 0.5)],
    ["0.4 s over the limit", (n) => (n > 200 && n < 350 ? 1.8 : 0.5)],
    ["close to the limit for good", () => 0.95],
  ];
  for (const [name, load] of cases) {
    const c = await clocked(load);
    const [l] = c.render(2000);
    expect(c.told(), name).toEqual([]);
    expect(rms(l.subarray(-1280)), name).toBeGreaterThan(0.1);
  }
});

test("an edit, another file or play brings the sound back, from where it was", async () => {
  for (const msg of [{ hot_swap: EDIT }, { load: EDIT }, { wake: true }]) {
    let load = 1.8;
    const c = await clocked(() => load);
    c.render(400);
    expect(c.told().length).toBe(1);
    load = 0.5;
    c.w.send(msg, true);
    const [l] = c.render(1000);
    expect(rms(l.subarray(-1280)), JSON.stringify(msg)).toBeGreaterThan(0.1);
    expect(c.told().length).toBe(1);
  }
  // Played again as it was, it is muted again.
  const c = await clocked(() => 1.8);
  c.render(400);
  c.w.send({ wake: true });
  c.render(400);
  expect(c.told().length).toBe(2);
});

test("an edit that is being built when the patch is muted is finished, and plays", async () => {
  let load = 1.8;
  const c = await clocked(() => load);
  while (c.w.proc.watched.over < 7) c.render(1);
  c.w.send({ hot_swap: EDIT }, true);
  c.w.proc.work = () => {}; // the build gets no further before the mute
  while (!c.told().length) c.render(1);
  delete c.w.proc.work;
  expect(c.w.proc.wanted.length).toBe(1);
  load = 0.5;
  const [l] = c.render(100);
  expect(c.w.last((m) => m.ok)?.ok).toBe("swapped");
  expect(rms(l.subarray(-1280))).toBeGreaterThan(0.1);
});

test("a source that does not build leaves a muted patch muted", async () => {
  const c = await clocked(() => 1.8);
  c.render(400);
  c.w.send({ hot_swap: "process main {" }, true);
  const [l] = c.render(400);
  expect(rms(l)).toBe(0);
});

const HEAVY = `${["a", "b", "c", "d", "e", "f", "g", "h"].map((p) => `process ${p} = synth.analog_poly voices 64\n"[Bbm11*8]*2" |> voicing -> ${p} -> out`).join("\n")}\n`;

async function edit(page: Page, source: string) {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(source);
  await page.keyboard.press("ControlOrMeta+Enter");
}
// The master strip's level, in dB.
const loudest = async (page: Page) => {
  const s = (await page.locator(".master-strip .db-readout").innerText()).replace("−", "-");
  return s.includes("∞") ? -200 : parseFloat(s);
};

test("a patch that is too heavy is muted with a message, and the page goes on", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content");
  await page.waitForTimeout(800);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await edit(page, HEAVY);
  await expect(page.locator("#boot-error-head")).toHaveText("too heavy to play", { timeout: 15_000 });
  await expect(page.locator("#boot-error-msg")).toContainText(/takes \d{3,}% of the time/);
  await expect(page.locator("#engine-state")).toHaveText("muted");
  await expect(page.locator("#log-msg")).toHaveText("muted: too heavy to play");

  // Play tries again, and it is muted again.
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 1000 });
  await expect(page.locator("#engine-state")).toHaveText("muted", { timeout: 15_000 });

  // The next edit that builds plays.
  await edit(page, "process main { out = sine(330Hz) * 0.3 }\nmain -> out\n");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await expect(page.locator("#boot-error")).toBeHidden();
  await expect.poll(() => loudest(page)).toBeGreaterThan(-20);
});
