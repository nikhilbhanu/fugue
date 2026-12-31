// Phones: at 390×844 and 360×800 no page scrolls sideways, and an inline
// knob turns under a real finger. The drag uses Chromium's touch input (CDP),
// which honours `touch-action` the way a phone does; WebKit has no such input,
// so the drag test runs on the Chromium project only.

import { test, expect, Page } from "@playwright/test";

for (const viewport of [{ width: 390, height: 844 }, { width: 360, height: 800 }]) {
  test.describe(`${viewport.width}×${viewport.height}`, () => {
    test.use({ viewport });

    for (const url of ["/", "/learn/"]) {
      test(`${url} does not overflow sideways`, async ({ page }) => {
        await page.goto(url, { waitUntil: "networkidle" });
        await page.waitForTimeout(500);
        const wide = await page.evaluate(() => {
          const vw = document.documentElement.clientWidth;
          const out: string[] = [];
          if (document.documentElement.scrollWidth > vw + 1) out.push(`page ${document.documentElement.scrollWidth}px`);
          const walk = (root: Document | ShadowRoot) => {
            root.querySelectorAll("*").forEach((el: any) => {
              const r = el.getBoundingClientRect();
              const cs = getComputedStyle(el);
              // Clipped on purpose: the scrolling tabs and editor, the status line (it
              // ellipsises), the off-screen sheet and drawer, code blocks.
              if (r.width > 0 && r.right > vw + 1 && cs.position !== "fixed" && !el.closest?.(".tabs, .cm-scroller, .status .log, .sheet, .boot-splash, .cheat-drawer, .figure-panel, pre, .code, .m-nav")) {
                out.push(`${el.tagName.toLowerCase()}.${el.className} right=${Math.round(r.right)}`);
              }
              if (el.shadowRoot) walk(el.shadowRoot);
            });
          };
          walk(document);
          return out.slice(0, 5);
        });
        expect(wide).toEqual([]);
      });
    }
  });
}

async function touchDrag(page: Page, x: number, y: number, dy: number, dx = 0) {
  const cdp = await page.context().newCDPSession(page);
  const at = (part: number) => [{ x: x + dx * part, y: y + dy * part, id: 1 }];
  await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: at(0) });
  for (let i = 1; i <= 10; i++) {
    await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: at(i / 10) });
  }
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
}

test("an inline knob in the editor turns under a finger", async ({ page, browserName }) => {
  const why = "touch drags need Chromium's CDP touch input";
  if (browserName !== "chromium") console.log(`SKIPPED on ${browserName}: ${why}`); // the reporters do not say why
  test.skip(browserName !== "chromium", why);
  await page.goto("/", { waitUntil: "networkidle" });
  await page.waitForSelector(".cm-param-knob");
  const knob = page.locator(".cm-param-knob").first();
  await knob.scrollIntoViewIfNeeded();
  const line = knob.locator("xpath=ancestor::div[contains(@class,'cm-line')]");
  const before = await line.innerText();
  const box = (await knob.boundingBox())!;
  await touchDrag(page, box.x + box.width / 2, box.y + box.height / 2, -60);
  await page.waitForTimeout(200);
  expect(await line.innerText(), "the literal moved").not.toBe(before);
});

test("a swipe that starts on a fader scrolls the panel; a drag along it sets the level", async ({ page, browserName }) => {
  const why = "touch drags need Chromium's CDP touch input";
  if (browserName !== "chromium") console.log(`SKIPPED on ${browserName}: ${why}`);
  test.skip(browserName !== "chromium", why);
  await page.goto("/", { waitUntil: "networkidle" });
  await page.waitForSelector(".cm-param-knob");
  await page.tap("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 20_000 });
  await page.tap('.mnav-btn[data-mview="panels"]');
  const fader = (n: number) => page.locator(".channel-strip .gain-slider").nth(n);
  const level = (n: number) => fader(n).locator(".handle").evaluate((el) => parseFloat((el as HTMLElement).style.left));
  const scrolled = () => page.locator(".panels-col").evaluate((el) => el.scrollTop);
  const unity = await level(3);
  expect(unity).toBeCloseTo(90.91, 1);

  // Up the panel, a little askew as a thumb goes, from the fader's left half.
  let box = (await fader(3).boundingBox())!;
  await touchDrag(page, box.x + box.width * 0.25, box.y + box.height / 2, -160, 12);
  await page.waitForTimeout(1000); // it glides on
  expect.soft(await scrolled(), "the panel scrolled").toBeGreaterThan(50);
  expect.soft(await level(3), "the level stayed").toBe(unity);

  // Along a fader still in view: by as much as the finger goes, from where the
  // level was.
  await fader(6).scrollIntoViewIfNeeded();
  box = (await fader(6).boundingBox())!;
  const before = await scrolled();
  await touchDrag(page, box.x + box.width * 0.75, box.y + box.height / 2, 0, -box.width / 4);
  await page.waitForTimeout(300);
  expect(Math.abs((await level(6)) - (unity - 25))).toBeLessThan(3);
  expect(await scrolled()).toBe(before);
});
