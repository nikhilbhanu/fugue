// The steps of a mask on a send light as they sound, as a note pattern's do:
// into a port (`hall.in`) and into `out`.

import { test, expect } from "@playwright/test";

// 120 bpm, a cycle of 2 s: a note step and a port-mask step are 500 ms, an
// out-mask step 1 s.
const SOURCE = `process keys(note, gate) { out = sine(note) * gate * 0.2 }
process hall(in: audio) { out = in }
"c4 e4 g4 b4" -> keys
keys * "1 0 1 1" -> hall
keys * "1 0" -> out
hall -> out
`;

test("the sounding step of a mask on a send is lit, into a port and into out", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content", { timeout: 15_000 });
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(SOURCE);
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 20_000 });
  await expect(page.locator(".cm-pattern-active").first()).toBeVisible();

  // Every change of what is lit, as `line:column` of each mark, with its time.
  const seen = await page.evaluate(() => new Promise<{ t: number; lit: string }[]>((resolve) => {
    const seen: { t: number; lit: string }[] = [];
    const read = () => {
      const lines = [...document.querySelectorAll("#editor-mount .cm-line")];
      const lit = lines.flatMap((line, i) => [...line.querySelectorAll(".cm-pattern-active")].map((mark) => {
        const before = document.createRange();
        before.setStart(line, 0);
        before.setEndBefore(mark);
        return `${i}:${before.toString().length}`;
      })).join(" ");
      if (lit !== seen.at(-1)?.lit) seen.push({ t: performance.now(), lit });
    };
    const watch = new MutationObserver(read);
    watch.observe(document.querySelector("#editor-mount")!, { subtree: true, childList: true, attributes: true, characterData: true });
    setTimeout(() => { watch.disconnect(); resolve(seen); }, 5000);
  }));

  // One step lit on each of the three lines, the masks' on the note's clock.
  const steps = seen.map(({ lit }) => {
    const at = lit.match(/^2:(\d+) 3:(\d+) 4:(\d+)$/);
    expect(at, `lit: ${lit}`).not.toBeNull();
    const [note, hall, out] = at!.slice(1).map(Number);
    return { note: (note - 1) / 3, hall: (hall - 8) / 2, out: (out - 8) / 2 };
  });
  expect(steps.length).toBeGreaterThanOrEqual(8);
  for (const [i, { note, hall, out }] of steps.entries()) {
    expect(hall, "port mask").toBe(note);
    expect(out, "out mask").toBe(Math.floor(note / 2));
    if (i) expect(note, "in order").toBe((steps[i - 1].note + 1) % 4);
  }
  // And at the tempo: each step for about half a second.
  const each = (seen.at(-1)!.t - seen[0].t) / (seen.length - 1);
  expect(each).toBeGreaterThan(450);
  expect(each).toBeLessThan(550);
});
