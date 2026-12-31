// The Playground's offline WAV bounce:
//   - #rec button toggles #rec-menu (popover with 1 to 32 bars)
//   - clicking a length button calls bounceToWav(bars) → renderWav (bounce.js) → downloadWav
//   - the produced Blob is a valid 16-bit stereo WAV with correct header
//   - two bounces of the same source yield bit-identical bytes (deterministic)
//   - localStorage["fugue:bounceBars"] persists the chosen length
//   - the live worklet keeps playing through a bounce (no regression)
//   - bounces keep no memory, and one past the limit is refused
//   - a knob turned by hand since the last update is in the file as it is heard
//
// Run, from tests/playground: npx playwright test bounce-wav
// Needs the static page served at the config's baseURL (PLAYGROUND_URL,
// default http://localhost:8765).

import { test, expect, Page } from "@playwright/test";
import { answered, hearEngine, slow } from "./browser";

const MOUNT_TIMEOUT_MS = 12_000;

// Intercept URL.createObjectURL so all Blobs produced by bounceToWav are
// stashed in window.__blobs[] for inspection. Must be injected BEFORE the
// page loads (addInitScript).
const BLOB_INTERCEPT = `
  (() => {
    const orig = URL.createObjectURL.bind(URL);
    window.__blobs = [];
    URL.createObjectURL = function(b) {
      if (b instanceof Blob) window.__blobs.push(b);
      return orig(b);
    };
  })();
`;

// Read the last captured Blob's header fields + peak sample value.
const READ_LAST_BLOB = `
  (async () => {
    const b = window.__blobs[window.__blobs.length - 1];
    if (!b) return null;
    const ab = await b.arrayBuffer();
    const dv = new DataView(ab);
    const str = (o, n) => String.fromCharCode(...new Uint8Array(ab, o, n));
    let peak = 0;
    for (let o = 44; o + 1 < ab.byteLength; o += 2) {
      peak = Math.max(peak, Math.abs(dv.getInt16(o, true)));
    }
    return {
      bytes:     ab.byteLength,
      riff:      str(0, 4),
      wave:      str(8, 4),
      channels:  dv.getUint16(22, true),
      sr:        dv.getUint32(24, true),
      bits:      dv.getUint16(34, true),
      dataBytes: dv.getUint32(40, true),
      peak,
    };
  })()
`;

// Compare two Blobs byte-for-byte. Returns { equal, len0, len1 }.
const COMPARE_BLOBS = `
  (async () => {
    if (window.__blobs.length < 2) return { equal: false, len0: 0, len1: 0 };
    const n = window.__blobs.length;
    const ab0 = await window.__blobs[n - 2].arrayBuffer();
    const ab1 = await window.__blobs[n - 1].arrayBuffer();
    if (ab0.byteLength !== ab1.byteLength) return { equal: false, len0: ab0.byteLength, len1: ab1.byteLength };
    const v0 = new Uint8Array(ab0);
    const v1 = new Uint8Array(ab1);
    for (let i = 0; i < v0.length; i++) {
      if (v0[i] !== v1[i]) return { equal: false, len0: ab0.byteLength, len1: ab1.byteLength };
    }
    return { equal: true, len0: ab0.byteLength, len1: ab1.byteLength };
  })()
`;

async function loadPage(page: Page) {
  await page.addInitScript(BLOB_INTERCEPT);
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  // Wait for CodeMirror to mount.
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  // Allow WASM init + patch load to settle.
  await page.waitForTimeout(2500);
}

// Poll until window.__blobs.length >= n or timeout (ms).
async function waitForBlob(page: Page, n: number, timeoutMs = 12_000) {
  const deadline = Date.now() + timeoutMs * slow();
  while (Date.now() < deadline) {
    const count = await page.evaluate(() => (window as any).__blobs?.length ?? 0);
    if (count >= n) return;
    await page.waitForTimeout(300);
  }
  throw new Error(`Timed out waiting for blob #${n} after ${timeoutMs} ms`);
}

// ── Menu toggles ───────────────────────────────────────────────────
test("rec_menu_toggles_on_rec_click", async ({ page }) => {
  await loadPage(page);

  // 2a. Starts hidden.
  const startHidden = await page.evaluate(
    () => document.getElementById("rec-menu")?.hasAttribute("hidden") ?? true
  );
  expect(startHidden, "#rec-menu must start with hidden attribute").toBe(true);

  // 2b. One click → visible.
  await page.click("#rec");
  await page.waitForTimeout(100);
  const afterOpen = await page.evaluate(
    () => document.getElementById("rec-menu")?.hasAttribute("hidden") ?? true
  );
  expect(afterOpen, "#rec-menu must NOT have hidden after first click").toBe(false);

  // 2c. Second click → hidden again.
  await page.click("#rec");
  await page.waitForTimeout(100);
  const afterClose = await page.evaluate(
    () => document.getElementById("rec-menu")?.hasAttribute("hidden") ?? true
  );
  expect(afterClose, "#rec-menu must have hidden after second click").toBe(true);
});

// ── Bounce produces a valid WAV measured in whole bars ─────────────
test("bounce_produces_valid_wav_whole_cycles", async ({ page }) => {
  await loadPage(page);

  // Bounce 1 bar, then 4 bars. Length is in BARS (= cycles), not seconds, so
  // the export is a whole number of cycles and loops seamlessly.
  await page.click("#rec");
  await page.waitForTimeout(100);
  await page.click('[data-bars="1"]');
  await waitForBlob(page, 1, 12_000);
  const one = await page.evaluate(READ_LAST_BLOB);

  await page.click("#rec");
  await page.waitForTimeout(100);
  await page.click('[data-bars="4"]');
  await waitForBlob(page, 2, 12_000);
  const four = await page.evaluate(READ_LAST_BLOB);

  expect(one).not.toBeNull();
  expect(four).not.toBeNull();
  if (!one || !four) return;

  // RIFF/WAVE, stereo 16-bit.
  expect(four.riff, `RIFF tag: "${four.riff}"`).toBe("RIFF");
  expect(four.wave, `WAVE tag: "${four.wave}"`).toBe("WAVE");
  expect(four.channels, `channels: ${four.channels}`).toBe(2);
  expect(four.bits, `bit depth: ${four.bits}`).toBe(16);
  expect(four.sr).toBe(48000);

  // A song sounds: over -40 dB of full scale.
  for (const { peak } of [one, four]) expect(peak, "the file's peak, of 32767").toBeGreaterThan(328);

  // Header self-consistency: total = 44-byte header + data.
  expect(four.bytes, `bytes ${four.bytes} == dataBytes ${four.dataBytes} + 44`)
    .toBe(four.dataBytes + 44);

  // The length is BARS: 4 bars must be ~4× the frames of 1 bar (a whole number
  // of cycles each; ±a few samples of rounding). Tempo-agnostic — it doesn't
  // hardcode the default patch's BPM. (If the unit were still seconds, both
  // would be the same length and this ratio would be 1, not 4.)
  const framesPerBar1 = one.dataBytes / 4;       // 4 bytes/frame (2 ch · 2 B)
  const framesPerBar4 = four.dataBytes / 4 / 4;  // total frames ÷ 4 bars
  expect(
    Math.abs(framesPerBar4 - framesPerBar1) <= 4,
    `4-bar frames (${four.dataBytes / 4}) must be ~4× 1-bar frames (${framesPerBar1}); per-bar ${framesPerBar4.toFixed(1)} vs ${framesPerBar1}`,
  ).toBe(true);

  // One bar is a sane cycle length (0.1–8 s) → a real tempo, not zero/garbage.
  const cycleSeconds = framesPerBar1 / four.sr;
  expect(
    cycleSeconds > 0.1 && cycleSeconds < 8,
    `one bar should be 0.1–8 s, got ${cycleSeconds.toFixed(3)} s`,
  ).toBe(true);
});

// ── Deterministic — two bounces are bit-identical ─────────────────
test("bounce_is_deterministic", async ({ page }) => {
  await loadPage(page);

  // First bounce.
  await page.click("#rec");
  await page.waitForTimeout(100);
  await page.click('[data-bars="4"]');
  await waitForBlob(page, 1, 12_000);

  // Second bounce.
  await page.click("#rec");
  await page.waitForTimeout(100);
  await page.click('[data-bars="4"]');
  await waitForBlob(page, 2, 12_000);

  const cmp = await page.evaluate(COMPARE_BLOBS);
  expect(cmp.len0, "Both bounces must have same length").toBe(cmp.len1);
  expect(cmp.equal, "Both bounces must be byte-identical (deterministic render)").toBe(true);
  expect((await page.evaluate(READ_LAST_BLOB) as any).peak, "and not two silent files: the peak, of 32767").toBeGreaterThan(328);
});

// ── localStorage persists last length ──────────────────────────────
test("bounce_persists_length_in_localstorage", async ({ page }) => {
  await loadPage(page);

  // Clear any prior value.
  await page.evaluate(() => localStorage.removeItem("fugue:bounceBars"));

  // Open and pick 8 bars (don't wait for the full bounce; just clicking is enough
  // to write localStorage since it runs synchronously in the click handler).
  await page.click("#rec");
  await page.waitForTimeout(100);
  await page.click('[data-bars="8"]');
  await page.waitForTimeout(200);

  const stored = await page.evaluate(() => localStorage.getItem("fugue:bounceBars"));
  expect(stored, `localStorage["fugue:bounceBars"] should be "8", got "${stored}"`).toBe("8");
});

// ── A bounce does not perturb the live engine ────────
//
// Journey:
//   a. Boot the engine (click Play) → wait for "running".
//   b. Drag the master gain slider to a non-default position — record the gain value.
//   c. Trigger a bounce of 4 bars while playing.
//   d. Wait for the bounce to complete (blob appears).
//   e. Assert engineState is still "running" (AudioContext not closed).
//   f. Assert the master gain slider has NOT snapped to a default — value preserved.
//   g. Assert the log message shows the bounce success, not an error.
test("bounce_does_not_regress_live_engine", async ({ page }) => {
  await loadPage(page);

  // ── a. Boot the engine ────────────────────────────────────────────────────
  await page.click("#play");
  await page.waitForFunction(
    () => document.getElementById("engine-state")?.textContent?.includes("running"),
    undefined,
    { timeout: 15_000 }
  );

  const stateAfterBoot = await page.textContent("#engine-state");
  expect(stateAfterBoot, "Engine must be running before bounce").toContain("running");

  // ── b. Move the master gain slider to ~50% of its range ───────────────────
  // The master strip is the last .channel-strip in #channel-list.
  // Drag the handle element to ~50% of the track's width.
  const masterTrackBox = await page.evaluate(() => {
    const master = document.querySelector(".master-strip .gain-slider .track") as HTMLElement;
    if (!master) return null;
    const r = master.getBoundingClientRect();
    return { x: r.x, y: r.y, width: r.width, height: r.height };
  });

  if (masterTrackBox && masterTrackBox.width > 0) {
    const cx = masterTrackBox.x + masterTrackBox.width * 0.5;
    const cy = masterTrackBox.y + masterTrackBox.height / 2;
    await page.mouse.click(cx, cy);
    await page.waitForTimeout(200);
  }

  // Read what the store has after the drag.
  const gainBefore = await page.evaluate(() => {
    // The handle's place on the track.
    const h = document.querySelector(".master-strip .gain-slider .handle") as HTMLElement;
    return h ? parseFloat(h.style.left || "100") : 100;
  });

  // ── c. Trigger bounce while playing ───────────────────────────────────────
  const blobsBefore = await page.evaluate(() => (window as any).__blobs?.length ?? 0);

  await page.click("#rec");
  await page.waitForTimeout(100);
  await page.click('[data-bars="4"]');

  // ── d. Wait for the bounce blob to appear ─────────────────────────────────
  await waitForBlob(page, blobsBefore + 1, 14_000);

  // ── e. Engine state still "running" ───────────────────────────────────────
  const stateAfterBounce = await page.textContent("#engine-state");
  expect(
    stateAfterBounce,
    `Engine state must still be "running" after bounce, got "${stateAfterBounce}"`
  ).toContain("running");

  // ── f. Master gain preserved (no snap-to-default) ─────────────────────────
  const gainAfter = await page.evaluate(() => {
    const h = document.querySelector(".master-strip .gain-slider .handle") as HTMLElement;
    return h ? parseFloat(h.style.left || "100") : 100;
  });

  // The gain should not have snapped back to its default.
  // We allow ±1% tolerance for float→CSS rounding.
  expect(
    Math.abs(gainAfter - gainBefore),
    `Master gain snapped: before=${gainBefore.toFixed(1)}% after=${gainAfter.toFixed(1)}%`
  ).toBeLessThan(2);

  // ── g. Log shows bounce success, not an error ──────────────────────────────
  const logMsg = (await page.textContent("#log-msg")) ?? "";
  expect(
    logMsg.toLowerCase().includes("bounce") || logMsg.toLowerCase().includes("bounced"),
    `#log-msg should mention "bounce", got "${logMsg}"`
  ).toBe(true);
  expect(
    logMsg.toLowerCase().includes("failed"),
    `#log-msg must not show a failure, got "${logMsg}"`
  ).toBe(false);
});

// ── hot_swap_preserves_dragged_slider_on_keystroke_edit ─────────
//
// A bounce, followed by a source edit + hot-swap, does not reset the master
// gain slider to its default. The bounce path creates a fresh offline Engine but
// must not touch the live worklet's parameter state.
test("hot_swap_preserves_dragged_slider_on_keystroke_edit", async ({ page }) => {
  await hearEngine(page);
  await loadPage(page);

  // Boot the engine.
  await page.click("#play");
  await page.waitForFunction(
    () => document.getElementById("engine-state")?.textContent?.includes("running"),
    undefined,
    { timeout: 15_000 }
  );

  // Move master gain to ~40% by clicking at 40% of track width.
  const masterTrackBox = await page.evaluate(() => {
    const master = document.querySelector(".master-strip .gain-slider .track") as HTMLElement;
    if (!master) return null;
    const r = master.getBoundingClientRect();
    return { x: r.x, y: r.y, width: r.width, height: r.height };
  });

  expect(masterTrackBox?.width, "the master's fader").toBeGreaterThan(0);
  await page.mouse.click(masterTrackBox!.x + masterTrackBox!.width * 0.4, masterTrackBox!.y + masterTrackBox!.height / 2);
  await page.waitForTimeout(200);

  const gainBeforeHotSwap = await page.evaluate(() => {
    const h = document.querySelector(".master-strip .gain-slider .handle") as HTMLElement;
    return h ? parseFloat(h.style.left || "100") : 100;
  });

  expect(Math.abs(gainBeforeHotSwap - 40), `the click puts the handle at 40%, not ${gainBeforeHotSwap}%`).toBeLessThan(2);

  // Trigger a bounce (runs in background off the live engine).
  const blobsBefore = await page.evaluate(() => (window as any).__blobs?.length ?? 0);
  await page.click("#rec");
  await page.waitForTimeout(100);
  await page.click('[data-bars="4"]');
  await waitForBlob(page, blobsBefore + 1, 14_000);

  // Now do a hot-swap: edit a comment in the source and press Cmd+Enter.
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+End"); // go to end
  await page.waitForTimeout(50);
  await page.keyboard.type(" // edit");
  await page.waitForTimeout(100);
  await answered(page, "swapped", () => page.keyboard.press("ControlOrMeta+Enter"));

  // Master gain must NOT have snapped to default after the hot-swap.
  const gainAfterHotSwap = await page.evaluate(() => {
    const h = document.querySelector(".master-strip .gain-slider .handle") as HTMLElement;
    return h ? parseFloat(h.style.left || "100") : 100;
  });

  expect(
    Math.abs(gainAfterHotSwap - gainBeforeHotSwap),
    `Master gain snapped after hot-swap: before=${gainBeforeHotSwap.toFixed(1)}% after=${gainAfterHotSwap.toFixed(1)}%`
  ).toBeLessThan(2);
});

// ── Memory ──────────────────────────────────────────────────────────────────

// Open `src` as a shared patch, bounce nothing yet.
async function openPatch(page: Page, src: string) {
  await page.addInitScript(() => {
    const w = window as any, make = URL.createObjectURL.bind(URL), drop = URL.revokeObjectURL.bind(URL);
    w.__blobs = [];
    w.__urls = new Set();
    URL.createObjectURL = (b: any) => { const u = make(b); if (b.type === "audio/wav") { w.__blobs.push(b); w.__urls.add(u); } return u; };
    URL.revokeObjectURL = (u: string) => { w.__urls.delete(u); drop(u); };
  });
  await page.goto("/index.html#0" + Buffer.from(src).toString("base64url"), { waitUntil: "networkidle" });
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
}

async function bounce(page: Page, bars: number) {
  await page.click("#rec");
  await page.click(`[data-bars="${bars}"]`);
}

// Wasm memory never shrinks, so what a bounce puts there stays for the life of
// the page. 32 bars at 240 bpm are 32 s: a WAV of 6.1 MB, 12.3 MB as floats.
test("ten bounces leave no more memory than one, and one leaves none", async ({ page, browserName }) => {
  await openPatch(page, "tempo = 240bpm\nprocess main { out = sine(220Hz) * 0.3 }\nmain -> out\n");
  const cdp = browserName === "chromium" ? await page.context().newCDPSession(page) : null;
  const held = async () => {
    const wasm = await page.evaluate(async () => (await (await import("/engine-core.js" as string)).wasmOnMainThread()).memory.buffer.byteLength);
    await cdp?.send("HeapProfiler.collectGarbage");
    return { wasm, buffers: cdp ? ((await cdp.send("Runtime.getHeapUsage")) as any).backingStorageSize as number : 0 };
  };
  const at = [await held()];
  for (let k = 1; k <= 10; k++) {
    await bounce(page, 32);
    await waitForBlob(page, k, 15_000);
    await page.evaluate(() => { (window as any).__blobs.fill(null); });
    await expect(page.locator("#rec")).not.toHaveClass(/\bon\b/);
    at.push(await held());
  }
  console.log(`[${browserName}] MB held before and after each of ten bounces: ${at.map((a) => ((a.wasm + a.buffers) / 1e6).toFixed(1)).join(" ")}`);
  const MB = 1e6;
  for (const what of ["wasm", "buffers"] as const) {
    expect(at[10][what] - at[1][what], `${what}: the last against the first`).toBeLessThan(MB);
    expect(at[1][what] - at[0][what], `${what}: the first against none`).toBeLessThan(3 * MB);
  }
  await expect.poll(() => page.evaluate(() => (window as any).__urls.size), { message: "every download's URL is revoked" }).toBe(0);
});

// 32 bars at 3 bpm are 43 minutes.
test("a bounce past the limit is refused before it starts, and the sound goes on", async ({ page }) => {
  await openPatch(page, "tempo = 3bpm\nprocess main { out = sine(220Hz) * 0.3 }\nmain -> out\n");
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
  const level = page.locator(".master-strip .db-readout");
  await page.waitForTimeout(1500);
  const before = parseFloat((await level.innerText()).replace("−", "-"));
  expect(before).toBeGreaterThan(-20);
  await page.evaluate(() => { (window as any).__blobs = []; }); // the silent loop Play starts is a WAV too
  await bounce(page, 32);
  await expect(page.locator("#boot-error-head")).toHaveText("too long to bounce", { timeout: 5_000 });
  await expect(page.locator("#boot-error-msg")).toHaveText(
    "32 bars of this file: 43 minutes, a WAV of 469 MB. A bounce may take 256 MB. Pick 16 bars or fewer.");
  await expect(page.locator("#rec")).not.toHaveClass(/\bon\b/);
  expect(await page.evaluate(() => (window as any).__blobs.length)).toBe(0);
  await page.waitForTimeout(1000);
  await expect(page.locator("#engine-state")).toHaveText("running");
  expect(Math.abs(parseFloat((await level.innerText()).replace("−", "-")) - before)).toBeLessThan(1);
  // One that fits goes ahead, and takes the refusal off the screen.
  await bounce(page, 1);
  await waitForBlob(page, 1, 30_000);
  await expect(page.locator("#boot-error")).toBeHidden();
});

// ── What was turned by hand is in the file ──────────────────────────────────

const AMP = "process v {\n    amp = param.lin(0, 1) 0.1\n    out = sine(220Hz) * amp\n}\nv -> out\n";

// Bounce a bar: its peak, 1 being full scale.
async function peakOfBounce(page: Page) {
  const n = await page.evaluate(() => (window as any).__blobs.length);
  await bounce(page, 1);
  await waitForBlob(page, n + 1, 15_000);
  await expect(page.locator("#rec")).not.toHaveClass(/\bon\b/);
  const wav: any = await page.evaluate(READ_LAST_BLOB);
  return wav.peak / 0x7fff;
}

const ampWritten = (page: Page) =>
  page.evaluate(() => parseFloat(/\) ([\d.]+)/.exec(document.querySelectorAll(".cm-line")[1].textContent!)![1]));

async function dragAmp(page: Page, up: number) {
  const box = (await page.locator('.cm-param-knob[title^="v.amp"]').boundingBox())!;
  const x = box.x + box.width / 2, y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y - up, { steps: 4 });
  await page.mouse.up();
}

test("a bounce has a knob where it was turned to since the last update", async ({ page }) => {
  await openPatch(page, AMP);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
  expect(await peakOfBounce(page), "left alone").toBeCloseTo(0.1, 2);
  await dragAmp(page, 60);
  const turned = await ampWritten(page);
  expect(turned).toBeGreaterThan(0.3);
  expect(await peakOfBounce(page), "turned").toBeCloseTo(turned, 2);
  // The update takes the text, which says the same.
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(page.locator("#log-msg")).toHaveText("hot-swapped", { timeout: 10_000 });
  expect(await peakOfBounce(page), "after the update").toBeCloseTo(turned, 2);
});

test("a bounce has the number typed over a turned knob once it plays, and not before", async ({ page }) => {
  await openPatch(page, AMP);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
  await dragAmp(page, 60);
  const turned = await ampWritten(page);
  // Select the literal on the second line and type over it.
  await page.locator(".cm-line").nth(1).click();
  await page.keyboard.press("End");
  for (let i = 0; i < String(turned).length; i++) await page.keyboard.press("Shift+ArrowLeft");
  await page.keyboard.type("0.2");
  expect(await ampWritten(page)).toBe(0.2);
  expect(await peakOfBounce(page), "typed, not updated").toBeCloseTo(turned, 2);
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(page.locator("#log-msg")).toHaveText("hot-swapped", { timeout: 10_000 });
  expect(await peakOfBounce(page), "updated").toBeCloseTo(0.2, 2);
});

// `w` takes its knob from `v` and does not write it, so the text cannot show the turn.
test("a bounce has a knob where a MIDI controller put it, one that is not in the text too", async ({ page }) => {
  await page.addInitScript(() => {
    (window as any).__midi = { onmidimessage: null };
    (navigator as any).requestMIDIAccess = async () => ({ inputs: new Map([["one", (window as any).__midi]]), outputs: new Map(), onstatechange: null });
  });
  await openPatch(page, "process v(gate) {\n    amp = param.lin(0, 1) 0.1\n    out = sine(220Hz) * amp * gate\n}\nprocess w = v\n\"1\" -> w -> out\n");
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
  expect(await peakOfBounce(page), "left alone").toBeCloseTo(0.1, 2);
  await page.locator(".channel-strip", { has: page.locator(".key", { hasText: /^w$/ }) }).locator(".arm").click();
  await page.waitForFunction(() => !!(window as any).__midi.onmidimessage);
  await page.waitForTimeout(300);
  for (const value of [10, 64, 127]) {
    await page.evaluate((v) => (window as any).__midi.onmidimessage({ data: new Uint8Array([0xb0, 1, v]), timeStamp: performance.now() }), value);
    await page.waitForTimeout(100);
  }
  expect(await peakOfBounce(page), "turned all the way up").toBeGreaterThan(0.85);
});
