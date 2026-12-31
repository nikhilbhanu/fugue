import { defineConfig, devices } from "@playwright/test";

// The AudioWorklet has to start headless without a gesture where a test starts the
// engine from a script. Chromium takes a flag for it, Firefox prefs. WebKit has
// neither: there a test clicks first.
const CHROMIUM_LAUNCH = { args: ["--autoplay-policy=no-user-gesture-required"] };
const FIREFOX_LAUNCH = {
  firefoxUserPrefs: {
    "media.autoplay.default": 0,
    "media.autoplay.blocking_policy": 0,
    // Chromium's fake microphone, in Firefox's words (live-input.spec.ts).
    "media.navigator.streams.fake": true,
    "media.navigator.permission.disabled": true,
    // Headless Firefox plays out loud. What the tests read is before this.
    "media.volume_scale": "0.0",
  },
};
const DESKTOP = { viewport: { width: 1280, height: 900 } };
// Every test comes as a returning visitor, past the first screen (reel.js); reel.spec.ts comes as a new one.
// 8799 is the subdirectory server of site.spec.ts.
const BASE = process.env.PLAYGROUND_URL ?? "http://localhost:8765";
const RETURNING = {
  cookies: [],
  origins: [new URL(BASE).origin, "http://localhost:8799"].map((origin) => ({ origin, localStorage: [{ name: "fugue.reel", value: "1" }] })),
};
const MOBILE = /mobile-.*\.spec\.ts/;

export default defineConfig({
  testDir: ".",
  use: {
    baseURL: BASE,
    storageState: RETURNING,
  },
  // Desktop specs run at 1280×900 on all three engines; the mobile-*.spec.ts files
  // run on emulated phones (iPhone 13 WebKit + Pixel 5 Chromium). What differs
  // between the browsers is in browser.ts.
  projects: [
    {
      name: "chromium",
      use: { ...DESKTOP, browserName: "chromium", launchOptions: CHROMIUM_LAUNCH },
      testIgnore: MOBILE,
    },
    {
      name: "firefox",
      use: { ...DESKTOP, browserName: "firefox", launchOptions: FIREFOX_LAUNCH },
      testIgnore: MOBILE,
      // The engine is slow here (browser.ts), and a page that plays fills a core.
      timeout: 180_000,
      workers: 3,
    },
    {
      name: "webkit",
      use: { ...DESKTOP, browserName: "webkit" },
      testIgnore: MOBILE,
    },
    {
      name: "mobile-webkit",
      use: { ...devices["iPhone 13"] },
      testMatch: MOBILE,
    },
    {
      name: "mobile-chromium",
      use: { ...devices["Pixel 5"], launchOptions: CHROMIUM_LAUNCH },
      testMatch: MOBILE,
    },
  ],
  timeout: 60_000,
  // No retries in CI — flaky layout tests should fail clearly.
  retries: 0,
});
