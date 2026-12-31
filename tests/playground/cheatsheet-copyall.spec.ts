// The cheat sheet drawer's Copy as Markdown button, and the drawer's first sample.
//
// The button copies static/llm.md, which host/web/llm.sh joins from
// skills/writing-fugue: SKILL.md, then each file of reference/. Check 2 fails when
// the clipboard is not those files byte for byte (a stale build, a changed
// join), or when tests/writing/brief.py gives its writers anything else.
//
// Run: npx playwright test cheatsheet-copyall.spec.ts
// Requires the static page served at PLAYGROUND_URL (default http://localhost:8765).

import { test, expect, Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { clipboardPage, hearEngine, pasted } from "./browser";

const MOUNT_TIMEOUT_MS = 20_000;

async function loadPage(page: Page) {
  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  await page.waitForTimeout(1500);
}

// Helper: open drawer and wait for cheatsheet.html to be injected
async function openDrawerAndWait(page: Page) {
  await page.click("#cheat-btn");
  await page.waitForFunction(
    () => document.querySelector("#cheat-body .cs-sec") !== null,
    undefined,
    { timeout: 8000 }
  );
}

// ── Check 1: Open + render — Shape, Gotchas, and pre.cs-code are present ────
test("check1_open_drawer_shape_gotchas_pre_cs_code", async ({ page }) => {
  const consoleErrors: string[] = [];
  page.on("console", (msg) => {
    if (msg.type() === "error") consoleErrors.push(msg.text());
  });

  await loadPage(page);
  await openDrawerAndWait(page);

  // Check for pre.cs-code element
  const hasPreCsCode = await page.evaluate(() =>
    document.querySelector("#cheat-body pre.cs-code") !== null
  );
  expect(hasPreCsCode, "pre.cs-code must exist in #cheat-body").toBe(true);

  // Check body text contains "Shape" section heading
  const bodyText = await page.$eval("#cheat-body", (el) => el.textContent ?? "");
  expect(bodyText, '#cheat-body must contain "Shape"').toContain("Shape");
  expect(bodyText, '#cheat-body must contain "Gotchas"').toContain("Gotchas");
  expect(bodyText, '#cheat-body must contain "Operators"').toContain("Operators");
});

// ── Check 2: the copy button copies the skill and its reference files, whole ──
test("check2_copy_as_markdown_is_the_checked_in_skill", async ({ browser }) => {
  const repo = path.resolve(__dirname, "../..");
  const skill = path.join(repo, "skills/writing-fugue");
  const parts = ["SKILL.md", ...fs.readdirSync(path.join(skill, "reference")).sort().map((f) => `reference/${f}`)];
  const want = parts.map((f) => fs.readFileSync(path.join(skill, f), "utf8")).join("\n");

  const page = await clipboardPage(browser);
  await loadPage(page);
  await openDrawerAndWait(page);
  await page.click("#cheat-copyall");
  await expect(page.locator("#cheat-copyall")).toHaveClass(/copied/);
  const got = await pasted(page);
  // Not toBe(want): a failure would print both documents.
  expect(got === want, "the clipboard is not SKILL.md + reference/*.md: re-run llm.sh, or mend its join").toBe(true);
  await page.context().close();

  // The writers of tests/writing are given the same bytes, then a request.
  const out = fs.mkdtempSync(path.join(os.tmpdir(), "fugue-briefs-"));
  execFileSync("python3", [path.join(repo, "tests/writing/brief.py"), out]);
  const briefs = fs.readdirSync(out);
  expect(briefs.length).toBeGreaterThan(0);
  for (const f of briefs) {
    const brief = fs.readFileSync(path.join(out, f), "utf8");
    expect(brief.startsWith(want + "\n\n---\n\n# The request\n"), `${f} is not the button's text and a request`).toBe(true);
  }
  fs.rmSync(out, { recursive: true });
});

// ── Check 3: Button feedback — .copied + check icon, then reverts ─────────────
test("check3_copyall_button_feedback", async ({ browser }) => {
  const page = await clipboardPage(browser);

  await loadPage(page);
  await openDrawerAndWait(page);

  // Click the copy icon
  await page.click("#cheat-copyall");

  // Immediately after click: .copied class set AND the check (.ico-done) is shown.
  const afterClick = await page.waitForFunction(() => {
    const btn = document.querySelector("#cheat-copyall");
    if (!btn || !btn.classList.contains("copied")) return false;
    const done = btn.querySelector(".ico-done");
    return !!done && getComputedStyle(done as Element).display !== "none";
  }, undefined, { timeout: 1000 }).then(() => true).catch(() => false);

  expect(afterClick, "#cheat-copyall must gain .copied and show the check icon after click").toBe(true);

  // After ~1.5s, should revert (lose .copied, copy icon back).
  await page.waitForFunction(() => {
    const btn = document.querySelector("#cheat-copyall");
    return btn && !btn.classList.contains("copied");
  }, undefined, { timeout: 3000 }).catch(() => {
    throw new Error("Button did not revert within 3s");
  });

  await page.context().close();
});

// ── Check 5 (CRITICAL): Shape skeleton compiles without error ─────────────────
// It is put in the editor of a page that has not played, so ⌘↵ starts the engine on it: the engine's
// answer is waited for, and it must be a build with the skeleton's processes.
test("check5_shape_skeleton_compiles", async ({ page }) => {
  const errors: string[] = [];
  page.on("console", (m) => { if (m.type() === "error") errors.push(m.text()); });
  await hearEngine(page);
  await loadPage(page);
  await openDrawerAndWait(page);
  const patchSource = await page.$eval("#cheat-body pre.cs-code", (el) => el.textContent ?? "");
  const names = [...patchSource.matchAll(/^process (\w+)/gm)].map((m) => m[1]);
  expect(names.length, "pre.cs-code has processes").toBeGreaterThan(0);
  await page.click("#cheat-close");

  await page.click(".cm-content");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(patchSource);
  await page.keyboard.press("ControlOrMeta+Enter");
  // The state the page ends in, whichever it is; "error" comes with the compiler's words.
  await expect(page.locator("#engine-state")).toHaveText(/^(running|error)$/, { timeout: 30_000 });
  const said = await page.locator("#boot-error").textContent();
  await expect(page.locator("#boot-error"), `the skeleton must compile: ${said}`).toBeHidden();
  const builds = await page.evaluate(() => (window as any).__engine.builds.map((b: any) => [b.ok, b.voices.map((v: any) => v.address)]));
  expect(builds, "the engine built the skeleton, once").toEqual([["loaded", names]]);
  expect(errors, "no console errors").toEqual([]);
});
