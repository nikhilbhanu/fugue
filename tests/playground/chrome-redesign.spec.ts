// The top bar, in 18 items, numbered as the messages of the tests number them:
//   1–3  Layout: single row, left-to-right order, no VU meter.
//   4–5  Transport: icon-only, record red + pointer, not greyed.
//   6–9  Bounce / record behaviour (menu-toggle + offline WAV).
//  10    The master strip meters while the engine runs.
//  11–15 About modal doors + pill hover + wordmark cue.
//  16    Docs pair (Learn + Ref).
//  17    Zen mode (hides chrome, Esc restores).
//  18    No console errors across all of the above.
//
// Run, from tests/playground: npx playwright test chrome-redesign

import { test, expect, Page } from "@playwright/test";
import { slow, openSong } from "./browser";

const MOUNT_TIMEOUT_MS = 15_000;

// Console errors collected across the whole file (item 18).
const globalErrors: string[] = [];

// AudioWorklet errors are expected in headless (no audio hardware).
function filterErrors(errs: string[]) {
  return errs.filter((e) => !e.includes("AudioWorklet") && !e.includes("worklet"));
}

async function loadPage(page: Page): Promise<string[]> {
  const errs: string[] = [];
  page.on("console", (m) => {
    if (m.type() === "error") errs.push(m.text());
  });
  page.on("pageerror", (e) => errs.push("pageerror: " + String(e)));
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  // Let the version pill + accent vars settle.
  await page.waitForTimeout(1500);
  return errs;
}

// ── Item 1: single-row chrome, all elements share the same top ───────────────
test("chrome_is_single_row_and_all_elements_share_same_top", async ({ page }) => {
  await loadPage(page);

  const rects = await page.evaluate(() => {
    const els = {
      brand:        document.querySelector(".brand"),
      cluster:      document.querySelector(".cluster"),
      themeToggle:  document.querySelector(".theme-toggle"),
      accents:      document.querySelector(".accents"),
      docs:         document.querySelector(".docs"),
      zenBtn:       document.getElementById("zen-btn"),
      learnBtn:     document.getElementById("learn-btn"),
      cheatBtn:     document.getElementById("cheat-btn"),
      play:         document.getElementById("play"),
      rec:          document.getElementById("rec"),
    };
    const out: Record<string, { top: number; bottom: number; left: number; width: number }> = {};
    for (const [k, el] of Object.entries(els)) {
      if (!el) { out[k] = { top: -1, bottom: -1, left: -1, width: -1 }; continue; }
      const r = el.getBoundingClientRect();
      out[k] = { top: r.top, bottom: r.bottom, left: r.left, width: r.width };
    }
    // Also capture --chrome-h CSS variable.
    const chromeH = parseInt(
      getComputedStyle(document.documentElement).getPropertyValue("--chrome-h"),
      10
    );
    return { rects: out, chromeH };
  });

  const r = rects.rects;

  // All elements must exist (top !== -1).
  for (const [k, v] of Object.entries(r)) {
    expect(v.top, `${k} must be in the DOM`).not.toBe(-1);
  }

  // All tops within 2px of each other → single row.
  const tops = Object.entries(r).map(([k, v]) => ({ k, top: v.top }));
  const minTop = Math.min(...tops.map((t) => t.top));
  const maxTop = Math.max(...tops.map((t) => t.top));
  expect(
    maxTop - minTop,
    `All chrome elements must share the same top (within 2px). Spread: ${tops.map((t) => `${t.k}=${t.top.toFixed(1)}`).join(", ")}`
  ).toBeLessThanOrEqual(2);

  // Chrome height must equal --chrome-h (56px).
  expect(rects.chromeH, "--chrome-h must be 56").toBe(56);

  // None of the bottoms should exceed chrome-h (nothing wrapping to a 2nd row).
  // The chrome header starts at y≈0 so bottom ≤ chromeH + a small tolerance.
  for (const [k, v] of Object.entries(r)) {
    expect(
      v.bottom,
      `${k} bottom (${v.bottom.toFixed(1)}) must not exceed chrome height (${rects.chromeH})`
    ).toBeLessThanOrEqual(rects.chromeH + 2);
  }
});

// ── Item 2: left-to-right order of chrome children ───────────────────────────
test("chrome_children_left_to_right_order", async ({ page }) => {
  await loadPage(page);

  const lefts = await page.evaluate(() => {
    const ids = ["brand", "cluster", "theme-toggle", "accents", "docs", "zen-btn"] as const;
    return ids.map((id) => {
      const el = id.startsWith("#") || document.getElementById(id)
        ? document.getElementById(id) || document.querySelector("." + id)
        : document.querySelector("." + id);
      const found = document.getElementById(id) || document.querySelector("." + id);
      return { id, left: found ? found.getBoundingClientRect().left : -1 };
    });
  });

  // Confirm each element exists.
  for (const { id, left } of lefts) {
    expect(left, `${id} must exist in the DOM`).not.toBe(-1);
  }

  // Confirm left-to-right ordering.
  for (let i = 1; i < lefts.length; i++) {
    const prev = lefts[i - 1];
    const curr = lefts[i];
    expect(
      curr.left,
      `${curr.id} (left=${curr.left.toFixed(1)}) must be to the right of ${prev.id} (left=${prev.left.toFixed(1)})`
    ).toBeGreaterThan(prev.left);
  }
});

// ── Item 3: no master meter in the top bar ───────────────────────────────────
test("old_chrome_vu_meter_elements_not_in_dom", async ({ page }) => {
  await loadPage(page);

  const found = await page.evaluate(() => ({
    topbarVu:  document.getElementById("topbar-vu"),
    masterDb:  document.getElementById("master-db"),
  }));

  expect(found.topbarVu, "#topbar-vu must NOT exist in the DOM").toBeNull();
  expect(found.masterDb, "#master-db must NOT exist in the DOM").toBeNull();
});

// ── Item 4: transport icon-only, no text labels ───────────────────────────────
test("transport_buttons_icon_only_and_ordered", async ({ page }) => {
  await loadPage(page);

  const result = await page.evaluate(() => {
    const cluster = document.querySelector(".cluster");
    if (!cluster) return { error: "no .cluster" };

    const play    = document.getElementById("play");
    const stop    = document.getElementById("stop");
    const rec     = document.getElementById("rec");
    const share   = document.getElementById("share");

    // All four must exist inside .cluster.
    const allInCluster = [play, stop, rec, share].every(
      (el) => el && cluster.contains(el)
    );

    // Ordering by left position.
    const order = [play, stop, rec, share].map((el) => ({
      id: el?.id,
      left: el ? el.getBoundingClientRect().left : -1,
    }));

    // Labels that must NOT exist.
    const playLabel  = document.getElementById("play-label");
    const shareLabel = document.getElementById("share-label");

    // Check icon-only: buttons should contain an SVG but no visible text node.
    // We check that textContent (trimmed of whitespace) is empty or SVG-only.
    const hasVisibleText = (el: Element | null) => {
      if (!el) return false;
      const t = el.textContent?.replace(/\s/g, "") ?? "";
      // SVG elements contribute no readable text; if the only content is the
      // SVG there will be no "word" characters outside tag bodies.
      // We inspect childNodes: if any TEXT_NODE has non-whitespace content, it's visible text.
      for (const c of el.childNodes) {
        if (c.nodeType === Node.TEXT_NODE && c.textContent?.trim()) return true;
      }
      return false;
    };

    return {
      allInCluster,
      order,
      playLabelExists:  !!playLabel,
      shareLabelExists: !!shareLabel,
      playHasText:  hasVisibleText(play),
      stopHasText:  hasVisibleText(stop),
      recHasText:   hasVisibleText(rec),
      shareHasText: hasVisibleText(share),
    };
  });

  expect(result.allInCluster, "#play #stop #rec #share must all exist inside .cluster").toBe(true);
  expect(result.playLabelExists,  "#play-label must NOT exist").toBe(false);
  expect(result.shareLabelExists, "#share-label must NOT exist").toBe(false);
  expect(result.playHasText,  "#play must be icon-only (no visible text node)").toBe(false);
  expect(result.stopHasText,  "#stop must be icon-only").toBe(false);
  expect(result.recHasText,   "#rec must be icon-only").toBe(false);
  expect(result.shareHasText, "#share must be icon-only").toBe(false);

  // Confirm ordering: play < stop < rec < share.
  const [play, stop, rec, share] = result.order!;
  expect(stop.left, "stop must be right of play").toBeGreaterThan(play.left);
  expect(rec.left,  "rec must be right of stop").toBeGreaterThan(stop.left);
  expect(share.left, "share must be right of rec").toBeGreaterThan(rec.left);
});

// ── Item 5: record not greyed — red, pointer, opacity 1 ──────────────────────
test("record_button_is_red_pointer_opacity_1_at_idle", async ({ page }) => {
  await loadPage(page);

  const styles = await page.evaluate(() => {
    const rec = document.getElementById("rec");
    if (!rec) return null;
    const cs = getComputedStyle(rec);
    return {
      color:   cs.color,
      cursor:  cs.cursor,
      opacity: cs.opacity,
    };
  });

  expect(styles, "#rec must exist").not.toBeNull();
  // Color must be the record red: rgb(229, 52, 43) — allow ±5 per channel.
  const colorMatch = styles!.color.match(/rgb\((\d+),\s*(\d+),\s*(\d+)\)/);
  expect(colorMatch, "#rec color must be an rgb() value").not.toBeNull();
  if (colorMatch) {
    const [, r, g, b] = colorMatch.map(Number);
    expect(r, `#rec red channel (${r}) should be ~229`).toBeGreaterThanOrEqual(224);
    expect(r, `#rec red channel (${r}) should be ~229`).toBeLessThanOrEqual(234);
    expect(g, `#rec green channel (${g}) should be ~52`).toBeGreaterThanOrEqual(47);
    expect(g, `#rec green channel (${g}) should be ~52`).toBeLessThanOrEqual(57);
    expect(b, `#rec blue channel (${b}) should be ~43`).toBeGreaterThanOrEqual(38);
    expect(b, `#rec blue channel (${b}) should be ~43`).toBeLessThanOrEqual(48);
  }
  expect(styles!.cursor, "#rec cursor must be pointer").toBe("pointer");
  expect(styles!.opacity, "#rec opacity must be 1").toBe("1");
});

// ── Items 6–9: Bounce / record UI behaviour ──────────────────────────────────
//
// Clicking #rec opens a length menu (1 to 32 bars); picking a length triggers
// an offline WAV bounce via bounceToWav(bars), which sets bouncing:true while
// it renders and so drives the .on class.
//
// AudioContext is NOT required — bounceToWav() renders offline via main-thread
// wasm and does not touch the live worklet.
test("record_ui_state_transitions", async ({ page }) => {
  // Intercept URL.createObjectURL so we can detect when the bounce blob is produced.
  await page.addInitScript(() => {
    const orig = URL.createObjectURL.bind(URL);
    (window as any).__blobs = [];
    URL.createObjectURL = (b: Blob) => { (window as any).__blobs.push(b); return orig(b); };
  });

  await loadPage(page);

  const recEl = page.locator("#rec");
  const menu = page.locator("#rec-menu");

  // ── Item 6: fresh load, #rec-menu starts hidden; click #rec → menu opens ──
  const menuHiddenInit = await page.evaluate(
    () => document.getElementById("rec-menu")?.hasAttribute("hidden") ?? true
  );
  expect(menuHiddenInit, "Item 6: #rec-menu must start hidden").toBe(true);

  // #rec must NOT have .on at idle.
  const recOnAtIdle = await page.evaluate(
    () => document.getElementById("rec")?.classList.contains("on") ?? false
  );
  expect(recOnAtIdle, "Item 6: #rec must NOT have .on at idle (no bounce in progress)").toBe(false);

  await recEl.click();
  await page.waitForTimeout(200);

  const menuVisibleAfterOpen = await page.evaluate(
    () => !(document.getElementById("rec-menu")?.hasAttribute("hidden") ?? true)
  );
  expect(menuVisibleAfterOpen, "Item 6: #rec-menu must be visible after first click").toBe(true);

  // ── Item 7: click #rec again → menu closes (toggle off) ───────────────────
  await recEl.click();
  await page.waitForTimeout(200);

  const menuHiddenAfterToggle = await page.evaluate(
    () => document.getElementById("rec-menu")?.hasAttribute("hidden") ?? true
  );
  expect(menuHiddenAfterToggle, "Item 7: #rec-menu must close on second click").toBe(true);

  // ── Item 8: open menu, pick 4 bars, bounce completes, .on clears ──────────
  // Re-open the menu.
  await recEl.click();
  await page.waitForTimeout(200);

  // Pick 4 bars — triggers bounceToWav(4). The render is <1 s offline.
  await page.click('[data-bars="4"]');

  // Wait for the bounce blob to appear (bounceToWav calls downloadWav → createObjectURL).
  const deadline = Date.now() + 12_000 * slow();
  while (Date.now() < deadline) {
    const count = await page.evaluate(() => (window as any).__blobs?.length ?? 0);
    if (count >= 1) break;
    await page.waitForTimeout(300);
  }

  // After the bounce, .on must be cleared (bouncing:false → syncUI clears it).
  const recOnAfterBounce = await page.evaluate(
    () => document.getElementById("rec")?.classList.contains("on") ?? false
  );
  expect(recOnAfterBounce, "Item 8: #rec must NOT have .on after bounce completes").toBe(false);

  // Menu must be closed after picking a length.
  const menuHiddenAfterPick = await page.evaluate(
    () => document.getElementById("rec-menu")?.hasAttribute("hidden") ?? true
  );
  expect(menuHiddenAfterPick, "Item 8: #rec-menu must be closed after picking a length").toBe(true);

  // A blob must have been produced (the WAV was created).
  const blobCount = await page.evaluate(() => (window as any).__blobs?.length ?? 0);
  expect(blobCount, "Item 8: a WAV blob must have been produced").toBeGreaterThan(0);

  // ── Item 9: engine state is NOT affected by the bounce ─────────────────────
  // The bounce is offline — it does not start, stop, or modify the live engine.
  // Engine state should still be "idle" (play was never clicked).
  const engineState = await page.evaluate(
    () => document.getElementById("engine-state")?.textContent ?? ""
  );
  expect(
    engineState.includes("running") || engineState.includes("idle"),
    `Item 9: engine-state must be idle or running (bounce-only; play not clicked) — got "${engineState}"`
  ).toBe(true);
  // Importantly: engine must NOT be "error" (bounce must not have broken anything).
  expect(
    engineState.includes("error"),
    `Item 9: engine-state must not be error after a bounce — got "${engineState}"`
  ).toBe(false);
});

// ── Item 10: master strip still meters while running ─────────────────────────
test("master_mixer_strip_still_meters_while_running", async ({ page }) => {
  await loadPage(page);

  // Start engine.
  await page.locator("#play").click();
  await page.waitForFunction(
    () => document.getElementById("engine-state")?.textContent?.includes("running"),
    undefined,
    { timeout: 20_000 }
  );

  // Give the worklet time to post its {tap}.
  await page.waitForTimeout(1500);

  const meter = await page.evaluate(() => {
    const master = document.querySelector(".channel-strip.master-strip");
    if (!master) return { masterExists: false };
    const rms = master.querySelector(".gain-slider .rms") as HTMLElement | null;
    const db  = master.querySelector(".db-readout");
    return {
      masterExists: true,
      rmsWidth:     rms?.style.width ?? "0%",
      dbText:       db?.textContent ?? "—",
    };
  });

  expect(meter.masterExists, "master-strip must exist in the mixer").toBe(true);

  // RMS width > 0%: the worklet is pushing level data.
  const rmsNum = parseFloat(meter.rmsWidth ?? "0");
  expect(
    rmsNum,
    `master strip .rms width must be > 0% while running (got: ${meter.rmsWidth})`
  ).toBeGreaterThan(0);

  // dB readout must not show "—" (the default before any signal).
  expect(
    meter.dbText,
    `master strip .db-readout must show a dB value, not "—" (got: ${meter.dbText})`
  ).not.toBe("—");
});

// ── Items 11–14: About modal ──────────────────────────────────────────────────
test("about_modal_opens_closes_and_routes", async ({ page }) => {
  await loadPage(page);

  // ── Item 11: hidden initially; pill opens it ──────────────────────────────
  const hiddenAtBoot = await page.evaluate(
    () => document.getElementById("about-overlay")?.hidden ?? true
  );
  expect(hiddenAtBoot, "Item 11: #about-overlay hidden at boot").toBe(true);

  await page.locator("#version-pill").click();
  await page.waitForTimeout(200);

  const openAfterPill = await page.evaluate(
    () => document.getElementById("about-overlay")?.hidden === false
  );
  expect(openAfterPill, "Item 11: #about-overlay visible after clicking #version-pill").toBe(true);

  // #about-version must be non-empty.
  const aboutVer = await page.locator("#about-version").textContent();
  expect(aboutVer?.trim(), "Item 11: #about-version must be non-empty").toBeTruthy();

  // #about-learn and #about-ref must exist inside the modal.
  const learnLink = await page.evaluate(() => !!document.getElementById("about-learn"));
  const refLink   = await page.evaluate(() => !!document.getElementById("about-ref"));
  expect(learnLink, "Item 11: #about-learn must exist").toBe(true);
  expect(refLink,   "Item 11: #about-ref must exist").toBe(true);

  // ── Item 12: close via #about-close ──────────────────────────────────────
  await page.locator("#about-close").click();
  await page.waitForTimeout(200);
  const closedAfterBtn = await page.evaluate(() => document.getElementById("about-overlay")?.hidden);
  expect(closedAfterBtn, "Item 12: close via #about-close must hide the overlay").toBe(true);

  // Reopen, then close via Esc.
  await page.locator("#version-pill").click();
  await page.waitForTimeout(200);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(200);
  const closedAfterEsc = await page.evaluate(() => document.getElementById("about-overlay")?.hidden);
  expect(closedAfterEsc, "Item 12: close via Esc must hide the overlay").toBe(true);

  // Reopen, then close via scrim click (clicking the overlay backdrop outside the card).
  await page.locator("#version-pill").click();
  await page.waitForTimeout(200);
  // Click the overlay element at the very top-left (outside the centered card).
  await page.locator("#about-overlay").click({ position: { x: 5, y: 5 } });
  await page.waitForTimeout(200);
  const closedAfterScrim = await page.evaluate(() => document.getElementById("about-overlay")?.hidden);
  expect(closedAfterScrim, "Item 12: close via scrim click must hide the overlay").toBe(true);

  // ── Item 13: #about-learn → Learn opens; #about-ref → Cheat opens ─────────
  // Open About → click learn link → About closes AND Learn opens.
  await page.locator("#version-pill").click();
  await page.waitForTimeout(200);
  await page.locator("#about-learn").click();
  await page.waitForTimeout(400);

  const aboutClosedAfterLearn = await page.evaluate(() => document.getElementById("about-overlay")?.hidden);
  const learnOpen = await page.evaluate(() => document.getElementById("learn-overlay")?.hidden === false);
  expect(aboutClosedAfterLearn, "Item 13: About must close after clicking #about-learn").toBe(true);
  expect(learnOpen, "Item 13: Learn overlay must open after clicking #about-learn").toBe(true);

  // Close Learn.
  await page.keyboard.press("Escape");
  await page.waitForTimeout(200);

  // Open About → click ref link → About closes AND cheat drawer opens.
  await page.locator("#version-pill").click();
  await page.waitForTimeout(200);
  await page.locator("#about-ref").click();
  await page.waitForTimeout(400);

  const aboutClosedAfterRef = await page.evaluate(() => document.getElementById("about-overlay")?.hidden);
  const cheatOpen = await page.evaluate(() => document.getElementById("cheat-drawer")?.hidden === false);
  expect(aboutClosedAfterRef, "Item 13: About must close after clicking #about-ref").toBe(true);
  expect(cheatOpen, "Item 13: Cheat drawer must open after clicking #about-ref").toBe(true);

  // Close cheat drawer.
  await page.locator("#cheat-close").click();
  await page.waitForTimeout(200);

  // ── Item 14: wordmark also opens About ───────────────────────────────────
  await page.locator("#wordmark").click();
  await page.waitForTimeout(200);
  const openAfterWordmark = await page.evaluate(() => document.getElementById("about-overlay")?.hidden === false);
  expect(openAfterWordmark, "Item 14: #wordmark click must open #about-overlay").toBe(true);

  // Close for cleanup.
  await page.keyboard.press("Escape");
  await page.waitForTimeout(100);
});

// ── Item 15: Pill label-less + hover changes background + wordmark cue ────────
test("version_pill_label_less_and_hover_changes_background", async ({ page }) => {
  // Seed localStorage so the first-run "reveal" cue (setTimeout 900ms in
  // bindAbout) does NOT fire — we want to test the steady-state hover
  // affordance, not the one-shot onboarding path.
  await page.addInitScript(() => {
    localStorage.setItem("fugue.aboutTaught", "1");
  });

  await loadPage(page);

  // (a) No .pabout element anywhere.
  const paboutExists = await page.evaluate(() => !!document.querySelector(".pabout"));
  expect(paboutExists, "Item 15a: .pabout must NOT exist in the DOM").toBe(false);

  // (b) Hover on #version-pill changes background-color toward the signal colour.
  const bgBefore = await page.evaluate(() =>
    getComputedStyle(document.getElementById("version-pill")!).backgroundColor
  );

  await page.locator("#version-pill").hover();
  await page.waitForTimeout(200); // let the CSS transition run

  const bgAfter = await page.evaluate(() =>
    getComputedStyle(document.getElementById("version-pill")!).backgroundColor
  );

  // The background must have changed from the resting state.
  expect(
    bgAfter,
    `Item 15b: hovering #version-pill must change its backgroundColor (was ${bgBefore})`
  ).not.toBe(bgBefore);

  // (c) Hovering #wordmark raises #about-cue opacity from 0 toward 1.
  // First move the mouse off the version-pill so we get a clean pre-hover read.
  await page.mouse.move(0, 0);
  await page.waitForTimeout(250); // let any transition finish

  // The cue starts at opacity 0 per CSS (when `fugue.aboutTaught` is set,
  // the .reveal class is never added, so the element stays at its default 0).
  const cueOpacityBefore = await page.evaluate(() =>
    parseFloat(getComputedStyle(document.getElementById("about-cue")!).opacity)
  );
  expect(
    cueOpacityBefore,
    `Item 15c: #about-cue must start at opacity 0 (got ${cueOpacityBefore})`
  ).toBeCloseTo(0, 1);

  await page.locator("#wordmark").hover();
  await page.waitForTimeout(300); // let the 0.22s transition run

  const cueOpacityAfter = await page.evaluate(() =>
    parseFloat(getComputedStyle(document.getElementById("about-cue")!).opacity)
  );
  expect(
    cueOpacityAfter,
    `Item 15c: hovering #wordmark must raise #about-cue opacity above 0 (got ${cueOpacityAfter})`
  ).toBeGreaterThan(0.5);
});

// ── Item 16: docs pair (Learn + Ref) both work from .docs ─────────────────────
test("docs_pair_learn_and_ref_both_work", async ({ page }) => {
  await loadPage(page);

  const docsEl = await page.evaluate(() => !!document.querySelector(".docs"));
  expect(docsEl, ".docs element must exist in the chrome").toBe(true);

  // Learn button opens the overlay.
  await page.locator("#learn-btn").click();
  await page.waitForTimeout(400);
  const learnOpen = await page.evaluate(() => document.getElementById("learn-overlay")?.hidden === false);
  expect(learnOpen, "Item 16: #learn-btn must open #learn-overlay").toBe(true);

  await page.keyboard.press("Escape");
  await page.waitForTimeout(200);

  // Ref button opens the cheat drawer.
  await page.locator("#cheat-btn").click();
  await page.waitForTimeout(400);
  const cheatOpen = await page.evaluate(() => document.getElementById("cheat-drawer")?.hidden === false);
  expect(cheatOpen, "Item 16: #cheat-btn must open #cheat-drawer").toBe(true);

  await page.locator("#cheat-close").click();
  await page.waitForTimeout(200);
});

test("GitHub is an icon with a name, and both menus link to it", async ({ page }) => {
  await loadPage(page);
  for (const menu of ["#site-nav", "#sheet-nav"]) {
    const link = page.locator(`${menu} [data-page=source]`);
    await expect(link).toHaveAttribute("aria-label", "GitHub");
    await expect(link).toHaveAttribute("title", "GitHub");
    await expect(link).toHaveAttribute("href", "https://github.com/nikhilbhanu/fugue");
    await expect(link.locator("svg")).toHaveCount(1);
  }
  await expect(page.locator("#site-nav [data-page=source] svg")).toBeVisible();
  await expect(page.locator("#site-nav [data-page=source] span")).toBeHidden();
});

// ── Item 17: Zen mode hides chrome elements; Esc restores ─────────────────────
test("zen_mode_hides_chrome_and_esc_restores", async ({ page }) => {
  await loadPage(page);

  // Enter Zen.
  await page.locator("#zen-btn").click();
  await page.waitForTimeout(200);

  const zenState = await page.evaluate(() => {
    const isZen = document.body.classList.contains("zen");
    const brand     = getComputedStyle(document.querySelector(".brand")!).display;
    const cluster   = getComputedStyle(document.querySelector(".cluster")!).display;
    const toggle    = getComputedStyle(document.querySelector(".theme-toggle")!).display;
    const accents   = getComputedStyle(document.querySelector(".accents")!).display;
    const docs      = getComputedStyle(document.querySelector(".docs")!).display;
    const zenBtn    = document.getElementById("zen-btn");
    const zenBtnDisplay = zenBtn ? getComputedStyle(zenBtn).display : "none";
    // The zen button should be visible (not display:none) in zen mode.
    // It moves to the right but stays in the chrome.
    const zenBtnRect = zenBtn?.getBoundingClientRect();
    return { isZen, brand, cluster, toggle, accents, docs, zenBtnDisplay, zenBtnLeft: zenBtnRect?.left };
  });

  expect(zenState.isZen, "Item 17: body must have .zen class after clicking #zen-btn").toBe(true);
  expect(zenState.brand,   "Item 17: .brand must be display:none in zen mode").toBe("none");
  expect(zenState.cluster, "Item 17: .cluster must be display:none in zen mode").toBe("none");
  expect(zenState.toggle,  "Item 17: .theme-toggle must be display:none in zen mode").toBe("none");
  expect(zenState.accents, "Item 17: .accents must be display:none in zen mode").toBe("none");
  expect(zenState.docs,    "Item 17: .docs must be display:none in zen mode").toBe("none");
  // Zen button itself must remain visible.
  expect(
    zenState.zenBtnDisplay,
    "Item 17: #zen-btn must remain visible in zen mode"
  ).not.toBe("none");

  // Exit via Esc.
  await page.keyboard.press("Escape");
  await page.waitForTimeout(200);

  const restoredState = await page.evaluate(() => {
    const isZen = document.body.classList.contains("zen");
    const brand   = getComputedStyle(document.querySelector(".brand")!).display;
    const cluster = getComputedStyle(document.querySelector(".cluster")!).display;
    return { isZen, brand, cluster };
  });

  expect(restoredState.isZen, "Item 17: .zen class must be removed after Esc").toBe(false);
  expect(restoredState.brand,   "Item 17: .brand must be restored after Esc").not.toBe("none");
  expect(restoredState.cluster, "Item 17: .cluster must be restored after Esc").not.toBe("none");
});

// ── Item 18: no console errors ────────────────────────────────────────────────
test("no_console_errors_across_chrome_audit", async ({ page }) => {
  const errs = await loadPage(page);

  // Exercise all the chrome surfaces that might error.
  // Version pill.
  await page.locator("#version-pill").click();
  await page.waitForTimeout(200);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(100);

  // Wordmark.
  await page.locator("#wordmark").click();
  await page.waitForTimeout(200);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(100);

  // Zen.
  await page.locator("#zen-btn").click();
  await page.waitForTimeout(200);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(100);

  // Learn button.
  await page.locator("#learn-btn").click();
  await page.waitForTimeout(400);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(200);

  // Ref button.
  await page.locator("#cheat-btn").click();
  await page.waitForTimeout(400);
  await page.locator("#cheat-close").click();
  await page.waitForTimeout(200);

  // Accent picker. (Scoped to the chrome picker — the mobile overflow sheet
  // carries a second copy of each accent dot with the same data-color.)
  await page.locator(".accents .accent-dot[data-color='#0a2bd6']").click();
  await page.waitForTimeout(100);
  await page.locator(".accents .accent-dot[data-color='#ff551d']").click();
  await page.waitForTimeout(100);

  // Transport.
  await page.locator("#play").click();
  await page.waitForTimeout(1000);
  await page.locator("#play").click();
  await page.waitForTimeout(300);

  const filtered = filterErrors(errs);
  expect(
    filtered,
    `Item 18: unexpected console errors: ${filtered.join("; ")}`
  ).toHaveLength(0);
});

test("nothing is cut off at the right edge on a narrow desktop", async ({ page }) => {
  await loadPage(page);
  // The widest top bar: a file that routes `live` has an input button.
  await openSong(page, "play-along.fugue");
  await expect(page.locator("#plug")).toBeVisible();
  for (const width of [901, 960, 1024, 1100, 1140, 1179, 1180, 1280]) {
    await page.setViewportSize({ width, height: 800 });
    const cut = await page.evaluate(() => {
      const out: string[] = [];
      // The editor, the tabs and the log line scroll or end in an ellipsis.
      for (const el of document.querySelectorAll(".page *:not(.cm-scroller *, .tabs *, .log, .log *)")) {
        const r = el.getBoundingClientRect();
        if (r.width > 0 && r.right > innerWidth + 0.5) out.push(`${el.tagName}.${el.getAttribute("class")} ${Math.round(r.right)}`);
      }
      return out.slice(0, 5);
    });
    expect(cut, `${width}px`).toEqual([]);
    // Two columns, side by side.
    const editor = (await page.locator(".editor").boundingBox())!;
    const panels = (await page.locator(".panels-col").boundingBox())!;
    expect(panels.x, `${width}px`).toBeGreaterThanOrEqual(editor.x + editor.width - 1);
    expect(editor.width, `${width}px`).toBeGreaterThan(500);
  }
});

// A ligature is a glyph of the font, so no text or style tells of one, and a
// joined pair is as wide as two characters. So compare pixels: the box of each
// sequence as the page draws it, and again with ligatures forced off. `**`,
// which the font never joins, shows that the two can come out the same.
const JOINED = ["|>", "->", "!=", "==", "<=", ">="];
const APART = ["<~", "~>", "<-", "**"]; // `"<~ 1>"`, `"<1 ~>"`, `"<-7 0>"`
const LIGATURE_CODE = `x = ** |> "<~ 1> <1 ~> <-7 0>" -> != == <= >=`;

async function joinedSequences(page: Page, selector: string): Promise<string[]> {
  await page.evaluate(() => document.fonts.ready);
  const draw = async (seq: string) => {
    const clip = await page.locator(selector).first().evaluate((root: Element, seq: string) => {
      const nodes: Text[] = [];
      const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      while (walk.nextNode()) nodes.push(walk.currentNode as Text);
      const at = nodes.map((n) => n.data).join("").indexOf(seq);
      if (at < 0) throw new Error(`no ${seq} drawn`);
      const range = document.createRange();
      const place = (offset: number, set: (n: Text, o: number) => void) => {
        for (const n of nodes) {
          if (offset < n.length) return set(n, offset);
          offset -= n.length;
        }
      };
      place(at, (n, o) => { range.setStart(n, o); n.parentElement!.scrollIntoView({ behavior: "instant", block: "center", inline: "nearest" }); });
      place(at + seq.length - 1, (n, o) => range.setEnd(n, o + 1));
      const { x, y, width, height } = range.getBoundingClientRect();
      return { x, y, width, height };
    }, seq);
    return page.screenshot({ clip });
  };
  const joined: string[] = [];
  for (const seq of [...JOINED, ...APART]) {
    const asDrawn = await draw(seq);
    const off = await page.addStyleTag({
      content: `* { font-variant-ligatures: none !important; font-feature-settings: "liga" 0, "calt" 0 !important; }`,
    });
    const forcedOff = await draw(seq);
    await off.evaluate((s: Element) => s.remove());
    if (!asDrawn.equals(forcedOff)) joined.push(seq);
  }
  return joined;
}

test("fugue's operators are joined, and its rests are not drawn as arrows", async ({ page }) => {
  await loadPage(page);
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(LIGATURE_CODE);
  await page.evaluate(() => (document.activeElement as HTMLElement).blur()); // no caret
  await page.waitForTimeout(300);
  expect(await page.evaluate(() => document.fonts.check('13px "JetBrains Mono"'))).toBe(true);
  expect.soft(await joinedSequences(page, ".cm-content"), "the editor").toEqual(JOINED);

  // The error pane quotes the line it refuses.
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+Enter");
  await expect(page.locator("#boot-error-msg")).toContainText("<-7");
  await page.evaluate(() => (document.activeElement as HTMLElement).blur());
  await page.waitForTimeout(800); // the evaluated line's flash
  expect.soft(await joinedSequences(page, "#boot-error-msg"), "the error pane").toEqual(JOINED);

  // The last lesson draws a fetched patch with the renderer all eight use.
  await page.route("**/patches/slipstream.fugue", (r) => r.fulfill({ body: `${LIGATURE_CODE}\n` }));
  await page.goto("/learn/index.html");
  await expect(page.locator("#c8")).toContainText("<-7");
  expect.soft(await joinedSequences(page, "#c8"), "a lesson's code").toEqual(JOINED);
});
