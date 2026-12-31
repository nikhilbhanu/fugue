// The wasm half of the session runner: play tests/sessions/*.session on the
// bundle the browser runs, and check what each file expects.
// host/web/examples/session.rs is the native half; keep the two
// alike, verb for verb. The format is in CONTRIBUTING.md.
//
// Here only: steps.js, the page's highlighter, is asked for every sample a
// step starts or ends on, and must light what the engine's events say.
//
// Usage: node tests/sessions/run.mjs [--trace] <file.session>…

import { readFileSync } from "node:fs";

const STATIC = new URL("../../host/web/static/", import.meta.url);
const { Engine, Limiter, Midi, default: init } = await import(new URL("fugue_wasm.js", STATIC));
const { memory } = await init({ module_or_path: readFileSync(new URL("fugue_wasm_bg.wasm", STATIC)) });
const { Steps } = await import(new URL("steps.js", STATIC));

const RATE = 48000;
const QUANTUM = 128; // see session.rs
const SCORE = ["note", "gate", "trig", "chord"]; // what a held key replaces

const fail = (message) => { throw new Error(message); };
const number = (s) => (s?.trim() && Number.isFinite(+s) ? +s : fail(`\`${s}\` is not a number`));
// As session.rs prints it: JavaScript's digits, with an exponent from 1e-5 down.
const num = (x) => (x !== 0 && Math.abs(x) < 1e-5 ? x.toExponential() : `${x}`);
const arity = (e) => Math.max(e.output_arity(), 1);
const bits = (x) => new Uint32Array(x.buffer, x.byteOffset, x.length);
const peak = (x) => x.reduce((m, v) => Math.max(m, Math.abs(v)), 0);
const hash = (x) => bits(x).reduce((h, w) => Math.imul(h ^ w, 0x01000193), 0x811c9dc5) >>> 0;

function noise(seed, n) {
  let x = Math.imul(n ^ seed, 0x9e3779b1);
  x = Math.imul(x ^ (x >>> 15), 0x85ebca77);
  return ((x ^ (x >>> 13)) >>> 0) / 4294967296 - 0.5;
}

function render(e, at, frames, block, seed) {
  const out = new Float32Array(frames * arity(e));
  for (let done = 0; done < frames; done += block) {
    const n = Math.min(block, frames - done);
    if (seed !== undefined) {
      // The engine's live buffer holds a quantum until a larger render grows it.
      const live = new Float32Array(memory.buffer, e.live_ptr(), n);
      for (let i = 0; i < n; i++) live[i] = noise(seed, at + done + i);
    }
    e.render(n, seed !== undefined);
    out.set(new Float32Array(memory.buffer, e.out_ptr(), n * arity(e)), done * arity(e));
  }
  return out;
}

class Player {
  constructor(source, block) {
    this.midi = [new Midi(), new Midi()]; // for the engine and for its twin
    this.adopt(new Engine(source), source);
    this.table(false);
    Object.assign(this, { block, at: 0, from: 0, before: 0, structural: false });
    this.heard = this.twinHeard = new Float32Array(0);
  }

  adopt(engine, source) {
    this.engine = engine;
    this.manifest = JSON.parse(engine.manifest());
    this.source = Buffer.from(source);
    this.steps?.free();
    this.steps = new Steps(new Engine(source), source, RATE);
  }

  // The simple table, for the process played before or else the first that keys can play.
  table(rebuilt) {
    for (const [k, e] of [this.engine, this.twin].entries()) {
      if (!e) return;
      const { voices } = JSON.parse(e.manifest());
      const same = voices.findIndex((v) => v.address === this.played);
      const i = same < 0 ? voices.findIndex((v) => v.armable) : same;
      if (i < 0) return;
      this.played = voices[i].address;
      this.midi[k].simple(e, i);
      this.midi[k].use_map(e, rebuilt);
    }
  }

  each(f) { f(this.engine); if (this.twin) f(this.twin); }
  tap() { return [...new Float64Array(memory.buffer, this.engine.tap(), this.manifest.tap_len)]; }
  events(route, from, to) { return JSON.parse(this.engine.events(route, from, to)); }
  last() { return this.heard.at(-arity(this.engine)) ?? 0; }

  voice(name) {
    const i = this.manifest.voices.findIndex((v) => v.address === name);
    return i < 0 ? fail(`no voice \`${name}\``) : i;
  }

  knob(address) {
    return this.manifest.knobs.find((k) => k.address === address) ?? fail(`no knob \`${address}\``);
  }

  time(s) {
    const unit = { b: QUANTUM, c: this.manifest.samples_per_cycle }[s.at(-1)];
    return Math.ceil(number(unit ? s.slice(0, -1) : s) * (unit ?? 1));
  }

  play(frames, trace) {
    this.before = this.from === this.at ? 0 : this.last();
    this.from = this.at;
    this.heard = render(this.engine, this.at, frames, this.block, this.input);
    if (this.twin) this.twinHeard = render(this.twin, this.at, frames, this.block, this.input);
    this.at += frames;
    if (this.limiter) {
      const k = arity(this.engine);
      let out = 0;
      for (let done = 0; done < frames; done += QUANTUM) {
        const n = Math.min(QUANTUM, frames - done);
        const lr = new Float32Array(memory.buffer, this.limiter.buffer(n), 2 * n);
        for (let i = 0; i < 2 * n; i++) lr[i] = this.heard[(done + (i % n)) * k + (i < n ? 0 : Math.min(1, k - 1))];
        this.limiter.run(n);
        out = Math.max(out, peak(lr));
      }
      this.limited = [out, this.limiter.reduction_db()];
      trace.push(`speakers ${num(out)} reduction ${num(this.limited[1])}`);
    }

    const { voices, knobs, routes } = this.manifest;
    const tap = this.tap();
    trace.push(`at ${this.at} cycle ${num(tap[1])} audio ${hash(this.heard).toString(16).padStart(8, "0")}`);
    for (const [off, what] of ["peak", "rms", "keys"].entries()) {
      const master = off < 2 ? ` out=${num(tap[2 + off])}` : "";
      trace.push(what + master + voices.map((v) => ` ${v.address}=${num(tap[v.slot + off])}`).join(""));
    }
    trace.push("knob" + knobs.map((k) => ` ${k.address}=${num(tap[k.slot])}`).join(""));
    routes.forEach((r, i) => trace.push(`events ${r.address} ${this.engine.events(i, this.from, this.at)}`));
    if (tap[0] !== this.at) fail(`the tap's playhead: expected ${this.at} (samples played), observed ${tap[0]}`);
    if (tap[2] !== peak(this.heard)) fail(`the tap's master peak: expected ${num(peak(this.heard))} (the audio's), observed ${num(tap[2])}`);
    this.checkLit(tap);
  }

  checkLit(tap) {
    const { voices, routes } = this.manifest;
    const events = routes.flatMap((r, i) =>
      SCORE.includes(r.kind) && tap[voices[r.voice].slot + 2] ? [] : this.events(i, this.from, this.at).filter((e) => e.span));
    const edges = new Set(events.flatMap((e) => [e.onset - 1, e.onset, e.end - 1, e.end]));
    for (const n of [...edges, this.at - 1]) {
      if (n < this.from || n >= this.at) continue;
      const due = events.filter((e) => e.onset <= n && n < e.end).map((e) => `${e.span.start}:${this.text(e)}`);
      const text = this.source.toString();
      const lit = this.steps.at([n + 1, ...tap.slice(1)])
        .map(([a, b, how]) => [`${Buffer.byteLength(text.slice(0, a))}:${text.slice(a, b)}`, how])
        .filter(([step, how]) => how !== "glow" || due.includes(step)).map(([step]) => step); // a glow outlasts its step
      const [want, seen] = [[...new Set(due)].sort().join(" "), lit.sort().join(" ")];
      if (want !== seen) fail(`steps.js at sample ${n}: expected ${want || "nothing"} lit (byte:text), observed ${seen || "nothing"}`);
    }
  }

  text(e) { return this.source.subarray(e.span.start, e.span.end).toString(); }

  route(address, from, to) {
    const i = this.manifest.routes.findIndex((r) => r.address === address && r.kind !== "chord");
    if (i < 0) fail(`no route \`${address}\``);
    return [this.manifest.routes[i].kind, this.events(i, from, to)];
  }

  expect(words) {
    const k = arity(this.engine);
    if (words.length === 1 && ["same", "differs"].includes(words[0])) {
      const [a, b] = [bits(this.heard), bits(this.twinHeard)];
      if (a.length !== b.length) fail("nothing to compare: no `twin`, or another output width");
      const first = a.findIndex((v, i) => v !== b[i]);
      if ((first < 0) === (words[0] === "same")) return words[0];
      if (first < 0) fail("expected a difference from the twin, observed none");
      fail(`expected the twin's audio, bit for bit; observed sample ${this.from + Math.floor(first / k)} is ` +
        `${num(this.heard[first])}, the twin's ${num(this.twinHeard[first])} (${a.filter((v, i) => v !== b[i]).length} samples differ)`);
    }
    if (words[0] === "onsets" && words.length === 2) {
      const [kind, events] = this.route(words[1], this.from, this.at);
      const moves = [];
      for (let i = 0, was = this.before; i < this.heard.length; was = this.heard[i], i += k) {
        if (this.heard[i] !== was) moves.push(this.from + i / k);
      }
      const onsets = events.map((e) => e.onset).filter((n) => n >= this.from);
      if (!onsets.length) fail("no step starts in the last play");
      const missed = onsets.find((n) => !moves.includes(n));
      if (missed !== undefined) {
        const near = moves.reduce((a, b) => (Math.abs(b - missed) < Math.abs(a - missed) ? b : a), Infinity);
        fail(`expected the audio to move on the step at sample ${missed}, observed its nearest move at ${moves.length ? near : "none"}`);
      }
      const ends = events.map((e) => (kind === "trig" ? e.onset + 1 : e.end));
      // A mask is on its way to a step in the 2 ms ahead of it (docs/DESIGN.md §3).
      const ahead = kind === "mask" ? 96 : 1;
      const extra = moves.find((n) => ![...onsets, ...ends].some((at) => n <= at && at < n + ahead));
      if (extra !== undefined) fail(`expected no move where no step starts or ends, observed one at sample ${extra}`);
      return `${onsets.length} steps`;
    }
    if (words[0] === "step" && words[2] === "=") {
      const [, events] = this.route(words[1], Math.max(this.at - 1, 0), this.at);
      const seen = events.filter((e) => e.span).map((e) => this.text(e)).join(" ") || "~";
      const want = words.slice(3).join(" ");
      return seen === want ? seen : fail(`expected step \`${want}\`, observed \`${seen}\``);
    }
    const at = words.findIndex((w) => ["=", "~", ">", "<"].includes(w));
    if (at < 0) fail(`cannot read \`expect ${words.join(" ")}\``);
    const value = this.value(words.slice(0, at)), op = words[at];
    const want = number(words[at + 1]), tol = +(words[at + 2] ?? 0);
    const ok = { "=": value === want || value === Math.fround(want), "~": Math.abs(value - want) <= tol, ">": value > want, "<": value < want }[op];
    return ok ? num(value) : fail(`expected ${op} ${num(want)}${op === "~" ? ` within ${num(tol)}` : ""}, observed ${num(value)}`);
  }

  value([what, name, ...rest]) {
    const tap = this.tap();
    const plain = {
      playhead: () => tap[0], cycle: () => tap[1], live: () => +this.manifest.live, heard: () => +this.manifest.heard, structural: () => +this.structural,
      loudest: () => peak(this.heard), last: () => this.last(), hash: () => hash(this.heard),
      speakers: () => this.limited?.[0], reduction: () => this.limited?.[1],
    }[what];
    if (plain && name === undefined) return plain();
    const meter = ["peak", "rms", "keys"].indexOf(what);
    if (!rest.length && meter >= 0 && name === "out" && meter < 2) return tap[2 + meter];
    if (!rest.length && meter >= 0 && name) return tap[this.manifest.voices[this.voice(name)].slot + meter];
    if (!rest.length && what === "knob" && name) return tap[this.knob(name).slot];
    return fail(`nothing called \`${[what, name, ...rest].filter(Boolean).join(" ")}\` to expect`);
  }

  swap(source, fade) {
    const next = this.engine.build_successor(source);
    this.structural = next.swap_is_structural();
    if (fade) render(this.engine, this.at, QUANTUM, QUANTUM, this.input);
    next.migrate_from(this.engine);
    this.engine.free();
    const cycle = this.manifest.samples_per_cycle;
    this.adopt(next, source);
    this.table(true);
    if (cycle !== this.manifest.samples_per_cycle) this.at = this.tap()[0];
  }

  free() { this.each((e) => e.free()); this.midi.forEach((m) => m.free()); this.steps.free(); this.limiter?.free(); }
}

// The verbs: `p` is the player, `src` finds a source, `say` adds to the trace.
const VERBS = {
  twin: ([name], { p, src }) => { p.twin = new Engine(src(name)); p.table(true); },
  midi([t, ...bytes], { p, say }) {
    const at = p.at + p.time(t);
    const [a, b, c] = ["0", "0", "0"].map((none, i) => {
      const byte = bytes[i] ?? none;
      return /^[0-9a-f]{1,2}$/i.test(byte) ? parseInt(byte, 16) : fail(`\`${byte}\` is not a byte`);
    });
    [p.engine, p.twin].forEach((e, k) => { if (e) say.push(`midi on time ${p.midi[k].feed(e, p.at, at, a, b, c)}`); });
  },
  limit: (_, { p }) => { p.limiter = new Limiter(); },
  play: ([t], { p, say }) => p.play(p.time(t), say),
  to([t], { p, say }) {
    const to = p.time(t);
    if (to < p.at) fail(`${to} is past: the playhead is at ${p.at}`);
    p.play(to - p.at, say);
  },
  seek([t], { p }) { p.at = p.time(t); p.each((e) => e.seek(p.at)); },
  knob([address, v], { p }) { p.each((e) => e.set_param(address, number(v))); },
  "refuse-knob"([address, v, ...want], { p, say }) {
    const value = number(v), text = want.join(" ");
    let error;
    try { p.engine.set_param(address, value); } catch (e) { error = e; }
    if (!error) fail(`expected \`${address}\` to refuse ${num(value)}, observed that it takes it`);
    if (!error.message.includes(text)) fail(`expected a message with \`${text}\`, observed: ${error.message}`);
    say.push(`refused ${JSON.stringify(error.message)}`);
  },
  gain([voice, v], { p }) { const i = p.voice(voice); p.each((e) => e.set_voice_gain(i, number(v))); },
  mute([voice, on], { p }) { const i = p.voice(voice); p.each((e) => e.set_voice_mute(i, on === "on")); },
  solo([voice, on], { p }) { const i = p.voice(voice); p.each((e) => e.set_voice_solo(i, on === "on")); },
  arm([voice, mode], { p }) { const i = voice === "off" ? -1 : p.voice(voice); p.each((e) => e.arm(i, mode === "only")); },
  note([key, on], { p }) { p.each((e) => (on === "on" ? e.note_on(number(key)) : e.note_off(number(key)))); },
  notes(_, { p }) { p.each((e) => e.all_notes_off()); },
  input([seed], { p }) { p.input = seed === "off" ? undefined : number(seed); },
  swap([name, mode], { p, src, say }) {
    p.swap(src(name), mode === "fade");
    say.push(`structural ${p.structural} manifest ${p.engine.manifest()}`);
  },
  refuse([name], { p, src, say, line }) {
    const want = line.slice(line.indexOf(name) + name.length).trim();
    const source = src(name);
    let error;
    try { p.engine.build_successor(source).free(); } catch (e) { error = e; }
    if (!error) fail(`expected \`${name}\` to be refused, observed that it builds`);
    if (!error.message.includes(want)) fail(`expected a message with \`${want}\`, observed: ${error.message}`);
    say.push(`refused ${JSON.stringify(error.message)}`);
  },
  expect: (words, { p, say }) => { say.push(`${words.join(" ")}: ${p.expect(words)}`); },
  broken([expect, ...words], { p, say, line }) {
    if (expect !== "expect") fail(`cannot read \`${line}\``);
    let error;
    try { p.expect(words); } catch (e) { error = e; }
    if (error && !error.message.startsWith("expected")) throw error; // a mistake in the line
    if (!error) fail("this known failure now holds: make it an `expect`");
    say.push(`${words.join(" ")}: broken, as known: ${error.message}`);
  },
};

function session(file, text, block) {
  const sources = new Map(), trace = [], failures = [];
  const src = (name) => sources.get(name) ?? fail(`no source \`${name}\``);
  let writing = "", p = null, checks = 0;
  for (const [i, whole] of text.split("\n").entries()) {
    if (whole.startsWith("|")) {
      sources.set(writing, `${sources.get(writing) ?? ""}${whole.replace(/^\| ?/, "")}\n`);
      continue;
    }
    const line = whole.split(" # ")[0].trimEnd();
    const [verb, ...words] = line.split(/\s+/).filter(Boolean);
    if (!verb || verb.startsWith("#") || verb === "blocks") continue;
    const say = [];
    let undone = false;
    try {
      if (verb === "source") {
        writing = words[0];
        sources.set(writing, words[1] ? readFileSync(words[1], "utf-8") : "");
      } else if (verb === "edit") {
        const [name, from] = words;
        const old = src(from);
        const change = line.indexOf(` ${from} `);
        const [a, b] = change < 0 ? ["", ""] : line.slice(change + from.length + 2).split(" => ");
        if (!old.includes(a)) fail(`\`${a}\` is not in source \`${from}\``);
        sources.set(writing = name, old.replace(a, () => b));
      } else if (verb === "start") {
        p?.free();
        p = null;
        p = new Player(src(words[0]), block);
        say.push(`manifest ${p.engine.manifest()}`);
      } else {
        if (!VERBS[verb]) fail(`cannot read \`${line}\``);
        if (!p) fail("nothing plays yet: `start` first");
        if (verb === "expect") checks++;
        VERBS[verb](words, { p, src, say, line });
      }
    } catch (e) {
      if (e instanceof WebAssembly.RuntimeError) throw e; // the instance is gone
      failures.push(`${file}:${i + 1} (block ${block}, at sample ${p?.at ?? 0}): ${line}\n    ${e.message}`);
      undone = true;
      say.push(`FAILED ${e.message}`);
    }
    trace.push(...say.map((s) => `${file}:${i + 1} ${s}`));
    // What was not done leaves nothing to check after it.
    if (undone && !["expect", "broken"].includes(verb)) break;
  }
  p?.free();
  return { trace, failures, checks };
}

const files = process.argv.slice(2).filter((a) => a !== "--trace");
const print = process.argv.includes("--trace");
let failed = files.length === 0;
if (failed) console.error("usage: node tests/sessions/run.mjs [--trace] <file.session>…");
for (const file of files) {
  const text = readFileSync(file, "utf-8");
  const blocks = (/^blocks (.*)$/m.exec(text)?.[1] ?? "128").split(/\s+/).filter(Boolean).map(Number);
  if (!blocks.every((b) => b >= 1 && b <= QUANTUM)) throw new Error(`${file}: a block is 1 to ${QUANTUM} samples`);
  const failures = [];
  let first = null, checks = 0;
  for (const block of blocks) {
    const run = session(file, text, block);
    checks += run.checks;
    failures.push(...run.failures);
    if (print) console.log([`${file} block ${block}`, ...run.trace].join("\n"));
    const lines = run.trace.filter((l) => !l.includes(" rms "));
    const i = (first ??= lines).findIndex((l, j) => l !== lines[j]);
    if (i >= 0) {
      failures.push(`${file}: block ${block} differs from the first size\n    first: ${first[i].slice(0, 300)}\n    ${block}: ${lines[i]?.slice(0, 300)}`);
    }
  }
  for (const f of failures) console.error(`FAIL ${f}`);
  console.error(`${failures.length ? "FAIL" : "ok  "} ${file} (${checks} checks)`);
  failed ||= failures.length > 0;
}
process.exit(failed ? 1 : 0);
