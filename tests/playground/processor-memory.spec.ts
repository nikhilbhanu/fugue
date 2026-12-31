// A patch too large for memory is an error like any other: what plays goes on.
// The file's wasm instance cannot grow past 256 MB, as on a small device; there
// an allocation that did not fit would be a trap, and the end of the audio.

import { test, expect } from "@playwright/test";
import { worklet, heavy, rms, Worklet } from "./worklet-harness";

const CAP = 256;
const start = () => worklet("process main { out = sine(220Hz) * 0.5 }\nmain -> out", CAP);

function refused(w: Worklet, why: RegExp) {
  expect(w.posted.at(-1).error).toMatch(why);
  expect(w.posted.some((m) => m.fatal)).toBe(false);
  // Eleven cycles of 220 Hz are 2,400 samples: the level is the sine's.
  expect(rms(w.render(75)[0])).toBeCloseTo(0.5 / Math.SQRT2, 3);
}

test("a patch over the limit is refused and the sound goes on", async () => {
  const w = await start();
  w.render(10);
  // 64 voices of a dozen two-million-sample delays: about 6 GB.
  const taps = Array.from({ length: 12 }, (_, i) => `@${2097151 - i}(sine(note))`).join(" + ");
  w.send({ hot_swap: `process v(note, gate) voices 64 { out = (${taps}) * ar(1ms, 10ms, gate) }\n"c3" -> v -> out\n` });
  refused(w, /^error: this patch needs over 4096 MB of memory, and a patch may take 256 MB; the most goes to @ in `v`/);
});

test("a patch the browser has no room for is refused, however often it is tried", async () => {
  const w = await start();
  w.render(10);
  w.send({ load: heavy(128) });
  expect(w.posted.at(-1).ok).toBe("loaded");
  w.render(10); // the one before fades out
  // Beside it there is no room for another: edit after edit, song after song.
  for (let k = 1; k <= 10; k++) {
    w.send({ [k % 3 ? "hot_swap" : "load"]: heavy(128, k) });
    refused(w, /^error: this patch needs 129 MB of memory, and the browser has no more to give the page now/);
  }
  // A smaller one goes in.
  w.send({ hot_swap: heavy(8, 11) });
  expect(w.posted.at(-1).ok).toBe("swapped");
  w.render(10);
  expect(rms(w.render(75)[0])).toBeCloseTo(0.5 / Math.SQRT2, 2);
});

test("edits that come faster than blocks hold several engines, and none traps", async () => {
  const w = await start();
  for (let k = 0; k < 24; k++) {
    w.send({ [["load", "hot_swap", "hot_swap", "load"][k % 4]]: heavy([96, 48, 72, 24, 88][k % 5], k) });
    if (k % 4 === 3) w.render(6);
  }
  expect(w.posted.some((m) => m.fatal)).toBe(false);
  expect(w.posted.some((m) => /no more to give/.test(m.error ?? "")), "the memory did run out").toBe(true);
  expect(rms(w.render(75)[0])).toBeGreaterThan(0.3);
});
