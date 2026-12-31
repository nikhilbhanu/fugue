// Mobile layout integration tests — the phone/portrait-tablet single-pane
// layer.
//
// Runs on two emulated devices (see playwright.config.ts):
//   - mobile-webkit   → iPhone 13 (WebKit)
//   - mobile-chromium → Pixel 5  (Chromium)
//
// The desktop two-column layout collapses to one switched pane (Code / Panels)
// driven by body[data-mview], a bottom nav, and an overflow sheet for the
// secondary chrome (theme / accent / Learn / Ref / Share). These tests assert
// the layout switches, the sheet wiring reuses the existing handlers, the
// desktop-only chrome is hidden, and the page stays functional on touch.
//
// Like the other playground specs these are DOM/layout tests — most do NOT
// start audio. Those that press Play do.
//
// Run: playwright test mobile-layout   (both mobile projects)
// Needs the static page served at PLAYGROUND_URL (default http://localhost:8765).

import { test, expect, Page } from "@playwright/test";
import { hearEngine, openSong } from "./browser";

const MOUNT_TIMEOUT_MS = 10_000;

async function loadPage(page: Page) {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  // Wait for CodeMirror and the boot wiring to settle.
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  await page.waitForTimeout(1500);
}

const openSheet = async (page: Page) => {
  await page.locator("#menu-btn").click();
  await expect(page.locator("#sheet")).toHaveClass(/open/);
};

// ── Bottom nav present, defaults to Code ────────────────────────────────────
test("mobile_nav_visible_and_defaults_to_code", async ({ page }) => {
  await loadPage(page);

  await expect(page.locator(".mobile-nav")).toBeVisible();
  await expect(page.locator("body")).toHaveAttribute("data-mview", "code");

  // Code view: editor live, panels column hidden.
  await expect(page.locator(".editor")).toBeVisible();
  await expect(page.locator(".panels-col")).toBeHidden();

  // The "Code" segment is the active one.
  await expect(page.locator('.mnav-btn[data-mview="code"]')).toHaveClass(/on/);
});

// ── Nav switches Code ⇄ Panels ──────────────────────────────────────────────
test("nav_switches_between_code_and_panels", async ({ page }) => {
  await loadPage(page);

  await page.locator('.mnav-btn[data-mview="panels"]').click();
  await expect(page.locator("body")).toHaveAttribute("data-mview", "panels");

  // Panels view: editor hidden, panels column (mixer + figure) visible.
  await expect(page.locator(".editor")).toBeHidden();
  await expect(page.locator(".panels-col")).toBeVisible();
  await expect(page.locator(".mixer-panel")).toBeVisible();
  await expect(page.locator(".figure-panel")).toBeVisible();

  // The column scrolls (mixer + figure stacked).
  const overflowY = await page.evaluate(
    () => getComputedStyle(document.querySelector(".panels-col")!).overflowY
  );
  expect(["auto", "scroll"]).toContain(overflowY);

  // Back to Code.
  await page.locator('.mnav-btn[data-mview="code"]').click();
  await expect(page.locator("body")).toHaveAttribute("data-mview", "code");
  await expect(page.locator(".editor")).toBeVisible();
  await expect(page.locator(".panels-col")).toBeHidden();
});

// ── Hamburger opens the sheet; the scrim dismisses it ───────────────────────
test("hamburger_opens_sheet_and_scrim_dismisses", async ({ page }) => {
  await loadPage(page);

  await expect(page.locator("#menu-btn")).toBeVisible();
  await openSheet(page);
  await expect(page.locator("#sheet-scrim")).toHaveClass(/open/);

  // Click the scrim (top-left corner, away from the sheet) to dismiss.
  await page.locator("#sheet-scrim").click({ position: { x: 10, y: 10 } });
  await expect(page.locator("#sheet")).not.toHaveClass(/open/);
});

// ── Theme switch from the sheet applies to <body> ───────────────────────────
test("sheet_theme_switch_applies_dark", async ({ page }) => {
  await loadPage(page);
  await openSheet(page);

  await page.locator('#sheet-theme button[data-theme="dark"]').click();
  await expect(page.locator("body")).toHaveClass(/theme-dark/);
  await expect(page.locator('#sheet-theme button[data-theme="dark"]')).toHaveClass(/on/);

  await page.locator('#sheet-theme button[data-theme="light"]').click();
  await expect(page.locator("body")).toHaveClass(/theme-light/);
});

// ── Accent switch from the sheet recolors the signal var ────────────────────
test("sheet_accent_switch_applies_signal", async ({ page }) => {
  await loadPage(page);
  await openSheet(page);

  await page.locator('#sheet .accent-dot[data-color="#0a2bd6"]').click();
  const signal = await page.evaluate(() =>
    document.body.style.getPropertyValue("--signal").trim()
  );
  expect(signal).toBe("#0a2bd6");
});

// ── Ref opens as a full-screen overlay (even from the Code view) ─────────────
test("sheet_ref_opens_fullscreen", async ({ page }) => {
  await loadPage(page);
  await openSheet(page);

  await page.locator('.sheet-act[data-act="ref"]').click();

  const drawer = page.locator("#cheat-drawer");
  await expect(drawer).toBeVisible();

  // Full-screen: the drawer box spans essentially the whole viewport width.
  const box = await drawer.boundingBox();
  const vw = page.viewportSize()!.width;
  expect(box).not.toBeNull();
  expect(box!.x).toBeLessThanOrEqual(2);
  expect(box!.width).toBeGreaterThanOrEqual(vw - 2);
});

test("the sheet opens the browse panel full-screen, and a choice shows the editor", async ({ page }) => {
  await loadPage(page);
  await openSheet(page);
  await page.locator('.sheet-act[data-act="browse"]').click();
  const panel = page.locator("#browse");
  await expect(panel).toBeVisible();
  expect((await panel.boundingBox())!.width).toBeGreaterThanOrEqual(page.viewportSize()!.width - 2);
  await page.locator('#browse-list [data-item="drums.kick"]').click();
  await page.locator("#browse-use").click();
  await expect(panel).toBeHidden();
  await expect(page.locator(".cm-activeLine")).toHaveText("process kick2 = drums.kick { }");
  await expect(page.locator(".cm-activeLine")).toBeInViewport();
});

// ── Learn opens its overlay from the sheet ──────────────────────────────────
test("sheet_learn_opens_overlay", async ({ page }) => {
  await loadPage(page);
  await openSheet(page);

  await page.locator('#sheet-nav [data-page="learn"]').click();
  await expect(page.locator("#learn-overlay")).toBeVisible();
});

// ── Desktop-only chrome is hidden on mobile ─────────────────────────────────
test("desktop_only_chrome_controls_hidden", async ({ page }) => {
  await loadPage(page);

  for (const sel of [".theme-toggle", ".accents", ".docs.site-nav", ".docs:not(.site-nav)", ".zen-btn", "#share"]) {
    await expect(page.locator(sel), `${sel} should be hidden on mobile`).toBeHidden();
  }
});

// ── MIDI status chunk + per-strip arm buttons are hidden on mobile ──────────
test("status_midi_and_arm_buttons_hidden", async ({ page }) => {
  await loadPage(page);

  await expect(page.locator(".status .chunk.midi")).toBeHidden();

  // The arm button is drawn only while a song plays, so its markup is put in by
  // hand, and the *computed* cascade must hide it at mobile width.
  const armDisplay = await page.evaluate(() => {
    const list = document.getElementById("channel-list")!;
    list.innerHTML =
      '<div class="channel-strip"><div class="ms-buttons">' +
      '<button class="mute">M</button><button class="solo">S</button>' +
      '<button class="arm" aria-label="arm"></button></div></div>';
    const arm = list.querySelector(".ms-buttons button.arm") as HTMLElement;
    return getComputedStyle(arm).display;
  });
  expect(armDisplay).toBe("none");
});

// ── Mobile hot-swap button recompiles the patch ─────────────────────────────
// The #hotswap-m button is the touch equivalent of ⌘↵; it calls evaluate(),
// which flashes the doc and logs "evaluated <file>". No audio needed.
test("mobile_hotswap_button_recompiles", async ({ page }) => {
  await loadPage(page);

  await expect(page.locator("#hotswap-m")).toBeVisible();
  await page.locator("#hotswap-m").click();
  await expect(page.locator("#log-msg")).toContainText("evaluated", { timeout: 5000 });
});

test("the phone's hot-swap button is lit while the text is ahead of the sound", async ({ page }) => {
  await loadPage(page);
  const b = page.locator("#hotswap-m"), signal = "rgb(255, 85, 29)";
  await expect(b, "nothing plays").not.toHaveCSS("background-color", signal);
  await page.locator("#play").tap();
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
  await expect(b, "the text is what plays").not.toHaveCSS("background-color", signal);
  await expect(b).toHaveAttribute("title", "Hot-swap this patch");
  await page.locator(".cm-content").click();
  await page.keyboard.insertText("// ahead\n");
  await expect(b, "an edit").toHaveCSS("background-color", signal);
  await expect(b).toHaveCSS("color", "rgb(20, 20, 20)");
  await expect(b).toHaveAttribute("title", /^The text has changed\./);
  // An edit may have landed inside a line, and need not compile: taken back, the text is what plays.
  for (let i = 0; i < 9; i++) await page.keyboard.press("Backspace");
  await expect(b, "edited back").not.toHaveCSS("background-color", signal);
});

test("the sheet's Hot-swap applies the edit, and its GitHub link keeps the word", async ({ page }) => {
  await loadPage(page);
  await openSheet(page);
  await expect(page.locator("#sheet-nav [data-page=source] span")).toHaveText("GitHub");
  await expect(page.locator("#sheet-nav [data-page=source] span")).toBeVisible();
  await expect(page.locator('.sheet-act[data-act="update"]')).toHaveText("Hot-swap");
  await page.locator('.sheet-act[data-act="update"]').click();
  await expect(page.locator("#log-msg")).toContainText("evaluated", { timeout: 5000 });
  await expect(page.locator("#sheet")).not.toHaveClass(/open/);
});

// ── Transport play is functional on touch ───────────────────────────────────
// Play shows "running" and the engine's own count of samples moves on. On every phone of the config.
test("transport_play_is_functional", async ({ page }) => {
  await hearEngine(page);
  await loadPage(page);
  await page.locator("#play").tap();
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 20_000 });
  const played = () => page.evaluate(() => (window as any).__engine.tap?.[0] ?? 0);
  await expect.poll(played, { message: "samples the engine has played", timeout: 20_000 }).toBeGreaterThan(24_000);
});

test("a phone can read that nothing is sent to out", async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== "mobile-chromium", "headless WebKit may not start the worklet");
  await loadPage(page);
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("process a { out = sine(220Hz) * 0.3 }\n");
  await page.click("#play");
  const msg = page.locator("#boot-error-msg");
  await expect(msg).toHaveText("nothing is sent to out: add `a -> out`", { timeout: 20_000 });
  await expect(msg).toBeInViewport({ ratio: 1 });
});

test("the top bar still fits with the input button in it", async ({ page }) => {
  await page.goto("/", { waitUntil: "networkidle" });
  await openSong(page, "play-along.fugue");
  await expect(page.locator("#plug")).toBeVisible();
  const [right, width] = await page.evaluate(() => [document.querySelector("#menu-btn")!.getBoundingClientRect().right, innerWidth]);
  expect(right).toBeLessThanOrEqual(width);
});

// ── What a finger presses is a finger's size ────────────────────────────────
test("targets are a finger's size", async ({ page }) => {
  await loadPage(page);
  await openSong(page, "slipstream.fugue"); // two tabs: they close
  const size = async (selector: string) => {
    const box = (await page.locator(selector).first().boundingBox())!;
    return [selector, Math.round(box.width), Math.round(box.height)] as const;
  };
  const sizes = [await size(".file-tab.active .close"), await size("#browse-btn"), await size("#hotswap-m")];
  // The strips are drawn once a song plays, which WebKit cannot do headless.
  await page.click('.mnav-btn[data-mview="panels"]');
  await page.evaluate(() => {
    document.getElementById("channel-list")!.innerHTML =
      '<div class="channel-strip"><div class="idx">01</div><div class="label"><span class="key">kick</span></div>' +
      '<div class="gain-slider"><div class="track"></div></div>' +
      '<div class="ms-buttons"><button class="mute">M</button><button class="solo">S</button></div>' +
      '<div class="db-readout">−12.0</div></div>';
  });
  sizes.push(await size(".ms-buttons .mute"), await size(".ms-buttons .solo"), await size(".gain-slider"));
  for (const [selector, width, height] of sizes) {
    expect.soft(width, `${selector} width`).toBeGreaterThanOrEqual(40);
    expect.soft(height, `${selector} height`).toBeGreaterThanOrEqual(39); // the tab row has a 1px rule
  }
});

test("an inline knob takes a finger that comes down beside it, and leaves the number alone", async ({ page }) => {
  await loadPage(page);
  const knob = page.locator(".cm-param-knob").first();
  await knob.scrollIntoViewIfNeeded();
  const hit = await knob.evaluate((el) => {
    const r = el.getBoundingClientRect(), x = r.left + r.width / 2, y = r.top + r.height / 2;
    const at = (dx: number, dy: number) => el.contains(document.elementFromPoint(x + dx, y + dy));
    return { left: at(-15, 0), right: at(17, 0), above: at(0, -14), below: at(0, 14), number: at(-22, 0) };
  });
  expect(hit).toEqual({ left: true, right: true, above: true, below: true, number: false });
});

// iOS zooms the page in on a field whose text is under 16px, and leaves it so.
test("fields that take focus have 16px text", async ({ page }) => {
  await loadPage(page);
  const small = await page.evaluate(() =>
    Array.from(document.querySelectorAll("input, select, textarea, [contenteditable=true]"))
      .filter((el) => parseFloat(getComputedStyle(el).fontSize) < 16)
      .map((el) => `${el.tagName}.${el.className}#${el.id} ${getComputedStyle(el).fontSize}`));
  expect(small).toEqual([]);
});

test("the tab in front is in view", async ({ page }) => {
  await loadPage(page);
  for (const song of ["slipstream.fugue", "stillwater.fugue"]) await openSong(page, song); // wider than the row
  await page.waitForTimeout(200);
  const tab = (await page.locator(".file-tab.active").boundingBox())!;
  const row = (await page.locator(".tabs").boundingBox())!;
  expect(tab.x).toBeGreaterThanOrEqual(row.x - 1);
  expect(tab.x + tab.width).toBeLessThanOrEqual(row.x + row.width + 1);
});
