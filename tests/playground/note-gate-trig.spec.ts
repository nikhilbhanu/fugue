// The event ports, `note`, `gate` and `trig`, as the Playground meets them:
//   - a knob after `adsr(a, d, s, r, gate, trig)` survives a hot swap;
//   - a drum with `trig` alone, and no gate, can be armed for live MIDI;
//   - knobs are parsed from `param.*` source lines only, never from the
//     engine's param list, so a port is never drawn as a knob.
//
// The tests bring their own small patches, so that they do not depend on
// which song leads patches/index.json.
//
// Run, from tests/playground: npx playwright test note-gate-trig
// Needs the static dir served at the config's baseURL and a wasm bundle built against the
// current source (host/web/build.sh --release).

import { test, expect, Page } from "@playwright/test";
import { answered, hearEngine, knobInEngine } from "./browser";

const MOUNT_TIMEOUT_MS = 15_000;

async function loadPage(page: Page) {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  await page.waitForTimeout(1500);
}

async function play(page: Page) {
  await page.click("#play");
  await page.waitForFunction(
    () => document.getElementById("engine-state")?.textContent?.includes("running"),
    undefined,
    { timeout: 20_000 }
  );
  await page.waitForSelector(".channel-strip:not(.master-strip)", { timeout: 10_000 });
}

// Read a channel strip's live meter state (driven by the AudioWorklet's real
// {tap} posts — proof of actual rendered audio, not just DOM/CSS state).
async function readMeter(page: Page, voiceName: string) {
  return page.evaluate((name) => {
    const strips = Array.from(document.querySelectorAll(".channel-strip"));
    const strip = strips.find(
      (s) => s.querySelector(".label .key")?.textContent?.trim() === name
    );
    if (!strip) return null;
    const rms = strip.querySelector(".gain-slider .rms") as HTMLElement | null;
    const db = strip.querySelector(".db-readout");
    return {
      rmsWidthPct: parseFloat(rms?.style.width || "0"),
      dbText: db?.textContent ?? "—",
    };
  }, voiceName);
}

// ── 1. Boot + default patch renders audible sound ───────────────────────────
test("default_patch_boots_and_produces_audible_output", async ({ page }) => {
  const consoleErrors: string[] = [];
  page.on("console", (m) => { if (m.type() === "error") consoleErrors.push(m.text()); });

  await loadPage(page);

  // Sanity: a real song loaded (not the new file that
  // loadPatches() falls back to on a failed manifest fetch).
  const src = await page.evaluate(
    () => document.querySelector(".cm-content")?.textContent ?? ""
  );
  expect(src).toContain("process");
  expect(src).not.toContain("process main { out = sine(220Hz) * 0.2 }");

  await play(page);
  // Give the worklet a couple of render quanta to post a real {tap}.
  await page.waitForTimeout(1500);

  const master = await readMeter(page, "master");
  expect(master, "master strip must exist").not.toBeNull();
  expect(
    master!.rmsWidthPct,
    `master RMS must be > 0 while the default patch plays (got ${master!.rmsWidthPct}%, db=${master!.dbText})`
  ).toBeGreaterThan(0);
  expect(master!.dbText, "master dB readout must show a real value, not the idle dash").not.toBe("—");

  const filtered = consoleErrors.filter((e) => !e.includes("MIDI"));
  expect(filtered, `no unexpected console errors on boot+play: ${filtered.join("; ")}`).toHaveLength(0);
});

// A small self-contained fixture rather than a song, so this test
// doesn't depend on whichever demo currently leads patches/index.json. `bed`
// is a tone that is always on (guarantees non-silence for the "sound
// survives the hot-swap" assertion); `voice` has a `level` knob downstream of
// `adsr(a, d, s, r, gate, trig)`.
const HOT_SWAP_PROBE_PATCH = [
  "process bed() { out = sine(220Hz) * 0.05 }",
  "process voice(gate, trig) {",
  "    level = param.lin(0.0, 1.0) 0.5",
  "    cut = param.log(200Hz, 4kHz) 900Hz |> smooth(10ms)",
  "    out = (saw(330Hz) |> lpf(cut, 0.5)) * adsr(5ms, 120ms, 0.4, 200ms, gate, trig) * level",
  "}",
  '"1 ~ 1 ~" -> voice -> out',
  "bed -> out",
].join("\n");

async function setEditorSource(page: Page, src: string) {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.waitForTimeout(80);
  await page.keyboard.type(src);
  await page.waitForTimeout(300);
}

// ── 2. Hot-swap with a `param` edit: no dropped params, no silenced patch ────
//
// `voice.level` sits downstream of the envelope. Dragging it, then making an unrelated
// keystroke edit elsewhere and hot-swapping, must not snap it back to its
// source default, and the patch must keep making sound.
// The knob is read in the engine: a swap never changes the text.
test("hot_swap_param_edit_preserves_knob_state_and_keeps_sound_alive", async ({ page }) => {
  await hearEngine(page);
  await loadPage(page);
  await play(page);
  await page.waitForTimeout(500);

  // Hot-swap onto the probe fixture first, so the rest of the test doesn't
  // depend on the currently-shipping default demo's param shape.
  await setEditorSource(page, HOT_SWAP_PROBE_PATCH);
  await answered(page, "loaded", () => page.keyboard.press("ControlOrMeta+Enter"));
  expect(await knobInEngine(page, "voice.level"), "as the text has it").toBeCloseTo(0.5, 5);

  const findLevelKnob = async () => {
    const knobs = await page.$$(".cm-param-knob");
    for (const k of knobs) {
      const title = await k.getAttribute("title");
      if (title?.endsWith(".level — drag to set")) return k;
    }
    return null;
  };

  const levelKnob = await findLevelKnob();
  expect(levelKnob, "voice.level knob must be mounted").not.toBeNull();
  if (!levelKnob) return;

  const readVoiceLevel = () =>
    page.evaluate(() => {
      for (const el of document.querySelectorAll(".cm-line")) {
        const t = el.textContent ?? "";
        if (t.includes("param.lin(0.0, 1.0)")) {
          return t.match(/param\.lin\([^)]+\)\s+(\S+)/)?.[1] ?? null;
        }
      }
      return null;
    });

  const beforeDrag = await readVoiceLevel();

  // Drag the knob to a new value.
  const bb = await levelKnob.boundingBox();
  expect(bb).not.toBeNull();
  if (!bb) return;
  const cx = bb.x + bb.width / 2;
  const cy = bb.y + bb.height / 2;
  await page.mouse.move(cx, cy);
  await page.mouse.down();
  await page.waitForTimeout(50);
  await page.mouse.move(cx, cy - 40);
  await page.waitForTimeout(200);
  await page.mouse.up();
  await page.waitForTimeout(300);

  const afterDrag = await readVoiceLevel();
  expect(afterDrag, "the drag must actually change voice.level").not.toEqual(beforeDrag);
  // The text is what the engine was sent, rounded: so they agree to half its last digit.
  const written = parseFloat(afterDrag!), digit = 10 ** -(afterDrag!.split(".")[1]?.length ?? 0);
  await expect.poll(async () => Math.abs(await knobInEngine(page, "voice.level") - written), "the drag reaches the engine").toBeLessThanOrEqual(digit / 2 + 1e-6);

  // Unrelated keystroke edit elsewhere (append a trailing comment) + hot-swap.
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+End");
  await page.waitForTimeout(50);
  await page.keyboard.type(" // note-gate-trig regression probe");
  await page.waitForTimeout(100);
  await answered(page, "swapped", () => page.keyboard.press("ControlOrMeta+Enter"));
  expect(
    Math.abs(await knobInEngine(page, "voice.level") - written),
    "voice.level in the engine after an unrelated hot swap, against where it was dragged to",
  ).toBeLessThanOrEqual(digit / 2 + 1e-6);

  // The patch must still be making sound post-swap.
  await page.waitForTimeout(1000);
  const master = await readMeter(page, "master");
  expect(master, "master strip must survive the hot-swap").not.toBeNull();
  expect(
    master!.rmsWidthPct,
    `master RMS must stay > 0 after the hot-swap (got ${master!.rmsWidthPct}%)`
  ).toBeGreaterThan(0);
});

// A genuinely trig-only drum voice — no gate, no adsr — driven straight
// through the stdlib `kick` composite's own internal envelope. A
// process with a gate or a trig can be armed (`is_armable` in the engine).
const TRIG_ONLY_DRUM_PATCH = [
  "process kick = drums.kick { level = 0.3 }",
  '"1 ~ 1 ~" -> kick -> out',
].join("\n");

// ── 3. A trig-only drum voice is armable, cycles, and note_on sounds it ─────
//
// Stub Web MIDI before navigation: a fake input whose `onmidimessage` we can
// invoke directly from the test once main.js's `attachMidiInputs()` wires it
// up. This drives the real code path (arm → enableMidi → attachMidiInputs →
// onMidiMessage → core.midi, which posts {midi, at} → wasm Midi.feed)
// with no real MIDI hardware.
test("armable_trig_only_drum_voice_arms_cycles_and_sounds_on_note_on", async ({ page }) => {
  await page.addInitScript(() => {
    (window as any).__fakeMidiInput = { onmidimessage: null };
    (navigator as any).requestMIDIAccess = async () => ({
      inputs: new Map([["fake-0", (window as any).__fakeMidiInput]]),
      outputs: new Map(),
      onstatechange: null,
    });
  });
  await hearEngine(page);
  await loadPage(page);
  await play(page);

  // Hot-swap onto the trig-only fixture — decouples this test from whichever
  // song currently ships as the default patch.
  await setEditorSource(page, TRIG_ONLY_DRUM_PATCH);
  await answered(page, "loaded", () => page.keyboard.press("ControlOrMeta+Enter"));
  await page.waitForSelector(".channel-strip:not(.master-strip)", { timeout: 10_000 });

  // Locate the "kick" strip — a `process kick(trig)` voice, no gate param at
  // all, armable purely off the trig wire.
  const kickStrip = page.locator(".channel-strip", {
    has: page.locator(".label .key", { hasText: /^kick$/ }),
  });
  await expect(kickStrip, "the kick strip must exist in the mixer").toHaveCount(1);

  const armBtn = kickStrip.locator(".arm");
  await expect(
    armBtn,
    "a trig-only drum voice must expose an arm control (armable_voice = trig_param_idx.is_some())"
  ).toHaveCount(1);

  const armState = () =>
    armBtn.evaluate((el) => ({ on: el.classList.contains("on"), only: el.classList.contains("only") }));

  await expect.poll(armState).toMatchObject({ on: false, only: false });

  await armBtn.click();
  await page.waitForTimeout(150);
  await expect.poll(armState, "click 1 → override").toMatchObject({ on: true, only: false });

  await armBtn.click();
  await page.waitForTimeout(150);
  await expect.poll(armState, "click 2 → MIDI-only").toMatchObject({ on: true, only: true });

  // Wait for the fake MIDI input to actually be wired up (enableMidi is async).
  await page.waitForFunction(
    () => typeof (window as any).__fakeMidiInput?.onmidimessage === "function",
    undefined,
    { timeout: 10_000 }
  );

  // MIDI-only mutes the pattern's own trig, so before any key-down the kick
  // strip should read at or near silence (allow a little headroom for any
  // residual decay tail from before arming).
  await page.waitForTimeout(600);
  const baseline = await readMeter(page, "kick");
  expect(baseline).not.toBeNull();

  // Fire a MIDI note-on (channel 1, note 45, velocity 100).
  await page.evaluate(() => {
    (window as any).__fakeMidiInput.onmidimessage({ data: [0x90, 45, 100] });
  });
  await page.waitForTimeout(400);

  const afterNoteOn = await readMeter(page, "kick");
  expect(afterNoteOn).not.toBeNull();
  expect(
    afterNoteOn!.rmsWidthPct,
    `note_on on the armed (MIDI-only) drum voice must produce audible sound ` +
      `(baseline=${baseline!.rmsWidthPct}%/${baseline!.dbText}, after=${afterNoteOn!.rmsWidthPct}%/${afterNoteOn!.dbText})`
  ).toBeGreaterThan(0);

  // Release the key and continue the cycle: MIDI-only → off.
  await page.evaluate(() => {
    (window as any).__fakeMidiInput.onmidimessage({ data: [0x80, 45, 0] });
  });
  await armBtn.click();
  await page.waitForTimeout(150);
  await expect.poll(armState, "click 3 → off").toMatchObject({ on: false, only: false });
});

// ── 4. The three event ports are never drawn as knobs ──────────────────────
//
// Knobs are parsed from `param.*` declarations in the source text
// (parseParams in knobs.js), never from the engine's param
// list — so a `{v}.note`/`{v}.gate`/`{v}.trig` synthesized wire has no
// source-text `param.*` line and structurally cannot mount a knob. Verified
// empirically (not just asserted from the doc) against the default patch,
// which declares `trig`/`gate`/`note` process args on several voices.
test("knob_strip_never_shows_note_gate_trig_as_knobs", async ({ page }) => {
  await loadPage(page);

  // The file, not the editor: that draws only the lines near the window.
  const src = await (await page.request.get("/patches/undertow.fugue")).text();
  // Sanity: the default patch does declare all three reserved ports somewhere,
  // so this is a meaningful negative check, not vacuously true.
  expect(src).toMatch(/process \w+\([^)]*\bnote\b[^)]*\)/);
  expect(src).toMatch(/process \w+\([^)]*\bgate\b[^)]*\)/);
  expect(src).toMatch(/process \w+\([^)]*\btrig\b[^)]*\)/);

  const titles = await page.evaluate(() =>
    Array.from(document.querySelectorAll(".cm-param-knob")).map((k) => (k as HTMLElement).title)
  );
  expect(titles.length, "the default patch has real @param knobs to check").toBeGreaterThan(0);

  for (const reserved of ["note", "gate", "trig"]) {
    expect(
      titles.filter((t) => t.includes(`.${reserved} — `)),
      `no knob may be titled "….${reserved}" (event ports are process args, never param.* lines)`
    ).toEqual([]);
  }
});
