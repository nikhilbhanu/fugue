# fugue

Sound and score in one language. It keeps playing while you change it.

fugue is a small language for making music with code. A `.fugue` file
describes sounds (oscillators, filters, envelopes, delays, written the way
Faust writes signal chains) and the patterns that play them (TidalCycles'
mini-notation), and wires the two together. It runs in a browser or from the
command line, and edits take effect while it plays. It is a
fun way to make sounds, riffs and the odd fugue, with a careful engine
underneath, and a language meant to be written by hand.

The point of fugue is how little it takes. The compiler and the engine together are under 17,000 lines of Rust.
They come to about 1.6 MB as WebAssembly, and the engine adds under 390 KB to a microcontroller's firmware. There
are no samples: every drum, string and amplifier is synthesised, and a small patch plays in about 300 KB of memory.
In that space it plays songs, guitar rigs and pedals, loopers and granular tape patches, in a browser, on a desktop
and on a board.

One person made it, with AI tools, on the work of many others: see [how this was made](#how-this-was-made) and the
[credits](#credits).

**Try it in the browser: [fugue.fm](https://fugue.fm).** Nothing to install.
Edit the source, press ⌘↵ (Ctrl+Enter), and the change plays without stopping
the music; Share puts the piece in a link.

## A taste

```fugue
tempo = 76bpm

process keys(note, gate, trig) voices 8 {
    cut  = param.log(300Hz, 3kHz) 900Hz |> smooth(20ms)
    tone = saw(note) |> lpf(cut, 0.5)
    out  = tone * adsr(40ms, 300ms, 0.45, 1.4s, gate, trig) * 0.12
}
process kick = drums.kick { freq = 50Hz; punch = 0.2; decay = 140ms; drive = 4; level = 0.2 }

"<Am9 Fmaj7 Cmaj9 Em7>" |> voicing -> keys
"1 ~ ~ ~ 1 ~ 1 ~" |> every(4, rev) -> kick

keys -> out
kick -> out
```

A `process` is an instrument with its own knobs (`param` lines). The quoted
strings are patterns, one bar each: the first plays four chords, one per bar,
across eight voices; the second is a kick drum that reverses every fourth bar.
The drum is from the built-in library, and the braces hold the knobs that were changed.
`|>` chains things left to right and `->` connects a pattern to an instrument.
Nothing is heard until it is sent: the last two lines send both to the
speakers.

fugue stands on a great deal of earlier work: Faust's signal algebra, TidalCycles' patterns, and decades of
published research on filters, oscillators and circuits. The [credits](#credits) name it, and they are worth
reading.

## Where it runs

One engine, the same on each of these. It has been run on:

| Where | How |
|---|---|
| macOS and Linux (x86_64) | `fugue-play`, the command-line player |
| Desktop browsers | the web demo |
| iPhone | the web demo, in Safari and in Chrome |
| Android | the web demo, in Chrome |
| Electrosmith Daisy Seed and Teensy 4 | the engine in firmware, through `fugue-c`, playing in real time |

## Quick start

You need [Rust](https://rustup.rs) (stable; `rust-toolchain.toml` pins the
channel). On Linux, the native player also needs ALSA headers
(`sudo apt-get install libasound2-dev` on Debian or Ubuntu).

```sh
git clone https://github.com/nikhilbhanu/fugue && cd fugue

# play a song through your speakers; it reloads each time you save the file
cargo run --release -p fugue-host --bin fugue-play -- examples/songs/undertow.fugue

# or write it to a WAV file
cargo run --release -p fugue-host --bin fugue-play -- examples/songs/undertow.fugue --render undertow.wav --duration 30s

# check a file without playing it (compile it and build its engine)
cargo run --release -p fugue-host --bin fugue-play -- --check examples/synths/filtered-saw.fugue
```

`fugue-play --help` lists every option, including live input from an audio
interface (`--input`), a formatter (`--fmt`), and an estimate of whether a
microcontroller could play the patch (`--fits`). [`examples/README.md`](examples/README.md) lists every
example, including guitar effects you can play through.

**The web demo** is the same engine compiled to WebAssembly:

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.121 --locked   # must match Cargo.lock
host/web/build.sh
python3 -m http.server --directory host/web/static 8765
# open http://localhost:8765
```

**Tests:**

```sh
cargo test --workspace
```

The Faust comparisons skip (and say SKIPPED) unless Faust is installed
(`brew install faust libsndfile lame` on macOS). The browser tests use Node 22
and Playwright: build and serve the demo on port 8765 as above, then
`cd tests/playground && npm install && npx playwright install && npx playwright test`.
[`CONTRIBUTING.md`](CONTRIBUTING.md) has the rest.

## How it fits together

| Crate | What it is |
|---|---|
| `fugue-kernel` | the DSP core: sample processors, feedback, delay and filter primitives |
| `fugue-stdlib` | the stages a patch calls: oscillators, filters, envelopes, delays, reverbs |
| `fugue-pattern` | TidalCycles' pattern model and the mini-notation parser |
| `fugue-tonal` | note, scale and chord names to frequencies |
| `fugue-midi` | MIDI messages to notes, knobs and pads, the same for every host |
| `fugue-compiler` | the language: parser, checker, compiler to the IR |
| `fugue-module` | the compiled form (`Module`) the engine runs, and its verifier |
| `fugue-eval` | the engine: voices, patterns, scheduling, live edits |
| `fugue-host` | `fugue-play`, the command-line player and renderer |
| `fugue-wasm` | the engine for the browser |
| `fugue-c` | the engine for C and C++ hosts, such as firmware |
| `fugue-validate` | the test harness: Faust comparison, the reference doc generator |

`fugue-host`, `fugue-wasm` and `fugue-c` are in `host/native`, `host/web` and `host/bare-metal`, the rest in `crates/`.
`host/web/` is also the web demo (static pages, no server).

## How correctness is checked

The release gates are scripts in `scripts/k-gates/`; the comparison with TidalCycles is part of `cargo test --workspace`:

- **Against Faust.** 37 of the 42 stages, and all sixteen functions that ship as
  fugue text (`mod`, `round`, `latch`, `up` and so on), are rendered next to a reference
  written in [Faust](https://faust.grame.fr/) and compared: at least 100 dB
  signal-to-noise in general, 120 dB for filters declared linear and
  time-invariant. The other 5 have no Faust equivalent and their own tests
  instead: the string `karplus`, `tape`, `pulse`, `noise_pink` and
  `adsr`. Where fugue and Faust differ on purpose, or a stage
  measures below its tier, [`docs/DIVERGENCES.md`](docs/DIVERGENCES.md) says
  why.
- **Against TidalCycles.** The pattern engine's events are compared exactly
  (rational time, no tolerance) with traces generated from
  [TidalCycles](https://tidalcycles.org/) 1.9.5 and committed to the repo.
- **Browser and native agree, bit for bit.** The WebAssembly engine renders
  the same samples as the native one in the 22 renders the gate makes:
  three songs, the four drums with their knobs moving, all thirteen
  guitar rigs and two guitar examples with a fixed test signal as the guitar,
  two tape patches and `examples/synths/filtered-saw.fugue`. Every `sin`, `exp`, `tanh` and
  the rest are the same short formulas on every platform (with the pure-Rust
  `libm` behind them), not each platform's own library, which is what makes this exact. For the
  same reason the render hashes, recorded on an Apple-silicon Mac, also match
  an Intel (x86_64) build; Linux has not been checked yet.
- **Real-time safety.** The audio callback is run under
  [RealtimeSanitizer](https://clang.llvm.org/docs/RealtimeSanitizer.html),
  which fails on any allocation, lock or system call.
- **No silent changes.** Rendering a file twice gives the same bytes, and the render of every example
  and library item is hashed; a change in sound
  must update the hash and say why in [`docs/CHANGELOG.md`](docs/CHANGELOG.md).

## What you can rely on

Nothing yet. Fugue is pre-alpha: the language, the library and how a built-in
instrument sounds can change from one commit to the next, and an older file may
stop compiling. [`docs/CHANGELOG.md`](docs/CHANGELOG.md) says what changed.

## Known limitations

- **Latency in the browser** depends on the browser and the device. The native
  player with `--device` and `--buffer` is the low-latency path.
- **Phones:** the web demo has a phone layout. Its tests run in phone-sized
  browser emulation; on real phones it has been played by hand, on one iPhone and one Android phone.
- **`c4` is middle C,** as in scientific pitch. TidalCycles calls
  it `c5`, so a Tidal pattern's note names sound an octave higher here.
- **Fugue runs at 48 kHz only.** An audio device that cannot is refused, with the
  rates it offers. Most browsers convert for the device themselves; one that will
  not is told so on the page.
- **A big song takes a moment to start in the browser when another is playing.**
  The audio thread builds its engine in small parts between blocks of sound, and
  what was playing goes on until it is ready.
- **Unusual audio devices:** the native player's handling of 16-bit and mono
  devices, and of a device unplugged mid-run, is covered by unit tests but has
  not been tried on that hardware.

## Documentation

- [`docs/CHEATSHEET.md`](docs/CHEATSHEET.md): the language reference. Its
  tables are generated from the compiler, so they match what compiles.
- [`docs/SPEC.md`](docs/SPEC.md): the language's shape, and what is
  deliberately not in it.
- [`docs/DESIGN.md`](docs/DESIGN.md): how patterns, voices, live edits and
  banks work inside.
- [`docs/DIVERGENCES.md`](docs/DIVERGENCES.md): where fugue differs from Faust
  and Tidal, and why.
- [`docs/CHANGELOG.md`](docs/CHANGELOG.md): what changed in each release.

## How this was made

fugue is a hobby project by one person. It began as my curiosity for DSP, synthesis and music theory, and for how
much of them one tiny language could hold: the few essentials that do most of the work, kept compact, fast and
light.

I designed the language: its words, how terse it is, what goes in and what stays out. Much of the code was written
and reviewed with AI coding tools, under my direction.

The drums hold no recording. Most of their presets were found by machine: an optimiser turns the knobs of a
synthesised drum, renders it, and compares the result with a recording until the two are close. The rest were set
by hand.

The language is meant to be written by hand, for the joy of typing a line and hearing it make a sound, and an AI
assistant is a good way to learn it. I am still learning it myself.

Every source I chose to follow is named in the [credits](#credits) below, the licence is the GPL so that what is
built here stays open in turn, and the results are measured against the originals and not taken on trust.

## Credits

Most of what is good here was worked out by others first. fugue puts two ideas side by side that other people
spent years building: Faust's way of writing signal processing as algebra, and TidalCycles' way of writing rhythm
as patterns in time. Its filters, oscillators, reverbs and amplifier models follow published papers, books and
circuit analyses, each named below with its authors.

That work was done by people, most of it long before there were AI tools to help anyone write code, much of it
unpaid, and all of it given away. If fugue is useful to you, go to the sources: learn Faust, play with Tidal and
Strudel, read the papers.

- **The two languages:** [Faust](https://faust.grame.fr/) (GRAME), whose signal algebra shaped the language and
  whose libraries several stages are checked against and in places written from, and
  [TidalCycles](https://tidalcycles.org/) (Alex McLean and contributors), whose patterns, scale names and chord
  names it follows.
- **The tradition:** the live coding of [SuperCollider](https://supercollider.github.io/) and
  [Strudel](https://strudel.cc/).
- **The papers and books:** the filters, oscillators, strings and reverbs follow V. Zavalishin, A. Simper,
  V. Välimäki, A. Huovilainen, F. Esqueda, S. Bilbao, K. Karplus, A. Strong, J.-P. Thiran, J. Stautner,
  M. Puckette, J.-M. Jot, J. O. Smith, Geraint Luff and others.
- **The circuit analysts:** the guitar rigs and pedals were written from circuits that R. G. Keen, Rob Robinette,
  Richard Kuehnel, Kit Rae, ElectroSmash, Aion FX and others took apart and published, and the tone stacks from
  [Guitarix](https://github.com/brummer10/guitarix)'s.
- **The recordings' makers:** the drums were tuned against recordings that Karoryfer Samples, Versilian Studios
  and others gave away.

[`CREDITS.md`](CREDITS.md) is the full roll, and [`NOTICE.md`](NOTICE.md) the formal record: what is derived from
where, and under which licence.

### The name

There is an earlier Fugue. Roger Dannenberg, with Christopher Lee Fraley and Peter Velikonja, described a language of that name in 1989
and 1991, which put sound synthesis and musical scores in one language and became Nyquist. I learned of it after
this project was named and well under way. The two share a name and an idea and nothing else; theirs came first by
thirty-five years. Please check out [Nyquist](https://www.cs.cmu.edu/~music/nyquist/).

- R. B. Dannenberg and C. L. Fraley, "Fugue: Composition and Sound Synthesis with Lazy Evaluation and
  Behavioral Abstraction", International Computer Music Conference, 1989, pp. 76-79.
- R. B. Dannenberg, C. L. Fraley and P. Velikonja, "Fugue: A Functional Language for Sound
  Synthesis", *Computer* 24(7), July 1991, pp. 36-41.

## Licence

[GPL-3.0-only](LICENSE): version 3 of the GNU General Public License, and no later one.

What you make with fugue is yours. A patch you write, and the sound it makes, belong to you, and you may release
them under any terms you like. That holds when your patch calls the library's instruments and rigs by name.
[`NOTICE.md`](NOTICE.md#what-you-may-do-with-fugue) says the rest, on copying the library's text and shipping the
engine.
