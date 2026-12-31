// The whole site, page by page: nothing is fetched from another origin, scripts
// least of all, no page logs an error or a warning, the engine's wasm is fetched
// once, and every same-origin link resolves.
//
// The visit counter's script is the site's own file. On localhost, where these tests
// run, it sends nothing and logs one warning that says so, which is the one allowed here.

import { test, expect, Page } from "@playwright/test";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, symlinkSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { STATIC } from "./worklet-harness";

const PAGES = ["/", "/learn/"];
const COUNTS = "This page counts visits with GoatCounter: no cookies, no personal data, nothing about what you write or play.";

// What the counter logs in place of a count: `why` is "localhost", or "frame" for Learn in its modal.
const notCounted = (why: string) => `warning: goatcounter: not counting because of: ${why}`;

// Load a page with nothing clicked, then press its first play control, so the
// worklet and the wasm load too.
async function visit(page: Page, url: string) {
  const origin = new URL(page.context()["_options"]?.baseURL ?? "http://localhost:8765").origin;
  const foreign: string[] = [], scripts: string[] = [], logged: string[] = [];
  let wasm = 0;
  page.on("request", (r) => {
    const u = r.url();
    if (u.includes("fugue_wasm_bg.wasm")) wasm++;
    if (u.startsWith(origin + "/") || u.startsWith("blob:") || u.startsWith("data:")) return;
    foreign.push(u);
    if (r.resourceType() === "script") scripts.push(u);
  });
  page.on("console", (m) => { if (m.type() === "error" || m.type() === "warning") logged.push(`${m.type()}: ${m.text()}`); });
  page.on("pageerror", (e) => logged.push("pageerror: " + e));
  await page.goto(url, { waitUntil: "networkidle" });
  const play = url === "/" ? page.locator("#play") : page.locator("#p1");
  await play.click();
  await page.waitForTimeout(2500);
  return { foreign, scripts, logged, wasm };
}

for (const url of PAGES) {
  test(`${url} loads only from its own origin and logs nothing but the counter's one line`, async ({ page }) => {
    const r = await visit(page, url);
    expect(r.scripts, "scripts from other origins").toEqual([]);
    expect(r.foreign, "requests to other origins").toEqual([]);
    expect(r.logged, "console errors and warnings").toEqual([notCounted("localhost")]);
    expect(r.wasm, "fetches of the engine's wasm").toBe(1);
  });
}

test("the reference drawer and the Learn modal fetch nothing foreign either", async ({ page }) => {
  const r = await visit(page, "/");
  await page.click("#cheat-btn");
  await page.waitForSelector("#cheat-body .cs-sec");
  await page.click("#learn-btn");
  await page.waitForTimeout(1500);
  expect(r.scripts).toEqual([]);
  expect(r.foreign).toEqual([]);
  expect(r.logged).toEqual([notCounted("localhost"), notCounted("frame")]);
});

test("both pages say that they count visits", async ({ page }) => {
  await page.goto("/", { waitUntil: "networkidle" });
  await page.click("#version-pill");
  await expect(page.locator(".about-card").getByText(COUNTS, { exact: true })).toBeVisible();
  await page.goto("/learn/");
  await expect(page.locator(".foot").getByText(COUNTS, { exact: true })).toBeVisible();
});

test("the tagline is the same words wherever the page says it", async ({ page }) => {
  const line = "Sound and score in one language.", more = "It keeps playing while you change it.";
  await page.goto("/", { waitUntil: "networkidle" });
  const meta = (key: string) => page.locator(`meta[name="${key}"], meta[property="${key}"]`).getAttribute("content");
  await expect(page).toHaveTitle("fugue.fm — Sound and score in one language");
  for (const key of ["og:title", "twitter:title"]) expect(await meta(key), key).toBe("fugue.fm — Sound and score in one language");
  for (const key of ["description", "og:description", "twitter:description"]) expect(await meta(key), key).toBe(`${line} ${more}`);
  await expect(page.locator(".brand .plate")).toContainText(line);
  await expect(page.locator(".about-blurb")).toContainText("sound and score in one language");
  const root = path.resolve(STATIC, "../../..");
  expect(readFileSync(path.join(root, "host/web/og-card.html"), "utf8")).toContain(`<span class="tag">${line}</span>`);
  expect(readFileSync(path.join(root, "README.md"), "utf8").split("\n")[2]).toBe(`${line} ${more}`);
});

test("every same-origin link on every page resolves", async ({ page, request }) => {
  const seen = new Set<string>();
  const bad: string[] = [];
  for (const url of [...PAGES, "/learn/index.html?modal=1"]) {
    await page.goto(url, { waitUntil: "networkidle" });
    const hrefs = await page.evaluate(() => {
      const out: string[] = [];
      const walk = (root: Document | ShadowRoot) => {
        root.querySelectorAll("a[href], link[href], script[src], img[src], iframe[src]").forEach((el: any) => out.push(el.href || el.src));
        root.querySelectorAll("*").forEach((el: any) => el.shadowRoot && walk(el.shadowRoot));
      };
      walk(document);
      return out;
    });
    for (const h of hrefs) {
      const u = new URL(h);
      if (u.origin !== new URL(page.url()).origin || seen.has(u.pathname)) continue;
      seen.add(u.pathname);
      const res = await request.get(u.pathname);
      if (!res.ok()) bad.push(`${u.pathname} (${res.status()}) on ${url}`);
    }
  }
  expect([...seen]).toEqual(expect.arrayContaining(["/", "/learn/", "/main.js", "/style.css", "/vendor/fonts.css"]));
  expect(bad).toEqual([]);
});

test("the site works from a subdirectory: every asset URL is relative", async ({ request }) => {
  // A page or module that names an asset from the server root ("/x") breaks
  // under GitHub Pages' /<repo>/ prefix.
  const files = ["/index.html", "/learn/index.html", "/main.js", "/engine-core.js",
    "/processor.js", "/nav.js", "/vendor/fonts.css", "/style.css"];
  const rooted: string[] = [];
  for (const f of files) {
    const text = await (await request.get(f)).text();
    for (const m of text.matchAll(/(?:href|src)=["']\/(?!\/)|(?:import|from)\s*\(?["']\/(?!\/)|fetch\(\s*["']\/(?!\/)|url\(\s*["']?\/(?!\/)/g)) {
      rooted.push(`${f}: ${m[0]}`);
    }
  }
  expect(rooted).toEqual([]);
});

test("the site plays from a subdirectory, as on GitHub Pages", async ({ page }) => {
  const root = mkdtempSync(path.join(os.tmpdir(), "fugue-subdir-"));
  symlinkSync(STATIC, path.join(root, "fugue"));
  const server = spawn("python3", ["-m", "http.server", "8799", "--directory", root], { stdio: "ignore" });
  try {
    await new Promise((r) => setTimeout(r, 700));
    for (const [url, play] of [["/fugue/", "#play"], ["/fugue/learn/", "#p1"]]) {
      const missing: string[] = [];
      page.on("response", (r) => { if (r.status() >= 400) missing.push(r.url()); });
      await page.goto("http://localhost:8799" + url, { waitUntil: "networkidle" });
      await page.locator(play).click();
      await page.waitForTimeout(2000);
      expect(missing, url).toEqual([]);
      await expect(page.locator(play), url).toHaveClass(/\bon\b/);
    }
  } finally {
    server.kill();
  }
});
