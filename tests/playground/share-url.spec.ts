// Playground integration tests — shareable patch URLs.
//
// The playground encodes the live patch source into the URL hash so any
// patch is a copy-pasteable permalink (and decodes it back on load). The
// format is `#<scheme><payload>`: "z." = base64url(raw deflate(UTF-8)), what
// Share writes; "0" = base64url(UTF-8), what it writes where the browser
// cannot compress. Both open.
//
// These tests pin the format bidirectionally against Node's zlib and base64url
// (which uses the same URL-safe alphabet + no padding as the browser):
//   - load test: Node ENCODES → browser DECODES into the editor.
//   - share test: browser ENCODES → Node DECODES back to the source.
// Together they guarantee a link minted in one browser opens in another.
//
// Run, from tests/playground: npx playwright test share-url
// Needs the static page served at the config's baseURL (no server-side change — the
// shared source is injected client-side from the hash).

import { test, expect, Page } from "@playwright/test";
import { deflateRawSync, inflateRawSync } from "node:zlib";
import { openSong } from "./browser";

const MOUNT_TIMEOUT_MS = 10_000;

// Mirror main.js's `#<scheme><payload>` format.
const tokenFor = (src: string) => "0" + Buffer.from(src, "utf8").toString("base64url");
const packed = (src: string) => "z." + deflateRawSync(Buffer.from(src, "utf8")).toString("base64url");
const srcFromToken = (token: string) => {
  expect(token.slice(0, 2), "a compressed link").toBe("z.");
  return inflateRawSync(Buffer.from(token.slice(2), "base64url")).toString("utf8");
};

async function waitEditor(page: Page) {
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  await page.waitForTimeout(1500); // CodeMirror + patch fetch settle
}

// CodeMirror renders each source line as a .cm-line element; .cm-content
// textContent concatenates without newlines, so join the lines instead.
const editorText = (page: Page) =>
  page.evaluate(() =>
    Array.from(document.querySelectorAll(".cm-line")).map((l) => l.textContent).join("\n"),
  );

// ── Load: a #<token> hash decodes into the editor as the active tab ─────────
// Unicode + a newline exercise the UTF-8 + base64url round-trip; if the
// browser's decode diverged from Node's encode this distinctive marker
// would not survive into the editor.
test("shared_hash_loads_into_editor_as_active_tab", async ({ page }) => {
  const SHARED = `// café ─ 日本語 share test\nprocess main { out = sine(440) * 0.2 }\nmain -> out\n`;
  await page.goto("/index.html#" + tokenFor(SHARED), {
    waitUntil: "domcontentloaded",
  });
  await waitEditor(page);

  const text = await editorText(page);
  expect(text).toContain("café ─ 日本語 share test");
  expect(text).toContain("sine(440)");

  // A dedicated shared tab exists and is the one that opened.
  const tab = await page.evaluate(() => {
    const t = document.querySelector('.file-tab[data-file="shared.fugue"]');
    return { exists: !!t, active: t?.classList.contains("active") ?? false };
  });
  expect(tab.exists).toBe(true);
  expect(tab.active).toBe(true);
});

// ── Share: the button encodes the live editor doc into a decodable hash ─────
test("share_button_encodes_live_editor_into_hash", async ({ page }) => {
  // A browser with a share sheet (Safari) would open that, and wait for a person.
  await page.addInitScript(() => { (navigator as any).share = undefined; });
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);

  // Replace the doc with a controlled single-line source. This editor has
  // no bracket auto-close or auto-indent (see hot-swap.spec.ts), so typed
  // text lands verbatim.
  const SRC = `process main { out = noise(42) * 0.3 }\nmain -> out`;
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.waitForTimeout(80);
  await page.keyboard.type(SRC);
  await page.waitForTimeout(120);

  await page.click("#share");
  // The share button is icon-only now, so confirmation lives in the status
  // log. The handler sets the hash synchronously (history.replaceState)
  // before the async clipboard write; wait for the log line to confirm the
  // handler ran to completion.
  await page.waitForFunction(
    () => /share link (copied to clipboard|in address bar)/.test(
      document.getElementById("log-msg")?.textContent ?? "",
    ),
    undefined,
    { timeout: 3000 },
  );

  const hash = await page.evaluate(() => location.hash);
  expect(hash.length).toBeGreaterThan(1);
  // The hash decodes back to exactly what the editor held.
  expect(srcFromToken(hash.slice(1))).toBe(SRC);

  // Feedback: "copied to clipboard" when the clipboard write succeeds, "in
  // address bar" when the headless context blocks it — either way the link
  // is in the URL.
  const log = (await page.textContent("#log-msg"))?.trim() ?? "";
  expect(/share link (copied to clipboard|in address bar)/.test(log)).toBe(true);
});

// ── Robustness: a non-share fragment is ignored, default patch loads ────────
// `#about` (scheme char != "0") must not be mistaken for a patch.
test("non_share_hash_is_ignored_and_default_patch_loads", async ({ page }) => {
  await page.goto("/index.html#about", { waitUntil: "domcontentloaded" });
  await waitEditor(page);

  const hasShared = await page.evaluate(
    () => !!document.querySelector('.file-tab[data-file="shared.fugue"]'),
  );
  expect(hasShared).toBe(false);

  const text = await editorText(page);
  expect(text.trim().length).toBeGreaterThan(0);
});

const tabs = (page: Page) =>
  page.evaluate(() => Array.from(document.querySelectorAll(".file-tab")).map((t) => (t as HTMLElement).dataset.file));

async function write(page: Page, text: string) {
  await page.click("#editor-mount");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(text);
}

test("after Share, another song takes the link out of the address", async ({ page }) => {
  await page.addInitScript(() => { (navigator as any).share = undefined; });
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  await page.click("#share");
  await expect.poll(() => page.evaluate(() => location.hash.length)).toBeGreaterThan(1);
  await openSong(page, "slipstream.fugue");
  expect(await page.evaluate(() => location.hash)).toBe("");
  await page.reload({ waitUntil: "domcontentloaded" });
  await waitEditor(page);
  expect(await tabs(page)).not.toContain("shared.fugue");
});

test("an edit of a shared patch survives a reload", async ({ page }) => {
  await page.goto("/index.html#" + tokenFor("// theirs\n"), { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  expect(await page.evaluate(() => location.hash.length), "the link stays while its patch is shown").toBeGreaterThan(1);
  await write(page, "// theirs, mended\n");
  await expect.poll(() => page.evaluate(() => location.hash), "the address no longer says what is shown").toBe("");
  await page.reload({ waitUntil: "domcontentloaded" });
  await waitEditor(page);
  expect(await tabs(page)).toEqual(["shared.fugue"]);
  expect(await editorText(page)).toContain("// theirs, mended");
});

test("a shared link opens beside the kept work and does not replace it", async ({ page }) => {
  await page.goto("/index.html#" + tokenFor("// theirs, one\n"), { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  await write(page, "// theirs, one, mended\n");
  await page.goto("/cheatsheet.html");
  await page.goto("/index.html#" + tokenFor("// theirs, two\n"), { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  expect(await editorText(page)).toContain("// theirs, two");
  expect(await tabs(page)).toEqual(["shared.fugue", "shared-2.fugue"]);
  await page.click('.file-tab[data-file="shared-2.fugue"] .tab-open');
  expect(await editorText(page)).toContain("// theirs, one, mended");
});

// ── A link that cannot open says so ─────────────────────────────────────────

const strip = (page: Page) => page.locator("#boot-error");
const THEIRS = "// café theirs\nprocess main { out = sine(440Hz) * 0.2 }\nmain -> out\n";
const token = tokenFor(THEIRS);

for (const [what, bad] of [
  ["with nothing in it", "0"],
  ["cut short, to a length that base64 cannot have", token.slice(0, 1 + 4 * 10 + 1)],
  ["cut short, inside a byte", token.slice(0, 1 + 4 * 10 + 2)],
  ["cut short, inside a letter", "0" + Buffer.from(THEIRS).subarray(0, 7).toString("base64url")],
  ["with a full stop from the sentence it was in", token + "."],
  ["of another kind", "1" + token.slice(1)],
  ["compressed, with nothing in it", "z."],
  ["compressed, cut short by a character", packed(THEIRS).slice(0, -1)],
  ["compressed, cut short between two groups of four", packed(THEIRS).slice(0, 2 + 4 * 10)],
  ["compressed, with a full stop from the sentence it was in", packed(THEIRS) + "."],
  ["compressed, that was never compressed", "z." + token.slice(1)],
]) {
  test(`a share link ${what} says that it cannot open, and the kept work stays`, async ({ page }) => {
    await page.goto("/index.html", { waitUntil: "domcontentloaded" });
    await waitEditor(page);
    await write(page, "// mine\n");
    await page.goto("/cheatsheet.html");
    await page.goto("/index.html#" + bad, { waitUntil: "domcontentloaded" });
    await waitEditor(page);
    await expect(strip(page)).toBeVisible();
    await expect(page.locator("#boot-error-head")).toHaveText("link not opened");
    await expect(page.locator("#boot-error-msg")).toContainText("share link");
    await expect(page.locator("#log-msg")).toHaveText("the share link could not be opened");
    expect(await tabs(page)).toEqual(["undertow.fugue"]);
    expect(await editorText(page)).toBe("// mine\n");
  });
}

test("a link put into the address of an open page opens beside the work, and a damaged one says so", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  await write(page, "// mine\n");
  const follow = (hash: string) => page.evaluate((h) => { location.hash = h; }, hash);
  await follow(token.slice(0, 40));
  await expect(page.locator("#boot-error-head")).toHaveText("link not opened");
  await expect(strip(page)).toBeVisible();
  expect(await tabs(page)).toEqual(["undertow.fugue"]);
  expect(await editorText(page)).toBe("// mine\n");
  await follow(token);
  await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", "shared.fugue");
  await expect(strip(page)).toBeHidden();
  expect(await editorText(page)).toBe(THEIRS);
  // Another, and then the first again, which is open already.
  await follow(tokenFor("// theirs, two\n"));
  await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", "shared-2.fugue");
  await follow(token);
  await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", "shared.fugue");
  expect(await tabs(page)).toEqual(["undertow.fugue", "shared.fugue", "shared-2.fugue"]);
  await page.click('.file-tab[data-file="undertow.fugue"] .tab-open');
  expect(await editorText(page)).toBe("// mine\n");
});

test("a file too long for a link is not shared as one", async ({ page }) => {
  await page.addInitScript(() => { (navigator as any).share = undefined; });
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  await write(page, "// " + "x".repeat(1_700_000));
  await page.click("#share");
  await expect(page.locator("#boot-error-head")).toHaveText("not shared");
  await expect(page.locator("#log-msg")).toHaveText("too long to share as a link");
  expect(await page.evaluate(() => location.hash)).toBe("");
});

// ── Compressed links ────────────────────────────────────────────────────────

// Share what is in the editor, and return the token in the address.
async function share(page: Page): Promise<string> {
  await page.click("#share");
  await expect(page.locator("#log-msg")).toHaveText(/share link (copied to clipboard|in address bar)/);
  return page.evaluate(() => location.hash.slice(1));
}

for (const [what, src] of [
  ["a small patch", "process main { out = sine(440Hz) * 0.2 }\nmain -> out\n"],
  ["text that is not ASCII", "// café ─ 日本語 🎛\nprocess main { out = sine(440Hz) * 0.2 }\nmain -> out\n"],
]) {
  test(`${what} goes into a compressed link and comes back`, async ({ page, context }) => {
    await page.addInitScript(() => { (navigator as any).share = undefined; });
    await page.goto("/index.html", { waitUntil: "domcontentloaded" });
    await waitEditor(page);
    await write(page, src);
    const shared = await share(page);
    expect(srcFromToken(shared)).toBe(src);
    // The link stays while its patch is shown, and goes with the first edit.
    await write(page, src + "// more\n");
    await expect.poll(() => page.evaluate(() => location.hash)).toBe("");
    // Another person opens it.
    await page.goto("/cheatsheet.html");
    await page.evaluate(() => localStorage.clear());
    const theirs = await context.newPage();
    await theirs.goto("/index.html#" + shared, { waitUntil: "domcontentloaded" });
    await waitEditor(theirs);
    await expect(theirs.locator(".file-tab.active")).toHaveAttribute("data-file", "shared.fugue");
    expect(await editorText(theirs)).toBe(src);
    expect(await theirs.evaluate(() => location.hash.slice(1))).toBe(shared);
  });
}

test("a compressed link put into the address of an open page opens beside the work", async ({ page }) => {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  await write(page, "// mine\n");
  // Two at once: the last is the one in the address.
  await page.evaluate(([a, b]) => { location.hash = a; location.hash = b; }, [packed("// first\n"), packed(THEIRS)]);
  await expect(page.locator(".file-tab.active")).toHaveAttribute("data-file", "shared.fugue");
  expect(await editorText(page)).toBe(THEIRS);
  expect(await tabs(page)).toEqual(["undertow.fugue", "shared.fugue"]);
});

test("a browser that cannot compress makes a link of the plain kind", async ({ page }) => {
  await page.addInitScript(() => {
    (navigator as any).share = undefined;
    delete (window as any).CompressionStream;
  });
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await waitEditor(page);
  await write(page, THEIRS);
  expect(await share(page)).toBe(tokenFor(THEIRS));
});
