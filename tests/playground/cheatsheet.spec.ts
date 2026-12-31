// Playground integration tests — Cheatsheet drawer feature.
//
// Covers:
//   - cheatsheet.html, the drawer's content (HTML fragment with .cs-copy tokens)
//   - index.html: #cheat-btn in header, #cheat-drawer / #cheat-body in panels-col
//   - style.css: .cheat-btn, .cheat-drawer, .cheat-body, .cs-copy hover + .copied flash
//   - main.js: bindCheatsheet() — lazy-fetch, toggle, close, clipboard copy
//              setZen(true) force-hides the drawer
//
// Run, from tests/playground: npx playwright test cheatsheet
// Needs the static page served at the config's baseURL (PLAYGROUND_URL,
// default http://localhost:8765).

import { test, expect, Page } from "@playwright/test";
import { clipboardPage, pasted } from "./browser";

const MOUNT_TIMEOUT_MS = 15_000;

// Wait for CodeMirror to load (signals the full main.js boot has run,
// including bindCheatsheet()).
async function loadPage(page: Page) {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  // Extra settle: fetch('./patches/index.json') + tab render can trail the CM mount.
  await page.waitForTimeout(1500);
}

// ── 1. Boot clean ────────────────────────────────────────────────────────────
test("boot_clean_drawer_hidden_on_load", async ({ page }) => {
  const consoleErrors: string[] = [];
  page.on("console", (msg) => {
    if (msg.type() === "error") consoleErrors.push(msg.text());
  });

  await loadPage(page);

  // #cheat-drawer exists and is hidden
  const drawerHidden = await page.evaluate(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return { exists: !!d, hidden: d?.hidden ?? true };
  });
  expect(drawerHidden.exists, "#cheat-drawer must be present in the DOM").toBe(true);
  expect(drawerHidden.hidden, "#cheat-drawer must be hidden on boot").toBe(true);

  // #cheat-body contains the loading placeholder (no fetch yet)
  const bodyHasLoading = await page.evaluate(() => {
    const b = document.querySelector("#cheat-body");
    return b?.querySelector(".cheat-loading") !== null;
  });
  expect(bodyHasLoading, "#cheat-body should show loading placeholder before first open").toBe(true);

  // #cheat-btn exists
  const btnExists = await page.$eval("#cheat-btn", () => true).catch(() => false);
  expect(btnExists, "#cheat-btn must be present in the header").toBe(true);

  // No console errors at boot
  expect(consoleErrors, `Unexpected console errors at boot: ${consoleErrors.join("; ")}`).toHaveLength(0);
});

// ── 2. Open: drawer shows, cheatsheet.html is fetched and injected ───────────
test("open_drawer_fetches_and_injects_cheatsheet_html", async ({ page }) => {
  await loadPage(page);

  await page.click("#cheat-btn");

  // Drawer becomes visible
  const drawerVisible = await page.evaluate(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d ? !d.hidden : false;
  });
  expect(drawerVisible, "drawer should be visible after clicking #cheat-btn").toBe(true);

  // Wait for fetch to complete (cheatsheet.html is a local file, should be fast)
  await page.waitForFunction(
    () => document.querySelector("#cheat-body .cs-copy") !== null,
    undefined,
    { timeout: 5000 }
  );

  // At least one .cs-copy element
  const csCopyCount = await page.$$eval("#cheat-body .cs-copy", (els) => els.length);
  expect(csCopyCount, "#cheat-body should have at least one .cs-copy element").toBeGreaterThan(0);

  // The word "Operators" appears (a section heading)
  const bodyText = await page.$eval("#cheat-body", (el) => el.textContent ?? "");
  expect(bodyText).toContain("Operators");
});

// ── 3. Non-modal: editor stays live while drawer is open ─────────────────────
test("non_modal_drawer_editor_stays_live_while_open", async ({ page }) => {
  await loadPage(page);

  // Open the drawer
  await page.click("#cheat-btn");
  await page.waitForFunction(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d ? !d.hidden : false;
  });

  // Click into the CodeMirror editor and type something
  await page.click(".cm-content");
  await page.keyboard.type("// cheatsheet-open-test");

  // Drawer must still be open (hidden=false)
  const stillOpen = await page.evaluate(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d ? !d.hidden : false;
  });
  expect(stillOpen, "drawer must stay open while user types in the editor").toBe(true);

  // The typed text appears in the editor
  const editorContent = await page.evaluate(() =>
    Array.from(document.querySelectorAll(".cm-line"))
      .map((l) => l.textContent)
      .join("\n")
  );
  expect(editorContent, "typed text should appear in the editor").toContain("// cheatsheet-open-test");
});

// ── 4. Click-to-copy: .cs-copy gets .copied class AND clipboard is set ────────
test("click_to_copy_sets_copied_class_and_clipboard", async ({ browser }) => {
  const page = await clipboardPage(browser);

  await loadPage(page);

  // Open drawer and wait for content
  await page.click("#cheat-btn");
  await page.waitForFunction(
    () => document.querySelector("#cheat-body .cs-copy") !== null,
    undefined,
    { timeout: 5000 }
  );

  // Get the text of the first .cs-copy token
  const tokenText = await page.$eval("#cheat-body .cs-copy", (el) => (el.textContent ?? "").trim());
  expect(tokenText.length, "first .cs-copy token must have text").toBeGreaterThan(0);

  // Click it
  await page.click("#cheat-body .cs-copy");

  // Check .copied class is added within ~500ms
  const hasCopied = await page.waitForFunction(
    () => document.querySelector("#cheat-body .cs-copy.copied") !== null,
    undefined,
    { timeout: 500 }
  ).then(() => true).catch(() => false);
  expect(hasCopied, ".copied class must be added to the clicked .cs-copy element").toBe(true);

  // Check clipboard content
  const clipboardText = await pasted(page);
  expect(clipboardText.trim(), "clipboard must contain the token's trimmed textContent").toBe(tokenText);

  await page.context().close();
});

// ── 5. Close: clicking #cheat-close hides drawer; re-open uses cached content ─
test("close_button_hides_drawer_reopen_uses_cache", async ({ page }) => {
  await loadPage(page);

  // Open and wait for content to load
  await page.click("#cheat-btn");
  await page.waitForFunction(
    () => document.querySelector("#cheat-body .cs-copy") !== null,
    undefined,
    { timeout: 5000 }
  );

  // Close
  await page.click("#cheat-close");
  const hiddenAfterClose = await page.evaluate(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d?.hidden ?? true;
  });
  expect(hiddenAfterClose, "drawer should be hidden after clicking #cheat-close").toBe(true);

  // Re-open: body must still have content immediately (cached — no loading flash)
  await page.click("#cheat-btn");

  // Content must be present immediately without waiting for a fetch
  const hasContentImmediately = await page.evaluate(() =>
    document.querySelector("#cheat-body .cs-copy") !== null
  );
  expect(hasContentImmediately, "#cheat-body must be populated immediately on re-open (cached)").toBe(true);

  // Must NOT show the loading placeholder
  const showsLoading = await page.evaluate(() =>
    document.querySelector("#cheat-body .cheat-loading") !== null
  );
  expect(showsLoading, "should not show loading placeholder on re-open (cache hit)").toBe(false);
});

// ── 6. Toggle: clicking #cheat-btn while open closes it ──────────────────────
test("toggle_btn_closes_open_drawer", async ({ page }) => {
  await loadPage(page);

  // Open
  await page.click("#cheat-btn");
  await page.waitForFunction(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d ? !d.hidden : false;
  });

  // Click button again to close
  await page.click("#cheat-btn");

  const hiddenAfterToggle = await page.evaluate(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d?.hidden ?? true;
  });
  expect(hiddenAfterToggle, "clicking #cheat-btn while open should hide the drawer").toBe(true);
});

// ── 7. Zen interaction: zen hides drawer and cheat-btn ───────────────────────
test("zen_mode_hides_drawer_and_cheat_btn", async ({ page }) => {
  await loadPage(page);

  // Open the drawer first
  await page.click("#cheat-btn");
  await page.waitForFunction(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d ? !d.hidden : false;
  });

  // Enter zen
  await page.click("#zen-btn");

  // Drawer must be hidden
  const drawerHiddenInZen = await page.evaluate(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d?.hidden ?? true;
  });
  expect(drawerHiddenInZen, "#cheat-drawer must be hidden when zen mode is entered").toBe(true);

  // .cheat-btn must be display:none in zen (CSS rule: body.zen .cheat-btn)
  const cheatBtnDisplay = await page.evaluate(() => {
    const btn = document.querySelector("#cheat-btn") as HTMLElement | null;
    return btn ? getComputedStyle(btn).display : "none";
  });
  expect(cheatBtnDisplay, ".cheat-btn must be display:none in zen mode").toBe("none");

  // Exit zen with Escape
  await page.keyboard.press("Escape");

  const zenExited = await page.evaluate(() =>
    !document.body.classList.contains("zen")
  );
  expect(zenExited, "zen mode must exit on Escape key").toBe(true);
});

// ── 9. Dark theme: drawer re-skins correctly ─────────────────────────────────
test("dark_theme_drawer_reskins", async ({ page }) => {
  await loadPage(page);

  // Capture body background in light theme (--paper on body = #ece6d4)
  // Note: --paper is defined on body.theme-dark (not :root), so we must
  // read computed style from document.body, not document.documentElement.
  const lightBodyBg = await page.evaluate(() =>
    getComputedStyle(document.body).backgroundColor
  );

  // Switch to dark theme
  await page.click("#theme-dark");

  // Give the CSS transition (220ms) time to settle
  await page.waitForTimeout(300);

  // Open the drawer
  await page.click("#cheat-btn");
  await page.waitForFunction(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d ? !d.hidden : false;
  });
  await page.waitForFunction(
    () => document.querySelector("#cheat-body .cs-copy") !== null,
    undefined,
    { timeout: 5000 }
  );

  // body.theme-dark is set (the CSS class drives the variable override)
  const hasDarkClass = await page.evaluate(() =>
    document.body.classList.contains("theme-dark")
  );
  expect(hasDarkClass, "body must have theme-dark class after clicking #theme-dark").toBe(true);

  // --paper on body must now equal dark value (#161412)
  const darkPaperVar = await page.evaluate(() =>
    getComputedStyle(document.body).getPropertyValue("--paper").trim()
  );
  expect(darkPaperVar, "--paper CSS variable on body must be dark value in dark mode").toBe("#161412");

  // Body background color must differ from the light-theme value
  const darkBodyBg = await page.evaluate(() =>
    getComputedStyle(document.body).backgroundColor
  );
  expect(darkBodyBg, "body background-color must change in dark mode").not.toBe(lightBodyBg);

  // Drawer must not have the light-mode cream background (rgb(236, 230, 212))
  const drawerBgInDark = await page.evaluate(() => {
    const d = document.querySelector("#cheat-drawer") as HTMLElement | null;
    return d ? getComputedStyle(d).backgroundColor : "";
  });
  expect(drawerBgInDark, "drawer background must not be light-mode cream in dark theme").not.toContain(
    "rgb(236, 230, 212)"
  );
});
