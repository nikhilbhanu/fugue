// The page's own logic on the wasm bundle, with no browser: what steps.js
// lights, the inline knobs, the WAV bounce's limiter, and what formatting does
// to the editor.
// `node --test`; run.sh runs it.

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import test from "node:test";

const STATIC = new URL("../../host/web/static/", import.meta.url);
const { Engine, Limiter, format, library, default: init } = await import(new URL("fugue_wasm.js", STATIC));
const { memory } = await init({ module_or_path: readFileSync(new URL("fugue_wasm_bg.wasm", STATIC)) });
const { Steps, travel, track, pulse, PULSE_FLOOR, BLUR_HZ } = await import(new URL("steps.js", STATIC));
const { PARAM_RE, parseParams, paramFrac, turned, typedBack, completions, useItem } = await import(new URL("knobs.js", STATIC));
const { renderWav, wavBytes } = await import(new URL("bounce.js", STATIC));
const { gapEdits } = await import(new URL("format.js", STATIC));
const { replacesAll, FromTop } = await import(new URL("piece.js", STATIC));
const { EditorState, ChangeSet, MapMode, StreamLanguage, history, historyKeymap } = await import(new URL("vendor/codemirror.js", STATIC));

const RATE = 48000;
const POST = 6 * 128; // the worklet posts its tap this often (processor.js)

// Play `source` as the page does; `see(steps, tap)` on every tap posted.
function play(source, seconds, see) {
  const engine = new Engine(source), steps = new Steps(new Engine(source), source, RATE);
  const { tap_len } = steps.manifest;
  const seen = [];
  for (let n = 0; n < seconds * RATE; n += POST) {
    for (let i = 0; i < 6; i++) engine.render(128, false);
    seen.push(see(steps, new Float64Array(memory.buffer, engine.tap(), tap_len).slice()));
  }
  engine.free();
  steps.free();
  return seen;
}
const looks = (source) => (steps, tap) => steps.at(tap).map(([a, b, how]) => `${source.slice(a, b)} ${how}`).join(", ");
const signal = (expr) => `process v() {\n    k = param.lin(0.0, 1.0) 0.5\n    out = k\n}\n${expr} -> v.k\nv -> out\n`; // sent, since a process nothing hears is not run
const notes = (quote) => `process v(note, gate) { out = note }\n${quote} -> v\n`; // 120 bpm: 2 s a cycle

test("a knob's place in its range follows its taper, and is always 0 to 1", () => {
  const near = (a, b) => assert.ok(Math.abs(a - b) < 1e-12, `${a}, not ${b}`);
  for (const [value, lo, hi, log, want] of [
    [0.25, 0, 1, false, 0.25], [-20, -40, 0, false, 0.5], [0, 0, 1, false, 0], [1, 0, 1, false, 1],
    [1000, 100, 10000, true, 0.5], [100, 100, 10000, true, 0], [10000, 100, 10000, true, 1],
    [-3, 0, 1, false, 0], [7, 0, 1, false, 1], [0, 100, 10000, true, 0], [-5, 100, 10000, true, 0], [1e9, 100, 10000, true, 1],
    [NaN, 0, 1, false, 0], [NaN, 100, 10000, true, 0], [Infinity, 0, 1, false, 1], [-Infinity, 0, 1, false, 0],
    [2, 2, 2, false, 0], [2, 2, 2, true, 0],
  ]) near(travel(value, lo, hi, log), want);
});

test("a pulse runs over the knob's own reach, deeper the more of the range it covers", () => {
  const swept = (lo, hi) => {
    const swing = { lo: Infinity, hi: -Infinity };
    assert.equal(pulse(swing, lo), 1, "a knob that has not moved is fully lit");
    pulse(swing, hi);
    return [pulse(swing, lo), pulse(swing, (lo + hi) / 2), pulse(swing, hi)];
  };
  const near = (a, b) => assert.ok(Math.abs(a - b) < 2e-3, `${a}, not ${b}`);
  // The whole range: dark to bright.
  let [dark, mid, bright] = swept(0, 1);
  near(dark, 0); near(mid, 0.5); near(bright, 1);
  // A seventh of it still moves by more than the floor, and tops out bright.
  [dark, mid, bright] = swept(0.43, 0.57);
  near(bright, 1); near(dark, 1 - (PULSE_FLOOR + (1 - PULSE_FLOOR) * 0.14)); near(mid, (dark + 1) / 2);
  assert.ok(1 - dark > PULSE_FLOOR, "a small modulation is plain to see");
  // One percent of the range still runs the floor's depth; a hair of it is still.
  [dark] = swept(0.5, 0.51);
  near(dark, 1 - (PULSE_FLOOR + (1 - PULSE_FLOOR) * 0.01));
  [dark] = swept(0.5, 0.5001);
  assert.ok(dark > 0.99, `${dark}`);
  // The reach closes again once the modulation stops, and the route is lit.
  const swing = { lo: Infinity, hi: -Infinity };
  pulse(swing, 0); pulse(swing, 1);
  let last = 0;
  for (let i = 0; i < 60 * 240; i++) last = pulse(swing, 0.5);
  assert.ok(last > 0.99 && swing.hi - swing.lo < 0.01, `${last}, ${swing.hi - swing.lo}`);
  assert.ok(pulse(swing, 0.5) <= 1 && pulse(swing, 2) <= 1 && pulse(swing, -1) >= 0);
});

test("a signal route pulses with its knob, whatever the taper", () => {
  const source = `process v() {
    a = param.lin(0.0, 1.0) 0.5
    b = param.log(100Hz, 10kHz) 1kHz
    c = param.lin(0.0, 1.0) 0.5
    d = param.step(1, 9) 5
    out = sine(b) + a + c + d
}
0.5 + sine(1Hz) * 0.5 -> v.a
1kHz + 0Hz * sine(1Hz) -> v.b
0.5 + sine(1Hz) * 0.07 -> v.c
5 + sine(1Hz) * 4 -> v.d
v -> out
`;
  const levels = play(source, 2, (steps, tap) => steps.levels(tap).map(([, f]) => f));
  const n = (s) => Math.round((s * RATE) / POST) - 1;
  // In the second second the reach is known: full swing runs dark to bright,
  // a still knob stays lit, and a 14% swing runs about half way down.
  for (const [s, want] of [[1.25, 1], [1.5, 0.5], [1.75, 0]]) assert.ok(Math.abs(levels[n(s)][0] - want) < 0.06, `a at ${s} s: ${levels[n(s)][0]}`);
  // A step knob's steps are evenly spaced.
  for (const [s, want] of [[1.25, 1], [1.5, 0.5], [1.75, 0]]) assert.ok(Math.abs(levels[n(s)][3] - want) < 0.06, `d at ${s} s: ${levels[n(s)][3]}`);
  for (const s of [1.25, 1.5, 1.75]) assert.equal(levels[n(s)][1], 1, `b at ${s} s`);
  const deep = 1 - (PULSE_FLOOR + (1 - PULSE_FLOOR) * 0.14);
  for (const [s, want] of [[1.25, 1], [1.75, deep]]) assert.ok(Math.abs(levels[n(s)][2] - want) < 0.06, `c at ${s} s: ${levels[n(s)][2]}`);
});

// The rate comes from the engine's count of turns, not from the tap's values:
// at 62.5 taps a second those of a 61 Hz sine are a slow swell.
test("a signal faster than 30 Hz glows, a slower one pulses", () => {
  for (const hz of [0.05, 2, 10, 25]) {
    const source = signal(`0.5 + sine(${hz}Hz) * 0.4`);
    const seen = new Set(play(source, 2, looks(source)));
    assert.equal(seen.size, 1, `${hz} Hz: ${[...seen]}`);
    assert.match([...seen][0], /0\.4 \d+$/, `${hz} Hz`);
  }
  for (const hz of [35, 60, 61, 62.5, 100, 125, 440, 7000]) {
    const source = signal(`0.5 + sine(${hz}Hz) * 0.4`);
    const seen = play(source, 2, looks(source));
    assert.deepEqual([...new Set(seen.slice(32))], [`0.5 + sine(${hz}Hz) * 0.4 glow`], `${hz} Hz after 0.5 s`);
  }
});

test("a signal at the 30 Hz limit does not go back and forth", () => {
  // Turns are whole: `hz` of a rate is so many since the last tap, then some.
  const changes = (hz) => {
    const rate = { hz: 0, fast: false };
    let [phase, was, n] = [0, false, 0];
    for (let i = 0; i < 1000; i++) {
      const before = Math.floor(phase);
      phase += (2 * hz(i * POST / RATE) * POST) / RATE;
      const now = track(rate, Math.floor(phase) - before, POST / RATE);
      n += now !== was;
      was = now;
    }
    return [n, was];
  };
  assert.deepEqual(changes(() => 20), [0, false]);
  assert.deepEqual(changes(() => 40), [1, true]);
  for (const hz of [29, 30, 31]) assert.ok(changes(() => hz)[0] <= 1, `${hz} Hz`);
  assert.ok(changes((s) => (s % 1 < 0.5 ? 29 : 31))[0] <= 1, "29 and 31 Hz in turn");
  assert.deepEqual(changes((s) => (s < 8 ? 100 : 2)), [2, false], "slow again");
  assert.equal(BLUR_HZ, 30);
});

test("steps faster than 30 Hz are one steady glow, slower ones are steps", () => {
  const seen = (quote) => play(notes(quote), 6, looks(notes(quote)));
  assert.deepEqual([...new Set(seen('"c3*64"'))], ["c3 glow"]);
  assert.deepEqual([...new Set(seen('"c3*4"'))], ["c3 step"]);
  assert.deepEqual([...new Set(seen('"[c3 ~]*50"'))], ["c3 glow"]);
  // Four in turn, 31 ms each: all are on once the last has started.
  assert.deepEqual([...new Set(seen('"[c3 e3 g3 b3]*16"').slice(6))], ["c3 glow, e3 glow, g3 glow, b3 glow"]);
  // One alone, 10 ms long, shorter than from tap to tap: on for 0.2 s a cycle.
  const lone = seen('"~ [[e3 ~ ~ ~ ~ ~ ~ ~ ~ ~] ~ ~ ~ ~ ~ ~ ~ ~ ~]"');
  for (const cycle of [0, 1, 2]) {
    const on = lone.slice(125 * cycle, 125 * (cycle + 1)).filter((s) => s === "e3 glow").length;
    assert.ok(on >= 12 && on <= 13, `cycle ${cycle}: ${on} taps`);
  }
});

// ── Knobs ───────────────────────────────────────────────────────────────

const examples = readdirSync(new URL("../../examples/", import.meta.url), { recursive: true })
  .filter((f) => f.endsWith(".fugue")).map((f) => readFileSync(new URL(`../../examples/${f}`, import.meta.url), "utf-8"));

const items = JSON.parse(library());

test("a knob in the text has the address, the default and the range the engine gives it", () => {
  let n = 0;
  for (const source of [...examples, "process main(in: audio) {\n    k = param.lin(0.0, 1.0) 0.5\n    out = in * k\n}\nlive -> main -> out\n"]) {
    const engine = new Engine(source), { knobs } = JSON.parse(engine.manifest());
    engine.free();
    const near = (a, b) => Math.abs(a - b) <= 1e-9 * Math.abs(b);
    const found = parseParams(source, items);
    // Every one of the engine's has a place in the text, but a whole-number one.
    assert.deepEqual(knobs.filter((k) => k.taper !== "step" && !found.some((p) => p.address === k.address)).map((k) => k.address), []);
    for (const p of found) {
      const k = knobs.find((k) => k.address === p.address);
      assert.ok(k && near(p.value, k.default) && near(p.lo, k.range[0]) && near(p.hi, k.range[1]), p.address);
      n++;
    }
  }
  assert.ok(n > 300, `${n}`);
});

test("a turned knob writes what it plays, inside its range, a hundred places to the throw", () => {
  const knob = (line) => parseParams(`process v() {\n  ${line}\n}`)[0];
  for (const line of ["k = param.lin(0.0, 4.0) 1", "k = param.log(100Hz, 8kHz) 1kHz", "k = param.lin(0.0625, 0.9375) 0.5",
    "k = param.log(1ms, 500ms) 5ms", "k = param.lin(-40dB, 0dB) -12dB", "k = param.lin(0.0, 1.0) 0.50"]) {
    const seen = new Set();
    for (let f = -0.1; f <= 1.1; f += 0.001) {
      const { text, value } = turned(knob(line), f);
      seen.add(text);
      const again = knob(line.replace(/\S+$/, (was) => text + was.replace(/^[-\d.]+/, "")));
      assert.equal(again.value, value, `${line}: ${text}`);
      assert.ok(value >= again.lo - 1e-9 && value <= again.hi + 1e-9, `${line}: ${text}`);
    }
    assert.ok(seen.size >= 100, `${line}: ${seen.size} places`);
  }
  assert.equal(turned(knob("k = param.lin(0.0, 1.0) 0.50"), 0.41).text, "0.41");
  assert.equal(paramFrac(knob("k = param.log(100Hz, 10kHz) 1kHz")), 0.5);
});

// What main.js does with a drag, a typed number and ⌘↵, on the engine itself.
class Page {
  constructor(source) { this.source = source; this.sent = new Map(); this.engine = new Engine(source); this.manifest = JSON.parse(this.engine.manifest()); }
  set(p, value) { this.sent.set(p.address, value); this.engine.set_param(p.address, value); }
  knob(address) { return parseParams(this.source, items).find((p) => p.address === address); }
  drag(address, ...turns) {
    for (const f of turns) {
      const p = this.knob(address), { text, value } = turned(p, f);
      this.source = this.source.slice(0, p.valFrom) + text + this.source.slice(p.valTo);
      this.set(p, value);
    }
  }
  type(from, to) { assert.ok(this.source.search(from) >= 0); this.source = this.source.replace(from, to); }
  eval() {
    for (const p of typedBack(parseParams(this.source, items), this.sent, this.manifest.knobs)) this.set(p, p.value);
    const next = this.engine.build_successor(this.source);
    next.migrate_from(this.engine);
    this.engine.free();
    this.engine = next;
    this.manifest = JSON.parse(next.manifest());
    return this.plays();
  }
  plays() {
    this.engine.render(128, false);
    const tap = new Float64Array(memory.buffer, this.engine.tap(), this.manifest.tap_len);
    return tap[this.manifest.knobs[0].slot];
  }
}

test("what plays after ⌘↵ is what the text says, whatever the hand did before", () => {
  const source = "process v() {\n    k = param.lin(0.0, 100.0) 25\n    out = k\n}\n";
  const page = new Page(source);
  page.drag("v.k", 0.41);
  assert.match(page.source, /\) 41\n/);
  assert.deepEqual([page.plays(), page.eval()], [41, 41], "a drag, and ⌘↵ on it, move nothing twice");
  page.type("41", "60");
  assert.equal(page.eval(), 60, "a number typed over a dragged one is heard");
  // Dragged and typed back with no ⌘↵ between: the default never changed.
  page.drag("v.k", 0.9);
  page.type("90", "60");
  assert.equal(page.eval(), 60);
  // An edit elsewhere leaves a dragged knob alone.
  page.drag("v.k", 0.3);
  page.type("out = k", "out = k * 1.0");
  assert.equal(page.eval(), 30);
  page.engine.free();
});

test("a value in a library item's braces is a knob: a drag rewrites it in its own unit", () => {
  const line = (page) => page.source.split("\n")[1];
  const page = new Page('// é ─\nprocess k = drums.kick { decay = 0.2s; drive = 3 }  // a kick\n"1 ~" -> k\n');
  const heard = (name) => {
    page.engine.render(128, false);
    return new Float64Array(memory.buffer, page.engine.tap(), page.manifest.tap_len)[page.manifest.knobs.find((k) => k.address === `k.${name}`).slot];
  };
  const plays = (name) => { page.eval(); return heard(name); };
  // One that is not in the braces has no place in the text, so nothing is drawn.
  const drawn = () => parseParams(page.source, items).filter((p) => !p.unset).map((p) => p.address);
  assert.deepEqual(drawn(), ["k.decay", "k.drive"]);
  page.drag("k.drive", 0.6);
  assert.equal(line(page), "process k = drums.kick { decay = 0.2s; drive = 5.00 }  // a kick");
  assert.deepEqual([page.knob("k.drive").value, plays("drive")], [5, 5]);
  page.drag("k.decay", 1);
  assert.match(line(page), /^process k = drums\.kick \{ decay = 5\.0*s; drive = 5\.00 \}  \/\/ a kick$/);
  assert.equal(plays("decay"), 5);
  page.type(/decay = 5\.0*s/, "decay = 300ms");
  page.eval();
  page.drag("k.decay", 0.5);
  assert.match(line(page), /decay = 387ms/);
  page.drag("k.decay", 0);
  assert.match(line(page), /decay = 30ms/);
  assert.deepEqual([heard("decay"), plays("decay")], [Math.fround(0.03), Math.fround(0.03)], "the hand, before ⌘↵ and after");
  // The formatter agrees, so ⇧⌥F moves nothing.
  assert.equal(format(page.source), page.source);
  // Back at the item's own value, what the writer wrote stays.
  page.drag("k.drive", 0);
  assert.match(line(page), /; drive = 0\.50 \}/);
  assert.deepEqual(drawn(), ["k.decay", "k.drive"]);
  assert.ok(Math.abs(plays("drive") - 0.5) < 1e-6);
  // Dragged and taken out with no ⌘↵ between: the item's own is what plays.
  page.drag("k.drive", 1);
  page.type("; drive = 8.00", "");
  assert.ok(Math.abs(plays("drive") - 0.5) < 1e-6);
  page.engine.free();
});

test("a process made from another has its knobs, and those in its braces are drawn", () => {
  const body = "process a() {\n    f = param.log(100Hz, 2kHz) 440Hz\n    k = param.lin(0.0, 1.0) 0.5\n    n = param.step(1, 4) 2\n    out = sine(f * n) * k\n}\n";
  // Copies of a copy, of an item and of what stands below them; `a` itself is not played.
  const page = new Page(`process c = b { k = 0.7 }\nprocess b = a voices 2 {\n  f = 1.5kHz // bright\n  k = 0.2\n}\n${body}`
    + 'process d = drums.kick { drive = 3 }\nprocess e = d { decay = 300ms }\n"1 ~" -> e\nb -> out\nc -> out\ne -> out\n');
  const agrees = () => {
    const found = parseParams(page.source, items), { knobs } = page.manifest;
    assert.deepEqual(found.map((p) => p.address).sort(), knobs.filter((k) => k.taper !== "step").map((k) => k.address).sort());
    for (const p of found) assert.equal(Math.fround(p.value), Math.fround(knobs.find((k) => k.address === p.address).default), p.address);
    return found.filter((p) => !p.unset).map((p) => p.address);
  };
  const drawn = ["c.k", "b.f", "b.k", "a.f", "a.k", "d.drive", "e.decay"];
  assert.deepEqual(agrees(), drawn);
  // A turn of the copy's is written in its own braces, and one of the first copy's reaches the second.
  page.drag("b.f", 0);
  assert.match(page.source, /f = 0\.10+kHz \/\/ bright/);
  page.eval();
  assert.deepEqual(agrees(), drawn);
  assert.equal(page.knob("c.f").value, 100);
  page.engine.free();

  // A value that is worked out is no number to turn: no knob, and none for a copy of it.
  const worked = (value) => parseParams(`${body}process b = a { k = ${value}; f = 1kHz }\nprocess c = b\n`, items).map((p) => p.address);
  for (const value of ["0.3 * 2", "x", "x * 2", "(0.3)"]) assert.deepEqual(worked(value), ["a.f", "a.k", "b.f", "c.f"], value);
  // Nothing to start from: a ring, and a name that is no process.
  assert.deepEqual(parseParams("process a = b { k = 1 }\nprocess b = a { k = 1 }\nprocess c = no { k = 1 }\n", items), []);
});

test("completion offers the items after `process x =`, and an item's unwritten knobs in its braces", () => {
  // `|` is the cursor. What is offered, and the text once `pick` is accepted.
  const at = (marked, pick) => {
    const pos = marked.indexOf("|"), text = marked.replace("|", "");
    const found = completions(text, pos, items);
    const o = found?.options.find((o) => o.label === pick);
    return { labels: found?.options.map((o) => o.label) ?? null, detail: o?.detail,
      text: o && text.slice(0, found.from) + (o.apply ?? o.label) + text.slice(found.to) };
  };
  const all = items.map((i) => i.name), kick = items.find((i) => i.name === "drums.kick");
  assert.deepEqual(at("process k = |").labels, all);
  const item = at("process k = dr|", "drums.kick");
  assert.deepEqual([item.text, item.detail], ["process k = drums.kick", kick.about]);
  assert.equal(at("process k = drums.k|ick { drive = 3 }", "drums.hat").text, "process k = drums.hat { drive = 3 }");

  const own = kick.knobs.map((k) => k.name), but = (...out) => own.filter((n) => !out.includes(n));
  assert.deepEqual(at("process k = drums.kick { | }").labels, own);
  assert.deepEqual(at("process k = drums.kick voices 2 {|").labels, own);
  assert.deepEqual(at("process k = drums.kick { level = 1; |; drive = 3 }").labels, but("level", "drive"));
  assert.deepEqual(at('process k = drums.kick {\n  drive = 3 // hot\n  |\n  level =\n}\n"1" -> k\n').labels, but("level", "drive"));
  const decay = at("process k = drums.kick { de| }", "decay");
  assert.deepEqual([decay.text, decay.detail], ["process k = drums.kick { decay = 566ms }", "30ms to 5s, starts at 566ms"]);

  // Every knob of every item, accepted one after another: each is drawn at once,
  // before the brace is closed (a whole-number knob is not, as on a `param` line),
  // and what they make builds.
  for (const { name, ports, knobs } of items) {
    let line = `process x = ${name} {`;
    const plays = ports.some((p) => p === "note" || p === "gate" || p === "trig") ? '"~" -> x -> out' : "live -> x -> out";
    for (const k of knobs) line = at(`${line} |`, k.name).text + ";";
    const drawn = parseParams(`${line}\n${plays}\n`, items).filter((p) => !p.unset).map((p) => p.address);
    assert.deepEqual(drawn, knobs.filter((k) => k.taper !== "step").map((k) => `x.${k.name}`));
    new Engine(`${line} }\n${plays}\n`).free();
  }

  // A copy's braces take the knobs of what it is made from, from where they stand there.
  const copy = at("process v() {\n  k = param.lin(0, 1) 0.5\n  n = param.step(1, 4) 2\n}\nprocess a = v { k = 0.2 }\nprocess b = a { | }", "k");
  assert.deepEqual([copy.labels, copy.detail], [["k", "n"], "0 to 1, starts at 0.2"]);

  for (const nowhere of ["|", "pro|", "process |", "process k = drums.kick |", "process k = drums.kick { drive = | }", "process k = drums.kick { dr|ive = 3 }",
    "process k = drums.kick { drive = 3 | }", "process k = drums.kick { } |", "process k = drums.kick { // dr|", "// process k = |", "process v() {\n  |\n}",
    "process k = drums.kick {\n  drive = 3\nprocess v() {\n  |\n}", '"1" -> |', "process k = no.such { | }"]) {
    assert.equal(at(nowhere).labels, null, nowhere);
  }
});

test("the manifest says which knobs the score drives, and the engine refuses a hand on them", () => {
  const engine = new Engine("process v() {\n    a = param.lin(0.0, 1.0) 0.5\n    b = param.lin(0.0, 1.0) 0.5\n    out = a + b\n}\n\"0 1\" -> v.a\n");
  assert.deepEqual(JSON.parse(engine.manifest()).knobs.map((k) => [k.address, k.driven]), [["v.a", true], ["v.b", false]]);
  assert.throws(() => engine.set_param("v.a", 0.9), /a line of the score drives this knob/);
  engine.set_param("v.b", 0.9);
  engine.free();
});

// ── The WAV bounce ──────────────────────────────────────────────────────

// The WAV of `engine` as Record makes it: its two channels, as the file's integers.
async function bounce(engine, frames, gain = 1) {
  const limiter = new Limiter();
  const wav = await renderWav(engine, limiter, memory, { frames, gain, rate: RATE, pause: () => {} });
  limiter.free();
  assert.equal(wav.byteLength, wavBytes(frames));
  const at = new Int16Array(wav, 44);
  return [0, 1].map((c) => Int16Array.from({ length: frames }, (_, i) => at[i * 2 + c]));
}
// An engine that plays what it is given.
const playing = (l, r) => {
  let at = 0;
  return { output_arity: () => 2, step_block: (out) => { for (let i = 0; i < out.length; i += 2, at++) [out[i], out[i + 1]] = [l[at], r[at]]; } };
};
// A bar from the top, at `gain`, with no limiter.
function rendered(source, gain) {
  const engine = new Engine(source);
  const { samples_per_cycle } = JSON.parse(engine.manifest());
  const [k, total] = [engine.output_arity(), Math.round(samples_per_cycle)];
  const out = new Float32Array(total * k);
  for (let f = 0; f < total; f += 128) engine.step_block(out.subarray(f * k, Math.min(f + 128, total) * k));
  engine.free();
  return [0, k - 1].map((c) => Float32Array.from({ length: total }, (_, i) => out[i * k + c] * gain));
}
const int16 = (x) => Int16Array.from(x, (v) => (v < 0 ? v * 0x8000 : v * 0x7fff));
const peak = (x) => x.reduce((m, v) => Math.max(m, Math.abs(v)), 0);
const slipstream = readFileSync(new URL("../../examples/songs/slipstream.fugue", import.meta.url), "utf-8");
const CEILING = 0.89125094;

test("a bounce under the ceiling is what the engine rendered, sample for sample", async () => {
  const was = rendered(slipstream, 0.5), engine = new Engine(slipstream);
  assert.ok(peak(was[0]) > 0.1 && peak(was[0]) < CEILING, `${peak(was[0])}`);
  const now = await bounce(engine, was[0].length, 0.5);
  engine.free();
  now.forEach((x, c) => assert.deepEqual(x, int16(was[c])));
});

test("a hot bounce stays under the ceiling, and starts and ends where it did", async () => {
  const was = rendered(slipstream, 4), engine = new Engine(slipstream);
  assert.ok(peak(was[0]) > 1.5, `${peak(was[0])}`);
  const now = await bounce(engine, was[0].length, 4), most = CEILING * 0x8000;
  engine.free();
  for (const x of now) assert.ok(peak(x) <= most && peak(x) > most * 0.97, `${peak(x)}`);
  // A click with nothing around it comes out where it went in, to the last sample.
  for (const at of [0, 1000, 1999]) {
    const l = new Float32Array(2000);
    l[at] = 3;
    const [x] = await bounce(playing(l, l), 2000);
    assert.deepEqual([x.findIndex((v) => v !== 0), x.findLastIndex((v) => v !== 0)], [at, at]);
  }
});

// 12 kHz, sampled 45° to either side of each peak: the wave is 3 dB over them.
test("a wave that peaks between its samples is held under the ceiling", async () => {
  const x = Float32Array.from({ length: 9600 }, (_, i) => (i & 2 ? -2 : 2));
  const [l] = await bounce(playing(x, x), 9600);
  const db = 20 * Math.log10((peak(l.subarray(0, 9500)) / 0x8000) * Math.SQRT2);
  assert.ok(db < -1.0 && db > -1.25, `${db.toFixed(2)} dBTP`);
});

test("a sample that is no number is silence, and the rest goes on", async () => {
  const l = new Float32Array(9600).fill(0.5), r = l.slice();
  [l[100], r[200]] = [NaN, Infinity];
  const [x, y] = await bounce(playing(l, r), 9600), [half] = int16([0.5]);
  assert.deepEqual([x[100], y[200], x[99], y[201], x[9599]], [0, 0, half, half, half]);
});

test("a bounce keeps nothing in wasm, whose memory never shrinks", async () => {
  const hum = { output_arity: () => 1, step_block: (out) => out.fill(0.1) };
  await bounce(hum, 1000);
  const { byteLength } = memory.buffer;
  await bounce(hum, 60 * RATE);
  assert.equal(memory.buffer.byteLength, byteLength);
});

// ── Formatting ──────────────────────────────────────────────────────────

// Every `.fugue`, ```fugue block and session source in these folders, as it is, and
// with its white space spoiled (they are all formatted, so nothing would change).
const ROOT = new URL("../../", import.meta.url);
const corpus = ["examples/", "crates/fugue-compiler/library/", "tests/", "docs/", "crates/fugue-eval/tests/", ""].flatMap((dir) =>
  readdirSync(new URL(dir, ROOT), { recursive: dir !== "" }).filter((f) => /\.(fugue|md|session)$/.test(f) && !f.includes("node_modules")).flatMap((f) => {
    const text = readFileSync(new URL(dir + f, ROOT), "utf-8");
    if (f.endsWith(".fugue")) return [text];
    if (f.endsWith(".md")) return [...text.matchAll(/^```fugue\n(.*?)^```$/gms)].map((m) => m[1]);
    return [...text.matchAll(/^source \S+\n((?:\|.*\n)+)/gm)].map((m) => m[1].replace(/^\| ?/gm, ""));
  }));
const spoiled = (src) => src.split(/("(?:[^"\\]|\\.)*"|\/\/.*|\/\*[^]*?\*\/)/).map((s, i) => i % 2 ? s
  : s.replace(/ *(\|>|->|[=*,+]) */g, "$1").replace(/\n +/g, "\n ").replace(/\n\n/g, "\n\n \n\n").replace(/\) /g, ")   ")).join("");
const cases = corpus.flatMap((src) => [src, spoiled(src)]);
const doc = (text) => EditorState.create({ doc: text }).doc;

test("the edits of a format make exactly the formatter's text", () => {
  let changed = 0;
  for (const was of cases) {
    const now = format(was), edits = gapEdits(was, now);
    const set = ChangeSet.of(edits, was.length);
    assert.equal(set.apply(doc(was)).toString(), now);
    // The lit steps and routes go through the edits: none is lost or resized.
    for (const { 0: word, index: a } of was.matchAll(/[^\s;]+/g)) {
      const [from, to] = [set.mapPos(a, 1, MapMode.TrackDel), set.mapPos(a + word.length, -1, MapMode.TrackDel)];
      assert.equal(now.slice(from ?? 0, to ?? 0).replace(/\s/g, ""), word);
    }
    changed += edits.length > 0;
  }
  assert.ok(corpus.length > 140 && changed >= corpus.length - 5, `${changed} of ${cases.length}`);
  assert.throws(() => gapEdits("a = 5ms", "a = 6ms"), /more than white space/);
  assert.throws(() => gapEdits("a = 5", "a = 50"), /more than white space/);
  assert.throws(() => format("process p() { out = (1 }"), /--> line 1, col 21/);
});

test("a format keeps the cursor on its word and is one step to undo", () => {
  const was = "process v() {\n  k=param.lin(0.0,1.0)   0.5;\n\n\n  out=k*2 }\n";
  let state = EditorState.create({ doc: was, extensions: [history()], selection: { anchor: was.indexOf("k*2"), head: was.indexOf("*2") } });
  state = state.update({ changes: gapEdits(was, format(was)), userEvent: "format" }).state;
  assert.equal(state.doc.toString(), "process v() {\n    k = param.lin(0.0, 1.0) 0.5\n\n    out = k * 2\n}\n");
  const { from, to } = state.selection.main;
  assert.equal(state.sliceDoc(from, to), "k");
  // At the head of a line it stays there, not at the indent.
  const head = ChangeSet.of(gapEdits(was, format(was)), was.length).mapPos(was.indexOf("  k="));
  assert.equal(head, state.doc.line(2).from);
  historyKeymap.find((b) => b.key === "Mod-z").run({ state, dispatch: (tr) => { state = tr.state; } });
  assert.equal(state.doc.toString(), was);
});

test("only an edit that replaces the whole document starts the piece again", () => {
  const was = "process v { out = saw(110Hz) }\nv -> out\n", end = was.length;
  const state = EditorState.create({ doc: was, extensions: [history()] });
  const all = (changes) => replacesAll(state.update({ changes }));
  assert.ok(all({ from: 0, to: end, insert: "process w { out = 0.0 }\n" }), "a paste over a select-all");
  assert.ok(all({ from: 0, to: end, insert: was }), "with the same text");
  assert.ok(all({ from: 0, to: end, insert: "p" }), "a key typed over a select-all");
  assert.ok(all({ from: 0, to: end }), "everything deleted");
  assert.ok(all([{ from: 0, to: 8 }, { from: 8, to: end, insert: "x" }]), "in two changes that meet");
  assert.ok(!all({ from: 0, to: end - 1, insert: "x" }), "all but the last character");
  assert.ok(!all({ from: 1, to: end, insert: "x" }), "all but the first");
  assert.ok(!all([{ from: 0, to: 8, insert: "x" }, { from: 9, to: end, insert: "y" }]), "all but one in the middle");
  assert.ok(!all({ from: 0, insert: was }), "text put before it");
  assert.ok(!replacesAll(EditorState.create().update({ changes: { from: 0, insert: was } })), "into an empty document");
  // Undoing a replacement replaces everything too.
  const now = state.update({ changes: { from: 0, to: end, insert: "p" }, userEvent: "input.paste" }).state;
  let undone;
  historyKeymap.find((k) => k.key === "Mod-z").run({ state: now, dispatch: (tr) => { undone = tr; } });
  assert.equal(undone.state.doc.toString(), was);
  assert.ok(replacesAll(undone));
});

test("a start at the beginning is owed until an engine is loaded", () => {
  const top = new FromTop();
  assert.ok(!top.owed);
  top.ask();
  top.send(); // the text did not compile: no engine answers
  assert.ok(top.owed);
  top.send();
  top.loaded();
  assert.ok(!top.owed);
  // Asked again after a text was sent, before its engine answered.
  top.ask();
  top.send();
  top.ask();
  top.loaded();
  assert.ok(top.owed);
});

test("the page finds the same knobs, with the same values, after a format", () => {
  const knobs = (src) => src.split("\n").flatMap((l) => {
    const m = PARAM_RE.exec(l);
    return m ? [[m[2], m[4], ...m.slice(6, 8), ...m.slice(9, 11), ...m.slice(12)].join(" ")] : [];
  });
  let n = 0;
  for (const was of cases) {
    const found = knobs(was);
    assert.deepEqual(knobs(format(was)), found);
    assert.equal(found.length, was.replace(/\/\/.*/g, "").split(/\bparam\./).length - 1, "every one is found");
    n += found.length;
  }
  assert.ok(n > 500, `${n}`);
  assert.deepEqual(knobs("  k = param.lin(0.0, 1.0) 0.5"), ["k lin 0.0  1.0  0.5 "]);
  assert.deepEqual(knobs("  k = param.lin(0.0, 1.0)\n 0.5"), []);
});

// `text` with `item` put in, and whether it compiles.
const used = (text, item) => {
  const { at, insert, name, cursor } = useItem(text, item), now = text.slice(0, at) + insert + text.slice(at);
  assert.equal(now.slice(cursor - 2, cursor + 1), "{ }", item.name);
  try { new Engine(now).free(); } catch (e) { assert.fail(`${item.name}: ${e.message ?? e}\n${now}`); }
  return { now, name };
};

test("a library item put into a file leaves it compiling, and every item's source is a file that plays", () => {
  const items = JSON.parse(library()), named = (name) => items.find((i) => i.name === name);
  for (const item of items) {
    const alone = new Engine(item.source);
    assert.ok(JSON.parse(alone.manifest()).heard, item.name);
    alone.free();
    for (const text of ["", "process main { out = sine(220Hz) * 0.2 }\nmain -> out\n", item.source]) used(text, item);
  }
  for (const text of examples) for (const name of ["synth.keys", "drums.kick", "fx.chorus"]) used(text, named(name));
});

test("it goes after the last process, whatever the layout, under a name that is free", () => {
  const items = JSON.parse(library()), kick = items.find((i) => i.name === "drums.kick"), room = items.find((i) => i.name === "fx.room");
  const score = '\n"1" -> a -> out';
  for (const process of [
    "process a = drums.hat", "process a = drums.hat // }", "process a =\n    drums.hat", "process a = drums.hat\n    { decay = 80ms }",
    "process a(gate) { // {\n    out = sine(90Hz) * ar(1ms, 90ms, gate)\n}", "process a(\n    gate\n) {\n    out = noise(1) * ar(1ms, 90ms, gate)\n}",
  ]) {
    assert.ok(used(process + score, room).now.endsWith("process room = fx.room { }" + score), process);
    assert.ok(used(process + score, kick).now.endsWith('process kick = drums.kick { }\n"~" -> kick' + score), process);
  }
  assert.equal(used("process a = drums.kick" + score, kick).name, "kick", "the item's name on another line is no name of the file");
  assert.equal(used("process kick = drums.hat\n// kick2\n\"1\" -> kick -> out", kick).name, "kick2");
  assert.equal(used("room(x) = x\nprocess a { out = room(sine(90Hz)) }\na -> out", room).name, "room2");
});

// The text for language models is made of files that a person edits, so it can fall behind them.
const read = (path) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");
const REFERENCE = readdirSync(new URL("../../skills/writing-fugue/reference/", import.meta.url)).sort().map((f) => `skills/writing-fugue/reference/${f}`);

test("the skill's tables are the cheat sheet's", () => {
  // `cargo test -p fugue-validate --bin fugue-docgen` holds the cheat sheet to the compiler.
  const regions = (text) => [...text.matchAll(/^<!-- ((?:docgen|shared):\S+)(.*) -->\n([^]*?)^<!-- \/\1 -->$/gm)].map(([, name, args, body]) => [name + args, body]);
  const sheet = new Map(regions(read("docs/CHEATSHEET.md")));
  const held = REFERENCE.flatMap((f) => regions(read(f)));
  assert.ok(held.length >= 9, `${held.length} tables found`);
  for (const [name, body] of held) {
    assert.ok(body.length > 100, `${name} is empty`);
    assert.ok(body === sheet.get(name), `${name} is not the cheat sheet's: run host/web/llm.sh`);
  }
});

test("Copy as Markdown copies the skill and its reference files", () => {
  const want = ["skills/writing-fugue/SKILL.md", ...REFERENCE].map(read).join("\n");
  assert.ok(readFileSync(new URL("llm.md", STATIC), "utf8") === want, "static/llm.md is out of date: run host/web/llm.sh");
});

test("the editor colours the names of functions, a past sample and a quote", () => {
  // main.js needs a page, so its language is cut out of the file.
  const main = readFileSync(new URL("main.js", STATIC), "utf8");
  const from = main.indexOf("const FUGUE_KEYWORDS"), to = main.indexOf("const fugueHighlight");
  const lang = new Function("StreamLanguage", `${main.slice(from, to)}; return fugueLang;`)(StreamLanguage);
  const colours = (source) => {
    const seen = [];
    lang.parser.parse(source).iterate({ enter: (n) => { if (!n.type.isTop && !n.node.firstChild) seen.push(`${source.slice(n.from, n.to)} ${n.name}`); } });
    return seen;
  };
  const has = (source, ...want) => { for (const w of want) assert.ok(colours(source).includes(w), `${source}: no \`${w}\` in ${colours(source).join(" | ")}`); };
  has("warm(x, amount) = x |> tanh(1 + amount)", "warm variableName.definition", "tanh variableName.standard");
  has("soft(x) {\n  out = x\n}", "soft variableName.definition", "out keyword");
  has("y = @48(x)", "@ operator", "48 number");
  has("y = @(4 * i)(x)", "@( operator", "i variableName"); // two that touch and look alike are one
  has("y = a != b", "!= operator");
  has('"[c4,e4] a(3,8,2)" -> v', '"[c4,e4] a(3,8,2)" string');
  // A call, a comparison and a process are not a function's name.
  for (const not of ["  echo(x) = y", "echo(x) == y", "echo(x) -> v.cut", "process echo(x) { out = x }", "a = echo(x)"])
    assert.ok(!colours(not).some((c) => c.endsWith("definition")), not);
});
