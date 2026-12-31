// The Playground's audio in a real browser: start, stop, song switches,
// failures and permissions. An init script counts AudioContexts, MIDI
// requests and HTMLMediaElement plays, and listens in on the worklet's port.

import { test, expect, Page } from "@playwright/test";
import { hearEngine, knobInEngine, slow, openSong } from "./browser";
import { worklet, example } from "./worklet-harness";

async function open(page: Page) {
  await page.addInitScript(() => {
    const w = window as any;
    w.__t = { contexts: 0, closed: 0, midi: 0, mediaPlays: 0, acks: [] as any[], fatal: [] as string[] };
    const AC = window.AudioContext;
    w.AudioContext = class extends AC {
      constructor(o?: any) { super(o); w.__t.contexts++; }
      close() { w.__t.closed++; return super.close(); }
    };
    if (navigator.requestMIDIAccess) {
      const req = navigator.requestMIDIAccess.bind(navigator);
      (navigator as any).requestMIDIAccess = (o: any) => { w.__t.midi++; return req(o); };
    }
    const play = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function () { w.__t.mediaPlays++; return play.call(this); };
    const Node = window.AudioWorkletNode;
    w.AudioWorkletNode = class extends Node {
      constructor(c: any, n: string, o: any) {
        super(c, n, o);
        this.port.addEventListener("message", (e: MessageEvent) => {
          if (e.data.ok) w.__t.acks.push({ ok: e.data.ok, manifest: new TextDecoder().decode(e.data.manifest) });
          if (e.data.fatal) w.__t.fatal.push(e.data.fatal);
          if (!e.data.tap) return;
          w.__t.clock = e.data.tap[0]; // samples the engine has played
          const built = w.__t.acks.at(-1);
          if (built) built.from ??= w.__t.clock; // the first that was told of this one
        });
      }
    };
  });
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content");
  await page.waitForTimeout(800);
}

// The worklet's module does not load before `__letGo()`.
const holdWorklet = (page: Page) => page.addInitScript(() => {
  const add = AudioWorklet.prototype.addModule;
  const held = new Promise<void>((r) => { (window as any).__letGo = r; });
  AudioWorklet.prototype.addModule = async function (url: string, o?: any) {
    if (String(url).endsWith("processor.js")) await held;
    return add.call(this, url, o);
  };
});

const t = (page: Page) => page.evaluate(() => (window as any).__t);
const engineState = (page: Page) => page.locator("#engine-state").innerText();
// The master strip's dB readout, as a number (−∞ reads as −200).
async function masterDb(page: Page) {
  const s = (await page.locator(".master-strip .db-readout").innerText()).replace("−", "-");
  return s.includes("∞") ? -200 : parseFloat(s);
}

test("nothing starts before a click; the first click plays", async ({ page }) => {
  await open(page);
  expect((await t(page)).contexts, "no AudioContext before a gesture").toBe(0);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await page.waitForTimeout(1500);
  expect(await masterDb(page)).toBeGreaterThan(-40);
  const s = await t(page);
  expect(s.contexts).toBe(1);
  expect(s.mediaPlays, "the iOS silent-switch unlock plays its silent loop").toBeGreaterThan(0);
});

test("a double click on play starts one engine", async ({ page }) => {
  await open(page);
  await page.dblclick("#play");
  await page.waitForTimeout(2500);
  const s = await t(page);
  expect(s.contexts).toBe(1);
  expect(s.acks.filter((a: any) => a.ok === "loaded").length).toBe(1);
});

// The worklet takes a second to load, as on a phone, or three, as on a slow one: then the
// sound begins more than a second after the tap that hurried it.
for (const ms of [1000, 3000]) test(`play shows that it loads, and hurried taps do not leave the page paused: a load of ${ms} ms`, async ({ page }) => {
  await page.addInitScript((ms) => {
    const add = AudioWorklet.prototype.addModule;
    AudioWorklet.prototype.addModule = async function (url: string, o?: any) {
      if (String(url).endsWith("processor.js")) await new Promise((r) => setTimeout(r, ms));
      return add.call(this, url, o);
    };
  }, ms);
  await open(page);
  const play = page.locator("#play");
  await play.click();
  await expect(play).toHaveClass(/\bloading\b/, { timeout: 500 });
  await expect(play).toHaveAttribute("aria-busy", "true");
  await page.waitForTimeout(700);
  await play.click(); // it still loads
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await play.click(); // the same burst, just after the sound began
  await page.waitForTimeout(800);
  await expect(page.locator("#engine-state")).toHaveText("running");
  await expect(play).not.toHaveClass(/\bloading\b/);
  expect(await masterDb(page)).toBeGreaterThan(-40);
  // A tap with no hurry before it pauses as ever.
  await page.waitForTimeout(500);
  await play.click();
  await expect(page.locator("#engine-state")).toHaveText("paused");
});

// What is asked for while the engine loads: the worklet's module is held back until the test lets it go, and Play is
// pressed before. What plays is told by the last engine built, against one made here of the text that is shown.
for (const [what, act] of [
  ["an edit", async (page: Page) => {
    await page.click("#editor-mount");
    await page.keyboard.press("ControlOrMeta+End");
    await page.keyboard.insertText("\nprocess late { out = sine(330Hz) * 0.3 }\nlate -> out\n");
    await page.keyboard.press("ControlOrMeta+Enter");
  }],
  ["another file", async (page: Page) => { await openSong(page, "scratch-jam.fugue"); }],
  ["another file, and an edit of it", async (page: Page) => {
    await openSong(page, "scratch-jam.fugue");
    await page.click("#editor-mount");
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.insertText("process late { out = sine(330Hz) * 0.3 }\nlate -> out\n");
    await page.keyboard.press("ControlOrMeta+Enter");
  }],
] as [string, (page: Page) => Promise<void>][]) {
  test(`${what} while the engine loads is what plays`, async ({ page }) => {
    await holdWorklet(page);
    await open(page);
    await page.click("#play");
    await expect(page.locator("#play")).toHaveClass(/\bloading\b/);
    await act(page);
    // The page's own copy of what it shows, all of it: the editor draws only the lines near the window.
    await page.evaluate(() => dispatchEvent(new Event("pagehide")));
    const { active, files } = await page.evaluate(() => JSON.parse(localStorage.getItem("fugue.files") ?? '{"active":"scratch-jam.fugue","files":{}}'));
    const want = await page.evaluate(async ([file, text]) => {
      const wasm = await import("/fugue_wasm.js" as string);
      await wasm.default();
      return new wasm.Engine(text ?? await (await fetch(`/patches/${file}`)).text()).manifest() as string;
    }, [active, files[active]]);
    await page.evaluate(() => (window as any).__letGo());
    await expect.poll(async () => (await t(page)).acks.at(-1)?.manifest === want, { message: "the text on the screen is built", timeout: 20_000 * slow() }).toBe(true);
    await expect(page.locator("#engine-state")).toHaveText("running");
    await expect.poll(async () => (await t(page)).acks.at(-1).from, { message: "and plays", timeout: 20_000 }).toBeDefined();
    expect((await t(page)).contexts).toBe(1);
  });
}

test("a knob turned while the engine loads is where the engine has it", async ({ page }) => {
  await holdWorklet(page);
  await hearEngine(page);
  await open(page);
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("process v {\n    amp = param.lin(0, 1) 0.1\n    out = sine(220Hz) * amp\n}\nv -> out\n");
  await page.click("#play");
  await expect(page.locator("#play")).toHaveClass(/\bloading\b/);
  const box = (await page.locator('.cm-param-knob[title^="v.amp"]').boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2 - 60, { steps: 4 });
  await page.mouse.up();
  const written = parseFloat(/\) ([\d.]+)/.exec(await page.locator(".cm-line").nth(1).innerText())![1]);
  expect(written).toBeGreaterThan(0.3);
  await page.evaluate(() => (window as any).__letGo());
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 30_000 });
  await expect.poll(() => knobInEngine(page, "v.amp"), "the engine's knob, against the text's").toBeCloseTo(written, 2);
});

test("after a failed edit the play button still says that the song sounds", async ({ page }) => {
  await open(page);
  const play = page.locator("#play");
  await play.click();
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await edit(page, "process main { out = nonsense }\nmain -> out\n");
  await expect(page.locator("#boot-error-head")).toHaveText("compile error");
  await expect(play).toHaveClass(/\bon\b/);
  await expect(play).toHaveAttribute("title", "Pause");
  // Pressed, it pauses and says so; pressed again, it plays.
  await play.click();
  await expect(play).not.toHaveClass(/\bon\b/);
  await expect(play).toHaveAttribute("title", "Play");
  await play.click();
  await expect(play).toHaveClass(/\bon\b/);
  // The mended edit is heard.
  await edit(page, "process main { out = sine(220Hz) * 0.3 }\nmain -> out\n");
  await expect(page.locator("#engine-state")).toHaveText("running");
  await page.waitForTimeout(1000);
  expect(await masterDb(page)).toBeGreaterThan(-20);
});

test("a first patch that does not build shows Play, and Play tries the mended text", async ({ page }) => {
  await open(page);
  const play = page.locator("#play");
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("process main { out = nonsense }\nmain -> out\n");
  await play.click();
  await expect(page.locator("#boot-error-head")).toHaveText("compile error", { timeout: 10_000 });
  await expect(play).not.toHaveClass(/\bon\b/);
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("process main { out = sine(220Hz) * 0.3 }\nmain -> out\n");
  await play.click();
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
});

for (const [who, take] of [
  ["the system taking the audio", () => { (window as any).__ctx.suspend(); }],
  ["leaving the page", () => { dispatchEvent(new Event("pagehide")); }],
] as [string, () => void][]) {
  test(`${who} shows as paused, and one tap brings the sound back`, async ({ page }) => {
    await page.addInitScript(() => {
      const AC = window.AudioContext;
      window.AudioContext = class extends AC {
        constructor(o?: any) { super(o); (window as any).__ctx = this; }
      };
    });
    await open(page);
    await page.click("#play");
    await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
    await page.evaluate(take);
    await expect(page.locator("#engine-state")).toHaveText("paused");
    await expect(page.locator("#play")).not.toHaveClass(/\bon\b/);
    const { mediaPlays } = await t(page);
    await page.click("#play");
    await expect(page.locator("#engine-state")).toHaveText("running");
    expect(await page.evaluate(() => (window as any).__ctx.state)).toBe("running");
    expect((await t(page)).mediaPlays, "the iOS silent-switch unlock plays again").toBeGreaterThan(mediaPlays);
  });
}

test("stop closes the audio; play starts again from the top", async ({ page }) => {
  await open(page);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await page.click("#stop");
  await expect(page.locator("#engine-state")).toHaveText("idle");
  expect((await t(page)).closed, "the context is closed, the worklet with it").toBe(1);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  expect((await t(page)).contexts).toBe(2);
});

for (const button of ["#stop", "#play"]) {
  test(`the meters fall to silence at ${button === "#stop" ? "Stop" : "Pause"}`, async ({ page }) => {
    await open(page);
    await page.click("#play");
    await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
    await expect.poll(() => masterDb(page)).toBeGreaterThan(-40);
    await page.click(button);
    await page.waitForTimeout(3000);
    const read = await page.locator(".channel-strip .db-readout").allInnerTexts();
    expect(read.length).toBeGreaterThan(1);
    expect(new Set(read)).toEqual(new Set(["−∞"]));
    const wide = await page.locator(".master-strip .rms").evaluate((el) => el.getBoundingClientRect().width);
    expect(wide).toBeLessThan(1);
  });
}

const SONGS = ["slipstream.fugue", "undertow.fugue", "stillwater.fugue", "funk-break.fugue", "scratch-jam.fugue"];
// What an engine of each song tells of itself, by an engine made here and not by the page.
const manifests = (page: Page) => page.evaluate(async (songs) => {
  const wasm = await import("/fugue_wasm.js" as string);
  await wasm.default();
  const out: Record<string, string> = {};
  for (const song of songs) out[song] = new wasm.Engine(await (await fetch(`/patches/${song}`)).text()).manifest();
  return out;
}, SONGS);

// Every switch, once the engine has had the time to build it, is that song from its beginning, and never a
// hot swap. Each switch waits for the engine's answer to the one before, since of loads that come
// faster than they are built those not begun are passed over (docs/DESIGN.md, "In the browser").
test("switching songs loads each fresh, 60 times over", async ({ page }) => {
  test.setTimeout(180_000);
  await open(page);
  const want = await manifests(page);
  expect(new Set(Object.values(want)).size, "each song is known by its manifest").toBe(SONGS.length);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 30_000 });
  for (let i = 0; i < 60; i++) {
    const song = SONGS[i % SONGS.length];
    await openSong(page, song);
    // The answer, and a tap of the engine it speaks of.
    await expect.poll(async () => (await t(page)).acks[i + 1]?.from, { message: `switch ${i + 1}, to ${song}, is answered and plays`, timeout: 20_000 * slow() }).toBeDefined();
    const { acks } = await t(page), { ok, manifest, from } = acks[i + 1];
    expect([acks.length, ok], `switch ${i + 1}: one answer, a load`).toEqual([i + 2, "loaded"]);
    expect(manifest === want[song], `switch ${i + 1} plays ${song}`).toBe(true);
    expect(from, "from its beginning: the first tap comes within six blocks").toBeLessThanOrEqual(6 * 128);
  }
  // Memory over switches is tests/sessions/worklet.test.mjs.
  await expect(page.locator("#log-msg")).toHaveText(`playing ${SONGS[4]}`);
});

// Ten switches in one turn of the page, so that no load is built before the next one comes: some are
// passed over, and what plays in the end is the last. Waits for the engine to tell of the last song.
test("of ten switches at once the last is what plays", async ({ page }) => {
  await open(page);
  const want = await manifests(page);
  for (const song of SONGS) await openSong(page, song);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 30_000 });
  await page.evaluate((songs) => {
    for (let i = 0; i < 10; i++) document.querySelector<HTMLElement>(`.file-tab[data-file="${songs[i % songs.length]}"] .tab-open`)!.click();
  }, SONGS.slice(0, 4)); // the tenth is the second
  await expect.poll(async () => (await t(page)).acks.at(-1).manifest === want[SONGS[1]], { message: "the last song is built", timeout: 20_000 * slow() }).toBe(true);
  await expect.poll(async () => (await t(page)).clock, { message: "and plays on", timeout: 20_000 }).toBeGreaterThan(24_000);
  const { acks, fatal } = await t(page);
  expect(acks.at(-1).manifest === want[SONGS[1]], "nothing came after it").toBe(true);
  expect(new Set(acks.map((a: any) => a.ok)), "a switch is never a hot swap").toEqual(new Set(["loaded"]));
  expect(acks.length - 1, "loads that come faster than they are built are passed over").toBeLessThan(10);
  expect(fatal).toEqual([]);
  await expect(page.locator("#log-msg")).toHaveText(`playing ${SONGS[1]}`);
});

test("a compile error shows line, column and caret, and the old sound keeps playing", async ({ page }) => {
  await open(page);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await page.waitForTimeout(1000);
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.type('\n"c3 zz9" -> nowhere\n');
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(page.locator("#boot-error")).toBeVisible();
  const msg = await page.locator("#boot-error-msg").innerText();
  expect(msg).toMatch(/--> line \d+, col \d+/);
  expect(msg).toContain("^");
  await page.waitForTimeout(800);
  expect(await masterDb(page), "the song still plays").toBeGreaterThan(-40);
});

test("the wasm failing to load says so and the retry works", async ({ page }) => {
  await page.route("**/fugue_wasm_bg.wasm", (r) => r.abort());
  await open(page);
  await expect(page.locator("#boot-error")).toBeVisible();
  await expect(page.locator("#boot-error-head")).toHaveText("engine load failed");
  await expect(page.locator("#boot-error-msg")).toContainText("could not fetch the audio engine");
  await page.unroute("**/fugue_wasm_bg.wasm");
  await page.click("#boot-error-retry");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
});

test("the worklet failing to load says so, leaves nothing behind, and play retries", async ({ page }) => {
  // Playwright cannot intercept a worklet's module fetch, so the first
  // addModule of processor.js fails the way a 404 does.
  await page.addInitScript(() => {
    const add = AudioWorklet.prototype.addModule;
    let failed = false;
    AudioWorklet.prototype.addModule = function (url: string, o?: any) {
      if (!failed && String(url).endsWith("processor.js")) {
        failed = true;
        return Promise.reject(new DOMException("Unable to load a worklet's module.", "AbortError"));
      }
      return add.call(this, url, o);
    };
  });
  await open(page);
  await page.click("#play");
  await expect(page.locator("#boot-error-head")).toHaveText("audio did not start", { timeout: 10_000 });
  await expect(page.locator("#boot-error-msg")).toContainText("audio worklet did not load");
  expect((await t(page)).closed, "the half-built context was closed").toBe(1);
  await page.click("#boot-error-retry");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
});

// Replace the editor's text and send it to the engine.
async function edit(page: Page, source: string) {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(source);
  await page.keyboard.press("ControlOrMeta+Enter");
}

test("a file that sends nothing to out says so, and the line it names is heard", async ({ page }) => {
  await open(page);
  const log = page.locator("#log-msg"), unsent = "nothing is sent to out: add `a -> out`";
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("process a { out = sine(220Hz) * 0.3 }\n");
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await expect(log).toHaveText(unsent);
  await expect(page.locator("#boot-error")).toContainText(unsent);
  await page.waitForTimeout(1200);
  expect(await masterDb(page)).toBe(-200);
  // Pause and Play say it again, and so does an edit that sends nothing either.
  await page.click("#play");
  await expect(log).toHaveText("paused");
  await page.click("#play");
  await expect(log).toHaveText(unsent);
  await edit(page, "process a { out = sine(330Hz) * 0.3 }\n");
  await expect(log).toHaveText(unsent);
  // The line added where it stands: replacing the whole text would load, not swap.
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+End");
  await page.keyboard.insertText("a -> out\n");
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(log).toHaveText("hot-swapped");
  await expect(page.locator("#boot-error")).toBeHidden();
  await expect.poll(() => masterDb(page)).toBeGreaterThan(-20);
});

test("a patch too large for memory is an error, and the sound goes on", async ({ page }) => {
  await open(page);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await edit(page, "process main { out = sine(220Hz) * 0.3 }\nmain -> out\n");
  await page.waitForTimeout(1000);
  const before = await masterDb(page);
  expect(before).toBeGreaterThan(-20);
  // 64 voices of a dozen two-million-sample delays: about 6 GB.
  const taps = Array.from({ length: 12 }, (_, i) => `@${2097151 - i}(sine(note))`).join(" + ");
  await edit(page, `process v(note, gate) voices 64 { out = (${taps}) * ar(1ms, 10ms, gate) }\n"c3" -> v -> out\n`);
  await expect(page.locator("#boot-error-head")).toHaveText("compile error", { timeout: 15_000 });
  await expect(page.locator("#boot-error-msg")).toContainText("MB of memory, and a patch may take 256 MB");
  await page.waitForTimeout(1000);
  expect(Math.abs((await masterDb(page)) - before)).toBeLessThan(1);
  expect((await t(page)).fatal).toEqual([]);
  // And the next edit goes in.
  const { length } = (await t(page)).acks;
  await edit(page, "process main { out = sine(330Hz) * 0.3 }\nmain -> out\n");
  await expect.poll(async () => (await t(page)).acks.length).toBe(length + 1);
});

// The meter is read when the engine has played half a second more since the refusal, by its own count of samples, and the
// page has drawn since: the reading is of sound that came after it.
test("a compiler that stops leaves the sound alone and the next edit goes in", async ({ page }) => {
  // No source is known to stop it, so a copy of the bindings does: from `trap here` on,
  // every call into that instance traps.
  await page.route(/fugue_wasm\.js/, async (route) => {
    const response = await route.fetch(), js = await response.text();
    const at = "export function prepare(source) {";
    if (!js.includes(at)) throw new Error("fugue_wasm.js has no such prepare");
    const trap = `let spoilt = false;\n${at}\n  spoilt ||= source.includes("trap here");\n  if (spoilt) throw new WebAssembly.RuntimeError("unreachable");`;
    await route.fulfill({ response, body: js.replace(at, trap) });
  });
  await open(page);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await edit(page, "process main { out = sine(220Hz) * 0.3 } // trap here\nmain -> out\n");
  await expect(page.locator("#boot-error-msg")).toContainText("the compiler stopped: unreachable");
  const then = await clock(page) ?? 0; // no tap yet, if the output is slow to begin
  await expect.poll(() => clock(page), { message: "the engine plays on", timeout: 20_000 }).toBeGreaterThan(then + 24_000);
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  expect(await masterDb(page), "the song still plays").toBeGreaterThan(-40);
  const { length } = (await t(page)).acks;
  await edit(page, "process main { out = sine(330Hz) * 0.3 }\nmain -> out\n");
  await expect.poll(async () => (await t(page)).acks.length).toBe(length + 1);
  await expect(page.locator("#boot-error")).toBeHidden();
});

test("an engine that stops offers a restart that works", async ({ page }) => {
  // No source is known to trap, so an edit that says so makes the engine's next
  // render do it: a module loaded before the worklet's own puts that in.
  await page.addInitScript(() => {
    const fault = `
      const register = globalThis.registerProcessor;
      globalThis.registerProcessor = (name, Processor) => {
        const want = Processor.prototype.want;
        if (want) Processor.prototype.want = function (patch, ...how) {
          if (!new TextDecoder().decode(patch).includes("trap here")) return want.call(this, patch, ...how);
          this.cur.engine.render = () => { throw new WebAssembly.RuntimeError("unreachable"); };
        };
        register(name, Processor);
      };`;
    const add = AudioWorklet.prototype.addModule;
    AudioWorklet.prototype.addModule = async function (url: string, o?: any) {
      if (String(url).endsWith("processor.js")) {
        await add.call(this, URL.createObjectURL(new Blob([fault], { type: "text/javascript" })));
      }
      return add.call(this, url, o);
    };
  });
  await open(page);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await edit(page, "process main { out = sine(220Hz) * 0.3 } // trap here\nmain -> out\n");
  await expect(page.locator("#boot-error-head")).toHaveText("audio stopped", { timeout: 15_000 });
  await expect(page.locator("#boot-error-msg")).toContainText("the audio engine stopped");
  await expect(page.locator("#boot-error-retry")).toBeVisible();
  // Put a playable patch back and restart.
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("process main { out = sine(220Hz) * 0.3 }\nmain -> out\n");
  await page.click("#boot-error-retry");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await page.waitForTimeout(1000);
  expect(await masterDb(page)).toBeGreaterThan(-20);
  // It stops again: the button does not claim a sound, and Play restarts it too.
  await edit(page, "process main { out = sine(220Hz) * 0.3 } // trap here\nmain -> out\n");
  await expect(page.locator("#boot-error-head")).toHaveText("audio stopped", { timeout: 15_000 });
  await expect(page.locator("#play")).not.toHaveClass(/\bon\b/);
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("process main { out = sine(220Hz) * 0.3 }\nmain -> out\n");
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
});

test("MIDI is requested only when a strip is armed", async ({ page, browserName }) => {
  // WebKit has no Web MIDI. The page says so, and an armed strip changes nothing.
  const has = browserName !== "webkit";
  await open(page);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await page.waitForTimeout(500);
  expect((await t(page)).midi).toBe(0);
  await page.locator(".channel-strip .arm").first().click();
  await page.waitForTimeout(300);
  expect((await t(page)).midi).toBe(has ? 1 : 0);
  if (!has) await expect(page.locator("#midi-status")).toHaveText("n/a");
  await expect(page.locator("#engine-state")).toHaveText("running");
});

test("hiding and showing the tab keeps the song playing", async ({ page }) => {
  await open(page);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  const errs: string[] = [];
  page.on("pageerror", (e) => errs.push(String(e)));
  await page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
    Object.defineProperty(document, "hidden", { value: true, configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await page.waitForTimeout(800);
  await page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
    Object.defineProperty(document, "hidden", { value: false, configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await page.waitForTimeout(800);
  await expect(page.locator("#engine-state")).toHaveText("running");
  expect(await masterDb(page)).toBeGreaterThan(-40);
  expect(errs).toEqual([]);
});

test("a 440 Hz patch measures 440 Hz, on a page that runs at 48 kHz", async ({ page }) => {
  await page.goto("/index.html");
  const hz = await page.evaluate(async () => {
    const { EngineCore } = await import("/engine-core.js");
    const core = new EngineCore();
    await core.start("process main { out = sine(440Hz) * 0.5 }\nmain -> out");
    // The engine has answered, but the machine's output may take its time to begin: wait until all of it is sound.
    const buf = new Float32Array(2048), until = performance.now() + 20_000;
    do {
      await new Promise((r) => setTimeout(r, 50));
      core.analyser.getFloatTimeDomainData(buf);
    } while (!(buf[0] || buf[1]) && performance.now() < until);
    const at: number[] = [];
    for (let i = 1; i < buf.length; i++) if (buf[i - 1] < 0 && buf[i] >= 0) at.push(i - 1 + buf[i - 1] / (buf[i - 1] - buf[i]));
    const real = core.audioCtx.sampleRate;
    await core.stop();
    return { hz: ((at.length - 1) * real) / (at[at.length - 1] - at[0]), real };
  });
  expect(hz.real).toBe(48000);
  expect(Math.abs(hz.hz - 440)).toBeLessThan(0.5);
});

// A browser that ignores the rate asked for would play every page out of tune,
// and one that throws would leave the button dead: each page says why instead.
for (const [what, stub] of [
  ["gives another rate", () => {
    const Real = window.AudioContext;
    (window as any).AudioContext = class extends Real { constructor(o: any) { super({ ...o, sampleRate: 44100 }); } };
  }],
  ["refuses the rate", () => {
    (window as any).AudioContext = class { constructor() { throw new DOMException("sampleRate out of range", "NotSupportedError"); } };
  }],
] as [string, () => void][]) {
  test(`a browser that ${what} is told, on every page`, async ({ page }) => {
    await page.addInitScript(stub);
    const says = "fugue runs at 48000 Hz and this browser will not play at that rate";
    await page.goto("/index.html");
    await page.click("#play");
    await expect(page.locator("body")).toContainText(says);
    await expect(page.locator("#engine-state")).not.toHaveText("running");
    await page.goto("/learn/index.html");
    await page.locator("button.play").first().click();
    await expect(page.locator("pre.err").first()).toContainText(says);
  });
}

// Paste `text` over what is selected in the editor.
async function paste(page: Page, text: string) {
  await page.locator(".cm-content").evaluate((el, text) => {
    const clipboardData = new DataTransfer();
    clipboardData.setData("text/plain", text);
    el.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
  }, text);
}

// Put `text` in place of all that is in the editor, as a paste does, and compile it.
async function pasteOver(page: Page, text: string) {
  await page.click(".cm-content");
  await page.keyboard.press("ControlOrMeta+a");
  await paste(page, text);
  await page.keyboard.press("ControlOrMeta+Enter");
}

// The first notes of both are on their first beat, and then there are none for up to a
// minute: pasted over what has played a while, they start from the top, not where the clock is.
for (const [name, after] of [["sitting-in-a-room", 7000], ["two-tape-machines", 500]] as [string, number][]) {
  test(`another piece pasted over the one that plays starts at its beginning: ${name}`, async ({ page }) => {
    await open(page);
    await page.click("#play");
    await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
    await page.waitForTimeout(after);
    await pasteOver(page, example(`live/${name}.fugue`));
    await expect.poll(async () => (await t(page)).acks.length, { timeout: 10_000 }).toBe(2);
    await page.waitForTimeout(1000); // what played before has gone
    const levels: number[] = [];
    for (let i = 0; i < 10; i++) { levels.push(await masterDb(page)); await page.waitForTimeout(200); }
    expect(Math.max(...levels), `dB over two seconds: ${levels}`).toBeGreaterThan(-40);
    expect((await t(page)).fatal).toEqual([]);
  });
}

// The page playing undertow for two seconds, and what each build since has been.
async function playing(page: Page) {
  await open(page);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await page.waitForTimeout(2000);
}
const builds = async (page: Page) => (await t(page)).acks.map((a: any) => a.ok);
const clock = async (page: Page) => (await t(page)).clock as number;

test("the same piece pasted over all of itself with a line changed starts at its beginning", async ({ page }) => {
  await playing(page);
  const was = example("songs/undertow.fugue"), now = was.replace("106bpm", "91bpm");
  expect(now).not.toBe(was);
  const before = await clock(page);
  await pasteOver(page, now);
  await expect.poll(() => builds(page), { timeout: 10_000 }).toEqual(["loaded", "loaded"]);
  await expect.poll(() => clock(page)).toBeLessThan(before);
});

test("an edit that leaves part of the text standing carries on, however large", async ({ page }) => {
  await playing(page);
  await page.click(".cm-content");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Shift+ArrowLeft"); // all but the last character
  await paste(page, example("live/two-tape-machines.fugue").trimEnd());
  const before = await clock(page);
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect.poll(() => builds(page), { timeout: 10_000 }).toEqual(["loaded", "swapped"]);
  await page.waitForTimeout(300);
  expect(await clock(page)).toBeGreaterThan(before);
});

test("a start owed by a replaced document outlasts typing and a compile that fails", async ({ page }) => {
  await playing(page);
  await pasteOver(page, "process a { out = sine(220Hz) * 0.3 }\na -> out");
  await expect.poll(() => builds(page), { timeout: 10_000 }).toEqual(["loaded", "loaded"]);
  await page.waitForTimeout(2000);
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("p"); // the first key replaces everything
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(page.locator("#boot-error-head")).toHaveText("compile error");
  await page.keyboard.type("rocess a { out = sine(330Hz) * 0.3 }");
  await page.keyboard.press("Enter");
  await page.keyboard.type("a -> out");
  const before = await clock(page);
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect.poll(() => builds(page), { timeout: 10_000 }).toEqual(["loaded", "loaded", "loaded"]);
  await expect.poll(() => clock(page)).toBeLessThan(before);
  // Loaded, the start is paid: the next edit carries on.
  await page.keyboard.type(" ");
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect.poll(() => builds(page), { timeout: 10_000 }).toEqual(["loaded", "loaded", "loaded", "swapped"]);
});

test("the WAV bounce holds exactly what the worklet plays", async ({ page }) => {
  // The bounce renders on the main thread; the speakers get the worklet's
  // render. Both start at t = 0 in 128-frame blocks, so the WAV must equal
  // the worklet's output for the same song, sample for sample, after the
  // same 16-bit rounding. The bounce goes through the limiter and the output read
  // here does not: they are equal because undertow stays under its ceiling.
  await page.addInitScript(() => {
    const w = window as any;
    w.__blobs = [];
    const orig = URL.createObjectURL.bind(URL);
    URL.createObjectURL = (b: any) => { w.__blobs.push(b); return orig(b); };
  });
  await open(page);
  await page.click("#rec");
  await page.click('[data-bars="1"]');
  await page.waitForFunction(() => (window as any).__blobs.some((b: Blob) => b.type === "audio/wav"), undefined, { timeout: 20_000 * slow() });
  const wav = await page.evaluate(async () => {
    const b = (window as any).__blobs.filter((x: Blob) => x.type === "audio/wav").pop();
    return Array.from(new Uint8Array(await b.arrayBuffer()));
  });
  const bytes = Buffer.from(wav);
  const sr = bytes.readUInt32LE(24), frames = bytes.readUInt32LE(40) / 4;
  const w = await worklet(example("songs/undertow.fugue"));
  const [l, r] = w.render(Math.ceil(frames / 128));
  const q = (x: number) => { const c = Math.max(-1, Math.min(1, x)); return Math.trunc(c < 0 ? c * 0x8000 : c * 0x7fff); };
  expect(Math.max(...l.map(Math.abs)), "the song sounds: over -40 dB").toBeGreaterThan(0.01);
  let differ = 0;
  for (let i = 0; i < frames; i++) {
    if (bytes.readInt16LE(44 + i * 4) !== q(l[i]) || bytes.readInt16LE(46 + i * 4) !== q(r[i])) differ++;
  }
  expect(frames).toBeGreaterThan(sr);
  expect(differ, `samples that differ out of ${frames}`).toBe(0);
});
