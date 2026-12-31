// The Playground's hot-swap journey, its button, the knobs in the text, the
// compile-error strip, and the height of the spectrum's panel.
//
// Run, from tests/playground: npx playwright test hot-swap
// Needs the static page served at the config's baseURL (PLAYGROUND_URL,
// default http://localhost:8765).

import { test, expect, Page } from "@playwright/test";

// How long to wait for CodeMirror to mount at startup.
const MOUNT_TIMEOUT_MS = 10_000;

async function loadPage(page: Page) {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  // Wait for CodeMirror and file content to appear.
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  await page.waitForTimeout(2000);
}

// Replace the whole editor document with a controlled patch, then let the
// param-knob field rebuild. A fixture of our own, since the songs the page
// ships need not have two processes with a knob of one name.
//
// This editor has no bracket auto-close, and auto-indent only adds leading
// whitespace (the param parser anchors on /^\s*/, so it stays tolerant).
async function setEditorSource(page: Page, src: string) {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.waitForTimeout(80);
  await page.keyboard.type(src);
  await page.waitForTimeout(300); // paramKnobField rebuilds on docChanged
}

// Two named processes that each declare a `freq` param (duplicate name,
// distinguishable by range), plus a `param.lin` and a ms-unit `param.log`.
// This one fixture drives every knob regression below:
//   - mounts on param.lin and param.log (drone.level / *.freq / kick.decay)
//   - duplicate-name drag isolation (drone.freq 20–80 vs kick.freq 40–200)
//   - addresses (drone.freq, kick.decay)
//   - unit-suffix preservation (kick.decay in ms)
//   - log-taper geometric-mean midpoint (drone.freq, default 55Hz)
const KNOB_PATCH = [
  "process drone(note) {",
  "freq = param.log(20Hz, 80Hz) 55Hz",
  "level = param.lin(0.0, 1.0) 0.5",
  "out = sine(freq) * level",
  "}",
  "process kick(gate, trig) {",
  "freq = param.log(40Hz, 200Hz) 55Hz",
  "decay = param.log(80ms, 300ms) 108ms",
  "out = sine(freq) * adsr(0.1ms, decay, 0.0, decay, gate, trig) * 0.6",
  "}",
  "drone -> out",
  "kick -> out",
].join("\n");

test("the hot-swap button swaps an edit in, as ⌘↵ does", async ({ page }) => {
  await loadPage(page);
  await expect(page.locator(".editor-head button.meta")).toHaveText(["hot-swap ⌘↵", "format ⇧⌥F"]);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.insertText("// edited\n");
  await expect(page.locator(".file-tab.active .dot")).toHaveClass(/dirty/);
  await page.click("#update-btn");
  await expect(page.locator("#log-msg")).toHaveText("hot-swapped", { timeout: 10_000 });
  await expect(page.locator(".file-tab.active .dot")).not.toHaveClass(/dirty/);
});

// ── The button is lit while the text is ahead of the sound ──────────────────

const QUIET = "Play the text as it stands — ⌘↵, or Ctrl+Enter";
const AHEAD = "The text has changed. Hot-swap to hear it — ⌘↵, or Ctrl+Enter";

async function lit(page: Page, on: boolean, why: string) {
  const b = page.locator("#update-btn");
  await expect(b, why).toHaveAttribute("title", on ? AHEAD : QUIET, { timeout: 10_000 });
  await expect(b, why).toHaveCSS("background-color", on ? "rgb(255, 85, 29)" : "rgba(0, 0, 0, 0)");
  if (on) {
    await expect(b).toHaveAttribute("aria-description", "the text has changed");
    await b.hover();
    await expect(b, "the label is read on the fill, under the pointer too").toHaveCSS("color", "rgb(20, 20, 20)");
    await expect(b).toHaveCSS("animation-name", "none");
  } else {
    await expect(b).not.toHaveAttribute("aria-description");
  }
}
const typeAtTop = async (page: Page, text: string) => {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+Home");
  await page.keyboard.insertText(text);
};
const eraseAtTop = async (page: Page, n: number) => {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+Home");
  for (let i = 0; i < n; i++) await page.keyboard.press("Delete");
};
const playIt = async (page: Page) => {
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
};

test("the hot-swap button is lit by an edit, and quiet once it is heard or taken back", async ({ page }) => {
  await loadPage(page);
  await typeAtTop(page, "// one\n");
  await lit(page, false, "nothing plays: Play is the thing to press");
  await playIt(page);
  await lit(page, false, "the text is what plays");
  await typeAtTop(page, "// two\n");
  await lit(page, true, "an edit");
  await page.click("#update-btn");
  await lit(page, false, "a hot-swap");
  await typeAtTop(page, "x");
  await lit(page, true, "another edit");
  await eraseAtTop(page, 1);
  await lit(page, false, "edited back to what plays");
  await typeAtTop(page, "x");
  await page.click("#stop");
  await expect(page.locator("#engine-state")).toHaveText("idle");
  await lit(page, false, "stopped");
});

test("the hot-swap button stays lit after an edit that does not compile", async ({ page }) => {
  await loadPage(page);
  await playIt(page);
  await typeAtTop(page, "(((\n");
  await page.click("#update-btn");
  await expect(page.locator("#engine-state")).toHaveText("error", { timeout: 10_000 });
  await lit(page, true, "the sound before the edit plays on");
  await eraseAtTop(page, 4);
  await lit(page, false, "the text is what plays again");
});

test("the hot-swap button shows the state of the tab in front", async ({ page }) => {
  await loadPage(page);
  await playIt(page);
  await typeAtTop(page, "// ahead\n");
  await lit(page, true, "the first tab");
  await page.click(".tab-add");
  await expect(page.locator("#log-msg")).toHaveText("playing untitled-1.fugue", { timeout: 10_000 });
  await lit(page, false, "a new tab, which plays as it is");
  await typeAtTop(page, "// ahead\n");
  await lit(page, true, "the new tab, edited");
  await page.click('.file-tab[data-file="undertow.fugue"] .tab-open');
  await expect(page.locator("#log-msg")).toHaveText("playing undertow.fugue", { timeout: 10_000 });
  await lit(page, false, "back at the first, which plays with its edit");
});

// ── Spectrum panel height ──────────────────────────────────────────────────
// The figure's body is tall enough to draw in: drawSpectrum keeps 16 px above
// the plot and 22 below, so under 38 px its range is upside down and no line shows.
test("spectrum_panel_has_visible_height", async ({ page }) => {
  await loadPage(page);

  const dims = await page.evaluate(() => {
    const figBody = document.querySelector(".figure-body") as HTMLElement | null;
    const specPanel = document.getElementById("fig-spectrum");
    return {
      figBodyH: figBody?.clientHeight ?? 0,
      specPanelH: specPanel?.clientHeight ?? 0,
      gridRows: getComputedStyle(document.querySelector(".panels-col")!).gridTemplateRows,
    };
  });

  // The figure body must be tall enough for drawSpectrum to have a valid
  // y0 < y1.  drawSpectrum uses y0 = 16 and y1 = H - 22, so H > 38 is the
  // minimum for any visible output; in practice the panel takes the full
  // remaining viewport height (hundreds of pixels).
  expect(dims.figBodyH).toBeGreaterThan(100);
  expect(dims.specPanelH).toBeGreaterThan(100);

  // The panels column is a 2-row grid: mixer · figure (flexes to fill).
  // The figure gets the full `minmax(0,1fr)` row, so the spectrum stays tall.
  // (MIDI moved out to the bottom status bar — it's an I/O status chunk, not
  // a workspace panel — so the column is back to its mixer · figure shape.)
  const rowCount = dims.gridRows.trim().split(/\s+/).length;
  expect(rowCount).toBe(2);
});

// ── Knob mounts on each param.lin / param.log line ─────────────────────────
test("knob_mounts_on_param_lin_and_param_log_lines", async ({ page }) => {
  await loadPage(page);
  await setEditorSource(page, KNOB_PATCH);

  const knobs = await page.$$(".cm-param-knob");
  expect(knobs.length).toBeGreaterThan(0);

  const titles = await page.evaluate(() =>
    Array.from(document.querySelectorAll(".cm-param-knob")).map(
      (k) => (k as HTMLElement).title
    )
  );
  // drone.freq + kick.freq → two "freq" knobs (the duplicate-name case).
  expect(titles.filter((t) => t.endsWith(".freq — drag to set")).length).toBeGreaterThanOrEqual(2);
  // The param.lin line (drone.level) also mounts a knob.
  expect(titles.some((t) => t === "drone.level — drag to set")).toBe(true);
});

// ── Drag rewrites the correct literal when param names are duplicated ───────
//
// A knob is found by its address, not by its name alone: the fixture
// declares "freq" in drone (lo=20Hz, hi=80Hz, def=55Hz) and in kick (lo=40Hz,
// hi=200Hz, def=55Hz). Dragging the kick.freq knob must rewrite kick.freq and
// leave drone.freq untouched.
test("knob_drag_targets_correct_instance_with_duplicate_name", async ({ page }) => {
  await loadPage(page);
  await setEditorSource(page, KNOB_PATCH);

  // Locate the kick.freq knob — its line carries the 40Hz lower bound.
  const allKnobs = await page.$$(".cm-param-knob");
  let kickFreqKnob = null;
  for (const k of allKnobs) {
    const title = await k.getAttribute("title");
    const lineText = await page.evaluate(
      (el) => (el as HTMLElement).closest(".cm-line")?.textContent ?? "",
      k
    );
    if (title === "kick.freq — drag to set" && lineText.includes("param.log(40Hz, 200Hz)")) {
      kickFreqKnob = k;
      break;
    }
  }

  expect(kickFreqKnob).not.toBeNull();
  if (!kickFreqKnob) return;

  // Read a param's current default by scanning .cm-line elements for the line
  // carrying its (unique) range marker. CodeMirror renders each source line as
  // a .cm-line element, so this gives correct per-line text.
  const readParamValue = (marker: string) =>
    page.evaluate((m) => {
      for (const el of document.querySelectorAll(".cm-line")) {
        const t = el.textContent ?? "";
        if (t.includes(m)) return t.match(/param\.\w+\([^)]+\)\s+(\S+)/)?.[1] ?? null;
      }
      return null;
    }, marker);

  const droneValBefore = await readParamValue("param.log(20Hz, 80Hz)");
  const kickValBefore = await readParamValue("param.log(40Hz, 200Hz)");

  // Drag the kick.freq knob upward to increase its value.
  const bb = await kickFreqKnob.boundingBox();
  if (!bb) return;
  const cx = bb.x + bb.width / 2;
  const cy = bb.y + bb.height / 2;
  await page.mouse.move(cx, cy);
  await page.mouse.down();
  await page.waitForTimeout(50);
  await page.mouse.move(cx, cy - 30);
  await page.waitForTimeout(200);
  await page.mouse.up();
  await page.waitForTimeout(300);

  const droneValAfter = await readParamValue("param.log(20Hz, 80Hz)");
  const kickValAfter = await readParamValue("param.log(40Hz, 200Hz)");

  // kick.freq must have changed.
  expect(kickValAfter).not.toEqual(kickValBefore);
  // drone.freq must NOT have changed.
  expect(droneValAfter).toEqual(droneValBefore);
});

// ── Drag preserves unit suffix ─────────────────────────────────────────────
// The rewrite replaces valFrom..valTo (the numeric literal) and leaves the
// unit suffix intact. A "108ms" → "NNNms" rewrite is checked (kick.decay).
test("knob_drag_preserves_unit_suffix", async ({ page }) => {
  await loadPage(page);
  await setEditorSource(page, KNOB_PATCH);

  const allKnobs = await page.$$(".cm-param-knob");
  let decayKnob = null;
  for (const k of allKnobs) {
    const title = await k.getAttribute("title");
    const lineText = await page.evaluate(
      (el) => (el as HTMLElement).closest(".cm-line")?.textContent ?? "",
      k
    );
    if (title?.includes("decay") && lineText.includes("param.log(80ms, 300ms)")) {
      decayKnob = k;
      break;
    }
  }

  expect(decayKnob).not.toBeNull();
  if (!decayKnob) return;

  const bb = await decayKnob.boundingBox();
  if (!bb) return;
  const cx = bb.x + bb.width / 2;
  const cy = bb.y + bb.height / 2;
  await page.mouse.move(cx, cy);
  await page.mouse.down();
  await page.waitForTimeout(50);
  await page.mouse.move(cx, cy - 20);
  await page.waitForTimeout(200);
  await page.mouse.up();
  await page.waitForTimeout(300);

  // Use .cm-line elements to read the current value.
  const afterVal = await page.evaluate(() => {
    for (const el of document.querySelectorAll(".cm-line")) {
      const t = el.textContent ?? "";
      if (t.includes("param.log(80ms, 300ms)")) {
        return t.match(/param\.log\([^)]+\)\s+(\S+)/)?.[1] ?? "";
      }
    }
    return "";
  });

  // The rewritten value must end in "ms", not expose a raw SI seconds float.
  expect(afterVal).toMatch(/^\d+(\.\d+)?ms$/);
});

// ── A knob keeps its element through its own drag ──────────────────────────
// Each step of a drag rewrites the literal. A knob drawn anew at every step
// loses its `dragging` look, and on a phone the finger that held it.
test("knob_element_stays_for_the_length_of_its_drag", async ({ page }) => {
  await loadPage(page);
  await setEditorSource(page, KNOB_PATCH);
  const knob = page.locator('.cm-param-knob[title^="kick.decay"]');
  const other = page.locator('.cm-param-knob[title^="drone.level"]');
  const held = (await knob.elementHandle())!;
  const turn = () => held.evaluate((el) => (el.querySelector(".ind") as HTMLElement).style.transform);
  const [before, otherBefore] = [await turn(), await other.locator(".ind").getAttribute("style")];
  const box = (await knob.boundingBox())!;
  const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let i = 1; i <= 10; i++) {
    await page.mouse.move(x, y - 4 * i);
    await page.waitForTimeout(20);
    expect(await held.evaluate((el) => el.isConnected), `step ${i}`).toBe(true);
    expect(await held.getAttribute("class"), `step ${i}`).toContain("dragging");
  }
  expect(await turn(), "it is drawn at its new value").not.toBe(before);
  expect(await other.locator(".ind").getAttribute("style")).toBe(otherBefore);
  await page.mouse.up();
  expect(await held.getAttribute("class")).not.toContain("dragging");
  // Held again, it turns again.
  const once = await turn();
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y + 30);
  await page.mouse.up();
  expect(await turn()).not.toBe(once);
});

// ── Log taper midpoint is geometric mean ───────────────────────────────────
// drone.freq: lo=20Hz, hi=80Hz, initial=55Hz, log taper.
// At fraction 0.5, paramValue should return 20 * sqrt(80/20) = 40 Hz.
// Starting f0 = log(55/20)/log(4) ≈ 0.729.
// Pixels to reach f=0.5: (0.5 - 0.729) / 0.005 = -45.8 → drag down ~46px.
test("log_taper_knob_midpoint_is_geometric_mean", async ({ page }) => {
  await loadPage(page);
  await setEditorSource(page, KNOB_PATCH);

  const allKnobs = await page.$$(".cm-param-knob");
  let droneFreqKnob = null;
  for (const k of allKnobs) {
    const title = await k.getAttribute("title");
    const lineText = await page.evaluate(
      (el) => (el as HTMLElement).closest(".cm-line")?.textContent ?? "",
      k
    );
    if (title === "drone.freq — drag to set" && lineText.includes("param.log(20Hz, 80Hz)")) {
      droneFreqKnob = k;
      break;
    }
  }

  expect(droneFreqKnob).not.toBeNull();
  if (!droneFreqKnob) return;

  const bb = await droneFreqKnob.boundingBox();
  if (!bb) return;
  const cx = bb.x + bb.width / 2;
  const cy = bb.y + bb.height / 2;

  // Drag down 46px to reach f ≈ 0.5.
  await page.mouse.move(cx, cy);
  await page.mouse.down();
  await page.waitForTimeout(50);
  await page.mouse.move(cx, cy + 46);
  await page.waitForTimeout(200);
  await page.mouse.up();
  await page.waitForTimeout(300);

  // Use .cm-line elements — CodeMirror renders each source line as a
  // .cm-line DOM element; .cm-content.textContent is one concatenated string.
  const afterVal = await page.evaluate(() => {
    for (const el of document.querySelectorAll(".cm-line")) {
      const t = el.textContent ?? "";
      if (t.includes("param.log(20Hz, 80Hz)")) {
        return t.match(/param\.log\([^)]+\)\s+(\S+)/)?.[1] ?? "";
      }
    }
    return "";
  });

  // Geometric mean is 40Hz; allow ±5Hz for discrete pixel rounding.
  const numHz = parseInt(afterVal ?? "0", 10);
  expect(numHz).toBeGreaterThanOrEqual(35);
  expect(numHz).toBeLessThanOrEqual(45);
});

// ── A knob is set by its address, and a knob the score drives is the score's ─
test("a_knob_is_set_by_its_address", async ({ page }) => {
  await loadPage(page);
  await setEditorSource(page, KNOB_PATCH);
  const addresses = await page.evaluate(async (source) => {
    const { parseParams } = await import("/knobs.js" as string);
    return parseParams(source).map((p: any) => p.address);
  }, KNOB_PATCH);
  expect(addresses).toEqual(["drone.freq", "drone.level", "kick.freq", "kick.decay"]);
  const titles = await page.locator(".cm-param-knob").evaluateAll((ks) => ks.map((k) => (k as HTMLElement).title));
  expect(titles).toEqual(addresses.map((a: string) => `${a} — drag to set`));
});

test("a_knob_the_score_drives_does_not_turn", async ({ page }) => {
  await loadPage(page);
  const source = `${KNOB_PATCH}\n"0.3 0.7" -> drone.level`;
  await setEditorSource(page, source);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toContainText("running", { timeout: 15_000 });
  const driven = page.locator(".cm-param-knob.driven");
  await expect(driven).toHaveCount(1);
  await expect(driven).toHaveAttribute("title", /^drone\.level — a line of the score drives it/);
  const text = () => page.locator(".cm-line", { hasText: "level = param" }).textContent();
  const before = await text();
  const box = (await driven.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2, box.y - 40);
  await page.mouse.up();
  expect(await text()).toBe(before);
});

// ── Compile-error strip shows full diagnostic on hot-swap failure ───────────
//
// The playground shows the compiler's whole diagnostic in #boot-error-msg:
// "error: <msg>\n --> line N, col M\n | N | <line>\n | ^...". The compile is
// on the page's thread, so what plays goes on.
//
// Journey:
//   Step 1. Boot the engine (click Play) — confirm engineState === "running".
//   Step 2. Hot-swap to a deliberately broken patch (unclosed call).
//   Step 3. Assert #boot-error strip is visible and contains the rendered caret block.
//   Step 4. Assert #editor-mount is still visible (strip is bottom-only, not a cover).
//   Step 5. Assert audio context is still running (old engine keeps playing).
//   Step 6. Hot-swap back to valid source — assert strip hides and engine stays running.
test("compile_error_strip_shows_full_diagnostic_on_hot_swap", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  // Allow CodeMirror + wasm init to finish.
  await page.waitForTimeout(3000);

  // ── Step 1: boot the engine ────────────────────────────────────────────────
  await page.click("#play");
  // Wait for engineState to show "running" — the worklet acks with {ok:"loaded"}.
  await page.waitForFunction(
    () => document.getElementById("engine-state")?.textContent?.includes("running"),
    undefined,
    { timeout: 15_000 }
  );

  const engineStateAfterBoot = await page.textContent("#engine-state");
  expect(engineStateAfterBoot).toContain("running");

  // ── Step 2: replace editor content with a broken patch and trigger hot-swap ─
  //
  // The broken patch has an unclosed call. Parser delimiter-recovery blames the
  // *opening* `(`, not the `}` where it stalled, so render_diagnostics() yields:
  //   error: parse: unclosed `(`: expected `)`, found `}`
  //    --> line 2, col 13
  //     |
  //   2 |   out = sine(440
  //     |             ^
  //
  const BROKEN_PATCH = `process k(trig) {\n  out = sine(440\n}\n`;

  // The editor's view is private to main.js, so the text is replaced by hand.
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.waitForTimeout(100);
  await page.keyboard.type(BROKEN_PATCH);
  await page.waitForTimeout(200);

  // Trigger hot-swap via Mod+Enter (the playground's eval keybinding).
  await page.keyboard.press("ControlOrMeta+Enter");

  // Wait for the strip.
  await page.waitForFunction(
    () => {
      const el = document.getElementById("boot-error");
      return el && !el.hidden;
    },
    undefined,
    { timeout: 10_000 }
  );

  // ── Step 3: assert strip is visible and contains the rendered diagnostic ───
  const bootErrorHidden = await page.evaluate(
    () => document.getElementById("boot-error")?.hidden ?? true
  );
  expect(bootErrorHidden, "#boot-error strip should NOT be hidden after a compile error").toBe(false);

  const msgText = await page.textContent("#boot-error-msg") ?? "";

  // Full diagnostic must contain "error:", the diagnostic's prefix.
  expect(
    msgText.includes("error:"),
    `#boot-error-msg must contain "error:" — got: ${msgText.slice(0, 120)}`
  ).toBe(true);

  // Must contain the line:col pointer.
  expect(
    msgText.includes("--> line"),
    `#boot-error-msg must contain "--> line" — got: ${msgText.slice(0, 240)}`
  ).toBe(true);

  // Must contain a caret (^).
  expect(
    msgText.includes("^"),
    `#boot-error-msg must contain "^" — got: ${msgText.slice(0, 240)}`
  ).toBe(true);

  // Must NOT contain the old truncated header noise.
  expect(
    msgText.includes("compile failed"),
    `#boot-error-msg must NOT contain "compile failed" — got: ${msgText.slice(0, 240)}`
  ).toBe(false);

  // ── Step 3b: the status log shows a terse status, NOT the diagnostic ───────
  // The strip owns the full error text; the status bar must not echo it — the
  // duplication is redundant and the hand-font log shouldn't quote a monospace
  // diagnostic. The Eng chunk already flips to the error state. So #log-msg
  // reads a short status and carries none of the caret / line-pointer markup.
  const logText = (await page.textContent("#log-msg")) ?? "";
  expect(
    logText.toLowerCase().includes("compile error"),
    `#log-msg should show a terse "compile error" status — got: "${logText}"`
  ).toBe(true);
  expect(
    logText.includes("-->") || logText.includes("^"),
    `#log-msg must NOT echo the full diagnostic (no caret / line pointer) — got: "${logText}"`
  ).toBe(false);

  // ── Step 4: editor must still be visible (strip is bottom-only) ────────────
  const editorMountVisible = await page.evaluate(() => {
    const mount = document.getElementById("editor-mount");
    if (!mount) return false;
    const rect = mount.getBoundingClientRect();
    // The editor mount must have non-zero dimensions (it's not hidden).
    return rect.width > 0 && rect.height > 0;
  });
  expect(
    editorMountVisible,
    "#editor-mount must still be visible when the error strip is shown"
  ).toBe(true);

  // The strip must NOT cover the entire viewport (it's a bottom strip, not an overlay).
  const stripCoversEditor = await page.evaluate(() => {
    const strip = document.getElementById("boot-error");
    const mount = document.getElementById("editor-mount");
    if (!strip || !mount) return true; // conservative — assume cover if missing
    const stripRect = strip.getBoundingClientRect();
    const mountRect = mount.getBoundingClientRect();
    // If the strip's top is at or above the editor-mount's top it would cover it.
    // A non-covering bottom strip's top should be below the editor-mount's top.
    return stripRect.top <= mountRect.top;
  });
  expect(
    stripCoversEditor,
    "#boot-error strip must NOT cover the top of #editor-mount (it is a bottom strip)"
  ).toBe(false);

  // ── Step 5: audio context must still be running (old engine keeps playing) ─
  // The status bar says "error" of the compile, while the audio runs. "idle"
  // would mean that the AudioContext is closed.
  const engineStateAfterError = await page.textContent("#engine-state") ?? "";
  expect(
    engineStateAfterError.includes("idle"),
    `AudioContext must not have closed — engineState should not be "idle", got: "${engineStateAfterError}"`
  ).toBe(false);

  // ── Step 5b: collapse → re-surface ─────────────────────────────────────────
  // The pane is an overlay, so a line beneath it can be hidden. The pane's
  // collapse button dismisses it (and surfaces a "show" button in the status
  // bar); "show" brings it back. This is the simple overlay+collapse model
  // (not a layout push).
  await page.click("#boot-error-collapse");
  await page.waitForFunction(
    () => document.getElementById("boot-error")?.hidden === true,
    undefined,
    { timeout: 5000 }
  );
  const toggleVisibleWhenCollapsed = await page.evaluate(
    () => document.getElementById("error-toggle")?.hidden === false
  );
  expect(
    toggleVisibleWhenCollapsed,
    "status-bar 'show' button must appear once the pane is collapsed"
  ).toBe(true);

  await page.click("#error-toggle");
  await page.waitForFunction(
    () => document.getElementById("boot-error")?.hidden === false,
    undefined,
    { timeout: 5000 }
  );
  const toggleHiddenAfterResurface = await page.evaluate(
    () => document.getElementById("error-toggle")?.hidden === true
  );
  expect(
    toggleHiddenAfterResurface,
    "status-bar 'show' button must hide again once the pane is re-surfaced"
  ).toBe(true);

  // ── Step 6: hot-swap back to valid source clears the strip ─────────────────
  // Use a single-line patch to avoid CodeMirror auto-indent altering the source.
  // noise(42) is always valid syntax: integer seed, no unit required.
  const VALID_PATCH = `process main { out = noise(42) * 0.3 }\nmain -> out`;

  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.waitForTimeout(100);
  await page.keyboard.type(VALID_PATCH);
  await page.waitForTimeout(200);
  await page.keyboard.press("ControlOrMeta+Enter");

  // The worklet answers a build ({ok:"swapped"} or {ok:"loaded"}), and the strip hides.
  await page.waitForFunction(
    () => {
      const el = document.getElementById("boot-error");
      return el?.hidden === true;
    },
    undefined,
    { timeout: 10_000 }
  );

  const bootErrorHiddenAfterFix = await page.evaluate(
    () => document.getElementById("boot-error")?.hidden ?? false
  );
  expect(
    bootErrorHiddenAfterFix,
    "#boot-error strip must be hidden after a successful hot-swap"
  ).toBe(true);

  // Engine should be running again once the worklet has answered.
  await page.waitForFunction(
    () => document.getElementById("engine-state")?.textContent?.includes("running"),
    undefined,
    { timeout: 10_000 }
  );
  const engineStateAfterFix = await page.textContent("#engine-state");
  expect(engineStateAfterFix).toContain("running");
});

// ── A process called `master` beside the page's own master ──────────────────
test("a process called master has a strip of its own, beside the page's master", async ({ page }) => {
  await loadPage(page);
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(
    "process tone { out = sine(220Hz) * 0.5 }\nprocess master(in: audio) { out = in * 0.5 }\ntone -> master\nmaster -> out\n");
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
  await expect(page.locator(".channel-strip .key")).toHaveText(["tone", "master", "master"]);
  const own = page.locator(".channel-strip:not(.master-strip)").nth(1), pages = page.locator(".master-strip");
  const db = async (strip: typeof own) => {
    const s = (await strip.locator(".db-readout").innerText()).replace("−", "-");
    return s.includes("∞") ? -200 : parseFloat(s);
  };
  const left = (strip: typeof own) => strip.locator(".handle").evaluate((h) => parseFloat((h as HTMLElement).style.left));
  await expect.poll(() => db(own), "the process is metered").toBeGreaterThan(-20);
  await expect.poll(() => db(pages)).toBeGreaterThan(-20);

  // Its mute is its own, and is heard.
  await own.locator(".mute").click();
  await expect(own.locator(".mute")).toHaveClass(/\bon\b/);
  await expect(pages.locator(".mute")).not.toHaveClass(/\bon\b/);
  await expect.poll(() => db(pages), "the process is what goes to out").toBe(-200);
  await own.locator(".mute").click();
  await expect.poll(() => db(pages)).toBeGreaterThan(-20);

  // The page's fader leaves the process's where it is, over an update too.
  const at = await left(own);
  const track = (await pages.locator(".track").boundingBox())!;
  await page.mouse.click(track.x + track.width * 0.5, track.y + track.height / 2);
  expect(await left(pages)).toBeLessThan(60);
  expect(await left(own)).toBe(at);
  await page.click("#update-btn");
  await expect(page.locator("#log-msg")).toHaveText("hot-swapped", { timeout: 10_000 });
  expect(await left(pages)).toBeLessThan(60);
  expect(await left(own)).toBe(at);
});
