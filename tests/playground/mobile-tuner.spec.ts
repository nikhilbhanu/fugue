// On a phone the input button is no tuner, to spare it the work: a note comes in
// and nothing of it is read or shown (main.js, refreshTuner).

import { test, expect } from "@playwright/test";
import { openSong, toneMic, playIn, watchTuner, tunerCost, NO_TUNER } from "./browser";

test("plugged in, with a note coming in, the button reads `input` and nothing listens", async ({ page }) => {
  await toneMic(page);
  await watchTuner(page);
  await page.goto("/", { waitUntil: "networkidle" });
  await openSong(page, "play-along.fugue");
  const plug = page.locator("#plug");
  await plug.click();
  await expect(plug).toHaveAttribute("aria-pressed", "true", { timeout: 10_000 });
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 10_000 });
  await playIn(page, 110);
  for (let i = 0; i < 3; i++) {
    expect(await tunerCost(page)).toEqual(NO_TUNER);
    await expect(plug).toHaveText("input");
    await expect(plug).not.toHaveClass(/\btunes\b/);
  }
  await expect(page.locator("#tuner-says")).toHaveText("");
});
