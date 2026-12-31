// The Playground's live input in a real browser: the input button, with a fake
// microphone behind it: Chromium's and Firefox's own (playwright.config.ts).
// Playwright's WebKit has none and shows its prompt to nobody, so there a tone
// stands in for `getUserMedia`: all but the device and the prompt is the same.

import { test, expect, Page } from "@playwright/test";
import { openSong } from "./browser";

test.use({
  launchOptions: async ({ launchOptions, browserName }, use) => use(browserName !== "chromium" ? launchOptions : {
    args: [...(launchOptions.args ?? []), "--use-fake-ui-for-media-stream", "--use-fake-device-for-media-stream"],
  }),
});

// In place of the browser's `getUserMedia`: before the page's own scripts, and on
// the prototype, since WebKit makes `navigator.mediaDevices` anew when it likes.
const instead = (page: Page, give: "a tone" | "a refusal") => page.addInitScript((give) => {
  MediaDevices.prototype.getUserMedia = async () => {
    if (give === "a refusal") throw new DOMException("Permission denied", "NotAllowedError");
    const ctx = new AudioContext(), tone = ctx.createOscillator(), out = ctx.createMediaStreamDestination();
    tone.connect(out);
    tone.start();
    return out.stream;
  };
}, give);

const fakeMic = async (page: Page, browserName: string) => {
  if (browserName === "chromium") await page.context().grantPermissions(["microphone"]);
  if (browserName === "webkit") await instead(page, "a tone");
};

test("a file that takes `live` can be plugged in, and lets go when it is left", async ({ page, browserName }) => {
  await fakeMic(page, browserName);
  await page.goto("/", { waitUntil: "networkidle" });
  const plug = page.locator("#plug");
  await expect(plug).toBeHidden(); // undertow takes no input
  await openSong(page, "play-along.fugue");
  await expect(plug).toHaveText("input");
  await expect(plug).toHaveAttribute("aria-pressed", "false");
  await plug.click();
  await expect(plug).toHaveAttribute("aria-pressed", "true", { timeout: 10_000 });
  await expect(plug).toHaveAccessibleName("input"); // it may show the note of the tone (tuner-page.spec.ts)
  await expect(page.locator("#play")).toHaveClass(/\bon\b/, { timeout: 10_000 });
  await openSong(page, "undertow.fugue");
  await expect(plug).toBeHidden();
  await openSong(page, "play-along.fugue");
  await expect(plug, "it let go").toHaveAttribute("aria-pressed", "false");
});

test("the input stays plugged in from one file that takes `live` to the next", async ({ page, browserName }) => {
  await fakeMic(page, browserName);
  await page.addInitScript(() => {
    const ask = MediaDevices.prototype.getUserMedia;
    (window as any).asked = 0;
    MediaDevices.prototype.getUserMedia = function (...a: any[]) { (window as any).asked++; return ask.apply(this, a as any); };
  });
  await page.goto("/", { waitUntil: "networkidle" });
  const plug = page.locator("#plug");
  await openSong(page, "play-along.fugue");
  await plug.click();
  await expect(plug).toHaveAttribute("aria-pressed", "true", { timeout: 10_000 });
  await expect(page.locator("#play")).toHaveClass(/\bon\b/, { timeout: 10_000 });
  await openSong(page, "sing.fugue");
  await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", "sing.fugue");
  await expect(page.locator("#log-msg")).toHaveText(/sing\.fugue/, { timeout: 10_000 });
  await expect(plug, "still in").toHaveAttribute("aria-pressed", "true");
  await openSong(page, "play-along.fugue");
  await expect(plug, "and back").toHaveAttribute("aria-pressed", "true");
  expect(await page.evaluate(() => (window as any).asked), "the browser was asked once").toBe(1);
});

test("the page says what to do when the input is refused", async ({ page }) => {
  await instead(page, "a refusal");
  await page.goto("/", { waitUntil: "networkidle" });
  await openSong(page, "play-along.fugue");
  await page.locator("#plug").click();
  await expect(page.locator("#boot-error")).toContainText("Allow the microphone for this site", { timeout: 10_000 });
  await expect(page.locator("#plug")).toHaveAttribute("aria-pressed", "false");
  await expect(page.locator("#play")).toHaveClass(/\bon\b/);
});

// There the system refuses a browser that has no leave of its own, and the browser never asks.
test("on an iPhone the page says where the microphone is turned on", async ({ page }) => {
  await instead(page, "a refusal");
  await page.addInitScript(() => Object.defineProperty(Navigator.prototype, "userAgent", {
    get: () => "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/130.0 Mobile/15E148 Safari/604.1",
  }));
  await page.goto("/", { waitUntil: "networkidle" });
  await openSong(page, "play-along.fugue");
  await page.locator("#plug").click();
  await expect(page.locator("#boot-error")).toContainText("On an iPhone or iPad, turn on Microphone for this browser in Settings, then press input again.", { timeout: 10_000 });
  await expect(page.locator("#boot-error")).not.toContainText("address bar");
});

// Older Firefox throws when the device is not at the page's 48 kHz.
test("an input the browser cannot bring to 48 kHz is refused in words, and the file plays", async ({ page, browserName }) => {
  await fakeMic(page, browserName);
  await page.addInitScript(() => {
    AudioContext.prototype.createMediaStreamSource = () => {
      throw new DOMException("Connecting AudioNodes from AudioContexts with different sample-rate is currently not supported.", "NotSupportedError");
    };
  });
  await page.goto("/", { waitUntil: "networkidle" });
  await openSong(page, "play-along.fugue");
  for (const from of ["idle", "running"]) {
    await expect(page.locator("#engine-state")).toHaveText(from);
    await page.locator("#plug").click();
    await expect(page.locator("#boot-error")).toContainText("set the device to 48 kHz", { timeout: 10_000 });
    await expect(page.locator("#engine-state")).toHaveText("running");
    await expect(page.locator("#plug"), "the device is let go").toHaveAttribute("aria-pressed", "false");
    await page.locator("#boot-error-collapse").click();
  }
});
