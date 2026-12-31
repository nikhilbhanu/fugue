// A built-in library item in the editor: a value in its braces has the inline
// knob a `param` literal has, and completion says what there is to write.
// The page is served as in patch-tabs.spec.ts.

import { test, expect, Page } from "@playwright/test";

const open = async (page: Page, source: string) => {
  await page.goto("/#0" + Buffer.from(source).toString("base64url"), { waitUntil: "networkidle" });
  await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", "shared.fugue");
};
const knobs = (page: Page) => page.locator("#editor-mount .cm-param-knob");
const line = async (page: Page, n = 0) => ((await page.locator(".cm-line").nth(n).textContent()) ?? "").replace(/\s+/g, " ").trim();
const drag = async (page: Page, address: string, up: number) => {
  const box = (await page.locator(`.cm-param-knob[title^="${address} "]`).boundingBox())!;
  const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y - up / 2);
  await page.mouse.move(x, y - up);
  await page.mouse.up();
};

test("a value in the braces has a knob beside it, and a knob that is not there has none", async ({ page }) => {
  await open(page, 'process a = synth.analog_poly\nprocess k = drums.kick { decay = 220ms; drive = 3 }\n"c3" -> a -> out\n"1" -> k -> out\n');
  await expect(knobs(page)).toHaveCount(2);
  expect(await knobs(page).evaluateAll((ks) => ks.map((k) => (k as HTMLElement).title)))
    .toEqual(["k.decay — drag to set", "k.drive — drag to set"]);
  // Right after its own value, in the line's text.
  expect(await knobs(page).evaluateAll((ks) => ks.map((k) => {
    const range = document.createRange();
    range.setStart(k.closest(".cm-line")!, 0);
    range.setEndBefore(k);
    return range.toString().replace(/\s+/g, " ").trim().split(" ").pop();
  }))).toEqual(["220ms", "3"]);
  // Nothing stands between the lines of the source.
  await expect(page.locator(".cm-content > :not(.cm-line)")).toHaveCount(0);
});

test("dragging it rewrites the value with its unit, and the engine plays it", async ({ page }) => {
  await open(page, 'process k = drums.kick { decay = 220ms }\n"1 ~ ~ ~" -> k -> out\n');
  await page.evaluate(async () => {
    const { EngineCore } = await import("/engine-core.js" as string);
    const { setParam } = EngineCore.prototype;
    EngineCore.prototype.setParam = function (...a: unknown[]) { (window as any).core = this; return setParam.apply(this, a); };
  });
  await page.click("#play");
  await expect(page.locator("#engine-state")).toContainText("running", { timeout: 15_000 });
  await drag(page, "k.decay", 30);
  const ms = Number(/^process k = drums\.kick \{ decay = ([\d.]+)ms \}$/.exec(await line(page))?.[1]);
  expect(ms).toBeGreaterThan(220);
  // What the engine reports of the knob, not what it was sent.
  await expect.poll(() => page.evaluate(() => {
    const { tap, manifest } = (window as any).core ?? {};
    return tap?.[manifest.knobs.find((k: any) => k.address === "k.decay").slot];
  })).toBeCloseTo(ms / 1000, 5);
});

test("a value dragged back to the item's own stays in the text, with its knob", async ({ page }) => {
  await open(page, 'process k = drums.kick { level = 0.2 }\n"1" -> k -> out\n');
  await drag(page, "k.level", 20);
  expect(await line(page)).toBe("process k = drums.kick { level = 0.232 }");
  await drag(page, "k.level", -20);
  expect(await line(page)).toBe("process k = drums.kick { level = 0.200 }");
  await expect(knobs(page)).toHaveCount(1);
});

test("a knob the score drives is drawn as driven, and does not turn", async ({ page }) => {
  await open(page, 'process k = drums.kick { drive = 3 }\n"1" -> k -> out\n"2 4" -> k.drive\n');
  await page.click("#play");
  await expect(page.locator(".cm-param-knob.driven")).toHaveAttribute("title", /^k\.drive — a line of the score drives it/, { timeout: 15_000 });
  await drag(page, "k.drive", 40);
  expect(await line(page)).toBe("process k = drums.kick { drive = 3 }");
});

test("completion names the items after `process x =`, and in the braces the knobs not written yet", async ({ page }) => {
  await open(page, " ");
  const popup = page.locator(".cm-tooltip-autocomplete li");
  const labels = page.locator(".cm-tooltip-autocomplete .cm-completionLabel");
  await page.click("#editor-mount .cm-content");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("process k = ", { delay: 20 });
  await expect.poll(() => popup.count()).toBeGreaterThan(30);
  await page.keyboard.type("kick", { delay: 20 });
  await expect(popup.first()).toContainText(/^drums\.kick\s*\S+ \S+/);
  await page.waitForTimeout(150); // CodeMirror ignores an Enter just after the list opens
  await page.keyboard.press("Enter");
  expect(await line(page)).toBe("process k = drums.kick");
  await expect(popup).toHaveCount(0);

  await page.keyboard.type(" { ", { delay: 20 });
  await expect(labels).toHaveText(["freq", "bend", "sweep", "punch", "body", "decay", "snap", "hold", "tick", "color", "air", "tone", "drive", "level"]);
  await expect(popup.nth(5)).toContainText("30ms to 5s, starts at 566ms");
  await page.keyboard.type("dec", { delay: 20 });
  await expect(labels).toHaveText(["decay"]);
  await expect(knobs(page)).toHaveCount(0);
  await page.waitForTimeout(150);
  await page.keyboard.press("Enter");
  // The brace is still open, and the knob is there.
  expect(await line(page)).toBe("process k = drums.kick { decay = 566ms");
  await expect(knobs(page)).toHaveCount(1);
  await page.keyboard.type("; ", { delay: 20 });
  await expect(labels).toHaveText(["freq", "bend", "sweep", "punch", "body", "snap", "hold", "tick", "color", "air", "tone", "drive", "level"]);
  await page.keyboard.press("Escape");

  // Nowhere else, and Enter after `{` is a new line.
  await page.keyboard.type("}\n\"1 ~\" -> k -> out\nprocess v() {", { delay: 20 });
  await page.waitForTimeout(300);
  await expect(popup).toHaveCount(0);
  await page.keyboard.type("\nout = s", { delay: 20 });
  await page.waitForTimeout(300);
  await expect(popup).toHaveCount(0);
});
