// The first screen (reel.js): who sees it, what plays from it and when it moves on, the numbers that
// change while it plays, "Now you.", and that the sound goes on as it closes.

import { test, expect, devices, Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import * as path from "node:path";
import { answered, hearEngine, knobInEngine, slow } from "./browser";
import { STATIC } from "./worklet-harness";

// A new visitor: the config's visitors have been here.
test.use({ storageState: { cookies: [], origins: [] } });

// `flips`: the words before a number on its line, its two values, and what the slab says it is.
const PIECES = [
  { file: "endless-stair.fugue", name: "Endless stair", caption: "Endless stair — a tone that climbs forever.", credit: "After Roger Shepard.",
    flips: [["turn = phasor(", "0.025Hz", "0.1Hz", "how fast it climbs"], ["fx.hall { level = ", "0.8", "0", "how much hall"]] },
  { file: "endless-accelerando.fugue", name: "Endless accelerando", caption: "Endless accelerando — a beat that speeds up forever.", credit: "After Jean-Claude Risset.",
    flips: [["kick  = sin(", "330", "660", "the kick's pitch"], ["exp(-40 * age))) * exp(-", "9", "30", "how long the kick rings"], ["noise(3) * exp(-", "28", "8", "how long the snare rings"]] },
  { file: "undertow.fugue", name: "Undertow", caption: "Undertow — a downtempo jazz vamp in B flat minor.", credit: "By Nikhil Bhanu.",
    flips: [["tempo  = ", "106bpm", "132bpm", "the tempo"], ["param.log(60Hz, 800Hz) ", "249Hz", "700Hz", "the bass filter: higher is brighter"],
      ["\n", '"<1 [1 1]> ~ ~ 1 ~ ~ 1 ~"', '"1 ~ 1 ~ 1 ~ 1 ~"', "the kick's rhythm"], ["\nmax(", "1200Hz", "5000Hz", "the lead's filter: higher is brighter"]] },
];
const shipped = (file: string) => readFileSync(path.join(STATIC, "patches", file), "utf8");
// The text of piece `p` with the numbers of `on` turned: the file's, but for the hall, which starts at 0.8.
function textOf(p: (typeof PIECES)[0], on: number[] = []) {
  let text = shipped(p.file).replace("fx.hall { level = 0.5 }", "fx.hall { level = 0.8 }");
  p.flips.forEach(([before, was, now], k) => {
    expect(text.split(before + was).length, `${before}${was} is there once`).toBe(2);
    if (on.includes(k)) text = text.replace(before + was, before + now);
  });
  return text;
}
const HINT = "Change this while it plays.";

const reel = (page: Page) => page.locator("#reel");
const stage = (page: Page) => page.locator("#reel .fr.open");
const number = (page: Page, k = 0) => stage(page).locator(".n").nth(k);
const spine = (page: Page, name: string) => page.locator("#reel .shut", { hasText: name });
const button = (page: Page, name: string) => reel(page).getByRole("button", { name });
// By the keyboard: a click gives a button no focus in Safari.
async function press(page: Page, name: string) { await button(page, name).focus(); await page.keyboard.press("Enter"); }

async function visit(page: Page, url = "/index.html") {
  await hearEngine(page);
  await page.goto(url, { waitUntil: "domcontentloaded" });
  await expect(page.locator("#boot-splash")).toHaveCount(0, { timeout: 20_000 });
}
async function visitReel(page: Page, url?: string) {
  await visit(page, url);
  await expect(button(page, "Play")).toBeVisible();
}
const playground = async (page: Page) => {
  await expect(reel(page)).toBeHidden();
  await expect(page.locator("#play")).toBeVisible();
  // Nothing keeps it from a screen reader or the keyboard.
  await expect(page.getByRole("button", { name: "browse", exact: true })).toBeVisible();
  expect(await page.evaluate(() => document.querySelectorAll("[inert]").length)).toBe(0);
};
// The master's peak in the engine's own tap.
const sounds = (page: Page) => page.waitForFunction(() => (window as any).__engine.tap?.[2] > 0.003, undefined, { timeout: 20_000 * slow() });
const builds = (page: Page) => page.evaluate(() => (window as any).__engine.builds.map((b: any) => b.ok) as string[]);
const plays = (page: Page) => page.evaluate(() => (window as any).__engine.builds.at(-1)?.voices[0].address as string);
const editorText = (page: Page) => page.evaluate(async () => {
  const lines: string[] = [];
  const view = document.querySelector(".cm-content") as any;
  for (const l of view.cmTile?.view?.state.doc.iterLines() ?? view.cmView.view.state.doc.iterLines()) lines.push(l);
  return lines.join("\n");
});
const activeFile = (page: Page) => page.locator(".file-tab.active").getAttribute("data-file");
const openTabs = (page: Page) => page.locator(".file-tab").evaluateAll((ts) => ts.map((t: any) => t.dataset.file as string));
const captioned = async (page: Page, p: (typeof PIECES)[0]) => {
  await expect(stage(page).locator(".low p:visible")).toHaveText(p.caption + p.credit);
  await expect(reel(page).locator("[aria-live=polite]")).toHaveText(`${p.caption} ${p.credit}`);
};

test("a first visit shows the first screen, and the playground is out of reach behind it", async ({ page }) => {
  await visitReel(page);
  await expect(page.getByRole("dialog", { name: "Showreel" })).toBeVisible();
  await expect(page.locator("#reel .shut b")).toHaveText([...PIECES.map((p) => p.name), "Now you."]);
  for (const p of PIECES.slice(1)) await expect(spine(page, p.name)).toContainText(p.credit);
  // What a screen reader is given.
  expect(await page.locator("body > :not(#reel, script)").evaluateAll((els) => els.filter((el: any) => !el.inert).map((el) => el.id || el.className))).toEqual([]);
  if (test.info().project.name === "chromium") {
    const { nodes } = await (await page.context().newCDPSession(page)).send("Accessibility.getFullAXTree");
    const given = nodes.filter((n) => !n.ignored).map((n) => `${n.role?.value} ${n.name?.value ?? ""}`);
    expect(given).toContain("button Play");
    expect(given).toContain("button Endless accelerando — a beat that speeds up forever. After Jean-Claude Risset.");
    expect(given.filter((n) => /textbox|banner|browse|Mixer/.test(n))).toEqual([]);
  }
  await expect(page.getByRole("region", { name: "The patch of Endless stair" })).toContainText("turn = phasor(0.025Hz)");
  expect(await page.evaluate(() => document.activeElement?.id)).toBe("reel");
  if (test.info().project.name === "webkit") return; // on a Mac its Tab passes buttons by, as Safari's does
  await page.keyboard.press("Tab");
  await page.keyboard.press("Tab");
  await expect(button(page, "Play")).toBeFocused();
});

for (const [who, url, before] of [
  ["a returning visitor", "/index.html", "fugue.reel"],
  ["a share link", "/index.html#0" + Buffer.from("process a { out = sine(220Hz) * 0.1 }\na -> out\n").toString("base64url"), null],
  ["a damaged share link", "/index.html#0abc", null],
  ["an address with a parameter of the page's", "/index.html?modal=1", null],
] as [string, string, string | null][]) {
  test(`${who} gets the playground`, async ({ page }) => {
    if (before) await page.addInitScript((key) => localStorage.setItem(key, "1"), before);
    await visit(page, url);
    await playground(page);
    if (who === "a share link") expect(await activeFile(page)).toBe("shared.fugue");
    if (who === "a returning visitor") expect(await activeFile(page)).toBe("undertow.fugue");
  });
}

test("where nothing can be kept the playground shows", async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, "localStorage", { get() { throw new DOMException("denied", "SecurityError"); } });
  });
  await visit(page);
  await playground(page);
});

test("switched off, there is no first screen and no way to it", async ({ page }) => {
  let off = false;
  await page.route("**/reel.js", async (route) => {
    const text = await (await route.fetch()).text(), turned = text.replace("const ON = true;", "const ON = false;");
    off = turned !== text;
    await route.fulfill({ body: turned, contentType: "text/javascript" });
  });
  await visit(page);
  expect(off).toBe(true);
  await playground(page);
  await page.click("#version-pill");
  await expect(page.locator("#about-ref")).toBeVisible();
  await expect(page.locator("#about-reel")).toBeHidden();
});

test("every number is found once, and every mix of their values compiles", async ({ page }) => {
  await visitReel(page);
  await button(page, "Play").click();
  await sounds(page);
  for (const p of PIECES) {
    if (p !== PIECES[0]) await spine(page, p.name).click();
    await expect(stage(page).locator(".n")).toHaveText(p.flips.map(([, was]) => was));
    const mixes = Array.from({ length: 2 ** p.flips.length }, (_, m) => textOf(p, p.flips.map((_, k) => k).filter((k) => m >> k & 1)));
    expect(new Set(mixes).size).toBe(mixes.length);
    const bad = await page.evaluate(async (texts) => {
      const m = await import("/fugue_wasm.js" as any), out: string[] = [];
      await m.default({ module_or_path: "/fugue_wasm_bg.wasm" });
      for (const t of texts) try { new m.Engine(t).free(); } catch (e) { out.push(String(e)); }
      return out;
    }, mixes);
    expect(bad, p.name).toEqual([]);
  }
});

test("a number that is not on its line once is no button, and the others are", async ({ page }) => {
  await page.route("**/patches/endless-accelerando.fugue", async (route) => {
    const text = await (await route.fetch()).text();
    await route.fulfill({ body: text.replace("exp(-28 * age)", "exp(-28 * age) * 28 / 28"), contentType: "text/plain" });
  });
  await visitReel(page);
  await spine(page, "Endless accelerando").click();
  await sounds(page);
  await expect(stage(page).locator(".n")).toHaveText(["330", "9"]);
});

for (const p of PIECES) {
  test(`${p.name}: each number turns by itself, and the slab says what it is`, async ({ page }) => {
    await visitReel(page);
    if (p === PIECES[0]) await expect(stage(page).locator(".code")).toContainText("level = 0.8");
    await (p === PIECES[0] ? button(page, "Play") : spine(page, p.name)).click();
    await sounds(page);
    expect(await editorText(page), "as it starts").toBe(textOf(p));
    await captioned(page, p);
    const low = () => stage(page).locator(".low").evaluate((e) => e.getBoundingClientRect().height), height = await low();
    const on: number[] = [], all = p.flips.map((_, k) => k);
    // Each to its other value, and back in the same order: so most mixes with one, some and all of them turned.
    for (const k of [...all, ...all]) {
      await answered(page, "swapped", () => number(page, k).click());
      if (on.includes(k)) on.splice(on.indexOf(k), 1); else on.push(k);
      const says = p.flips[k][3];
      await expect(stage(page).locator(".n")).toHaveText(p.flips.map(([, was, now], j) => on.includes(j) ? now : was));
      expect(await editorText(page), `turned: ${on}`).toBe(textOf(p, on));
      await expect(stage(page).locator(".low p:visible")).toHaveText(`${p.name} — ${says}${p.credit}`);
      await expect(reel(page).locator("[aria-live=polite]")).toHaveText(`${says}.`);
      await expect(number(page, k)).toHaveAccessibleName(`${p.flips[k][on.includes(k) ? 2 : 1]}, ${says}. ${HINT}`);
      expect(await low(), "the slab keeps its height").toBe(height);
    }
    // They go when another piece comes.
    const other = PIECES[p === PIECES[1] ? 2 : 1];
    await answered(page, "loaded", () => spine(page, other.name).click());
    await captioned(page, other);
    await answered(page, "loaded", () => spine(page, p.name).click());
    await captioned(page, p);
  });
}

test("the tempo turns where the music is: the bar goes on", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Undertow").click();
  await sounds(page);
  await page.waitForFunction(() => (window as any).__engine.tap?.[1] > 1.3, undefined, { timeout: 20_000 * slow() });
  const at = () => page.evaluate(async () => {
    const { playground } = await import("/main.js" as any), { tap, builds } = (window as any).__engine;
    return { time: playground.analyser.context.currentTime as number, bars: tap[1] as number, bar: builds.at(-1).samples_per_cycle / 48000 as number };
  });
  const before = await at();
  await answered(page, "swapped", () => number(page).click());
  await page.waitForFunction(() => (window as any).__engine.tap);
  const after = await at();
  expect(before.bar / after.bar).toBeCloseTo(132 / 106, 3);
  // On from the bar it was in, by no more than the time between; a tap is up to a few hundredths old.
  expect(after.bars).toBeGreaterThan(before.bars);
  expect(after.bars - before.bars).toBeLessThan((after.time - before.time + 0.1) / after.bar);
});

test("Play plays the first piece, and each spine its own, with its caption and credit", async ({ page }) => {
  await visitReel(page);
  await expect(stage(page).locator(".low")).toBeHidden();
  await button(page, "Play").click();
  await sounds(page);
  expect(await plays(page)).toBe("stair");
  await captioned(page, PIECES[0]);
  for (const [i, voice] of [[2, "kick"], [1, "drums"], [0, "stair"]] as [number, string][]) {
    await answered(page, "loaded", () => spine(page, PIECES[i].name).click());
    await sounds(page);
    expect(await plays(page)).toBe(voice);
    await captioned(page, PIECES[i]);
  }
  const author = await page.locator(".about-credit a").first().textContent();
  expect(PIECES[2].credit).toBe(`By ${author}.`);
  // One context, one engine at a time.
  expect(await builds(page)).toEqual(["loaded", "loaded", "loaded", "loaded"]);
});

test("a spine clicked before Play plays its piece, and nothing of the others stays open", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Endless accelerando").click();
  await sounds(page);
  expect(await plays(page)).toBe("drums");
  await answered(page, "loaded", () => spine(page, "Endless stair").click());
  await page.keyboard.press("Escape");
  await playground(page);
  expect(await openTabs(page)).toEqual(["undertow.fugue", "endless-stair.fugue"]);
});

test("each piece has its time, then the next plays, then comes Now you.", async ({ page }) => {
  await visitReel(page, "/index.html?reel-seconds=1.5");
  await press(page, "Play");
  await expect(button(page, "Stop")).toBeFocused();
  for (const [i, voice] of ["stair", "drums", "kick"].entries()) {
    await expect(stage(page).locator(".low .about b")).toHaveText(PIECES[i].name, { timeout: 20_000 });
    await expect.poll(() => plays(page), { timeout: 20_000 }).toBe(voice);
    if (i) await expect(button(page, "Stop"), "the focus goes along").toBeFocused();
  }
  await expect(reel(page).getByRole("heading", { name: "Now you." })).toBeVisible({ timeout: 20_000 });
  await expect(reel(page).locator("[aria-live=polite]")).toHaveText("Now you.");
  await expect(button(page, "Plug in a guitar")).toBeFocused();
  expect(await builds(page)).toEqual(["loaded", "loaded", "loaded"]);
  await sounds(page);
});

// How strong the sound is between two frequencies, in dB, over two seconds.
const band = (page: Page, lo: number, hi: number) => page.evaluate(async ([lo, hi]) => {
  const { playground } = await import("/main.js" as any), ear = playground.analyser, x = new Float32Array(ear.frequencyBinCount), hz = ear.context.sampleRate / ear.fftSize;
  let sum = 0;
  for (let n = 0; n < 100; n++) {
    await new Promise((r) => setTimeout(r, 20));
    ear.getFloatFrequencyData(x);
    for (let k = Math.ceil(lo / hz); k * hz < hi; k++) sum += 10 ** (x[k] / 10);
  }
  return 10 * Math.log10(sum);
}, [lo, hi]);

test("the number changes the text and the sound, and changes them back", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Undertow").click();
  await sounds(page);
  await expect(stage(page).locator(".hint")).toHaveText(HINT);
  await expect(number(page, 1)).toHaveAccessibleName(`249Hz, the bass filter: higher is brighter. ${HINT}`);
  expect(await knobInEngine(page, "bass.cut")).toBeCloseTo(249, 0);
  await answered(page, "swapped", () => number(page, 1).click());
  await expect(number(page, 1)).toHaveText("700Hz");
  await expect(stage(page).locator(".hint"), "it is the tempo's").toHaveText(HINT);
  await expect.poll(() => knobInEngine(page, "bass.cut")).toBeCloseTo(700, 0);
  expect(await editorText(page)).toBe(shipped("undertow.fugue").replace("800Hz) 249Hz", "800Hz) 700Hz"));
  await number(page, 1).focus();
  await answered(page, "swapped", () => page.keyboard.press("Enter"));
  await expect(number(page, 1)).toHaveText("249Hz");
  await expect(number(page, 1), "the focus stays on it").toBeFocused();
  await expect.poll(() => knobInEngine(page, "bass.cut")).toBeCloseTo(249, 0);
  expect(await editorText(page)).toBe(shipped("undertow.fugue"));
  await answered(page, "swapped", () => number(page).click());
  await expect(stage(page).locator(".hint s")).toHaveText("106bpm");
  await number(page, 1).focus();
  await answered(page, "swapped", () => page.keyboard.press("Space"));
  await expect(number(page, 1)).toHaveText("700Hz");
});

test("the kick is heard an octave up", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Endless accelerando").click();
  await sounds(page);
  // 330 radians a second are 53 Hz, 660 are 105.
  const tilt = async () => (await band(page, 90, 130)) - (await band(page, 35, 65));
  const before = await tilt();
  await answered(page, "swapped", () => number(page).click());
  await page.waitForTimeout(300);
  expect(await tilt()).toBeGreaterThan(before + 6);
});

test("the stair climbs four times as fast, and as before when changed back", async ({ page }) => {
  await visitReel(page);
  await button(page, "Play").click();
  await sounds(page);
  // The sines alone: in the hall is also where they were before.
  await page.evaluate(() => { ([...document.querySelectorAll(".channel-strip")].find((s) => s.querySelector(".key")!.textContent === "hall")!.querySelector(".mute") as HTMLElement).click(); });
  await page.waitForTimeout(1500);
  // The strongest partial's climb in octaves a second, by a finer ear than the page's.
  const climb = () => page.evaluate(async () => {
    const { playground } = await import("/main.js" as any), ctx = playground.analyser.context, ear = ctx.createAnalyser();
    ear.fftSize = 8192;
    ear.smoothingTimeConstant = 0;
    playground.analyser.connect(ear);
    const x = new Float32Array(ear.frequencyBinCount), hz = ctx.sampleRate / ear.fftSize;
    const top = (lo: number, hi: number) => {
      ear.getFloatFrequencyData(x);
      let best = Math.ceil(lo / hz);
      for (let k = best; k * hz < hi; k++) if (x[k] >= x[k - 1] && x[k] > x[k + 1] && (x[k] > x[best] || x[best] < x[best - 1])) best = k;
      const [a, b, c] = [x[best - 1], x[best], x[best + 1]];
      return (best + (a - c) / (2 * (a - 2 * b + c))) * hz;
    };
    await new Promise((r) => setTimeout(r, 400));
    const t0 = ctx.currentTime, f0 = top(600, 1200);
    await new Promise((r) => setTimeout(r, 500));
    const t1 = ctx.currentTime, f1 = top(f0 * 1.02, f0 * 1.9);
    ear.disconnect();
    return Math.log2(f1 / f0) / (t1 - t0);
  });
  // Once round its phasor a sine climbs ten octaves.
  const about = async (want: number) => expect(Math.abs(await climb() / want - 1), `${want} octaves a second`).toBeLessThan(0.15);
  await about(0.25);
  await answered(page, "swapped", () => number(page).click());
  await about(1);
  await answered(page, "swapped", () => number(page).click());
  await about(0.25);
});

test("after a change the piece stays, and after a change back it goes on", async ({ page }) => {
  await visitReel(page, "/index.html?reel-seconds=1.5");
  await button(page, "Play").click();
  await sounds(page);
  await number(page).click();
  await number(page, 1).click();
  await number(page).click(); // one is back, one is not
  await page.waitForTimeout(3000);
  await expect(stage(page).locator(".low .about b")).toHaveText("Endless stair");
  await number(page, 1).click();
  await expect(stage(page).locator(".low .about b")).toHaveText("Endless accelerando", { timeout: 10_000 });
  await answered(page, "loaded", () => spine(page, "Endless stair").click());
  await expect(stage(page).locator(".n"), "as it began when it comes again").toHaveText(["0.025Hz", "0.8"]);
});

test("a changed text that does not compile is put back, and the sound goes on", async ({ page }) => {
  await page.route("**/reel.js", async (route) => {
    const text = await (await route.fetch()).text();
    await route.fulfill({ body: text.replace('now: "0.1Hz"', 'now: "0.1Hz +"'), contentType: "text/javascript" });
  });
  await visitReel(page);
  await button(page, "Play").click();
  await sounds(page);
  await answered(page, "swapped", () => number(page).click());
  await expect(number(page)).toHaveText("0.025Hz");
  await expect(stage(page).locator(".hint")).toHaveText(HINT);
  expect(await editorText(page)).toBe(textOf(PIECES[0]));
  await sounds(page);
  await page.keyboard.press("Escape");
  await expect(page.locator("#engine-state")).toHaveText("running");
  await expect(page.locator("#boot-error")).toBeHidden();
});

test("Stop stops, and Play begins again with the first piece as shipped", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Undertow").click();
  await sounds(page);
  await answered(page, "swapped", () => number(page, 1).click());
  await press(page, "Stop");
  await expect(page.locator("#engine-state")).toHaveText("idle");
  await expect(button(page, "Play")).toBeFocused();
  await expect(stage(page).locator(".hor path"), "the spectrum falls flat").toHaveAttribute("d", /^M0 101(L[\d.]+ 100\.0)+L1000 101Z$/, { timeout: 10_000 });
  await answered(page, "loaded", () => button(page, "Play").click());
  await sounds(page);
  await captioned(page, PIECES[0]);
  await answered(page, "loaded", () => spine(page, "Undertow").click());
  await expect(number(page, 1)).toHaveText("249Hz");
  await expect.poll(() => knobInEngine(page, "bass.cut")).toBeCloseTo(249, 0);
  await page.keyboard.press("Escape");
  expect(await openTabs(page), "one tab for it, not two").toEqual(["undertow.fugue"]);
});

test("the spectrum stands while a piece plays, and Undertow's steps light", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Undertow").click();
  await sounds(page);
  const top = () => stage(page).locator(".hor path").evaluate((p) => Math.min(...[...p.getAttribute("d")!.matchAll(/L[\d.]+ ([\d.]+)/g)].map((m) => +m[1])));
  await expect.poll(top).toBeLessThan(70);
  // The kick's are in a number, on the accent, so there they light in the other colours.
  for (const steps of [".l > .s", ".n .s"]) await page.waitForFunction((steps) => {
    const lit = document.querySelector(`#reel .fr.open ${steps} .lit`);
    return lit?.textContent === "1" && getComputedStyle(lit).backgroundColor !== getComputedStyle(lit.closest(".l > *")!).backgroundColor;
  }, steps, { timeout: 10_000 });
});

test("Now you. has the guitar, the keys and the playground on a wide screen, and the voice for the guitar on a phone", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Now you.").click();
  const names = () => stage(page).getByRole("button").evaluateAll((bs) => bs.filter((b: any) => b.offsetParent).map((b: any) => b.innerText.replace(/\s+/g, " ").trim()));
  expect(await names()).toEqual(["Plug in a guitar Through an audio interface.", "Play the keys Plug in a MIDI keyboard.", "Open the playground"]);
  await expect(reel(page).getByRole("heading", { name: "Play an instrument" })).toBeVisible();
  await page.setViewportSize({ width: 390, height: 780 });
  expect(await names()).toEqual(["Use your voice A microphone and headphones.", "Open the playground"]);
  // The focus goes to the first of them there too.
  await spine(page, "Undertow").focus();
  await page.keyboard.press("Enter");
  await expect(button(page, "Stop")).toBeVisible();
  await press(page, "Now you.");
  await expect(button(page, "Use your voice")).toBeFocused();
});

test("Open the playground: the sound goes on without a gap, and the changed text is in the editor", async ({ page }) => {
  await visitReel(page);
  await button(page, "Play").click();
  await sounds(page);
  await answered(page, "swapped", () => number(page).click());
  await spine(page, "Now you.").click();
  // The least peak of any 43 ms while the reel closes. The stair is one steady tone.
  await page.waitForTimeout(500);
  const least = page.evaluate(async () => {
    const { playground } = await import("/main.js" as any), ear = playground.analyser, x = new Float32Array(ear.fftSize), ctx = ear.context;
    // The audio clock beside the wall's: a context held for a moment falls behind.
    let least = Infinity;
    const lead = ctx.currentTime * 1000 - performance.now();
    (window as any).__listening = true;
    for (const end = ctx.currentTime + 2; ctx.currentTime < end;) {
      ear.getFloatTimeDomainData(x);
      least = Math.min(least, x.reduce((m: number, v: number) => Math.max(m, Math.abs(v)), 0));
      await new Promise((r) => setTimeout(r, 10));
    }
    return { least, behind: lead - (ctx.currentTime * 1000 - performance.now()), same: playground.analyser === ear, state: ctx.state };
  });
  await page.waitForFunction(() => (window as any).__listening);
  const played = () => page.evaluate(() => (window as any).__engine.tap[0] as number);
  const from = await played();
  await button(page, "Open the playground").click();
  await playground(page);
  await expect(page.locator("#play")).toBeFocused();
  await expect(page.locator("#play")).toHaveAttribute("title", "Pause");
  const heard = await least;
  expect(heard.least).toBeGreaterThan(0.01);
  expect(heard.behind, "ms the sound stood still").toBeLessThan(150);
  expect(heard).toMatchObject({ same: true, state: "running" });
  expect(await played(), "the same engine, further on").toBeGreaterThan(from + 48_000);
  expect(await builds(page), "nothing is built for it").toEqual(["loaded", "swapped"]);
  expect(await activeFile(page)).toBe("endless-stair.fugue");
  expect(await editorText(page)).toBe(textOf(PIECES[0], [0]));
  // It was seen: the next visit is to the playground.
  await page.reload();
  await expect(page.locator("#boot-splash")).toHaveCount(0, { timeout: 20_000 });
  await playground(page);
});

for (const [name, file, control] of [
  ["Use your voice", "sing.fugue", "#plug"],
  ["Play the keys", "stillwater.fugue", "#midi-enable"],
  ["Plug in a guitar", "play-along.fugue", "#plug"],
]) {
  test(`${name} opens ${file}, and asks for nothing`, async ({ page }) => {
    await page.addInitScript(() => {
      const w = window as any;
      w.__asked = 0;
      MediaDevices.prototype.getUserMedia = async () => { w.__asked++; throw new Error("asked"); };
      (navigator as any).requestMIDIAccess = async () => { w.__asked++; throw new Error("asked"); };
    });
    await visitReel(page);
    await button(page, "Play").click();
    await sounds(page);
    await spine(page, "Now you.").click();
    if (name === "Use your voice") await page.setViewportSize({ width: 390, height: 780 }); // a phone's
    await answered(page, "loaded", () => button(page, name).click());
    await playground(page);
    expect(await activeFile(page)).toBe(file);
    await expect(page.locator(control)).toBeVisible();
    if (name === "Play the keys") await expect(page.locator(".channel-strip", { hasText: "keys" }).locator(".arm")).toBeVisible();
    expect(await page.evaluate(() => (window as any).__asked)).toBe(0);
  });
}

test("Escape closes it, and the About card opens it again", async ({ page }) => {
  await visitReel(page);
  // The Playground's own keys do nothing under it.
  await page.keyboard.press("ControlOrMeta+Enter");
  await page.waitForTimeout(1500);
  await page.keyboard.press("Escape");
  await playground(page);
  await expect(page.locator("#play")).toBeFocused();
  expect(await builds(page)).toEqual([]);
  expect(await activeFile(page)).toBe("undertow.fugue");
  // An edit of the visitor's own is not touched by the piece of the same name.
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.insertText("// mine\n");
  const mine = await editorText(page);
  await page.click("#play");
  await sounds(page);
  await page.click("#version-pill");
  await page.click("#about-reel");
  await expect(button(page, "Play")).toBeVisible();
  await expect(page.locator("#engine-state")).toHaveText("idle");
  await spine(page, "Undertow").click();
  await sounds(page);
  await page.keyboard.press("Escape");
  await playground(page);
  expect(await activeFile(page)).toBe("undertow-2.fugue");
  await page.click('.file-tab[data-file="undertow.fugue"] .tab-open');
  expect(await editorText(page)).toBe(mine);
});

test("audio that cannot start leaves the visitor with the page and its message", async ({ page }) => {
  await page.addInitScript(() => { AudioWorklet.prototype.addModule = async () => { throw new Error("no worklet"); }; });
  await visitReel(page);
  await button(page, "Play").click();
  await playground(page);
  await expect(page.locator("#boot-error-head")).toHaveText("audio did not start");
});

test("the system takes the audio: Play is there, and goes on", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Undertow").click();
  await sounds(page);
  await page.evaluate(async () => { await (await import("/main.js" as any)).playground.analyser.context.suspend(); });
  await expect(button(page, "Play")).toBeVisible();
  await button(page, "Play").click();
  await expect(button(page, "Stop")).toBeVisible();
  await sounds(page);
  expect(await builds(page), "from where it was").toEqual(["loaded"]);
});

test("the text ends on a whole line, and the number is in view, at any size", async ({ page }) => {
  await visitReel(page);
  await spine(page, "Undertow").click();
  await sounds(page);
  for (const [width, height] of [[1280, 800], [1280, 781], [1366, 650], [1024, 640], [1100, 480], [1440, 900], [390, 780], [390, 664], [360, 640], [844, 390]]) {
    await page.setViewportSize({ width, height });
    await page.waitForTimeout(400);
    const at = await stage(page).evaluate((fr) => {
      const code = fr.querySelector(".code")!, box = code.getBoundingClientRect(), lh = parseFloat(getComputedStyle(code).lineHeight);
      const n = fr.querySelector(".n")!.getBoundingClientRect(), hint = fr.querySelector(".hint")!.getBoundingClientRect();
      const hintEnd = fr.querySelector(".hint span")!.getBoundingClientRect().right;
      return { lines: box.height / lh, scrolled: code.scrollTop / lh, number: n.top >= box.top - 3 && hint.bottom <= box.bottom + 1 && n.right <= box.right, hint: hintEnd <= box.right };
    });
    expect(Math.abs(at.lines - Math.round(at.lines)), `${width}×${height}: ${JSON.stringify(at)}`).toBeLessThan(0.02);
    expect(Math.abs(at.scrolled - Math.round(at.scrolled)), `${width}×${height}`).toBeLessThan(0.05);
    expect(at, `${width}×${height}`).toMatchObject({ number: true, hint: true });
    // Every closed spine shows its name and credit whole.
    const cut = await reel(page).locator(".fr:not(.open) .shut").evaluateAll((bs) => bs.filter((b) => {
      const box = b.getBoundingClientRect(), parts = [...b.querySelectorAll("b, em")].map((e) => e.getBoundingClientRect());
      const over = parts[1] && !(parts[0].bottom <= parts[1].top + 1 || parts[0].right <= parts[1].left + 1);
      return over || parts.some((r) => r.bottom > box.bottom + 1 || r.right > box.right + 1);
    }).map((b) => b.textContent));
    expect(cut, `${width}×${height}`).toEqual([]);
  }
});

test("on a phone every number is within reach of a finger, and stays under it as it turns", async ({ browser }) => {
  test.setTimeout(120_000);
  const { viewport, deviceScaleFactor, hasTouch } = devices["Pixel 5"];
  for (const size of [viewport, { width: 360, height: 640 }, { width: 390, height: 664 }, { width: 412, height: 839 }]) {
    const page = await browser.newPage({ viewport: size, deviceScaleFactor, hasTouch, storageState: { cookies: [], origins: [] } });
    await visitReel(page);
    for (const p of PIECES) {
      await (p === PIECES[0] ? button(page, "Play") : spine(page, p.name)).tap();
      await sounds(page);
      const inView = (sel: string) => stage(page).locator(sel).evaluate((el) => {
        const box = el.getBoundingClientRect(), code = el.closest(".code")!.getBoundingClientRect();
        return box.top > code.top - 1 && box.bottom < code.bottom + 1;
      });
      await page.waitForTimeout(400); // the stage has grown
      expect(await inView(".hint"), `${size.width}: ${p.name}, the hint is in view`).toBe(true);
      const low = () => stage(page).locator(".low").evaluate((e) => e.getBoundingClientRect().height), height = await low();
      for (const k of p.flips.keys()) {
        const where = `${size.width}: ${p.flips[k][3]}`;
        await number(page, k).scrollIntoViewIfNeeded();
        await page.waitForTimeout(150);
        // The finger's room round it: how far each way a tap is still its own, up to 22 px.
        const at = () => number(page, k).evaluate((n) => {
          const box = n.getBoundingClientRect(), x = box.x + box.width / 2, y = box.y + box.height / 2, code = n.closest(".code")!.getBoundingClientRect();
          const own = (dx: number, dy: number) => { let d = 0; while (d < 21 && document.elementFromPoint(x + dx * (d + 1), y + dy * (d + 1))?.closest(".n") === n) d++; return d; };
          return { y, whole: box.left >= code.left && box.right <= code.right && box.top >= code.top - 1 && box.bottom <= code.bottom + 1, wide: own(-1, 0) + own(1, 0), high: own(0, -1) + own(0, 1) };
        });
        const before = await at();
        expect(before.whole, where).toBe(true);
        expect(before.wide, `${where}: ${JSON.stringify(before)}`).toBeGreaterThanOrEqual(40);
        // In the lowest row, half of what is under it is the spectrum's.
        expect(before.high, `${where}: ${JSON.stringify(before)}`).toBeGreaterThanOrEqual(30);
        await answered(page, "swapped", () => number(page, k).tap());
        await expect(number(page, k)).toHaveText(p.flips[k][2]);
        expect(await low(), `${where}, the slab keeps its height`).toBe(height);
        expect(Math.abs((await at()).y - before.y), `${where} stays under the finger`).toBeLessThan(2);
      }
      // The browser's own bar comes and goes: the number touched last stays in view.
      await page.setViewportSize({ width: size.width, height: size.height - 30 });
      await page.waitForTimeout(200);
      expect(await inView(`.n[data-flip="${p.flips.length - 1}"]`), `${size.width}: ${p.name}, in a lower window`).toBe(true);
      await page.setViewportSize(size);
    }
    await page.close();
  }
});

test("in a window as low as a phone's on its side, Play and every choice can be reached", async ({ page }) => {
  for (const [width, height] of [[844, 390], [667, 375], [1100, 480]]) {
    await page.setViewportSize({ width, height });
    await page.evaluate(() => localStorage.clear()).catch(() => {});
    await visitReel(page);
    await expect(button(page, "Play")).toBeInViewport({ ratio: 1 });
    await spine(page, "Now you.").click();
    await button(page, "Open the playground").scrollIntoViewIfNeeded();
    await expect(button(page, "Open the playground")).toBeInViewport({ ratio: 1 });
  }
});

test("with reduced motion nothing but the spectrum moves", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await visitReel(page);
  await button(page, "Play").click();
  await sounds(page);
  await number(page).click();
  await spine(page, "Undertow").click();
  expect(await reel(page).evaluate((r) => r.getAnimations({ subtree: true }).length)).toBe(0);
  for (const el of await page.locator("#reel .fr").all()) expect(await el.evaluate((e) => getComputedStyle(e).transitionProperty)).toBe("none");
});
