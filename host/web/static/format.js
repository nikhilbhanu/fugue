// format.js — the white space that differs between a source and its formatted
// self, as editor changes. The engine's `format` returns the whole text; put
// into the editor gap by gap, it leaves the cursor, the scroll, the undo
// history and the lit steps where they were. No DOM, so Node runs it too
// (tests/sessions/page.test.mjs).

// What the formatter may change: white space, and a `;` with nothing to part.
const GAP = /[\s;]*/y;
const gapAt = (text, i) => { GAP.lastIndex = i; return GAP.exec(text)[0]; };

// `[{ from, to, insert }]`, in order, that turn `was` into `now`. Throws if
// more than gaps differ.
export function gapEdits(was, now) {
  const edits = [];
  for (let a = 0, b = 0; ; a++, b++) {
    const [x, y] = [gapAt(was, a), gapAt(now, b)];
    if (x !== y) {
      let same = 0; // a cursor at the head of an indented line stays on it
      while (same < x.length && x[same] === y[same]) same++;
      edits.push({ from: a + same, to: a + x.length, insert: y.slice(same) });
    }
    a += x.length;
    b += y.length;
    if (was[a] !== now[b]) throw new Error("the formatter changed more than white space");
    if (a === was.length) return edits;
  }
}
