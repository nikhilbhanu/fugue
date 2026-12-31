// Playground boot smoke test — the page mounts, the engine wasm compiles, and
// the editor is live.
//
// The load-bearing assertion is the WASM single-fetch: `fugue_wasm_bg.wasm` must
// be fetched at most once. A wasm-bindgen `module` → `module_or_path` key drift
// (or an ES-module dedup miss) has more than once caused the module to be fetched and
// compiled twice per uncached load — invisible to the eye, costly on the wire.
// Nothing else in the suite guards it.
//
// Run, from tests/playground: npx playwright test boot
// Needs the static page served at the config's baseURL (PLAYGROUND_URL,
// default http://localhost:8765).

import { test, expect } from "@playwright/test";

const MOUNT_TIMEOUT_MS = 15_000;

test("boots with a live editor and compiles the engine wasm exactly once", async ({ page }) => {
  const errs: string[] = [];
  let wasmFetches = 0;
  page.on("console", (m) => { if (m.type() === "error") errs.push(m.text()); });
  page.on("pageerror", (e) => errs.push("pageerror: " + String(e)));
  page.on("request", (r) => { if (r.url().includes("fugue_wasm_bg.wasm")) wasmFetches++; });

  await page.goto("/index.html", { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".cm-content", { timeout: MOUNT_TIMEOUT_MS });
  await page.waitForTimeout(2000); // CodeMirror + patch fetch + wasm bootstrap settle

  // A patch is loaded into a live editor.
  const editorText = await page.evaluate(() =>
    Array.from(document.querySelectorAll(".cm-line")).map((l) => l.textContent).join("\n"),
  );
  expect(editorText.length, "editor mounted with a non-empty patch").toBeGreaterThan(0);

  // The version pill is populated (not the "—" placeholder).
  const ver = (await page.textContent("#version-text"))?.trim() ?? "";
  expect(ver, "version pill shows a version").not.toBe("—");

  // The headline guard: the engine wasm is fetched at most once.
  expect(wasmFetches, `fugue_wasm_bg.wasm fetched ${wasmFetches}× (expected ≤ 1)`).toBeLessThanOrEqual(1);

  // No console errors at boot.
  expect(errs, `no console errors at boot: ${errs.join("; ")}`).toHaveLength(0);
});
