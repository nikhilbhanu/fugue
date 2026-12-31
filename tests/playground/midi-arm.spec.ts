// Playground MIDI arm control — the arm button on a process's strip
// cycles through three states, off → override → MIDI-only → off:
//   - override:  the pattern plays and a held key preempts it.
//   - MIDI-only: the pattern is muted the whole time armed; only keys sound.
// The button reflects state via CSS classes: `.on` = armed, `.only` = MIDI-only
// (the full-fill glyph). Nothing else in the suite exercises the cycle.
//
// Run, from tests/playground: npx playwright test midi-arm
// Needs the static page served at the config's baseURL (PLAYGROUND_URL,
// default http://localhost:8765).

import { test, expect } from "@playwright/test";

const MOUNT_TIMEOUT_MS = 15_000;

const armState = (el: Element) => ({
  on: el.classList.contains("on"),
  only: el.classList.contains("only"),
});

test("arm button cycles off → override → MIDI-only → off", async ({ page }) => {
  const errs: string[] = [];
  page.on("console", (m) => { if (m.type() === "error") errs.push(m.text()); });

  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });

  // Start the engine so the mixer builds voice strips (and their arm buttons).
  await page.click("#play");
  await page.waitForFunction(
    () => document.getElementById("engine-state")?.textContent?.includes("running"),
    undefined,
    { timeout: 20_000 },
  );
  await page.waitForSelector(".channel-strip:not(.master-strip)", { timeout: 10_000 });

  // The first song has processes that take notes and strikes, so it has strips to arm.
  const armBtn = page.locator(".channel-strip .arm").first();
  await expect(armBtn).toBeVisible();

  const states: Array<{ on: boolean; only: boolean }> = [await armBtn.evaluate(armState)];
  for (let i = 0; i < 3; i++) {
    await armBtn.click();
    await page.waitForTimeout(250);
    states.push(await armBtn.evaluate(armState));
  }

  expect(states[0], "starts off").toMatchObject({ on: false, only: false });
  expect(states[1], "click 1 → override").toMatchObject({ on: true, only: false });
  expect(states[2], "click 2 → MIDI-only").toMatchObject({ on: true, only: true });
  expect(states[3], "click 3 → off").toMatchObject({ on: false, only: false });

  // A missing MIDI device is expected and ignored; anything else is a failure.
  const filtered = errs.filter(
    (e) => !e.includes("MIDI") && !e.includes("requestMIDIAccess"),
  );
  expect(filtered, `no unexpected errors during arm cycle: ${filtered.join("; ")}`).toHaveLength(0);
});
