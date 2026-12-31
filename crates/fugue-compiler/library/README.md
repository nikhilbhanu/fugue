# The built-in library

Each file is one instrument or effect that ships inside the compiler: `drums/kick.fugue` is
`drums.kick`. How to use one is in [`docs/CHEATSHEET.md`](../../../docs/CHEATSHEET.md), how it
works in [`docs/DESIGN.md`](../../../docs/DESIGN.md) §20.

**To add one:** a `//` first line that says what it is, one process called what the file is,
knobs with ranges that sound at both ends, under the names the others use (the cheat sheet
lists them), and a score that plays it. An instrument takes `level` at the strike, as `drums/snare.fugue`
does, or an accent comes late. Name it in `SOURCES`
(`crates/fugue-compiler/src/library.rs`), then run `cargo test -p fugue-compiler --test library`,
`fugue-docgen write` and `scripts/k-gates/K-Golden.sh --refresh`.

**Licence.** These files are under GPL-3.0-only, like the rest of the repository. The licence
covers the text of the instruments. It makes no claim on audio produced by running them: music made
with the library is the musician's own. What the files take from other people's work is in
[`NOTICE.md`](../../../NOTICE.md).
