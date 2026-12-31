// The browse panel: the songs, and the library's items with their source, which
// "Use" puts into the open file and "Open a copy" opens as a file of its own.
// The page is served as in patch-tabs.spec.ts.

import { test, expect, Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import * as path from "node:path";
import { openSong } from "./browser";

const LIBRARY = path.resolve(__dirname, "../../crates/fugue-compiler/library");
const shipped = (item: string) => readFileSync(path.join(LIBRARY, `${item.replace(".", "/")}.fugue`), "utf8");

const open = async (page: Page, source?: string) => {
  const hash = source === undefined ? "" : "#0" + Buffer.from(source).toString("base64url");
  await page.goto("/" + hash, { waitUntil: "networkidle" });
  await expect(page.locator(".file-tab.active")).toBeVisible();
};
const browse = async (page: Page) => {
  await page.click("#browse-btn");
  await expect(page.locator("#browse")).toBeVisible();
};
const rows = (page: Page) => page.locator("#browse-list button:visible");
// The whole text, by way of the page's own share link, of the plain kind: the editor draws only what is in view.
const text = async (page: Page) => {
  await page.evaluate(() => { (navigator as any).share = undefined; delete (window as any).CompressionStream; });
  await page.click("#share");
  return Buffer.from((await page.evaluate(() => location.hash)).slice(2), "base64url").toString("utf8");
};
const plays = async (page: Page) => {
  await page.click("#play");
  await expect(page.locator("#engine-state")).toHaveText("running", { timeout: 15_000 });
  await expect(page.locator("#boot-error")).toBeHidden();
};

test("it lists the songs and every library item by space, and the search narrows both", async ({ page }) => {
  await open(page);
  await browse(page);
  await expect(page.locator("#browse-find")).toBeFocused();
  const songs = await page.evaluate(() => fetch("./patches/index.json").then((r) => r.json()));
  await expect(page.locator("#browse-list [data-song]")).toHaveCount(songs.length);
  await expect(page.locator('#browse-list [data-song="undertow.fugue"]')).toHaveAttribute("aria-current", "true");
  await expect(page.locator("#browse-list h3")).toHaveText(["songs", "synth", "drums", "fx", "rig", "pedal", "amp", "cab"], { ignoreCase: true });
  await expect(page.locator('#browse-list [data-item="drums.kick"]')).toContainText(shipped("drums.kick").split("\n")[0].slice(3));

  await page.fill("#browse-find", "tape");
  await expect(rows(page)).toHaveCount(2);
  await expect(page.locator("#browse-list h3:visible")).toHaveText(["fx", "pedal"], { ignoreCase: true });
  await page.fill("#browse-find", "TOW");
  await expect(rows(page)).toHaveAttribute("data-song", "undertow.fugue");
  await page.fill("#browse-find", "no such thing");
  await expect(rows(page)).toHaveCount(0);
  await expect(page.locator("#browse-list")).toContainText("nothing is called");
});

test("a song opens in a tab, and the panel closes", async ({ page }) => {
  await open(page);
  await openSong(page, "slipstream.fugue");
  await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", "slipstream.fugue");
  await expect(page.locator("#browse")).toBeHidden();
});

test("an item shows its own source, coloured and read-only", async ({ page }) => {
  await open(page);
  await browse(page);
  await page.click('[data-item="amp.clean_us"]');
  const source = page.locator("#browse-source .cm-content");
  expect((await source.locator(".cm-line").allTextContents()).join("\n")).toBe(shipped("amp.clean_us"));
  await expect(source).toHaveAttribute("contenteditable", "false");
  const [comment, keyword] = await source.evaluate((el) => {
    const span = (t: string) => getComputedStyle([...el.querySelectorAll("span")].find((s) => s.textContent!.startsWith(t))!);
    return [span("// A clean").fontStyle, span("process").fontWeight];
  });
  expect([comment, keyword]).toEqual(["italic", "700"]);
  await source.click();
  await page.keyboard.type("zzz");
  await expect(source).not.toContainText("zzz");
});

// A drum with no pattern into it does not compile, and an effect with nothing sent to it does.
for (const [item, lines] of [["drums.kick", 'process kick2 = drums.kick { }\n"~" -> kick2'], ["fx.room", "process room = fx.room { }"]]) {
  test(`Use puts ${item} after the file's processes, and the file still compiles`, async ({ page }) => {
    const [before, after] = ["process kick(gate) {\n    out = sine(60Hz) * ar(1ms, 90ms, gate)\n}", '\n\n"1 ~" -> kick -> out\n'];
    await open(page, before + after);
    await browse(page);
    await page.click(`[data-item="${item}"]`);
    await page.click("#browse-use");
    await expect(page.locator("#log-msg")).toContainText("added");
    expect(await text(page)).toBe(`${before}\n\n${lines}${after}`);
    await plays(page);
    await page.click("#editor-mount");
    await page.keyboard.press("ControlOrMeta+z");
    expect(await text(page), "one undo takes it out").toBe(before + after);
  });
}

test("Open a copy opens the item as a file of its own, which plays; a second copy gets its own name", async ({ page }) => {
  await open(page);
  for (const name of ["kick.fugue", "kick-2.fugue"]) {
    await browse(page);
    await page.click('[data-item="drums.kick"]');
    await page.click("#browse-copy");
    await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", name);
    await expect(page.locator("#browse")).toBeHidden();
    expect(await text(page)).toBe(shipped("drums.kick"));
  }
  await plays(page);
});

test("the keyboard does all of it, and Escape closes the panel", async ({ page, browserName }) => {
  await open(page);
  await page.focus("#browse-btn");
  await page.keyboard.press("Enter");
  await page.keyboard.type("drums.k");
  await page.keyboard.press(browserName === "webkit" ? "Alt+Tab" : "Tab"); // Safari's key for every control
  const row = page.locator('[data-item="drums.kick"]');
  await expect(row).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator("#browse-back")).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(row, "back to where it was").toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.locator("#browse")).toBeHidden();
  await expect(page.locator("#browse-btn")).toBeFocused();
  // One drawer at a time in that place.
  await browse(page);
  await page.click("#cheat-btn");
  await expect(page.locator("#browse")).toBeHidden();
  await expect(page.locator("#cheat-body")).toContainText("browse");
  await browse(page);
  await expect(page.locator("#cheat-drawer")).toBeHidden();
});

test("what was typed in the search is there when Browse is opened again, selected", async ({ page }) => {
  await page.goto("/", { waitUntil: "networkidle" });
  await page.click("#browse-btn");
  await page.fill("#browse-find", "tow");
  await page.click("#browse-close");
  await page.click("#browse-btn");
  await expect(page.locator("#browse-find")).toHaveValue("tow");
  await expect(page.locator("#browse-list .browse-row:not([hidden])").first()).toContainText("undertow");
  expect(await page.locator("#browse-list .browse-row:not([hidden])").count()).toBeLessThan(5);
  // It is selected, so typing starts a new search.
  await page.keyboard.type("jam");
  await expect(page.locator("#browse-find")).toHaveValue("jam");
});
