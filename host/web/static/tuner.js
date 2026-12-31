// tuner.js — the pitch of the live input, for the tuner in the Playground's
// `input` button.
//
// detectPitch() is YIN: Alain de Cheveigné and Hideki Kawahara, "YIN, a
// fundamental frequency estimator for speech and music", The Journal of the
// Acoustical Society of America 111(4), 2002, pp. 1917-1930,
// https://doi.org/10.1121/1.1458024. The squared difference between the signal
// and itself shifted by a lag, normalised by its running mean, falls to its
// first deep dip at the period. The dip is looked for at half the rate, which takes
// a quarter of the work, and then placed at the full rate, where a parabola
// through the raw difference puts it between samples. (At a quarter of the rate a
// high note whose fundamental is weak reads an octave low.)

const MIN_HZ = 70; // a guitar's range, E2 (82.4 Hz) to E6 (1319 Hz), with room either side
const MAX_HZ = 1400;
const THRESHOLD = 0.12; // the first dip of the normalised difference below this is the period
const COARSE = 2;

// The sum of squares of `x` less itself `lag` later, over `n` samples.
function difference(x, lag, n) {
  let sum = 0;
  for (let i = 0; i < n; i++) {
    const d = x[i] - x[i + lag];
    sum += d * d;
  }
  return sum;
}

// The frequency in `buf` (one channel, 4096 samples) at `sampleRate`, or null
// where there is no clear pitch: silence, noise, a pitch out of range.
export function detectPitch(buf, sampleRate) {
  let energy = 0;
  for (let i = 0; i < buf.length; i++) energy += buf[i] * buf[i];
  if (energy / buf.length < 1e-7) return null; // quieter than -70 dBFS RMS

  const low = new Float32Array(Math.floor(buf.length / COARSE));
  for (let i = 0; i < low.length; i++) {
    let sum = 0;
    for (let j = 0; j < COARSE; j++) sum += buf[i * COARSE + j];
    low[i] = sum / COARSE;
  }
  const minLag = Math.floor(sampleRate / COARSE / MAX_HZ);
  const maxLag = Math.ceil(sampleRate / COARSE / MIN_HZ) + 1;
  // The cumulative-mean normalised difference, d'(t) = d(t) t / sum of d(1..t).
  let running = 0;
  const norm = new Float32Array(maxLag + 1);
  for (let t = 1; t <= maxLag; t++) {
    const d = difference(low, t, low.length - maxLag);
    running += d;
    norm[t] = running > 0 ? (d * t) / running : 1;
  }
  // The first dip whose bottom, between the lags, is deep enough: the period of a high
  // note is so few of them that the nearest can miss a narrow dip.
  let dip = minLag;
  for (; dip < maxLag; dip++) {
    const a = norm[dip - 1], b = norm[dip], c = norm[dip + 1];
    if (b > a || b > c || !(a + c > 2 * b)) continue;
    if (b - (a - c) ** 2 / (8 * (a - 2 * b + c)) < THRESHOLD) break;
  }
  if (dip >= maxLag) return null;

  // The bottom is within a coarse step of there: the lowest at the full rate.
  const from = (dip - 1) * COARSE - 1, d = [];
  const n = buf.length - (from + 2 * COARSE + 2);
  for (let k = 0; k <= 2 * COARSE + 2; k++) d.push(difference(buf, from + k, n));
  let m = 1;
  for (let k = 2; k < d.length - 1; k++) if (d[k] < d[m]) m = k;
  const a = d[m - 1], b = d[m], c = d[m + 1], bend = a - 2 * b + c;
  const hz = sampleRate / (from + m + (bend > 0 ? (0.5 * (a - c)) / bend : 0));
  return hz >= MIN_HZ && hz <= MAX_HZ ? hz : null;
}

const NAMES = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];

// The nearest equal-tempered note to `hz` (A4 = 440 Hz), and how far off it
// `hz` is in cents.
export function nearestNote(hz) {
  const midi = 69 + 12 * Math.log2(hz / 440);
  const n = Math.round(midi);
  return { name: NAMES[((n % 12) + 12) % 12], octave: Math.floor(n / 12) - 1, cents: 100 * (midi - n), midi: n };
}

const IN = 3, OUT = 5;  // cents: in tune from under the one until over the other, so that it does not flicker
const KEEP = 800;       // ms a note stays after it was last heard, over the gap before the next pluck
const SETTLED = 1000;   // ms a reading holds, within OUT cents, before it is said

// What the tuner shows and says, from one detected note (or null) after another.
export class Reading {
  constructor() { this.clear(); }

  clear() {
    this.note = null;    // what is shown: nearestNote()'s, or null
    this.inTune = false;
    this.said = "";      // the line for a screen reader
    this.heardAt = 0;
    this.held = null;    // the reading that may settle: {midi, cents, inTune, since}
  }

  // `now` in ms.
  hear(note, now) {
    if (!note) {
      if (this.note && now - this.heardAt > KEEP) this.clear();
      return;
    }
    const off = Math.abs(note.cents), same = this.note?.midi === note.midi;
    this.inTune = off < IN || (same && this.inTune && off <= OUT);
    this.note = note;
    this.heardAt = now;
    const h = this.held;
    if (!h || h.midi !== note.midi || h.inTune !== this.inTune || Math.abs(h.cents - note.cents) > OUT) {
      this.held = { midi: note.midi, cents: note.cents, inTune: this.inTune, since: now };
    } else if (now - h.since >= SETTLED && !h.told) {
      h.told = true;
      this.said = `${note.name.replace("♯", " sharp ")}${note.octave}, ` +
        (this.inTune ? "in tune" : `${Math.round(off)} cents ${note.cents < 0 ? "flat" : "sharp"}`);
    }
  }
}
