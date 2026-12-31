// The Jam tuner's pitch detector (static/tuner.js), in Node: within
// ±3 cents from 80 Hz to 1 kHz on steady sines and on decaying plucked
// tones, at both common sample rates. A detector without the sub-sample
// step (whole-sample periods only) must fail the same check: proof the check
// can tell.

import { test, expect } from "@playwright/test";
import { importStatic } from "./worklet-harness";

const N = 4096; // the tuner's analyser size

function sine(f: number, sr: number) {
  const b = new Float32Array(N);
  for (let i = 0; i < N; i++) b[i] = 0.5 * Math.sin(2 * Math.PI * f * i / sr + 0.3);
  return b;
}

// A plucked string, 150 ms after the pluck: ten harmonics at 1/k, the higher
// ones dying faster, random phases, a little noise.
function pluck(f: number, sr: number, seed: number) {
  let s = seed;
  const rnd = () => (s = (s * 16807) % 2147483647) / 2147483647;
  const b = new Float32Array(N);
  const off = 0.15 * sr;
  for (let k = 1; k <= 10 && f * k < sr / 2; k++) {
    const a = 1 / k, tau = 1.2 / (1 + 0.6 * k), ph = rnd() * 2 * Math.PI;
    for (let i = 0; i < N; i++) {
      const t = (i + off) / sr;
      b[i] += a * Math.exp(-t / tau) * Math.sin(2 * Math.PI * f * k * t + ph);
    }
  }
  for (let i = 0; i < N; i++) b[i] += 0.001 * (rnd() - 0.5);
  return b;
}

// The worst error in cents over 41 log-spaced pitches from 80 Hz to 1 kHz,
// sines and plucks, at 44.1 and 48 kHz.
function worstCents(detect: (b: Float32Array, sr: number) => number | null) {
  let worst = 0;
  for (const sr of [44100, 48000]) {
    for (let i = 0; i <= 40; i++) {
      const f = 80 * Math.pow(1000 / 80, i / 40);
      for (const b of [sine(f, sr), pluck(f, sr, i + 1)]) {
        const hz = detect(b, sr);
        worst = Math.max(worst, hz ? Math.abs(1200 * Math.log2(hz / f)) : Infinity);
      }
    }
  }
  return worst;
}

test("the detector is within 3 cents from 80 Hz to 1 kHz", async () => {
  const { detectPitch } = await importStatic("tuner.js");
  expect(worstCents(detectPitch)).toBeLessThanOrEqual(3);
});

test("a detector without the sub-sample step fails the same check", async () => {
  const { detectPitch } = await importStatic("tuner.js");
  // The same dip, read at the nearest whole-sample period.
  const wholeSample = (b: Float32Array, sr: number) => {
    const hz = detectPitch(b, sr);
    return hz ? sr / Math.round(sr / hz) : null;
  };
  expect(worstCents(wholeSample)).toBeGreaterThan(3);
});

test("silence and noise have no pitch; notes and cents are named", async () => {
  const { detectPitch, nearestNote } = await importStatic("tuner.js");
  expect(detectPitch(new Float32Array(N), 48000)).toBeNull();
  let s = 7;
  const noise = new Float32Array(N).map(() => (s = (s * 16807) % 2147483647) / 2147483647 - 0.5);
  expect(detectPitch(noise, 48000)).toBeNull();
  expect(nearestNote(82.41)).toMatchObject({ name: "E", octave: 2 });
  expect(nearestNote(1318.5)).toMatchObject({ name: "E", octave: 6 });
  expect(nearestNote(440 * Math.pow(2, 10 / 1200)).cents).toBeCloseTo(10, 6);
});

// Looked for at a quarter of the rate, eighteen of these read an octave low.
test("a high note with a weak fundamental is not read an octave low", async () => {
  const { detectPitch } = await importStatic("tuner.js");
  let s = 11;
  const rnd = () => (s = (s * 16807) % 2147483647) / 2147483647;
  const wrong: string[] = [];
  for (let i = 0; i <= 100; i++) {
    const f = 700 * Math.pow(1350 / 700, i / 100), b = new Float32Array(N);
    for (let k = 1; k <= 8; k++) {
      const a = k === 1 ? 0.1 : 1 / k, ph = 2 * Math.PI * rnd();
      for (let j = 0; j < N; j++) b[j] += a * Math.sin(2 * Math.PI * f * k * j / 48000 + ph);
    }
    const hz = detectPitch(b, 48000);
    if (!hz || Math.abs(1200 * Math.log2(hz / f)) > 3) wrong.push(`${f.toFixed(1)}: ${hz}`);
  }
  expect(wrong).toEqual([]);
});

// What is shown and said for a row of readings, one each 80 ms: cents off A2, or null for none.
async function shown(row: (number | null)[]) {
  const { Reading, nearestNote } = await importStatic("tuner.js");
  const r = new Reading();
  return row.map((cents, i) => {
    r.hear(cents === null ? null : nearestNote(110 * Math.pow(2, cents / 1200)), 1000 + 80 * i);
    return { note: r.note && `${r.note.name}${r.note.octave}`, inTune: r.inTune, said: r.said };
  });
}
const times = <T,>(n: number, x: T): T[] => Array(n).fill(x);

test("in tune comes under 3 cents and goes over 5", async () => {
  expect((await shown([4, 2.9, 4, 4.9, -4.9, 5.1, 4, 2.9])).map((s) => s.inTune))
    .toEqual([false, true, true, true, true, false, false, true]);
});

test("a note stays over a short gap and goes after a long one", async () => {
  const row = await shown([0, ...times(9, null), 0, ...times(12, null)]);
  expect(row.slice(0, 11).map((s) => s.note)).toEqual(times(11, "A2"));
  expect(row.at(-1)).toEqual({ note: null, inTune: false, said: "" });
});

test("a reading is said once it has held for a second, and not while it moves", async () => {
  const flat = await shown(times(20, -20));
  expect(flat[12].said, "after 0.96 s").toBe("");
  expect(flat[13].said, "after 1.04 s").toBe("A2, 20 cents flat");
  expect((await shown(times(14, 1))).at(-1)!.said).toBe("A2, in tune");
  expect((await shown(times(14, 112))).at(-1)!.said).toBe("A sharp 2, 12 cents sharp");
  expect((await shown(Array.from({ length: 30 }, (_, i) => -45 + i))).map((s) => s.said), "a peg that turns").toEqual(times(30, ""));
  const tuned = await shown([...times(14, -20), ...times(14, 0)]);
  expect(tuned.map((s) => s.said).filter((s, i, all) => s !== all[i - 1])).toEqual(["", "A2, 20 cents flat", "A2, in tune"]);
});
