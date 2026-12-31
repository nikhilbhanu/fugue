// knobs.js — the Playground's `param` lines and brace values as knobs: finding
// them in the text, what a turn writes into it, what an edit then owes the
// engine, what completion offers of the library, and the line that uses an item.
// No DOM and no audio, so Node runs it too (tests/sessions/page.test.mjs).

import { travel } from "./steps.js";

// Unit suffix → SI factor. set_param expects base units (Hz, seconds);
// the editor shows surface units (kHz, ms, …). Real params are unitless.
// Suffixes are case-sensitive, SI-spelled: `Hz`, `kHz`, `dB` capitalised.
const UNIT_SI = {
  Hz: 1, kHz: 1e3,
  ms: 1e-3, us: 1e-6, s: 1,
  dB: 1, bpm: 1,
};

// One param decl inside a process body:
//   `name = param.<taper>(lo[unit], hi[unit]) default[unit] [|> smooth(...)]`
// We don't capture the smooth tail here — the knob mounts at the default
// value token's end; dragging rewrites just the default literal.
export const PARAM_RE =
  /^(\s*)([A-Za-z_]\w*)(\s*=\s*param\.)(lin|log|step)(\s*\(\s*)(-?[0-9.]+(?:[eE][+-]?[0-9]+)?)(kHz|Hz|ms|us|s|dB|bpm)?(\s*,\s*)(-?[0-9.]+(?:[eE][+-]?[0-9]+)?)(kHz|Hz|ms|us|s|dB|bpm)?(\s*\)\s+)(-?[0-9.]+(?:[eE][+-]?[0-9]+)?)(kHz|Hz|ms|us|s|dB|bpm)?/;

// A process made from another, a library item or one of the file:
// `process kick = drums.kick voices 2 { … }`.
// Braces still open run to the end of their line and on over indented ones.
const COPY_RE = /^\s*process\s+([A-Za-z_]\w*)\s*=\s*((?:[a-z]+\.)?[A-Za-z_]\w*)(?:\s+voices\s+\d+)?(?:\s*\{(?:([^{}]*)\}|([^{}\n]*(?:\n[ \t]+[^{}\n]*)*)$))?/gm;
const NUMBER = /^(-?[0-9.]+(?:[eE][+-]?[0-9]+)?)([A-Za-z]*)$/;

// Every knob in the text, in order: the `param.*` lines, and those of each
// process made from another (`items`: the engine's `library()`). Each entry carries
// the offsets of the numeric literal (what a drag rewrites), where the knob
// mounts, and its range and taper. A knob that is not in the braces has no
// literal, and is not drawn: `unset`, at the value it has in the original. One
// whose value is a name or a sum (`decay = long * 2`) is left out: only the
// compiler knows what it comes to.
export function parseParams(text, items = []) {
  const out = [];
  for (const { process, m, from } of paramLines(text)) {
    const p = paramKnob(m, from);
    if (p) out.push({ ...p, address: `${process}.${p.name}` });
  }
  out.push(...copiedKnobs(text, items));
  return out.sort((a, b) => a.tokEnd - b.tokEnd);
}

// The `param.*` lines, each in the last process header above it.
function* paramLines(text) {
  let process = "", from = 0;
  for (const line of text.split("\n")) {
    process = /^\s*process\s+(\w+)/.exec(line)?.[1] ?? process;
    const m = PARAM_RE.exec(line);
    if (m) yield { process, m, from };
    from += line.length + 1;
  }
}

// The text with its comments and quotes blank: the same offsets.
const blanked = (text) => text.replace(/\/\/.*|"[^"\n]*"/g, (s) => " ".repeat(s.length));

// The processes made from another: the name, the knobs of the original as
// `library()` writes them, what is in the braces and where that starts (null with
// no braces), and what each entry sets.
function copies(text, items) {
  const code = blanked(text);
  const lines = [...code.matchAll(COPY_RE)].map((m) => {
    const body = m[3] ?? m[4] ?? "", open = m[0].indexOf("{"), braces = open < 0 ? null : m.index + open + 1;
    const set = new Map([...body.matchAll(/(\w+)([ \t]*=[ \t]*)([^;\n]*)/g)]
      .map((k) => [k[1], { at: braces + k.index + k[1].length + k[2].length, value: k[3].trimEnd() }]));
    return { process: m[1], original: m[2], body, braces, set, end: m.index + m[0].length };
  });
  const known = new Map(items.map((i) => [i.name, i.knobs]));
  for (const { process, m } of paramLines(text)) {
    if (!known.has(process)) known.set(process, []);
    known.get(process).push({ name: m[2], taper: m[4], lo: m[6] + (m[7] ?? ""), hi: m[9] + (m[10] ?? ""), default: m[12] + (m[13] ?? "") });
  }
  // A copy may be copied, in any order; a ring of them has no knobs.
  const knobsOf = (name) => {
    const line = known.has(name) ? null : lines.find((l) => l.process === name);
    if (line) {
      known.set(name, undefined);
      known.set(name, knobsOf(line.original)?.map((k) => ({ ...k, default: line.set.get(k.name)?.value ?? k.default })));
    }
    return known.get(name);
  };
  return lines.map((l) => ({ ...l, knobs: knobsOf(l.original) })).filter((l) => l.knobs);
}

function copiedKnobs(text, items) {
  const out = [];
  for (const { process, knobs, set, end } of copies(text, items)) {
    for (const k of knobs) {
      const w = set.get(k.name), value = NUMBER.exec(w?.value ?? k.default);
      if (k.taper === "step" || !value) continue;
      const [lo, hi] = [k.lo, k.hi].map((s) => NUMBER.exec(s).slice(1));
      const at = w ? { valFrom: w.at, valTo: w.at + value[1].length, tokEnd: w.at + w.value.length } : { unset: true, tokEnd: end };
      out.push({ ...knob(k.name, k.taper, lo, hi, value.slice(1)), ...at, address: `${process}.${k.name}` });
    }
  }
  return out;
}

// `name = param.<taper>(lo[unit], hi[unit]) default[unit] [|> smooth(...)]`.
// The knob mounts at the end of the *default* literal (and its unit); a
// drag rewrites just that literal. The optional `|> smooth(N)` tail is left
// alone — the engine already received the smoothing time on build and the
// knob's job is just to nudge the value.
function paramKnob(m, from) {
  const [
    , leadWs, name, eqAndParam, taper, openParen,
    loStr, loUnit, comma, hiStr, hiUnit, closeAndGap, defStr, defUnit,
  ] = m;
  // A `step` knob is not drawn.
  if (taper === "step") return null;
  const beforeDefault =
    leadWs.length + name.length + eqAndParam.length + taper.length +
    openParen.length + loStr.length + (loUnit?.length ?? 0) +
    comma.length + hiStr.length + (hiUnit?.length ?? 0) + closeAndGap.length;
  const valFrom = from + beforeDefault;
  const valTo = valFrom + defStr.length;
  return { ...knob(name, taper, [loStr, loUnit], [hiStr, hiUnit], [defStr, defUnit]), valFrom, valTo, tokEnd: valTo + (defUnit?.length ?? 0) };
}

// A knob from its numbers as they are written, each `[digits, unit]`.
function knob(name, taper, [loStr, loUnit], [hiStr, hiUnit], [defStr, defUnit]) {
  const unit = defUnit || "";
  const siScale = UNIT_SI[unit] ?? 1;
  const loSI = parseFloat(loStr) * (UNIT_SI[loUnit ?? ""] ?? siScale);
  const hiSI = parseFloat(hiStr) * (UNIT_SI[hiUnit ?? ""] ?? siScale);
  const lo = Math.min(loSI, hiSI);
  const hi = Math.max(loSI, hiSI);
  const taperLog = taper === "log" && lo > 0;

  // The decimals written, and those of the bounds, so that no turn rounds past one.
  const places = (s) => (/e/i.test(s) ? 0 : s.split(".")[1]?.length ?? 0);
  const bound = (s, u) => ((u ?? "") === unit ? places(`${parseFloat(s)}`) : 0);
  const written = Math.max(places(defStr), bound(loStr, loUnit), bound(hiStr, hiUnit));
  // Enough of them for a hundred places along the throw, or a tenth of the
  // lowest value on a log one: what a hand sets is what the text says, so a
  // literal written as `1` in (0, 4) must be able to say 1.37.
  const step = (taperLog ? lo / 10 : (hi - lo) / 100) / siScale;
  const decimals = Math.min(Math.max(written, step > 0 ? Math.ceil(-Math.log10(step) - 1e-9) : 0), 6);
  return { name, unit, siScale, value: parseFloat(defStr) * siScale, lo, hi, taperLog, decimals };
}

// value ⇄ [0,1] knob fraction, honouring a log taper (freq params).
export const paramFrac = (p) => travel(p.value, p.lo, p.hi, p.taperLog);
const paramValue = (p, f) => {
  f = Math.min(1, Math.max(0, f));
  return p.taperLog ? p.lo * Math.pow(p.hi / p.lo, f) : p.lo + f * (p.hi - p.lo);
};

// Knob `p` turned to fraction `f` of its throw: the literal to write, and the
// value it stands for (SI, for the engine). One number, so ⌘↵ moves nothing.
export function turned(p, f) {
  const text = (paramValue(p, f) / p.siScale).toFixed(p.decimals);
  return { text, value: parseFloat(text) * p.siScale };
}

// What can be written at `pos` of the text, in CodeMirror's form: a library item
// after `process x =`, and in the braces of a copy a knob that is not there yet, with
// the value it has now. Null anywhere else.
export function completions(text, pos, items) {
  const line = text.slice(text.lastIndexOf("\n", pos - 1) + 1, pos), rest = text.slice(pos);
  if (line.replace(/"[^"]*"?/g, "").includes("//")) return null; // a comment
  const item = /^\s*process\s+[A-Za-z_]\w*\s*=\s*([\w.]*)$/.exec(line);
  if (item) {
    return { from: pos - item[1].length, to: pos + /^[\w.]*/.exec(rest)[0].length, validFor: /^[\w.]*$/,
      options: items.map((i) => ({ label: i.name, detail: i.about, section: i.name.split(".")[0] })) };
  }
  for (const { knobs, body, braces } of copies(text, items)) {
    if (braces === null || pos < braces || pos > braces + body.length) continue;
    const entry = /(?:^|[;\n])\s*(\w*)$/.exec(body.slice(0, pos - braces));
    if (!entry || /^\w*\s*=/.test(rest)) return null; // a value, or the name of one
    const written = new Set([...body.matchAll(/(\w+)\s*=/g)].map((k) => k[1]));
    return { from: pos - entry[1].length, to: pos + /^\w*/.exec(rest)[0].length, validFor: /^\w*$/,
      options: knobs.filter((k) => !written.has(k.name)).map((k) =>
        ({ label: k.name, detail: `${k.lo} to ${k.hi}, starts at ${k.default}`, apply: `${k.name} = ${k.default}` })) };
  }
  return null;
}

// The edit that puts library item `item` into the text, after its last process or, with
// none, at its end: `{ at, insert, name, cursor }`, `name` one that the text does not
// have and `cursor` inside the braces.
export function useItem(text, item) {
  const code = blanked(text), base = item.name.split(".").pop();
  const taken = new Set(code.match(/(?<![\w.])[A-Za-z_]\w*/g));
  let name = base;
  for (let n = 2; taken.has(name); n++) name = base + n;
  let line = `process ${name} = ${item.name} { }`;
  const inBraces = line.length - 1;
  // What takes a pattern does not compile until one is routed in: a rest is one, and strikes nothing.
  if (item.ports.some((p) => !p.includes(":"))) line += `\n"~" -> ${name}`;
  const last = [...code.matchAll(/^[ \t]*process\b/gm)].pop()?.index;
  if (last === undefined) {
    const at = text.length, before = !text || text.endsWith("\n") ? "" : "\n";
    return { at, insert: `${before}${line}\n`, name, cursor: at + before.length + inBraces };
  }
  // The statement ends with the line that closes its brackets, unless the next one goes on from it.
  let at = last;
  for (let depth = 0; at < code.length; at++) {
    if (/[({[]/.test(code[at])) depth++;
    else if (/[)}\]]/.test(code[at])) depth--;
    else if (code[at] === "\n" && depth <= 0 && !/=\s*$/.test(code.slice(last, at)) && !/^\s*(?:[{|+*<>=!]|->|\/(?!\/))/.test(text.slice(at))) break;
  }
  const before = code.slice(last, at).includes("\n") ? "\n\n" : "\n";
  return { at, insert: before + line, name, cursor: at + before.length + inBraces };
}

// A swap leaves a knob alone while its default is the one it had. So a literal
// dragged and then typed back to what the engine was built with would not move
// it: these are the knobs to set before that edit is sent. `sent` is what a
// drag last sent, by address; `knobs` the playing engine's.
export const typedBack = (params, sent, knobs) => params.filter((p) =>
  sent.has(p.address) && sent.get(p.address) !== p.value &&
  knobs.some((k) => k.address === p.address && Math.fround(k.default) === Math.fround(p.value)));
