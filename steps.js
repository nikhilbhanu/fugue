// steps.js — what the Playground lights in the source at the playhead. It asks
// a main-thread copy of the playing engine for each route's events, a cycle at
// a time: the worklet's own may not allocate. No DOM and no audio, so Node runs
// it too (tests/sessions/run.mjs, page.test.mjs).
//
// A step is lit while it sounds. A signal route has no steps: it pulses with
// the knob it lands on. One rule for both: what changes faster than BLUR_HZ is
// lit as a steady glow, since a display would catch it now and then and
// flicker at random.
export const BLUR_HZ = 30;

// A step under 1/BLUR_HZ s glows for this long from its start, so that one is
// always seen and repeats run together.
const GLOW_S = 0.2;

// Kinds the keyboard replaces while it has the process.
const SCORE = new Set(["note", "gate", "trig", "chord"]);

// UTF-8 byte offset → UTF-16 index. The engine's spans are bytes, an editor
// counts code units, and a comment rule (─) or an em-dash is three to one.
export function byteToChar(str) {
  const bytes = new TextEncoder().encode(str);
  const map = new Uint32Array(bytes.length + 1);
  let ci = 0;
  for (let bi = 0; bi < bytes.length; ) {
    const b = bytes[bi];
    const len = b < 0x80 ? 1 : b < 0xe0 ? 2 : b < 0xf0 ? 3 : 4;
    for (let k = 0; k < len && bi + k < bytes.length; k++) map[bi + k] = ci;
    ci += len === 4 ? 2 : 1; // astral chars are a UTF-16 surrogate pair
    bi += len;
  }
  map[bytes.length] = ci;
  return map;
}

// Where `value` is in a knob's range, 0 to 1, along its taper.
export function travel(value, lo, hi, log) {
  const x = Math.min(Math.max(value, lo), hi);
  const f = log ? Math.log(x / lo) / Math.log(hi / lo) : (x - lo) / (hi - lo);
  return Number.isFinite(f) ? f : 0;
}

// How bright a pulse is, 0 to 1, when its knob is at `pos` (its `travel`).
// `swing` is {lo, hi}, the reach of the knob lately, which this widens to take
// `pos` and lets close again over about 20 s of posts. The pulse runs over that
// reach, not the knob's whole range, so that a small modulation is seen to
// move; and it runs deeper the more of the range the reach covers, from
// PULSE_FLOOR of the way to dark for a small one up to all of it. A knob that
// is not moving is fully lit, and a reach under STILL of the range fades to
// that, so a modulation that stops does not leave its route dim.
export const PULSE_FLOOR = 0.4;
const STILL = 0.005;
const SWING_KEEP = 1 - 1 / (60 * 20);
export function pulse(swing, pos) {
  swing.lo = Math.min(pos, pos + (swing.lo - pos) * SWING_KEEP);
  swing.hi = Math.max(pos, pos + (swing.hi - pos) * SWING_KEEP);
  const reach = swing.hi - swing.lo;
  if (!(reach > 0)) return 1;
  const depth = (PULSE_FLOOR + (1 - PULSE_FLOOR) * Math.min(reach, 1)) * Math.min(reach / STILL, 1);
  return 1 - depth * (swing.hi - pos) / reach;
}

// Is a signal too fast to show? `rate` is {hz: 0, fast: false} to begin with,
// `turns` how often the value turned back in the `seconds` since the last call.
// The rate is a mean over about 1/4 s, and once fast stays so down to 4/5 of
// BLUR_HZ, so that one near the limit does not go back and forth.
export function track(rate, turns, seconds) {
  const hz = Math.min(turns / 2 / seconds, 4 * BLUR_HZ);
  rate.hz += (hz - rate.hz) * (1 - Math.exp(-4 * seconds));
  rate.fast = rate.hz > BLUR_HZ * (rate.fast ? 0.8 : 1);
  return rate.fast;
}

export class Steps {
  // `engine` was built from `source`, and is freed by free().
  constructor(engine, source, sampleRate) {
    this.engine = engine;
    this.sampleRate = sampleRate;
    this.manifest = JSON.parse(engine.manifest());
    this.map = byteToChar(source);
    this.from = this.to = 0; // the samples `events` covers
    this.events = [];
    // The knobs signal routes land on, by address. (A signal into a process's
    // `note` lands on none, and is lit as one long step.)
    this.pulses = new Map();
    for (const { kind, address } of this.manifest.routes) {
      const knob = kind === "signal" && this.manifest.knobs.find((k) => k.address === address);
      if (knob) this.pulses.set(address, { knob, rate: { hz: 0, fast: false }, at: 0, turns: 0, swing: { lo: Infinity, hi: -Infinity } });
    }
  }

  // What is lit at the last sample played, as [from, to, how] in characters of
  // `source`, in order, each once. `how` is "step", "glow", or for a signal
  // route the slot of its knob, whose place in levels() is its brightness. `tap` is the
  // worklet's latest.
  at(tap) {
    const n = Math.max(tap[0] - 1, 0);
    if (n < this.from || n >= this.to) this.#read(n);
    for (const p of this.pulses.values()) {
      const turns = tap[p.knob.slot + 1];
      if (tap[0] > p.at) track(p.rate, turns - p.turns, (tap[0] - p.at) / this.sampleRate);
      [p.at, p.turns] = [tap[0], turns];
    }
    const lit = new Map();
    for (const { onset, end, span, route, fast } of this.events) {
      if (n < onset || n >= end || !span) continue;
      if (SCORE.has(route.kind) && tap[this.manifest.voices[route.voice].slot + 2]) continue;
      const pulse = route.kind === "signal" && this.pulses.get(route.address);
      const key = `${span.start}:${span.end}`;
      if (lit.get(key)?.[2] === "glow") continue;
      lit.set(key, [this.map[span.start], this.map[span.end], fast || pulse?.rate?.fast ? "glow" : pulse ? pulse.knob.slot : "step"]);
    }
    return [...lit.values()].sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  }

  // Each signal-driven knob's slot and how bright its route is, 0 to 1 (see
  // `pulse`); a poly voice shows its newest note. Call once a post.
  levels(tap) {
    return [...this.pulses.values()].map(({ knob: { slot, range, taper }, swing }) =>
      [slot, range ? pulse(swing, travel(tap[slot], ...range, taper === "log")) : 1]);
  }

  // Read the cycle around sample `n`, and the glow that runs into it.
  #read(n) {
    const { samples_per_cycle: cycle, routes } = this.manifest;
    const k = Math.floor(n / cycle);
    this.from = Math.floor(k * cycle);
    this.to = Math.max(Math.ceil((k + 1) * cycle), n + 1);
    const glow = Math.ceil(GLOW_S * this.sampleRate);
    this.events = routes.flatMap((route, i) =>
      JSON.parse(this.engine.events(i, Math.max(this.from - glow, 0), this.to)).map((e) => {
        const fast = route.kind !== "signal" && e.end - e.onset < this.sampleRate / BLUR_HZ;
        return { ...e, route, fast, end: fast ? e.onset + glow : e.end };
      }));
  }

  free() { this.engine.free(); }
}
