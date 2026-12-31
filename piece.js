// piece.js — when a compile starts the piece at its beginning: after one edit has
// replaced everything in the editor (a paste over a select-all, say), or with
// another file in it. Any other edit, however large, goes on from where the music
// is. No DOM, so Node runs it too (tests/sessions/page.test.mjs).

// Whether a transaction deletes the whole old document, from 0 to its length,
// whatever it puts there. An empty document has nothing to replace.
export function replacesAll({ changes }) {
  let all = false;
  changes.iterChanges((from, to) => { all ||= from === 0 && to === changes.length && to > 0; });
  return all;
}

// A start at the beginning that is owed until an engine has been loaded for it, so
// that it outlasts later edits and a text that does not compile.
export class FromTop {
  #asked = 0;
  #sent = 0; // as `#asked` was when a text was last sent to be loaded
  #done = 0;
  get owed() { return this.#asked > this.#done; }
  ask() { this.#asked++; }
  send() { this.#sent = this.#asked; }
  loaded() { this.#done = this.#sent; }
}
