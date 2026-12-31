// reel.js — the first screen: a few pieces, each with its text and a few numbers to
// change, then "Now you.". It is shown on a first visit, over the Playground, and
// plays through it (`playground` in main.js), so closing it changes no sound.

const ON = true; // false: no first screen, and no way to it

import { playground as page, ready } from "./main.js";

// `file` is one of patches/ (build.sh). `show` picks the lines on screen, each the first that holds the words,
// with its block; without it, all are. Each of `flips` is on the first line that holds `line`, once: `was` turns into `now`, and
// `says` is what it is. Where the file has another value than `was`, that is `file`, and the piece starts with `was`.
const PIECES = [
  {
    file: "endless-stair.fugue",
    name: "Endless stair", about: "a tone that climbs forever.", credit: "After Roger Shepard.",
    flips: [
      { line: "turn = phasor(", was: "0.025Hz", now: "0.1Hz", says: "how fast it climbs" },
      { line: "fx.hall {", file: "0.5", was: "0.8", now: "0", says: "how much hall" },
    ],
  },
  {
    file: "endless-accelerando.fugue",
    name: "Endless accelerando", about: "a beat that speeds up forever.", credit: "After Jean-Claude Risset.",
    flips: [
      { line: "kick  = sin(", was: "330", now: "660", says: "the kick's pitch" },
      { line: "kick  = sin(", was: "9", now: "30", says: "how long the kick rings" },
      { line: "snare = noise(", was: "28", now: "8", says: "how long the snare rings" },
    ],
  },
  {
    file: "undertow.fugue",
    name: "Undertow", about: "a downtempo jazz vamp in B flat minor.", credit: "By Nikhil Bhanu.",
    show: ["// undertow.fugue", "tempo  =", "process bass(", "-> kick", "-> snare", "-> lead.cut"],
    flips: [
      { line: "tempo  =", was: "106bpm", now: "132bpm", says: "the tempo" },
      { line: "param.log(60Hz, 800Hz) 249Hz", was: "249Hz", now: "700Hz", says: "the bass filter: higher is brighter" },
      { line: "-> kick", was: '"<1 [1 1]> ~ ~ 1 ~ ~ 1 ~"', now: '"1 ~ 1 ~ 1 ~ 1 ~"', says: "the kick's rhythm" },
      // The score holds the lead's knob, so its default would change nothing. The sweep adds up to 1 kHz each way: the knob ends at 6.
      { line: "-> lead.cut", was: "1200Hz", now: "5000Hz", says: "the lead's filter: higher is brighter" },
    ],
  },
];
// Each opens a song of the Playground's list. `only` is where it is shown, if not everywhere (reel.css).
const CHOICES = [
  { name: "Plug in a guitar", about: "Through an audio interface.", song: "play-along.fugue", only: "desk" },
  { name: "Use your voice", about: "A microphone and headphones.", song: "sing.fugue", only: "phone" },
  { name: "Play the keys", about: "Plug in a MIDI keyboard.", song: "stillwater.fugue", only: "desk" },
];
const params = new URLSearchParams(location.search);
const SECONDS = Number(params.get("reel-seconds")) || 20; // how long a piece plays: the address may say, for the tests
const SEEN = "fugue.reel"; // in localStorage, once the first screen has been closed

const $ = (sel, el = document) => el.querySelector(sel);
const root = $("#reel");
const NOW = () => pieces.length; // the last spine

let pieces = null;    // those whose text could be fetched, with it as `text`
let shown = false;
let view = 0;         // the open spine
let piece = -1;       // the piece that the Playground has
let playing = false;
let stopped = true;   // the next Play begins afresh
let turned = new Set(); // those of its flips that are at `now`
let touched = null;   // the last of them that was turned: the slab says what it is, until the piece changes
let since = 0;        // when its time on screen began to count
let ownTab = null;    // the tab opened for it, which goes when the next piece comes

/* ── Texts ─────────────────────────────────────────────────────────── */

const lineAt = (text, words) => {
  const i = text.indexOf(words);
  return i < 0 ? -1 : text.lastIndexOf("\n", i) + 1;
};

// Where the number is in `text`, or null where it is not there exactly once.
function numberAt(text, { line, was, file = was }) {
  const from = lineAt(text, line);
  if (from < 0) return null;
  const whole = new RegExp(`(?<![\\w.])${file.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?![\\w.])`, "g");
  const found = [...text.slice(from, text.indexOf("\n", from)).matchAll(whole)];
  return found.length === 1 ? from + found[0].index : null;
}

async function fetchPieces() {
  const got = await Promise.all(PIECES.map(async (p) => {
    try {
      const r = await fetch(`./patches/${p.file}`);
      if (!r.ok) return null;
      const text = await r.text();
      const flips = p.flips.map((f) => ({ ...f, at: numberAt(text, f) })).filter((f) => f.at !== null);
      return { ...p, text, flips: flips.sort((a, b) => a.at - b.at) };
    } catch { return null; }
  }));
  return got.filter(Boolean);
}

// The text with the numbers of `on` turned, and where each number is in it.
function textOf(p, on = new Set()) {
  let text = "", from = 0;
  const numbers = p.flips.map((flip) => {
    text += p.text.slice(from, flip.at);
    from = flip.at + (flip.file ?? flip.was).length;
    const at = text.length, value = on.has(flip) ? flip.now : flip.was;
    text += value;
    return { flip, at, value };
  });
  return { text: text + p.text.slice(from), numbers };
}

// The lines to show as [offset, line], with null where some are left out.
function linesOf(p, text) {
  let at = 0;
  const all = text.trimEnd().split("\n").map((line) => { const l = [at, line]; at += line.length + 1; return l; });
  if (!p.show) return all;
  const keep = new Set();
  for (const words of p.show) {
    let i = all.findIndex(([, line]) => line.includes(words));
    if (i < 0) continue;
    keep.add(i);
    if (all[i][1].endsWith("{")) while (++i < all.length) { keep.add(i); if (all[i][1] === "}") break; }
  }
  const out = [];
  all.forEach((l, i) => { if (keep.has(i)) out.push(l); else if (out.at(-1) !== null) out.push(null); });
  return out;
}

const make = (tag, cls, ...inside) => {
  const el = document.createElement(tag);
  if (cls) el.className = cls;
  el.append(...inside);
  return el;
};
const button = (cls, act, ...inside) => {
  const b = make("button", cls, ...inside);
  b.type = "button";
  b.addEventListener("click", act);
  return b;
};

const HINT = "Change this while it plays.";

// `line`, which is at `from` in the text. Each step of a pattern has its place there as `data-at`, by which it is lit.
function wordsOf(line, from) {
  return [...line.matchAll(/\/\/.*|"[^"]*"|\b(?:process|feedback|voices)\b|(?:(?!\/\/|"|\b(?:process|feedback|voices)\b).)+/g)].map(({ 0: part, index }) => {
    if (part.startsWith("//")) return make("span", "c", part);
    if (/^(?:process|feedback|voices)$/.test(part)) return make("b", "", part);
    if (part[0] !== '"') return part;
    const s = make("span", "s");
    for (const w of part.matchAll(/[^\s"<>[\]~]+|[\s"<>[\]~]+/g)) {
      if (/[\s"<>[\]~]/.test(w[0])) { s.append(w[0]); continue; }
      const step = make("span", "", w[0]);
      step.dataset.at = from + index + w.index;
      s.append(step);
    }
    return s;
  });
}

// Piece `p` into the box `code`. With `live` its numbers are buttons, and the hint is under the
// first that has a line to itself: a line with two is broken on a phone, with the first not at its foot.
function paint(code, p, on, live) {
  const { text, numbers } = textOf(p, on);
  let hinted = false;
  code.replaceChildren();
  for (const l of linesOf(p, text)) {
    if (!l) { code.append(make("div", "l", "…")); continue; }
    const [from, line] = l, div = make("div", line.trimStart().startsWith("//") ? "l cm" : "l");
    code.append(div);
    const here = live ? numbers.filter(({ at }) => at >= from && at < from + line.length) : [];
    if (here.length > 1) div.classList.add("two");
    let col = 0;
    for (const { flip, at, value } of here) {
      const n = button("n", () => turn(flip), ...wordsOf(value, at));
      n.setAttribute("aria-label", `${value}, ${flip.says}. ${HINT}`);
      n.dataset.flip = p.flips.indexOf(flip);
      div.append(...wordsOf(line.slice(col, at - from), from + col), n);
      col = at - from + value.length;
    }
    div.append(...wordsOf(line.slice(col), from + col));
    if (here.length !== 1 || hinted) continue;
    hinted = true;
    // What it says is in the number's own name too.
    const [{ flip, at }] = here, hint = make("div", "hint", make("span", "", on.has(flip) ? make("s", "", flip.was) : HINT));
    hint.setAttribute("aria-hidden", "true");
    hint.style.setProperty("--col", at - from);
    code.append(hint);
  }
}

const buttonOf = (flip) => $(`.fr.open .n[data-flip="${pieces[piece].flips.indexOf(flip)}"]`, root);

// Scroll to the first line from which the hint and the number over it are in view. Once a number is touched
// it is that one, and nothing moves where it is in view already.
function reveal() {
  const code = $(".fr.open .code", root), mine = touched && buttonOf(touched), shows = code && (mine || $(".hint", code));
  if (!code) return;
  const { top, bottom } = code.getBoundingClientRect(), at = shows?.getBoundingClientRect();
  if (mine && at.top > top - 1 && at.bottom < bottom + 1) return;
  code.scrollTop = 0;
  if (!shows) return;
  const over = shows.getBoundingClientRect().bottom - bottom;
  if (over < 1) return;
  code.scrollTop = [...code.children].map((l) => l.getBoundingClientRect().top - top).find((y) => y > over - 1);
}

/* ── The screen ────────────────────────────────────────────────────── */

const TRIANGLE = '<svg viewBox="0 0 10 10" aria-hidden="true"><path d="M1 0 10 5 1 10z" fill="currentColor"/></svg>';
const SPECTRUM = '<svg viewBox="0 0 1000 100" preserveAspectRatio="none" aria-hidden="true"><path/></svg>';

function build() {
  const head = make("div", "hd");
  head.innerHTML = '<span class="mark">fugue<i></i><small>fm</small></span>' +
    "<p><b>Sound and score in one language.</b><span>It keeps playing while you change it.</span></p>";
  const strip = make("div", "strip");
  const frame = (label, spine, open, ...slab) => {
    const code = make("div", "code"), hor = make("div", "hor");
    code.tabIndex = 0;
    code.setAttribute("role", "region");
    code.setAttribute("aria-label", label);
    hor.innerHTML = SPECTRUM;
    strip.append(make("div", "fr", button("shut", open, spine), make("div", "in", code, hor, make("div", "slab", ...slab))));
  };
  pieces.forEach((p, i) => {
    const go = button("go", () => play(i), "Play");
    go.insertAdjacentHTML("afterbegin", TRIANGLE);
    const caption = (cls, about) => make("p", cls, make("b", "", p.name), make("span", "", ` — ${about}`), make("em", "", p.credit));
    frame(`The patch of ${p.name}`, make("span", "spine", make("b", "", p.name), make("span", "", ` — ${p.about} `), make("em", "", p.credit)),
      () => play(i), go, make("div", "low", make("div", "caps", caption("about", p.about), caption("says", "")), button("out", stop, "Stop")));
  });
  const trio = make("div", "trio", ...CHOICES.map(({ name, about, song, only }) =>
    button(only ? `pick ${only}` : "pick", () => { close(); page.openSong(song); }, name, make("small", "", about))));
  frame("The patch", make("span", "spine", make("b", "", "Now you.")), nowYou,
    make("div", "end", make("h2", "", "Now you."), make("h3", "", "Play an instrument"), trio, button("pick alt", close, "Open the playground")));
  const say = make("p", "say");
  say.setAttribute("aria-live", "polite");
  strip.addEventListener("transitionend", (e) => { if (e.propertyName === "flex-basis") reveal(); }); // the stage has its size only now
  root.replaceChildren(head, strip, say);
}

function render() {
  const had = root.contains(document.activeElement) && document.activeElement !== root ? document.activeElement : null;
  const number = had?.dataset.flip;
  root.classList.toggle("playing", playing);
  const frames = [...root.querySelectorAll(".fr")];
  frames.forEach((f, i) => f.classList.toggle("open", i === view));
  const now = view === NOW(), i = now ? Math.max(piece, 0) : view, mine = i === piece;
  paint($(".code", frames[view]), pieces[i], mine ? turned : new Set(), playing && !now);
  reveal();
  const says = playing && !now && mine && touched?.says, low = $(".low", frames[view]);
  low?.classList.toggle("touched", !!says);
  if (says) $(".says span", low).textContent = ` — ${says}`;
  const say = now ? "Now you." : says ? `${says}.` : playing ? `${pieces[i].name} — ${pieces[i].about} ${pieces[i].credit}` : "";
  if ($(".say", root).textContent !== say) $(".say", root).textContent = say;
  // What had the focus may be gone or in a closed spine.
  if (!had || had.isConnected && had.getClientRects().length) return;
  const door = now && [...root.querySelectorAll(".fr.open .pick")].find((b) => b.offsetParent); // the first that this screen shows
  ((number && $(`.fr.open .n[data-flip="${number}"]`, root)) || door || $(playing ? ".fr.open .out" : ".fr.open .go", root))?.focus({ preventScroll: true });
}

/* ── What it does ──────────────────────────────────────────────────── */

// The numbers back to where the piece starts, before another comes.
function putBack() {
  if (turned.size) page.change(textOf(pieces[piece], turned).numbers.filter(({ flip }) => turned.has(flip))
    .map(({ flip, at, value }) => ({ from: at, to: at + value.length, insert: flip.was })));
  turned.clear();
  touched = null;
}

// From a click, which lets the sound begin; or when the piece before has had its time.
function play(i) {
  if (i !== piece || stopped) {
    putBack();
    const before = ownTab, tab = page.open(pieces[i].file, textOf(pieces[i]).text);
    if (tab || i !== piece) {
      ownTab = tab;
      if (before) page.close(before);
    }
  }
  piece = view = i;
  playing = true;
  stopped = false;
  since = 0;
  page.play();
  render();
}

function stop() {
  page.stop();
  playing = false;
  stopped = true;
  view = 0;
  render();
}

function nowYou() {
  view = NOW();
  render();
}

// One number to its other value or back, in the text and in the sound. The others stay as they are.
function turn(flip) {
  const other = () => {
    const { at, value } = textOf(pieces[piece], turned).numbers.find((n) => n.flip === flip);
    page.change({ from: at, to: at + value.length, insert: turned.has(flip) ? flip.was : flip.now });
    if (!turned.delete(flip)) turned.add(flip);
    return page.swap();
  };
  if (!other()) other(); // it does not compile: as it was
  touched = flip;
  since = 0;
  render();
  buttonOf(flip)?.closest(".l").classList.add("flash");
}

// A piece with a number turned is the visitor's to listen to: nothing moves on.
function tick() {
  if (!playing || turned.size || view !== piece || !page.sounding) return;
  since ||= performance.now();
  if (performance.now() - since < SECONDS * 1000) return;
  if (piece + 1 < pieces.length) play(piece + 1);
  else nowYou();
}

page.watch((state) => {
  if (!shown || stopped) return;
  // The page has something to tell, which it says itself.
  if (state === "muted" || (state === "error" && !page.sounding)) { close(); return; }
  // The system took the audio, or gave it back.
  if (playing ? state === "paused" : state === "running") {
    playing = !playing;
    if (!playing && view !== NOW()) view = piece;
    render();
  }
});

/* ── The spectrum, standing on the slab ────────────────────────────── */

const POINTS = 240, FLOOR = -96; // dB
const heights = new Float32Array(POINTS);
let bins = null, drawnAt = 0;

// How high the sound is at each point of a logarithmic axis from 20 Hz to 20 kHz, 0 to 1, as the
// Playground's own figure has it: 3 dB an octave added, averaged over 200 ms.
function hear(dt) {
  const ear = page.sounding ? page.analyser : null, ease = 1 - Math.exp(-dt / 200);
  if (ear) {
    if (bins?.length !== ear.frequencyBinCount) bins = new Float32Array(ear.frequencyBinCount);
    ear.getFloatFrequencyData(bins);
  }
  for (let i = 0; i < POINTS; i++) {
    let v = 0;
    if (ear) {
      const hz = 20 * 1000 ** (i / (POINTS - 1)), bin = Math.min(hz / (ear.context.sampleRate / ear.fftSize), bins.length - 2);
      const k = Math.floor(bin), db = bins[k] + (bins[k + 1] - bins[k]) * (bin - k);
      if (Number.isFinite(db)) v = Math.min(1, Math.max(0, 1 - (db + 3 * Math.log2(hz / 20)) / FLOOR));
    }
    heights[i] += (v - heights[i]) * ease;
  }
}

function draw(now) {
  if (!shown) return;
  requestAnimationFrame(draw);
  hear(Math.min(100, now - drawnAt));
  drawnAt = now;
  let d = "M0 101";
  for (let i = 0; i < POINTS; i++) d += `L${(i * 1000 / (POINTS - 1)).toFixed(1)} ${(100 - heights[i] * 92).toFixed(1)}`;
  const open = $(".fr.open", root);
  $(".hor path", open)?.setAttribute("d", `${d}L1000 101Z`);
  const lit = new Set(playing && view === piece ? page.lit.split("|").map((r) => r.split(":")[0]) : []);
  for (const step of open?.querySelectorAll("[data-at]") ?? []) step.classList.toggle("lit", lit.has(step.dataset.at));
}

/* ── Opening and closing ───────────────────────────────────────────── */

// The Playground is there under the reel, for nobody to reach.
const behind = [...document.body.children].filter((el) => el !== root && el.id !== "boot-splash" && el.tagName !== "SCRIPT");

function keys(e) {
  if (e.key === "Escape") { e.stopPropagation(); e.preventDefault(); close(); }
  // The Playground's own keys: hot-swap and format.
  else if ((e.key === "Enter" && (e.metaKey || e.ctrlKey)) || (e.code === "KeyF" && e.shiftKey && e.altKey)) e.stopPropagation();
}

let ticking = 0;
async function open() {
  if (shown) return;
  shown = true;
  page.stop(); // what the Playground plays
  view = 0;
  piece = -1;
  playing = false;
  turned.clear();
  touched = null;
  stopped = true;
  ownTab = null;
  heights.fill(0);
  for (const el of behind) el.inert = true;
  root.hidden = false;
  root.focus();
  addEventListener("keydown", keys, true);
  if (!pieces?.length) pieces = await fetchPieces();
  await ready;
  if (!shown) return;
  if (!pieces.length) { hide(); return; }
  build();
  render();
  ticking = setInterval(tick, 100);
  requestAnimationFrame(draw);
}

function hide() {
  shown = false;
  clearInterval(ticking);
  removeEventListener("keydown", keys, true);
  root.hidden = true;
  for (const el of behind) el.inert = false;
  $("#play").focus();
}

// By any way out. What plays plays on, with its text in the editor as it was left.
function close() {
  if (!shown) return;
  hide();
  try { localStorage.setItem(SEEN, "1"); } catch {}
}

// A first visit, by an address that asks for nothing else. Where nothing can be kept it would be
// a first visit each time, so there it is none.
function firstVisit() {
  if (location.hash.length > 1 || ["modal", "theme", "accent"].some((p) => params.has(p))) return false;
  try {
    if (localStorage.getItem(SEEN) !== null) return false;
    localStorage.setItem(`${SEEN}.try`, "1");
    localStorage.removeItem(`${SEEN}.try`);
    return true;
  } catch { return false; }
}

if (ON) {
  const again = $("#about-reel");
  again.hidden = false;
  again.addEventListener("click", () => { $("#about-close").click(); open(); });
  addEventListener("hashchange", () => { if (location.hash.length > 1) close(); }); // a share link
  addEventListener("resize", () => { if (shown && pieces?.length && root.children.length) reveal(); });
  if (firstVisit()) open();
}
