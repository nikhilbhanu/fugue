// Playground integration tests — patch tab create (+), close (×) and keep.
//
// The tab bar lets you open a fresh patch and close existing ones. Edited
// work is kept in localStorage over a reload:
//   - "+" mints a unique `untitled-N.fugue`, switches to it, seeds a starter.
//   - "×" (shown on hover / active) removes a tab; closing the active tab
//     hands focus to a neighbour. The last remaining tab has no "×".
//   - closing a tab with unsaved edits (dirty dot) prompts a confirm().
//
// Run, from tests/playground: npx playwright test patch-tabs
// Needs the static page served at PLAYGROUND_URL (default http://localhost:8765) (pure client-side, no server change).

import { test, expect, Page } from "@playwright/test";
import { openSong } from "./browser";

const MOUNT_TIMEOUT_MS = 10_000;

async function waitEditor(page: Page) {
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  await page.waitForTimeout(1500); // CodeMirror + patch fetch settle
}

const tabNames = (page: Page) =>
  page.evaluate(() =>
    Array.from(document.querySelectorAll(".file-tab")).map(
      (t) => (t as HTMLElement).dataset.file,
    ),
  );

const activeName = (page: Page) =>
  page.evaluate(
    () => (document.querySelector(".file-tab.active") as HTMLElement | null)?.dataset.file ?? null,
  );

const editorText = (page: Page) =>
  page.evaluate(() =>
    Array.from(document.querySelectorAll(".cm-line")).map((l) => l.textContent).join("\n"),
  );

// ── "+" opens a fresh untitled patch, active, with the starter source ───────
test("add_button_creates_active_untitled_patch", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);

  const before = await tabNames(page);
  expect(before.length).toBeGreaterThanOrEqual(1);

  await page.click(".tab-add");
  await page.waitForSelector('.file-tab[data-file^="untitled-"]', { timeout: 3000 });

  const after = await tabNames(page);
  expect(after.length).toBe(before.length + 1);
  expect(await activeName(page)).toBe("untitled-1.fugue");
  expect(await editorText(page)).toContain("sine(220Hz)");
});

// ── "×" on the active tab removes it and focuses a neighbour ────────────────
test("close_active_tab_switches_to_neighbour", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);

  // Open a second tab so the close path never trips the last-tab guard.
  await page.click(".tab-add");
  await page.waitForSelector('.file-tab[data-file="untitled-1.fugue"]', { timeout: 3000 });
  expect(await activeName(page)).toBe("untitled-1.fugue");

  // untitled-1 is the active (last) tab — close it, focus falls to its left.
  const tab = '.file-tab[data-file="untitled-1.fugue"]';
  await page.hover(tab);
  await page.click(tab + " .close");

  await page.waitForFunction(
    () => !document.querySelector('.file-tab[data-file="untitled-1.fugue"]'),
    undefined,
    { timeout: 3000 },
  );
  const names = await tabNames(page);
  expect(names).not.toContain("untitled-1.fugue");
  expect(await activeName(page)).toBe(names[names.length - 1]);
});

// ── The last remaining tab cannot be closed (no "×" rendered) ───────────────
test("last_tab_has_no_close_button", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);

  // Collapse to a single tab by closing every other one.
  let names = await tabNames(page);
  while (names.length > 1) {
    const active = await activeName(page);
    const victim = names.find((n) => n !== active) ?? names[0];
    const sel = `.file-tab[data-file="${victim}"]`;
    await page.hover(sel);
    await page.click(sel + " .close");
    await page.waitForFunction(
      (v) => !document.querySelector(`.file-tab[data-file="${v}"]`),
      victim,
      { timeout: 3000 },
    );
    names = await tabNames(page);
  }

  expect(names.length).toBe(1);
  const hasClose = await page.evaluate(() => !!document.querySelector(".file-tab .close"));
  expect(hasClose).toBe(false);
  // "+" stays available even with one tab.
  expect(await page.evaluate(() => !!document.querySelector(".tab-add"))).toBe(true);
});

// ── Closing a dirty tab is gated by confirm(): dismiss keeps, accept removes ─
test("dirty_close_prompts_and_respects_choice", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  // A second song, so the active tab can close.
  await openSong(page, "slipstream.fugue");
  await page.waitForTimeout(200);

  const active = await activeName(page);
  const sel = `.file-tab[data-file="${active}"]`;

  // Make the active tab dirty with a stray edit.
  await page.click("#editor-mount");
  await page.keyboard.type("// edit\n");
  await page.waitForSelector(sel + " .dot.dirty", { timeout: 3000 });

  // Dismiss → the tab survives.
  page.once("dialog", (d) => d.dismiss());
  await page.hover(sel);
  await page.click(sel + " .close");
  await page.waitForTimeout(200);
  expect(await tabNames(page)).toContain(active);

  // Accept → the tab is removed.
  page.once("dialog", (d) => d.accept());
  await page.hover(sel);
  await page.click(sel + " .close");
  await page.waitForFunction(
    (a) => !document.querySelector(`.file-tab[data-file="${a}"]`),
    active,
    { timeout: 3000 },
  );
  expect(await tabNames(page)).not.toContain(active);
});

// Replace the text of the open file.
async function write(page: Page, text: string) {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(text);
}

test("edits survive a reload, with the open tabs and the one in front", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  await write(page, "// mine, one\n");
  await openSong(page, "slipstream.fugue"); // opened, not edited
  const shipped = await editorText(page);
  await page.click(".tab-add");
  await write(page, "// mine, two\n");

  await page.reload({ waitUntil: "domcontentloaded" });
  await waitEditor(page);
  expect(await tabNames(page)).toEqual(["undertow.fugue", "slipstream.fugue", "untitled-1.fugue"]);
  expect(await activeName(page)).toBe("untitled-1.fugue");
  expect(await editorText(page)).toContain("// mine, two");
  await expect(page.locator('.file-tab[data-file="undertow.fugue"] .dot')).toHaveClass(/dirty/);
  await expect(page.locator('.file-tab[data-file="slipstream.fugue"] .dot')).not.toHaveClass(/dirty/);
  await page.click('.file-tab[data-file="undertow.fugue"] .tab-open');
  expect(await editorText(page)).toContain("// mine, one");
  await page.click('.file-tab[data-file="slipstream.fugue"] .tab-open');
  expect(await editorText(page)).toBe(shipped);
});

test("text kept by another version is dropped, and the shipped song opens", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  const shipped = await editorText(page);
  await write(page, "// mine\n");
  // Another page of the same origin: the Playground keeps its work as it goes.
  await page.goto("/cheatsheet.html");
  await page.evaluate(() => {
    const kept = JSON.parse(localStorage.getItem("fugue.files")!);
    localStorage.setItem("fugue.files", JSON.stringify({ ...kept, version: kept.version + 1 }));
  });
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  expect(await tabNames(page)).toEqual(["undertow.fugue"]);
  expect(await editorText(page)).toBe(shipped);
  await expect(page.locator("#boot-error")).toBeHidden();
  // And so is what cannot be read.
  await page.goto("/cheatsheet.html");
  await page.evaluate(() => localStorage.setItem("fugue.files", "{"));
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  expect(await editorText(page)).toBe(shipped);
});

// ── Undo is each file's own ─────────────────────────────────────────────────

const undo = async (page: Page, times: number) => {
  for (let i = 0; i < times; i++) await page.keyboard.press("ControlOrMeta+z");
};

test("undo after a tab switch leaves the file as it is", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  const first = await editorText(page);
  // On a fresh page there is nothing to undo.
  await page.click("#editor-mount");
  await undo(page, 3);
  expect.soft(await editorText(page), "the first song, untouched").toBe(first);
  await openSong(page, "slipstream.fugue");
  await page.waitForTimeout(200);
  const second = await editorText(page);
  expect(second).not.toBe(first);
  await page.click("#editor-mount");
  await undo(page, 3);
  expect(await editorText(page), "the second song, untouched").toBe(second);
  const dot = page.locator('.file-tab[data-file="slipstream.fugue"] .dot');
  await expect(dot, "nobody edited it").not.toHaveClass(/dirty/);
  await page.reload({ waitUntil: "domcontentloaded" });
  await waitEditor(page);
  expect(await editorText(page), "nothing but the songs as shipped was kept").toBe(first);
});

test("each tab undoes and redoes its own edits, also after another was open", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  await page.click(".tab-add");
  const starter = await editorText(page);
  await write(page, "// one\n");
  await page.click(".tab-add");
  await write(page, "// two\n");
  const tab = (n: number) => page.click(`.file-tab[data-file="untitled-${n}.fugue"] .tab-open`);
  await tab(1);
  expect(await editorText(page)).toBe("// one\n");
  await page.click("#editor-mount");
  await undo(page, 4);
  expect(await editorText(page), "back to the file's own start").toBe(starter);
  await page.keyboard.press("ControlOrMeta+Shift+z");
  expect(await editorText(page)).toBe("// one\n");
  await tab(2);
  expect(await editorText(page), "the other file did not move").toBe("// two\n");
  await page.click("#editor-mount");
  await undo(page, 4);
  expect(await editorText(page)).toBe(starter);
});
