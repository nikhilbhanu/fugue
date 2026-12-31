# Design notes

> How the language's pieces fit together and why they were built this way: the
> pattern algebra, the routing between patterns and the signal graph, polyphony,
> live editing, banks and stereo ports. [`SPEC.md`](./SPEC.md) describes the
> language; [`CHEATSHEET.md`](./CHEATSHEET.md) is the reference. Code
> comments cite the section numbers here, so they are never renumbered: a
> section whose subject is told in one of those two, or was retired, keeps its number and one line.

---

## 0. Thesis — "Faust with patterns"

Take two notations that already work, Faust-style signal pipelines and Tidal's
cyclic patterns, and join them with something neither has on its own: a
**persistent signal graph** that patterns drive. Neither notation is
reinvented. The new part, and the risky part, is the seam between them (§3).

### 0.1 Patterns are pure, the graph is not

A pattern is a pure function from a span of rational time to events: querying
cycle 5 gives the same answer whether or not cycles 0 to 4 were queried, and
transforms compose like functions. The signal graph is the opposite: a state
machine (oscillator phase, filter memory, delay lines) stepped one sample at a
time. The seam (§3) is where the pure pattern world becomes inputs to that
machine.

---

## 1. The surface

Two operators, `|>` to compose and `->` to route, in a process body, a quote and the score: [`SPEC.md`](./SPEC.md#1-what-fugue-is).
There is no third: Tidal's `#` is not here, because chaining is `|>` and control-merge is `->` into a dotted param.

### 1.1 Grammar: a process, its ports and its output, a line of the score

[`CHEATSHEET.md`](./CHEATSHEET.md#process--ports-params-feedback-poly) has the whole of it: event ports (`note`, `gate`, `trig`, `vel`), audio ports
(`name: audio`, `name: (audio, audio)`), and [routes](./CHEATSHEET.md#score--routing).

### 1.2 Inside the quotes: first-order mini-notation only

[`CHEATSHEET.md`](./CHEATSHEET.md#patterns--mini-notation-inside-quotes) lists it. Nothing higher-order lives in a quote: no function names, no `#` chains.

### 1.3 Outside the quotes: transforms are host functions

[`CHEATSHEET.md`](./CHEATSHEET.md#pattern-transforms-piped-with--outside-the-quote) lists them. Application uses parentheses, like a stage call, so
stages and transforms read alike and error spans point at the call.

A name for a pattern, and a function of one, are written in by `names.rs` before the lowerer sees either: a pattern has no
memory, so a name is its text. One of the file's own functions given to a transform, `every(4, answer(1))`, is
worked out on a name for its input, which the lowerer binds to the copy that `every` makes. A Euclid, `a(3,8,2)`, is written
out as its steps by `euclid.rs`, before the quote is parsed, so neither the `Module` nor the engine knows of one.

### 1.4 Why transforms are outside the quotes

1. **Higher-order arguments are the tell.** `every(4, rev)` passes a function;
   `n("0 <4 3>")` passes a pattern. A notation that needs those is an
   expression language, so it belongs in the host grammar.
2. **Error spans belong to the host parser.** Inside an opaque string an error
   points at "bad pattern"; outside it points at the byte.
3. **`#` does not earn its keep** once chaining is `|>` and control-merge is
   `->`.
4. **It is less parser.** First-order mini-notation is a small fraction of a
   pattern language inside a string.

### 1.5 If transforms ever move back inside the quotes

Three conditions, all of them: the editor highlights and reports errors inside
quotes at the byte; function values are real in the grammar
(`every 4 (off 0.25 (chunk 4 rev))` works on day one); and `#` means control-merge
only, never chaining.

---

## 2. The core algebra

The pattern engine (`crates/fugue-pattern`) follows Tidal's model: an event has
a **whole** (its full extent) and a **part** (the piece inside the query span),
and time is **rational** (`Cycle { num, den }`), so a third of a cycle is
exact. Beside them it has a **hold**, the share of its whole that a note sounds for: 1, until `legato` sets another.
The two are apart so that a note may run on past its step while every re-timing still works on steps. A query takes a `State` (the span) and returns events; there is no
random-number state threaded through it (§4).

### 2.1 The query

`query(State) -> events`, with an allocation-free `query_into` that appends to
a caller's buffer (§13, *Consumption*).

### 2.2 The primitives

`pure` / `silence`; `cat` (one child per cycle) / `fastcat` / `timecat`
(sequencing); `stack` (parallel); `fast` / `slow` / `late` (time); `rev`;
`degrade_by`; `when` (apply on chosen cycles); `within` / `inside`; `chunk`;
`swing_by`; `legato` (how long a note is held). The tonal transforms map values and leave the timing alone: `scale` and `octave` map numbers to pitches in Hz,
`voicing` expands a chord into its tones, `n(i)` picks chord tones by index, with the index's rhythm
(Tidal's `appLeft`: structure from the left).

### 2.3 What was left out

Tidal's other two applicatives (structure from the right, or from both) and
its four joins (inner, outer, squeeze, reset) were built and then removed: no
surface form reaches them, because transform arguments are constants rather
than patterns (`fast(2)`, not `fast "<1 2>"`).

### 2.4 Derived transforms

The compiler builds each surface transform from the primitives
(`crates/fugue-compiler/src/lower.rs`); the Tidal oracle (§5) checks the result against
Tidal's own implementation.

| Transform | Built as |
|---|---|
| `palindrome` | `cat [p, rev p]` |
| `every n f` | `when (cycle mod n == 0) f p` |
| `off t f` | `stack [p, f (late t p)]` |
| `iter n` | `cat [late (-i/n) p \| i <- 0..n]` |
| `chunk n f` | the `i`-th of `n` slots transformed on cycle `i mod n` |
| `swing_by x n` | `inside n (within (0.5, 1) (late x)) p` |
| `swing n` | `swing_by (1/3) n` |
| `degrade` | `degrade_by 0.5` |

---

## 3. The seam (patterns and the persistent graph)

### 3.1 Bare and dotted targets

- **`"…" -> bass`** drives the process's event ports. Each onset sets `note`
  from the event's value, fires `trig`, and holds `gate` high for the event's
  **whole** span (`legato` sets how much of it), so a release starts when the note's true extent ends. A
  persistent voice holds for the note's real duration, which Tidal, having no
  persistent voice, cannot express.
- **`"…" -> bass.cut`** steps a knob (§3.2). No voice is triggered.

You can tell what a line does without leaving it: bare drives, dotted
modulates.

### 3.2 A value pattern into a knob: sample and hold at onset

At each event's onset the knob jumps to the event's value and holds until the
next onset; a rest holds the last value. A note written for the same instant
strikes with the new value in place: both land on one sample (§13 P3). A value outside the knob's range is a
compile error when it is written out (a lone number, or an atom no tonal
transform maps); otherwise the knob ignores it as it plays, since a signal's
value is not known until then. A `param.step` knob stands on whole numbers: one
place in the engine (`admit`) rounds what a signal, a hand or a carried value
gives it, and a written number between two is a compile error. A knob takes one route: with two, neither line
would say where it stands, so the second is a compile error. Smooth the knob (`|> smooth(t)`) to soften the steps.

### 3.3 Patterns and signals stay apart

A **pattern** is discrete events in rational time. A **signal** is a DSP
expression evaluated every sample (`sine(0.2Hz)`, `800Hz + lfo * 400Hz`, a
process's output). They meet only at the score, in one direction: a pattern
drives a voice or steps a knob, a signal modulates a knob or feeds an audio
port. Audio never becomes a pattern; an amplitude follower is a stage
(`env_follow`) inside a process.

### 3.4 Polyphony — a bounded pool, deterministic stealing

A voice is a copy of the process graph. `voices N` (default 1, at most 64)
allocates N copies when the song loads; nothing is allocated on the audio
thread.

- **With no pattern:** one copy sounds all the time, as a process without `voices` does (§13, decision 1).
- **On an onset:** take a free copy, set its note, open its gate.
- **When the note ends:** close the gate; the copy is free again after its
  release. That is judged on what the process puts out, before the score's mask,
  gain and pan: a mask that closes for a moment does not cut a tail, and a pan
  does not change which copy a note takes.
- **Stealing:** with none free, take the oldest released copy, else the oldest
  playing one. Allocation is a pure function of the event stream (lowest free
  index first, ties broken by onset then index), so the same patch renders the
  same audio every time.
- **Chords:** several notes in the same span are several onsets, so a chord
  routed to a pooled process plays its tones on several copies.

### 3.5 Stereo at the routing edge

The pattern engine knows nothing about channels. Width lives in the graph and
at the send: nothing is heard until a line sends it to `out`, and a process that
reaches `out` by no road, its own send or through others, is not stepped, nor is a signal that turns one of its knobs. The compiler
works that out and marks the process `unheard` in the module; the engine reads the mark, and steps every process of a
module that carries none. Its patterns are still read, so that a knob is on
its step when an edit sends the process. The mixer does not come into it: what is muted is stepped. An engine that
takes over in a hot swap also steps what the old one did, so a send taken out and put back finds the
sound where it has got to; an engine that starts cold steps only what is heard. A process's `out` is one lane (at full level on both sides) or two,
`voice |> pan(p) -> out` places a one-lane voice with equal power, so `pan(0)` is the
middle and 3 dB down, as it is in a body, and balances a two-lane one. Sources into `out`
sum channel by channel. To spread a pattern and a changed copy of it, give them to
two processes and pan each.

**Each send carries its own gain, mask and pan** (`Carry` in the module), into `out` and
into a port alike (§17), and a process has one send into each place. A mask is a gain that
is there on the sample its event falls on, and goes to it in the 2 ms before (`MASK_RAMP`): a step up from
0 has its full gain on its own sample, and a step down to 0 has none on its own.

- **Why it ends on the step.** A gain that jumps clicks on a sound that is held: a sine of 440 Hz reads −7 dBc over 2 kHz, and
  −65 with the ramp; one of 880 Hz −6 and −57 (`the_ramp_takes_the_click_off_a_mask` in `fugue-eval`'s
  `tests/live_events.rs`: the loudest thing over 2 kHz against the tone's peak, at the worst of 16 phases). A ramp that starts on the step takes the attack off a drum struck as the mask opens, and lets
  through the attack of one struck as it shuts, a tick on every muted hit. One that ends there does neither, to the bit.
  The curve is `x³(10 − 15x + 6x²)`, level at both ends, and 2 ms long.
- **What it costs.** What sounds in the 2 ms before a mask opens is let in, as much as 0.77 ms of it at full level, and the
  last 2 ms before it shuts fade. A hit that comes less than 2 ms early on its step is heard in part.
- **How the engine knows.** A pattern is a function of time, so a mask is asked for the pass and the 2 ms after it, in the
  one query it always had. A gain is then a function of the sample alone (`mask_gains`): nothing is kept from pass
  to pass, a draw (`1?`) is known ahead like any step, and the host's block size does not show.
- **Steps closer than the ramp** (under 2 ms, a thousandth of a bar at 120 bpm): their ramps add up. The gain lies between
  those of the steps and never moves faster than one ramp from the lowest to the highest does, but it need not reach a step that is over so soon.
- **The first sample of a piece** has its step's gain at once: nothing sounds before it.
- **An edit.** The engine that takes over works out the same gains from the same sample, so an edit elsewhere is
  not heard in a mask, on the way to a step too. An edit *of* a mask that changes its gain at that moment is there with the swap, as an
  edit of the send's gain is: the browser takes the click out of any cut, and `fugue-play` cuts.

**Where a mask is a gain, and where a pattern is not one.** A mask is applied in two places, both to sound: on a
process's send into `out` (`pass`), and on a send into a port, of a process or of `live` (`gather_inputs`). Notes, strikes, `.trig` and knobs
are patterns with lines of their own and pass through neither, so a note struck is whole or it is not there. Nor does a mask reach a voice's
notes: the voice plays on behind it, and what frees a slot is judged ahead of it (§3.4). A fade that is meant to be heard is a knob.

---

## 4. Randomness that survives edits

`?`, `degrade` and `degrade_by` keep or drop each event by a hash
(splitmix64) of the event's rational onset and the atom's place among the atoms
of its quote, rests counted (`combinators::hash_time_site`). There is no
random-number state: the draw for cycle 3 depends only on cycle 3, and neither
editing another line of the file nor spacing out the quote moves this atom, so
its draws do not change. Adding or taking away an atom before it does. The rate of drops matches Tidal; which
events drop differs (`DIVERGENCES.md`).

**A noise is named by its written seed and its voice's number in the pool:** the
same two always give the same stream. `noise(seed)` and `noise_pink(seed)` take the
seed from the source as a literal. Voice 0, and so a mono process, plays the seed
as written, the stream Faust has for it; each other voice plays one derived from
the two (`voice_seed` in `fugue-eval`), so a chord of noisy voices adds up as
separate sources do. Two calls with one seed in one voice are one noise, in the
copies of a `par` too: number them, `par(i, 8, noise(i + 1))`. `noise(0)` is silence.
The noise that strikes `karplus` has no written seed; it is each voice's own by the same rule
(`tests/sessions/voice-noise.session`), and in voice 0 what a mono process has.

---

## 5. The K-Pattern oracle

The pattern engine is checked against TidalCycles the way the stages are
checked against Faust, but exactly: events are rational, so the test compares
`[whole, part, value]` lists for equality, with no tolerance. The reference
traces were generated once from a real TidalCycles 1.9.5 build
(`crates/fugue-pattern/oracle/tidal/`) and committed
(`crates/fugue-pattern/tests/goldens/pattern_tidal.txt`), so the test needs no
Haskell. Mini-notation strings are parsed by both fugue and Tidal's own parser.
Any intended difference is a row in `DIVERGENCES.md`.

---

## 6. Reference track — `slipstream.fugue`

[`examples/songs/slipstream.fugue`](../examples/songs/slipstream.fugue) is the piece the routing was designed against. It has each
idiom of the seam: one chord quote voiced on a pool, as a bass and as a lead (`voicing`, `n`); a sidechain into an audio port; one LFO on two
filters; a mask on each send, which is how an arrangement is written; several voices into one reverb.

---

## 7. Where things live

| Subsystem | Home |
|---|---|
| Mini-notation parser and pattern algebra | `crates/fugue-pattern` |
| Notes, scales and chords | `crates/fugue-tonal` (12-EDO; Tidal's scale and chord names) |
| Parser, checker, lowering to `Module` | `crates/fugue-compiler` |
| The `Module` value and its verifier | `crates/fugue-module` |
| Scheduler, voice pools, hot swap | `crates/fugue-eval` (`arrangement.rs`, `poly.rs`, `swap.rs`) |
| Stages | `crates/fugue-stdlib`, on primitives in `crates/fugue-kernel` |
| The C interface | `host/bare-metal` |

A compile error is a message and a byte span, rendered with line, column and a
caret by one function shared by the native player and the browser
(`fugue_compiler::render_diagnostics`).

---

## 8. How a pattern reaches the engine

The compiler lowers each quote and its transforms to a `PatternExpr` tree in
the `Module` (step 1); the engine builds a `Pattern` from that tree when the
song loads (`fugue-eval/src/pattern_build.rs`, step 2); each block, the
scheduler queries it into a preallocated buffer and turns the events into
sample positions (§13, step 3). The smallest patch that exercises the whole
path:

```fugue
process blip(gate) { out = sine(330Hz) * ar(2ms, 180ms, gate) }
"1 ~ 1 ~" |> every(4, rev) -> blip -> out
```

---

## 9. What the gates check here

Five named gates hold a release: K-Oracle (the stages against Faust), K-RT (nothing on the audio thread waits or allocates), K-WASM-Parity (the
browser's engine and the native one give the same bits), K-Golden (every example and library item renders the bytes on record, which
also holds voice stealing (§3.4) and random drops (§4) to the source alone) and K-LOC (a cap on the engine's lines). Their scripts are in `scripts/k-gates/`. The patterns have an oracle
of their own (§5), and the pitch of a note is pinned by hand-derived tests in `fugue-tonal`.

---

## 10. Prerequisites

Retired: this section recorded the cleanup done before the surface was built.

---

## Hot-swap DSP state migration

When an edit swaps in a new engine, state moves from the old engine to the new
one instead of starting from zero.

**Identity.** A line is known by its process and its name. A stage is known by its number
among its own kind along the line, counted from the source, so what is put after it, or
before it but of another kind, does not touch it. What stands in a stage's brackets, on the
other side of an operator or in one lane of a bank is a line of its own, known by what it belongs to.

In `v`'s `out = saw(note) |> lpf(800Hz + sine(2Hz) * 300Hz, 0.7) |> lpf(2kHz, 0.7)` the filters are the
first and the second `lpf` of `v.out`, and the sine is the first in the first one's cutoff.
So adding to the end of a line keeps all of it, a stage put in the middle or taken out
leaves both sides as they were, and only what an edit adds starts fresh
(`tests/sessions/swap-chain.session` has a case for each).

- **Along the line** go `|>`, the first argument of a call (`f(x, a)` is `x |> f(a)`) and the left side of
  an operator, or its right when the left is a number, so `0.5 * x` keeps `x`. A first argument that has
  a unit is a setting: the pitch in `sine(110Hz)` is in the brackets, or a vibrato added to it would be the first `sine`.
- **A lane** of `(l, r)` or `par` is a line of its own, and so is each part of a `sum(par(…))`. A stage on a bank is
  numbered once and has its lanes by place.
- **A function's call** is numbered along the line as a stage is: `x |> echo(bar / 8)` in `v.out` is `v.out.echo#1`, and its
  lines are named under it (`v.out.echo#1.y`). What is piped in stays on the caller's line. So an edit to one function
  leaves what another holds (`tests/sessions/swap-function.session`).
- **A feedback wire** is a line as any other, and its one sample is its own. Every voice of a pool has the same plan.
- **Not part of it:** numbers, knobs, the place in the file, layout and comments. A fixed delay's length is
  (`@4800`), so a re-timed one gets a fresh buffer.

The process's name is in it in a file with one process as in any other, so a process plays on when another is
added beside it (`tests/sessions/swap-add-process.session`). `GraphBuilder::nth` in the lowerer makes
the names, `Node::identity` is the first 8 bytes of their hash, and the verifier refuses two alike in one file.

| Choice | Alternative |
|---|---|
| Counted from the source | A path from the output, which every stage added at the end changed for all before it |
| Counted by kind | Counted by place: a stage in the middle would rename all behind it |
| A name given by the compiler | The longest run of stages in common, found at the swap: it has to guess between two alike, and the browser would search on the audio thread |
| The brackets go with their stage | The brackets go by the stage's place: an LFO in them would outlive a change from `lpf` to `hpf`, and restart when a stage is put in front |

**Plan, then apply.** `plan_migration` matches the old and new engines voice by
voice (by name) and node by node, off the audio thread in `fugue-play` (in the
browser it runs between two blocks: see In the browser, below); it also checks that the
built state matches (same stage, same delay length, same noise seed), so
editing `noise(42)` to `noise(7)` takes effect. `apply_migration` runs on the
audio thread and only swaps memory (`mem::swap`) and copies values: no
allocation, lock or drop there (`migration_apply_steps_under_rtsan_clean` in
`host/native/tests/rtsan_smoke.rs`). What carries: node state, each voice pool's
slots (held notes keep sounding, with their positions recomputed at the new
tempo, §13 P4), the score's modulation signals, knob values, the transport and
the mixer.

**Buffers.** A delay's buffer is as long as its time can get: the constant, or the
top of the knob's `param.lin(lo, hi)`, carried through the arithmetic between them
(`bounds` in `fugue-eval`); a time that nothing bounds has the most the stage holds.
`fdn8`'s lines go by the top of its `room_size` in the same way.
So an edit to the constant or the range changes the buffer. A longer one takes over
what the old one held. When the new one is shorter the old one stays, since a `bar`
glides down to its new length from the old.

**Patterns.** They are queried by time, so nothing of them carries but the time:
the new pattern is read from the block after the swap, and is heard at its next
step, in the same cycle. A note already struck keeps its length, and a step the
edit puts behind the playhead waits for the next cycle
(`tests/sessions/swap-pattern.session`).

**Knobs.** A knob a route drives goes on from where its smoother was. One that no
route drives, before or after, keeps its value while its declared default is the
one it had, and takes the new default when that was edited. The defaults are
compared, not the value with the default, so a hand's 41 does not survive an edit
from 25 to 60. The plan holds the pairs, so every host has the same rule.

**The cut.** If every node carried and nothing was added or removed, the new
engine takes over at a block boundary with a one-block declicker. Otherwise the
browser crossfades old into new over one block, which masks a node that starts
fresh. The native player always cuts. A different file is not a swap: it starts
a fresh engine and fades the old one out.

**Tempo.** `bar` is a node (`Op::Bar`) that holds its length now and closes in on
the one its `tempo` gives, 63% in 200 ms (`BAR_GLIDE` in `fugue-eval`). Its state is
that length, so the glide needs no rule of its own here: the new engine's node takes
over the old one's place and goes on from it, to the bit, then stands on the new
length. A fresh engine starts there. The score's clock does not glide: it keeps its
place in the bar and runs at the new tempo from the swap, so an echo on `bar` is
behind the beat for about a second (`tests/sessions/tempo-bar.session`). Nor does the
rate of a `phasor` that is made of numbers and `bar` alone: the compiler has worked it
out, so `phasor(1 / bar)` goes on from its phase at the new rate from the swap, and stays
on the bar lines. The source means "the length of the current bar", so a tempo that
moves by itself would give this node its target and change no patch.

**What starts fresh.** Whatever the edit gives another name:

- all of a line that gets another name, or moves into or out of one, and all of a process that does;
- the last of a kind when one more of that kind comes in before it: the numbers move up, so the new `lpf` takes
  over the first one's sound. An LFO in the old one's brackets is now in the second's, and starts again;
- what is in a stage's brackets when that stage is replaced, and the other side of an operator that changes
  between `+ -`, `* /` and the comparisons;
- a line that anything but a number is put in front of (`env * x`, `y + x`, `lerp(y, x, 0.3)`), and both sides when they change places;
- a line that becomes one of a pair (`x` to `(x, y)`), and a stage that goes from one lane to several.

When stages only change places every node carries, so the swap is a cut and not a crossfade.

**In the browser** an engine has to be made on the audio thread: it lives in the memory of the worklet's
wasm instance, which no other thread can write to. (Shared wasm memory needs two response headers that a
plain file host does not send, and nightly Rust.) What needs no engine is done elsewhere, and
the rest in parts:

- **The page's thread** has an instance of its own. `prepare` in `fugue-wasm` compiles the source there, runs every
  check, cuts the module into its processes' graphs, works out how each is wired and what the engine
  will take. A source that does not compile goes no further. The rest goes to the worklet as bytes.
- **The worklet** makes the engine of the bytes, one part after each block it has rendered. The build is an
  `async fn` that waits for nothing: it gives way after so many nodes or so much cleared buffer (`PART` in
  `fugue_eval`'s `pace.rs`), and a poll does the next part. What plays goes on until the last one.
- **The plan** is made when the engine is whole, in one go. The build has put each graph's nodes in the order
  of their identities, so it is one walk along two lists, and only nodes that hold something are moved.
- **The engine that went out** is dropped in parts too, one engine of a pool at a time.

The songs of the web demo are built in 10 to 26 blocks, 27 to 70 ms. A file at the limit of nodes takes 0.7 s. What is sent while an
engine is being built (a knob, a mute, a key) is done on the playing one and again on the new one before it
is heard. Of edits that come faster than they are built, those not begun are passed over. While nothing plays, or the page
is paused, there is no block to be late for, and all of it is done at once.

Beside builds and drops, this is allocated on the audio thread there:

- **The tap's post**, 62.5 times a second: one object, filled anew each time, of which the browser makes a copy to send. While
  controllers turn knobs, a list of them goes with it. (Memory shared with the page would need no copy, and the two headers.)
- **What JavaScript makes by itself**, mostly boxed numbers: with the posts about 30 KB a second, in pieces of a few bytes
  that V8 clears away now and then (`undertow` in Chromium 148, by its heap profiler). What runs each block counts its
  loops by index: a `for..of` makes objects as it goes.
- **Names**, copied into wasm memory between blocks: a knob's for each message that sets one, and the armed process's when it
  is armed and when an edit is built. The block of a swap has its number.

**One edit that replaces the whole document** (select all and paste) is no hot swap: the next build that succeeds is a load,
as of another file, and starts at the beginning, even if the text is the same and even if more was typed before it built
(`piece.js`). Any other edit, however large, is a swap and goes on from where the music is.

`tests/sessions/edit_cost.mjs` measures all this. The block of a crossfade renders two engines, so a patch that takes
more than half a block to play is late at that block whatever the build costs.

---

## 11. Deliberate exclusions

[`SPEC.md`](./SPEC.md#9-what-is-not-here) has the list.

---

## 12. Open questions

Things only playing answers:

1. **A stolen voice.** When stealing cuts a note mid-release, is the cut
   audible? (§3.4)
2. **Steps or glides.** A knob stepped by a pattern holds (§3.2). On a slow
   knob a player may expect a glide; the answer is the knob's smoother, not a
   second sampling rule.
3. **Long pipe chains.** Whether `"…" |> every(4, off(0, rev)) |> off(1/16, fast(2))`
   stays readable in a dense piece.

---

## 13. The Wire Schedule

**Thesis.** A voice's event wires (`note`, `gate`, `trig`) are derived
from one **Schedule**: per voice, per block, a sample-indexed list of note
spans `(onset_n, off_n, note_hz)` plus a list of trig onsets, built once at the
start of the block from both event sources (the pattern query and live keys)
and read the same way everywhere.

**Principles.**

- **P1 — One event truth.** Patterns and live keys both produce spans into the
  same Schedule. Override and MIDI-only modes are a mask on the Schedule in one
  place. A key-down is a span; a panic closes spans.
- **P2 — Wires are derivations.** `gate` is span containment at sample `n`;
  `trig` is membership in the trig-onset list (span onsets by default; a
  `-> v.trig` route supplies its own, so re-strikes under a held note survive);
  `note` latches at the span's onset. One function derives them, so no host can
  derive a wire its own way.
- **P3 — No rationals in the frame loop.** Cycle-to-sample conversion happens
  once, at the start of the block: spans, knob steps and mask values all become
  `(sample, value)` pairs. The loop over the block compares integers. One function
  does it (`poly::sample_at`, rounding down), so **what is written for one instant
  lands on one sample**: a note's pitch and gate, its end, a trig, a knob's step and
  a mask's step, which its ramp ends on (§3). A route is written ahead of the voice's own wires on that sample,
  so whatever the strike reads is the step it belongs to. A signal has no instants:
  its value on a sample is its own on that sample
  (`tests/sessions/one-instant.session`).
  A knob with `smooth` keeps to this where it can. If the voice struck was silent, a
  step on the sample of the strike is there at once. If it still sounds, the step
  glides as declared (99 % of the way after the `t` of `smooth(t)`; a knob and a wire
  share the one smoother, `fugue_kernel::smooth`), since a level that jumps under a sound is a click.
  Silent is what frees a slot of a pool (§3.4):
  the gate shut and nothing over −80 dB out of the voice for 50 ms, or nothing played on it
  yet. So of notes that touch or overlap in one voice only the first starts
  from silence. A process with no `gate`, a drum, cannot tell that it is held, so for it
  the 50 ms count during its step too. A voice silent only because its level is at 0
  counts as silent, whatever its envelope is doing. Each voice has smoothers of
  its own, and a strike on one leaves the others gliding.
- **P4 — Carry musical truth; sample positions are caches.** A slot's
  cycle-space `(onset, off)` is the record; `onset_n` and `off_n` are recomputed
  under the new tempo when a pool is carried across a hot swap. A span that
  began in the past never fires `trig`, which covers carried slots and a live
  key returning alike.
- **P5 — Event wires are not knobs.** `note`, `gate` and `trig` are not params;
  one entry point decides between a bare drive and a `.note` route at build,
  and a collision is a compile error at the route. A signal into `.note` holds the
  wire on every sample, so with a pattern's notes under it that is a collision too.
  `vel`, how hard a strike is, is the wire with a second source. A line into it is found as a knob's is (steps
  sampled and held, a signal computed on every sample), and goes no further than the voice. Each strike copies what is
  there into its own slot's engine, where `note` is latched, or the strength of the key that struck.
  A slot holds it until its next strike, over an edit too. The compiler gives it the range 0 to 1 and refuses what is
  written outside; a key's and a signal's are clamped. A chord's notes share an onset, so they share a `vel`: of two steps at one
  instant the first wins, as for a knob. One each would need a rule for which note is which.

- **P6 — A block is walked in runs.** An engine computes each node for up to 32
  samples before the next node's turn, and a run ends before any sample
  something is scheduled on: a strike, the sample after it (`trig` lasts one),
  a gate's close, the earliest sample a silent slot can be back in
  the pool. Knob steps, signal routes and masks are written into the run, each on its
  own sample. None of it is audible: the arithmetic is the same at every length.
- **P7 — A loop goes a run at a time if every way round it takes that long.** In
  `feedback y = in + delay(y, 10ms) * 0.5` nothing computed now can be heard for 480
  samples, so that delay is read first, the rest of the loop is computed for the
  whole run, and the delay is written when the run ends. A loop with a way round of less than 32
  samples (0.67 ms) goes a sample at a time, as `y = in + y * 0.5` has to. What
  counts is the least a delay can ever be, over the range of its knobs and, if it reads `bar`,
  at any tempo, since an edit glides from the old one. So a turn of
  a knob never changes what a patch costs, and a knob that goes down to zero
  costs a sample at a time wherever it stands. Only `delay` and `@N`
  count, and a `delay` only if its time is made of constants, knobs with a
  range, `bar`, oscillators and arithmetic on them. All the rest is taken as no delay
  (`tape`, `delay_fb` and `flanger` pass some of their input straight on). A loop inside a
  longer one is judged by itself. `fugue-eval/src/block_loops.rs` renders every patch both
  ways and asks for the same bits.

**Decisions.**

1. **Mono is a pool of one.** There is no separate mono path. A pool of one, and a pool of any size
   whose process no pattern plays (none goes to it, its `note` or its `trig`), has an **idle voice**:
   slot 0 is stepped from the first sample with its gate shut and no strike. That is a drone, an effect, or a mono
   voice between two notes. The next strike takes the idle voice over, pattern's or key's, so nothing is added to the drone; a
   second key held with the first takes another voice. When its note has rung out the voice is idle again. One that sounded while it was
   idle has nothing to ring out to and is idle again as its gate shuts. Of the other voices of a pool, one whose body sounds with its gate shut is
   not free again until it is stolen, with a pattern or without. An edit that gives a pool its pattern ends the idle voice,
   and one that takes the pattern out starts it, at the pitch the slot last had. Each strike takes
   the slot, its end included, so the note before it ends there however long it had left, and
   does not come back. The gate stays high across notes that touch or overlap,
   and glide and filter state carry from note to note.
2. **Live keys: the most recent K held keys** (K = pool size). Mono gets
   last-note priority with return; poly returns a released key to a slot.
   Returned spans began in the past, so they fire no `trig`. A key is its channel and its number. It is
   down or up on a sample of its own (§24): a pass ends there, as it does at `Host::block`.
3. **`-> voice.trig` on `voices N` with N above 1 is a compile error.** Slide
   is a one-voice idea.
4. **A strike fires on an event that is not zero**, so a `0` in a drum's drive or
   a `.trig` route is no strike, and any number but 1 is refused. It is the number
   0 in a value position (knob route, mask, scale degree, chord-tone index), and in
   a melody, where a number is a frequency, it is refused: a rest there is `~`. `f`
   and `false` are not rests: `f` is the note F.
5. **One query per block** feeds all three wires.

**Consumption (`query_into`).** The audio-thread query appends events to a
caller's buffer, and transforms rewrite that buffer in place; no intermediate
pattern is built while audio runs. A per-pattern **event bound**, computed when
the song loads from the pattern and the longest query (`Host::block` at the
song's tempo, and never over a cycle, and the 2 ms that a mask is read ahead), sizes every buffer, so a query does not allocate; a pattern whose
bound is over 65,536 steps a block is refused then (`MAX_EVENTS` in `fugue-eval`). The buffers between
voices are as long as the block the host says it will ask for (`Host::block`); a
longer block is played in passes of that many, with the same bits. The rtsan
smoke test drives the block prologue, live keys and MIDI from inside
the audio callback.

---

## 14. Banks — width-N signals

**Thesis.** A **bank** is a width-N signal: N ordinary scalar wires travelling
together under one name. Banks are surface sugar: the checker infers a width
for every expression and the lowerer expands a width-N value into N scalar
nodes. `fugue_module::Module`, the kernel, the engine and the browser build never
see a bank, only the list that a signal picks from. **Mono is a bank of one, stereo a bank of two.** The motivating
patch, a Signalsmith-style reverb (an 8-wide diffuser into an 8-line Hadamard
feedback network), is about 15 lines this way instead of about 90 written lane
by lane.

**Widths.**

| form | width |
|---|---|
| number / param / pattern port / feedback scalar | 1 |
| `(e1, …, eN)` — bank construction | N |
| `[c1, …, cN]` — constant vector, as an operand | N |
| `fan(N)` output | N |
| `mix(M)` output | rows(M) |
| `pan` / `binaural` output | 2 |
| any other stage | the width of its widest signal argument |

**One composition rule: lane-wise lift with broadcast of width 1.** Binary ops
and stage calls apply lane by lane. Operands unify to the widest width W; a
width-1 operand broadcasts; two different widths above 1 are an error at the
expression. A stage applied at width W is built W times, once per lane. A
constant vector zips per lane: `bank * [1,-1,…]`, and `x |> delay([7ms,3ms,…])`
is one delay per element.

**Lanes interact only here:**

- **`mix(M)`** — `bank |> mix(M)`: the input width must equal cols(M) exactly
  (no broadcast into a mixing matrix); the output is rows(M) wide.
- **`M[k]`** — a row of the matrix, for a constant `k`: the list of its numbers,
  wherever a list may stand. `sum(xs * M[k])` is one output of `mix(M)`.
- **`fan(N)`** — widen a one-wide signal to N references to the same node, at
  no cost.
- **`sum(x)`** — add the lanes. Any other downmix is a matrix.
- **`xs[i]`** — one item, whose place a signal may give (Indexing, below).

**Constant data.** `[7ms, 3ms, 12ms]` is a constant vector (a per-lane stage
argument, an operand, or a binding indexed at compile time, `coefs[i]`).
`[[1,0,…],[0,1,…]]` is a constant matrix, named at the top level
(`W = [[…],[…]]`) or written in place, like `hadamard(8)`. **Brackets are data, parentheses are
signals.**

**Feedback banks.** Feedback wires may be banks. Width inference over a
`feedback { }` block is a fixpoint: every wire starts with an unknown width;
each right-hand side adds constraints (`y |> mix(H8)` forces `y` to 8); this
repeats until stable, unknowns default to 1, and a conflict is an error at the
expression. The unit of a wire is found in the same rounds: it starts as a plain
number, which gives way to the unit it is added to. A single-wire block equals `feedback name = value`. A `let` line in
the block is an ordinary binding with no memory, checked in line order. Each
lane of a feedback wire is one `Op::Mem`.

**Indexing and `out`.** `bank[k]` with a literal `k` takes one lane at compile
time. A signal `k` is an `Op::Pick` a lane, with the items on its ports, or, when every
item is a constant, with their numbers in the node: a table, which the engines of a
pool share with the module and no hot swap carries. `limits::TABLE` is the most it holds. A
list of lists goes through the lowerer as its lanes one after another. `out` is one or
two wide.

**Checking and lowering.** Width is checked beside units, as a separate
attribute rather than a new type. Lowering gives nodes inside a width-N lift a
`[ch{i}]` suffix, lanes in order `0..N-1`; a one-wide path has no suffix, so a
patch with no banks lowers to the same nodes it always did.

**Acceptance.** The bank form and a hand-written lane-by-lane form of this
reverb render bit-identical audio (`crates/fugue-eval/tests/bank_parity.rs`):

```fugue
H8 = hadamard(8)
W  = [[1, 0, 1, 0, 1, 0, 1, 0],
      [0, 1, 0, 1, 0, 1, 0, 1]]

process main(in: audio) {
    g    = 0.85
    damp = 5kHz

    s1 = in |> fan(8) |> delay([7ms, 3ms, 12ms, 5ms, 14ms, 2ms, 10ms, 6ms]) |> mix(H8)
    s2 = (s1 |> delay([23ms, 13ms, 29ms, 17ms, 11ms, 26ms, 15ms, 21ms]))
            * [1, -1, 1, 1, -1, 1, -1, 1]
        |> mix(H8)
    s3 = (s2 |> delay([42ms, 55ms, 29ms, 49ms, 33ms, 59ms, 38ms, 51ms]))
            * [-1, 1, 1, -1, 1, -1, 1, 1]
        |> mix(H8)
    s4 = (s3 |> delay([78ms, 61ms, 104ms, 88ms, 69ms, 96ms, 58ms, 110ms]))
            * [1, 1, -1, 1, -1, 1, 1, -1]
        |> mix(H8)

    feedback {
        y = delay(s4 + lpf(y |> mix(H8), damp, 0.5) * g,
                  [120ms, 128ms, 139ms, 149ms, 158ms, 172ms, 184ms, 198ms])
    }

    out = (y |> mix(W)) * 0.25
}

live -> main -> out
```

**Not built.** Multichannel `out` above two, layouts and panning laws beyond
`pan`/`binaural`, bank-valued knobs.

---

## 15. The tape

`in |> tape(rec, len, pos, speed, trig)` is a record-and-replay loop of up to
2,097,152 samples (43.7 s; its buffer is as long as `len` can get), one record head
and one play head per lane (`crates/fugue-stdlib/src/tape.rs`; its module doc is the reference). `rec`
crossfades new audio over old (1 replaces, 0 freezes and leaves the tape
bit-identical), the play head moves at a signed `speed` and jumps to `pos` on a
`trig`, and the position is kept in `f64` and read with a four-point cubic. The
tape holds only what is played into it while the piece runs: nothing is loaded
or saved, so it is outside the refusal of stored samples. `examples/live/slicer.fugue`,
`examples/live/band-samples-you.fugue` and `examples/effects/grains.fugue` are built on it.

**`scan(rec, len, pos)` has no play head** (`crates/fugue-stdlib/src/scan.rs`): `pos` is how far behind the
record head to read, wraps at `len`, and may move every sample. It reads the ring as `delay` does, so with
`rec` at 1 it is `delay` to the last bit, up to the 1.365 s that `delay` holds. With `rec` at 0 nothing is
written and the head stands. Where `pos` wraps and where `rec` starts or stops, what was read goes on at the speed it had
and fades out under the new place for 168 samples. For that to have something to read past a head that stands, the
stage records 336 samples more there, which a new recording also fades in over. A jump of `pos` inside `len` is not
faded: a grain has a window of its own. While it records, a `pos` that falls is blended across the head: `pos + len`
comes in over as far as `pos` falls in 240 samples (480 at most, which is why a buffer holds 816 samples past `len`), and after the
crossing `pos - len` goes out the same way, in place of the wrap's fade. `len` is a constant, `bar` or arithmetic on the two, at most 4 s at the tempo of the file (a longer one does not
compile), so its memory is known when the engine is built; an edit of the tempo glides it as `bar` does.

**Not built:** a shared tape read by several play heads in other processes, and
Tidal's slicers (`chop`, `striate`, `slice`, `splice`, `bite`, `loopAt`) aimed
at it.

---

## 16. Nested `process` instantiation

A process body cannot call another process of the file: processes meet in the score ([`SPEC.md`](./SPEC.md#6-processes-and-the-score)), and what
bodies share is a [function](./SPEC.md#3-names-and-functions).

**Unfed ports.** Every audio port of a voice that reaches `out`, by its own send
or through others, must be fed: a send names it (`src -> v.port`, or `src -> v`
for port #0), and `live -> v.port` counts. Otherwise the file does not compile,
and the message names the process and the port: an unfed port reads silence, and
a body that divides by it renders NaN from the first sample. In a process that
is not heard an unfed port is allowed: it reads silence if an edit left the process playing.

---

## 17. Stereo input ports and the checked output type

**Thesis.** An audio port is one lane or two. `name: (audio, audio)` is the
spelling the output type already uses, so a wider port needs no new syntax.
Inside the body the port is a width-2 bank (§14): `in[0]` and `in[1]` are its
sides and every stage lifts over it. A port declared `audio` is one lane.
Nothing wider than two is built; `(audio, audio, audio)` on a port is a compile
error.

```fugue
process keys(note, gate, trig) voices 4 {
    out = (saw(note) |> lpf(1.5kHz, 0.7)) * adsr(10ms, 200ms, 0.5, 300ms, gate, trig) * 0.1
        |> pan(-0.4)
}
process kick = drums.kick { freq = 55Hz; body = 0.7; decay = 108ms }

process master(in: (audio, audio)) -> (audio, audio) {
    x   = max(abs(in[0]), abs(in[1]))  // one detector from both sides
    out = in * comp_gain(x, -12dB, 4, 5ms, 120ms)
}

"<Am9 Fmaj7>" |> voicing -> keys
"1 ~ 1 ~"                -> kick

keys   -> master  // a stereo voice keeps its sides
kick   -> master  // a mono voice feeds both
master -> out
```

**What arrives.** Sources into one port sum (§3.5), side by side.

| Source | into `audio` | into `(audio, audio)` |
|---|---|---|
| mono voice | the lane, at unity | both sides, at unity |
| stereo voice | the average of its sides (×0.5) | left to left, right to right |
| the host's live input (one channel) | the lane | both sides |

A mono source into a wide port is at unity on each side because that is how
the output places a mono voice; a wide bus fed only mono voices is the same mix
it would be at `out`.

**One detector from both sides.** A stage applied to a two-wide signal is built
once per lane, so `in * comp_gain(in, …)` on a wide port is two detectors and
the image moves when one side is louder. `comp_gain` returns a gain and listens
to the key it is given, so keying it with `max(abs(in[0]), abs(in[1]))` gives
one gain, broadcast over both sides.

**The output type is checked.** `-> audio` or `-> (audio, audio)` must equal
the width `out` infers to, or the process does not compile; the message names
both widths. An unannotated process is not checked. A process with no `out` is
a compile error.

**Lowering and identity.** A one-wide port is one `Op::Input` named
`{process}.in[{port}]`; a two-wide port is two engine lanes named
`{process}.in[{port}][ch0]` and `[ch1]`. `ExportedProcess.inputs` lists each
port's lane count. An engine keeps every declared lane, read or not.

**Hot swap.** Changing a port between `audio` and `(audio, audio)` changes the
voice's shape, so the voice starts fresh (no state carries into it); other
voices carry theirs. The native player refuses a successor with more output
channels than twice those it started with, and says to restart.

**Hosts.** A host hands the engine one input channel. Into a wide port it lands
on both sides. It is `live` in the score, and goes to every port a `live` line
names; the schedule holds that as a route source of its own (`RouteSource::Live`)
and the manifest says whether there is one. So a host never picks a port: it
hands over its block, or an empty one, and says "no audio input" when it has an
input and the file has no `live`.

**What a send into a port carries.** The voice's output, at the host's fader and at the
send's own gain, mask and pan, worked out as they are into `out`: `voice * 0.5 * "1 0" |> pan(0.3) -> bus`
sounds as that send into `out` does when `bus` passes on what it hears. `gather_inputs` reads each
mask into the one list the engine reserved for the widest pattern of the file, and works out its gains
a run at a time. A pan into a port of one lane is a compile error, for there is nothing to place the sound
between. `live` takes a gain and a mask, and no pan.

**Choices made, and the alternative not taken.**

| Choice | Alternative |
|---|---|
| A mono source feeds both sides at unity | Equal power (−3 dB a side), which makes a wide bus of mono voices 3 dB quieter than the same voices at `out` |
| A stereo source into an `audio` port averages (×0.5) | Kept so every earlier patch renders the same bytes |
| The host's one input channel feeds both sides of a wide port | Refuse a wide port on a one-channel host, or read two channels of the input file |
| A port wider than two is a parse error | Accept any width, as banks do |
| The output check is an error, with no warning tier | A warning; no file in the tree failed the check |
| A linked compressor is wiring: `comp_gain` takes a key and returns a gain | A `comp2` stage, or linking automatically when a compressor is applied two wide |
| A port-width edit starts the voice fresh on both hosts | An ordinary crossfade |
| A second send from a process into one place is a compile error | Add the two up, which doubles a level when a line is written twice |

---

## 18. The tap

Everything a page could draw is a signal it can tap, addressed by name
(`fugue-eval/src/arrangement/tap.rs`). Three calls, the same natively and in
the browser:

- **`manifest()`**, built once with the engine: every voice, knob and route
  with its address, kind and place in the source, and whether anything is sent to
  `out` (`heard`). A voice is `bass`, its knob
  `bass.cut`, its ports `bass.note` / `bass.gate` / `bass.trig` / `bass.vel`, its send to the
  master `bass.out`. A mask has the address of the place it is on the way to: `bass.out`, or the port
  `hall.in`. These are the names the
  score writes, plus the port a bare `-> bass` stands for, and the only names a
  host sets a knob by (`set_param("bass.cut", …)`). A knob the score drives says
  so (`driven`), and refuses a host's write.
- **`events(route, from, to)`**, off the audio thread: the steps a route plays
  between two samples, from the pattern and the rounding the scheduler uses.
- **`tap()`**, on the audio thread, allocation-free: the playhead, every
  level, every knob's value at the end of the last block. A peak holds and an
  RMS averages over all blocks since the last call. The manifest's `slot`s
  index it, so there is one key for all three.

A signal route has no steps, so it is one event over whatever stretch is asked
for. A point inside a voice that is not a knob has no address.

The web demo lights the source from these (`static/steps.js`): a step while it
sounds, a signal route as bright as the knob it lands on is high in its range. A knob of
a process that is not stepped (§3.5) stands still, so its route is lit and does not pulse.
**Anything that changes faster than 30 Hz is a steady glow instead**, for steps
and signals alike. A step's rate is its length. A signal's is the number of
times its value turned back, which the engine counts on every sample and the
tap gives beside the knob: 62 readings a second of a 61 Hz sine look like one
of 1 Hz.

## 19. The limiter

What plays live goes through one limiter on its way to the speakers
(`fugue-eval/src/limiter.rs`): `comp_gain` at a ratio of ∞ with a look-ahead of
1 ms and a hold of 20 ms. It turns the level down to keep the **true peak**, the highest point of the wave
the samples stand for, at or under −1 dBTP, the most that EBU R 128 permits. The audio is not oversampled, only the key.
The key is the highest of the samples and of eleven points between each two:

- Seven, evenly spaced, each worked out from the 32 samples around it. They tell the wave. A tone up
  to 20 kHz at 48 kHz can be 0.14 dB over the highest of them and no more, so the key is held at −1.17 dB.
- Four by the filter that ITU-R BS.1770-4 prints for a true-peak meter. It is short, and reads a tone up to 0.22 dB
  high. With its points in the key, a meter that follows the standard reads no more than was meant either.

Measured by that meter, no example leaves over the ceiling in its first two minutes, at its own level or 12 dB up. At their own, very few are turned
down, and those by little.
What can still go over is a sound with much between 20 and 24 kHz, where 32 samples do not tell the wave: white noise 6 dB
over the ceiling leaves at −0.05 dBTP, worked out from every sample there is, and a signal built to be the worst goes further over.
A tone cut in or out at once has some of that at the cut: a full-scale one of 19,999 Hz leaves at −0.94 dBTP where it
starts and −0.89 where it stops, 0.11 dB over the ceiling. The noise and the tone are both under −1.1 by the standard's meter. A key held 0.11 dB lower
would close the tone's, and turn every loud song down by as much. The tests in `limiter.rs` measure all of these but the examples and the worst signal.
A song whose wave stays half a dB below passes with its bits unchanged, 1 ms late.

It is a part of the host, not of the engine or the language. The page runs it as
its own worklet node after the master fader, the native player just before the
device. So it holds the sum of two engines through a crossfade, its gain does
not jump at a swap, and nothing that is compared or measured has it in: renders,
goldens, `--record`, the tap and the page's analyser. The page's WAV bounce has
it, less the delay, since the file is to be what was heard. A patch
that is too loud therefore still measures too loud, and the master's CLIP lamp
says so.

## 20. The library

An item (`drums.kick`) is a `.fugue` file in `crates/fugue-compiler/library/`, compiled into the
binary with `include_str!`. It is an ordinary patch of one process, whose first comment line is
its description and whose score plays it alone, so every item can be opened, formatted, rendered
and hashed like any other file.

**A use is written out as a process before the plan** (`crates/fugue-compiler/src/library.rs`, `expand`).
The item's process takes the user's name, a brace value takes the place of the knob's default,
and `voices N` that of the item's own. Nothing after that knows the library is there: checking,
lowering, the engine and the hosts see a process with knobs, and the engine has no code for it.

**A copy of a process of the file** (`process b = a { … }`) goes the same way, through as many copies as there
are to a body or an item (`written_out`). The score of `a` stays with `a`. The braces are put in by `plan`, those of
the original first, once the file's names are known: a value or a range may be one. A fault in the body of `a` is
told of there and not again for each copy (`told_once`), and an item that others are made from need not be played.

**No message or address points into a file the reader is not looking at.** Every token of the
item is spanned at its name on the user's line before it is parsed; a knob set in the braces is
spanned at its entry. The manifest's spans are therefore the user's, and are what an editor
writes back to. A matrix, function or constant the item binds becomes `name.M`, which cannot be written, so it
cannot clash. Ports nothing fits and calls that hit a user's process are reported about the line, or
not at all.

**Some functions ship as text** (`library/functions.txt`: `clamp`, `latch`, `up`). They join the file's own before
the plan, and a call of one is replaced by its body like any other, so what a file does not call is not in its
graph. A fault in such a body is told of at the call, once, under the function's name.

**An edit keeps the sound as for any process** (Hot-swap DSP state migration): the graph's nodes
are named by process and place, so a changed brace moves one default and every node carries. An edit to
a process reaches its copies, and each, having a name of its own, keeps its own sound
(`tests/sessions/swap-copy.session`). The exception is another item on the same line, or where a
copy's line leads. `plan_migration` drops the voice when both files make
it from an item and not the same one, or `drums.snare` would start with the hand-set `level` and
the envelope of the kick it took over from.

**`vel` is the note's, and `level` is a fader.** An accent cannot be a smoothed knob: in a voice that still sounds, a
smoother only starts towards the new value on the sample the hit lands on, so the accent would come after its hit
(§13, P3). A `level` that waits for the strike is no fader. So an instrument multiplies by `vel`, which the engine holds from the strike, and then by `level`, smoothed
over 10 ms. If something still rang at the old `vel`, the step that would make is let go over 8 ms (`rest` in each file).

| Choice | Alternative |
|---|---|
| An item needs its `process` line | `"1 ~" -> drums.kick -> out`: no braces to write a turned knob into, an address of three parts, and the same item twice would be one voice |
| Written out before the plan | A call to a stored graph: a second kind of process in every layer below |
| `fugue` source, not a Rust stage | The hand-designed drums and the acid bass were stages; as source they can be read and reshaped |
| One drum of each kind, with presets in its comment | An item for each character: seven drums with few knobs in common |

---

## 21. What a patch takes

**Memory** is known before it is taken. `fugue_eval::footprint` counts from the
module what the engine will ask the allocator for: per process the buffers of its
stages by name and its nodes, and for the whole the knobs, the score, the blocks
between voices and the working space of the build. The bounds that size the buffers
("Hot-swap DSP state migration", Buffers) are the same ones, so the count and the
engine cannot disagree on a delay. A host says what it has in `Host::memory`, and a module
that needs more is a `BuildError::Memory` that names what takes the most, before any
buffer is allocated.

**Memory that is not there is a refusal, not the end of the program**, whatever the limit says. Two
things see to it. The build asks twice whether there is room (`Host::room`): before it looks at the module, for
the verifier's lists and the graphs it cuts, and once it has counted, for the engine, an allocator's upkeep on
its small blocks and the holes that the graphs leave, less the graphs, which it holds by then. If that is refused it lets
the graphs go, which had holes among them, asks for the whole, and cuts them again. That question, with the graphs and the module
beside it, is the most a build ever has out, and `footprint::peak` is it. The usual answer (`fugue_eval::has_room`) asks the allocator for all of it in one piece and gives it
back, so everything small then has a place. (Under an operating system it asks for 16 MB first: a smaller piece, given
back, can cost the build its warm pages.) Buffers are zeroed by the build, not at their first use, which would
be on the audio thread. And whatever is as long as a graph, a pool, a buffer or a block is
allocated in a way that can fail even so (`fugue_eval::mem`, and constructors of stages that give an
`Option`), which is for memory in pieces, or taken by another thread in between.
What cannot be made so in stable Rust is an `Arc`, a `Box<dyn …>`, a map and a `String`'s copy: single
names, patterns, nodes. Another thread that takes the last bytes between the question and one of those still ends the program.
`host/native/tests/alloc_fails.rs` builds four patches in every heap that is too small, a heap ending at each
allocation, and fails each allocation of 4 KB and up by itself after both answers were yes.

The browser asks in its own way: how far a page may grow is told only by asking, and an allocation that fails
there ends the instance, and the sound with it. So `fugue-wasm` gives an engine 256 MB at most, and
asks for what the engine needs and 32 MB beside it before it builds. Up to four engines share an
instance: the one playing, one fading out, one waiting and one being built. The compiler works in the
page's instance, not in that one. A patch that does not
fit is a compile error, and what plays goes on. The compile comes before the count, so the
compiler has its own limit: 32,768 nodes in a file (`fugue_compiler::limits::NODES`).

`host/native/tests/footprint.rs` holds the count to a counting allocator on every example
and library item, and on patches with up to 32 of one thing: never under, and at most 10% or
12 KB over. Tables are the module's, not the build's; `fits` counts them beside it. The count can be made for a
32-bit machine on a 64-bit one (`Sizes::WORD_32`, which a 32-bit build checks).

A hot swap holds two engines until the old one is dropped, so it needs both. An engine for a
device that never swaps is built without `fugue-eval`'s feature `hot-swap` (on by default): it
has no `plan_migration` and no `apply_migration`, and keeps no copy of its graphs. `Sizes::hot_swap` says
which kind to count.

**Whether it fits a small machine** is what `fugue-play --fits` says (`fugue_host::fits`). The machine is described,
not named: its core and floating-point unit, its clock, its bytes of RAM and of program memory. The bytes
are counted: the peak above with the patch read into memory, the stack, the compiled patch, and an engine as large as the one that was
built for that core. The RAM is given in three: held while it plays, only while it is built, and the stack, which is
the build's with a block on top, since an interrupt may play during a build. With less it does not fit, as the build is refused. With just that,
one long buffer may still find no hole that is long enough, and the build is refused then: how much more the examples needed at most is in
the table (`checked.heap`), and up to there it is too close to say. The longest single block is said beside it (`footprint::longest_block`): where the
RAM is in pieces, one of them has to be so long. A pattern in a pattern takes a function in a function, so the
stack grows with the depth of the deepest. A stage is made on the stack too, and one with a long buffer inside does not compile (`registry::boxed`). The time is estimated, from the instructions that each stage and each part of the engine took
in an emulator (`scripts/lab/device_cost.py` makes the table and holds it against whole patches):

- A node costs so much a run of 32 samples and so much a sample. It costs more where its settings move at
  every sample, and more again on a loop that goes a sample at a time (§13, P7).
  `fugue_eval::footprint::work` says which nodes are which, after merging.
- Every voice of a pool is taken to sound. A pool that is seldom full costs less than the answer.
  A process that nothing hears (§3.5) takes memory and no time.
- `sin`, `cos` and `tan` of an angle that may be past a turn cost more than of one that may not, by the bounds of what goes in.
- An instruction is taken as 1 to 2 cycles (`fits::CYCLES`), since an emulator has no cache and no pipeline. The range is
  wider by how far the count was off, either way, over the examples where each is busiest. So
  the answer has three values: it fits, it does not, or the limit is inside the range and only the
  hardware can say.

The program memory is the engine's and the patch's, and what the host's own program takes if it is told
(`host = 95KB`). The memory, the stack and the instructions were held against an emulator, on
twelve pieces and two cores. Those figures are an emulator's. The engine has also been run on an Electrosmith Daisy Patch
(Cortex-M7, STM32H750) and on a Teensy 4.0, playing in real time; no figure here is a board's.

---

## 22. Without an operating system

The engine crates and the compiler use `core` and `alloc` only. Each has a default feature
`std`; without it the crate is `no_std`, and one thing differs: `floor`, `round` and `sqrt`
come from `libm`, since `core` has none (`fugue_kernel::math`). They are exact, so the samples
are the same. Every stage is there, and no stage holds a table, a lock or any other state that
two engines would share.

`scripts/no-std.sh` builds each crate for two targets that have no `std`, and runs the
engine's tests without the feature; the clippy lints at the head of each `lib.rs` refuse a `std::` path
where `core` or `alloc` has the same thing.

A map is a `BTreeMap`: `alloc` has no hash map, no map is read on the audio path, and
the order of a walk over one is then the same everywhere. The one platform need beyond `alloc`
is an atomic swap, for the `Arc`s that patterns and the knobs' manifest are shared by; a
Cortex-M0+ has none.

**A host in C or C++** gets the engine as a static library and a header, `host/bare-metal`
(`include/fugue.h` says what every call does, and who may make it). It holds nothing of any board.

- A knob is set by its index in `Manifest::knobs` (`ArrangementEngine::set_knob`), which looks up no name and
  allocates nothing. `set_param` finds the index of a name and does the same.
- Knobs and keys are left in atomics that the audio callback reads at the start of a block, so they may be set
  from anywhere, an interrupt too. A load counts out the calls under way and turns new ones away; the callback
  never waits, and is silent meanwhile.
- Without `std` the host gives the memory, by two functions it defines: which block goes on the chip and
  which in slower memory is its choice. `support/heap.c` is one such heap, over a fast piece and a large one (`heap_large` moves the line between them).
- A panic never crosses into C. With `std` it is caught; without, Rust cannot unwind, and the host compiles
  `support/guard.c`, a `setjmp` around each call. A load that fails so is refused, and a block that does is silence until the next load.
  The compiler still writes an unwind entry for each function on ARM, with `-C force-unwind-tables=no` too, so it is the firmware's
  linker script that drops them (`fugue.h` has the line).

`host/bare-metal/tests/abi.rs` builds the library both ways, calls it from C and holds what it plays to
`fugue-play --render`, bit for bit. The K-LOC cap is on the engine, and does not count it.

---

## 23. A compiled patch

`Module::to_bytes` and `Module::from_bytes` (`fugue_module::wire`) carry a patch from a machine with the
compiler to one with only the engine. `fugue-play --compile` writes the file, and `fugue-play` takes
one wherever it takes a source: it looks at the first bytes, not at the name.

The bytes are a magic number, a format number, and the module's fields in order. They hold no field names
and no lengths beyond those of lists and strings, so a file says nothing to a reader of another format: that
reader refuses it and asks for it to be compiled again. The source stays the thing to keep.

**Reading is not trusting.** Bytes that are cut short or changed are a `WireError`, so is memory that runs out on the way, and nesting is bounded, since
the reader calls itself. A module that reads is not yet a sound one: the engine runs the same verifier on it
as on what the compiler hands it, and the same limits.

| Choice | Alternative |
|---|---|
| Written by hand, in one list of fields and variants the Rust compiler holds to the types | `serde` derives and a compact codec: one more dependency, no bound on nesting, and the param manifest's `flatten`, which `--check --json` prints, is not readable from a format without field names |
| The whole module | Only what plays: spans and names are what a build error and a knob are found by. A node's identity is 8 bytes of about 27, and serves hot swap |

---

## 24. MIDI: the host, the middle and the engine

MIDI comes in through three layers, and only the first two know of it.

1. **The host** has the bytes and a time: from Web MIDI, the operating system or a serial port. It says which device is
   listened to and turns its clock into a sample position. How a person gives a controller to a knob is the host's as well.
2. **`fugue-midi`** makes events of the bytes by a table, `Map`, that the host fills and may replace at any time. It is a crate of
   its own because the page, `fugue-play` and a board need the same thing and do not depend on each other. It uses `core` alone,
   allocates nothing and cannot fail. It is not the engine, so the K-LOC cap does not count it.
3. **The engine** takes plain events, and never a MIDI byte, as it takes audio input as plain samples.

An event is a `Timed { at: u64, event: Event }`, `at` being whatever the host gave with the bytes:

| Event | Carries |
|---|---|
| `KeyDown` | process, channel, key, strength (a gain, over 0 and up to 1) |
| `KeyUp` | process, channel, key |
| `Bend` | process, channel, semitones |
| `Knob` | knob, position in its travel (0 to 1; the range and the taper are the engine's) |
| `Pedal` | process, channel, sostenuto or soft, down or not |
| `Silence` | process, channel |

What needs memory is done before the engine: the sustain pedal holds a `KeyUp` back, a `KeyUp` comes once for a key that is down and
never without one, all notes off is a `KeyUp` for each, and a new table first lets go of the keys the old one played.

A process and a knob are numbers, the indices of `Manifest::voices` and `Manifest::knobs`, which `arm` and `set_knob` take. A name would have to be
looked up on the audio thread or be allocated, and the numbers hold for one build only: a host keeps `bass.cut` and makes the table again after a build.

**What a device plays if nobody says** is one table for all hosts, `Manifest::midi_map`, which is `Map::simple` on this build's numbers: the page's, `fugue-play --midi`'s and `--render --events`'s. It
has two rules, and both are **provisional**, to be tried and changed: they are `Map::simple`, carried out by `Midi` and `Map` in `crates/fugue-midi`, and nothing else rests on them.

1. **The keys play one process, and controllers turn its knobs in the order of first touch.** On the page that is the armed one, and in `fugue-play`, with `--midi` and `--events` alike, the first that takes `note`. The first controller that is turned has the first knob the text declares, the next new one the second, until they run out. A controller is its channel and its
   number, and it is touched with the first value that is neither 0 nor 127: the buttons of a small keyboard send controllers too, but only those two, and one pressed by accident would throw a knob from end to end. Pedals, data entry,
   parameter numbers and mode messages have no knob. The order is kept with the `Midi`, so for as long as the player runs or the page's audio does: over an edit the third controller has the third knob of the new build, by whatever name, and when
   the keys go to another process, the third of that, so that the leftmost knob stays the first. A knob that the score drives has its place and does not turn.
2. **Channel 10 strikes the drums in order.** Key 36 strikes the first process that takes `trig` or `gate` and no `note` (`VoiceInfo::note`), 37 the second. An effect that takes a `trig` is one too. Other keys of that channel do nothing. If the patch has no
   drum, channel 10 plays the process of the keys, as every other channel does. On the page nothing armed is nothing played, pads included.

**On its sample.** `ArrangementEngine::schedule(now, timed)` is the one way in, and it is called from the audio callback
before `step_block`. `now` is the host's clock at the first sample of the coming block, and `at` is on the same clock, so a
host that has offsets into the block says 0. An event for a sample that has been played takes effect on the first of the
block; one for a later block waits. A pass of the engine ends where the next event lands, and events are taken between
passes, so there is no second schedule beside §13's and the host's block does not show in a single bit. Up to 128 wait
(`DUE`). When there is no room the **earliest** takes effect at once, ahead of its time: nothing is ever dropped, least of
all a key up, and no event overtakes another. `schedule` returns false for an event that is late and when it moved one ahead.
`note_on` and `note_off` take effect on the next sample, on channel 0, for the armed process. Nothing but `schedule` leads to
the code that takes events, so a board that never calls it is not linked with that.

**What each does.**

- `KeyDown` and `KeyUp`: §13, decision 2. The process is the one the event names, armed or not, and its pattern is silent
  while any key of it is down. 64 keys are held at most (`HELD`) over all processes, as many as the largest pool has voices;
  one more lets the oldest go.
- `Bend` moves the `note` of the voices that its channel's keys hold or have rung on, over 10 ms in a straight line from
  where the pitch is. Wheels send a value about every 1 to 10 ms, and a glide shorter than that stands still at each value:
  at one every 10 ms the steps leave sidebands of −52 dBc with no glide, −56 with 5 ms and −103 with 10. A
  key struck under a bent wheel starts bent. A note of the pattern is never bent. More than 128 semitones, which MIDI cannot
  say, counts as 128.
- `Knob` puts the position through the knob's range and taper (`along`) and then does what `set_knob` does. That is the way in of
  every hand: a controller, the page's drawn knobs, `fugue-play`'s `set`, a board's pots. Such a value is where the knob goes to, **in a
  straight line** as long as the time since its last value, 10 ms at least and 20 at most, so that a controller's 127 steps are not heard as a
  buzz on a knob with no `smooth`; the knob's own `smooth` follows the line. The line lags by 5 ms where the steps are 10 ms apart and by 10
  at most, and a lone step takes 20 ms. A voice that does not sound has the value at once, and so has an engine that has not played yet and a knob of whole
  numbers. A pattern's step, the text and a hot swap are no hand's, and are at once as well. **What the score drives stays the score's**: such a knob takes no hand, and so no controller.
- `Silence` lets go of the channel's keys and ends all that the process sounds within 3 ms, but for what a key of another
  channel plays: an echo of a note that is over, a note of the pattern, a drone. The voice is silent until its next strike, a
  key's or the pattern's. What is in its delay lines is not emptied, so an echo that still rings by then is heard again.
  `Pedal`, sostenuto and soft, is taken and does nothing.

**Over an edit** the keys that are down, the bends, the events that wait, the arm and the knobs go to the new engine, under
the numbers they have there; what is gone with its process or knob is dropped. A glide of the pitch goes on. A knob that was
on its way is at its end at once, as any hand-set knob is. A host then hands `Midi::rebuilt` the table with the new numbers,
where `set_map` would let every key go.

The engine that plays has the keyboard until the swap, and its keys and its queue **replace** what the new one was sent. So a
host sends events to the one that plays, as the page does, or to both, and each is played once; one that only the new engine was sent is not
played. Neither list can grow, whatever was sent. On the page's fade, where the new engine plays again the block that the old one has
just played, an event to come stays on the host's sample, at another tempo too, and a step of the pattern that a held key
kept silent in that block stays silent.

**The player's clock** (`fugue-play --midi`, `host/native/src/midi.rs`). Three parties have a time: the message says when it was sent, the sound
card when the first sample of a block passes to the hardware, and `schedule` counts samples. On macOS the first two are one clock, the host time, which
CoreMIDI and CoreAudio both stamp with. So in each block one line ties the samples to it:

```text
sample = first sample of the block + (time in the message + latency - time the block is heard) × 48000
```

It is drawn anew in every block, so a card that runs a little fast or slow does not carry an error along. The **latency** is one number for the
whole run: one block, since a message may come just after a block has begun; and how far ahead of its sound a block is asked for (12.1 ms at 512 samples,
4.2 at 128, on the speakers of a MacBook Pro); and 1.5 ms for the message to get here. That is the price of keys as far apart as they
were played: 24.3 ms at 512 and 8.3 at 128, where taking each message as the next block begins is up to 10.7 ms sooner, and never by the same amount.

- The latency goes by the median of nine blocks. The first nine set it, and later ones raise it if their median is more, as when the device changes; one odd
  reading does neither. A message that is late for its block all the same is played at once and counted. A block that says it is heard more than a second from now is on another clock, and now is taken for it.
- On other systems the time in a message is on a clock of its own, so both are read as they arrive: a key is then as exact as the system's threads are. That is not measured.
- What a port sent first is played first, whatever its stamps. The engine goes by time, and a way up stamped before its way down would leave the key down. So nothing goes into a
  port's ring for earlier than the last thing in it.
- A message stamped for later than it came counts as stamped when it came. CoreMIDI keeps what is for later until then (measured), so such a stamp is a wrong clock, and to wait for
  it would hold back what the port sends next.
- Each port has a ring of 1,024 raw messages, from the system's thread to the audio callback, which takes from it before each pass what falls in that pass. What is for later stays in the ring, so
  an engine that takes over gets it under its own numbers. A full ring drops the newest message and counts it. That may have been a key's way up, so a mark goes into the ring where the first was
  dropped, in a slot kept free for it, and there every pedal and key is let go.
- A pass takes one message in two samples at most, 24,000 a second, which is a fifth of its time for the dearest. The rest waits for the next pass in its order and counts as off its sample.

The table is the default one, for one process, as on the page: the one that `--midi-to` names, or the first that takes `note`. The watcher keeps it by name from save to save and makes the table for each new
engine. If a save takes the process away, its keys are let go and the choice is made again. Ports are those there at the start.

**On the page.** Every message goes to the worklet whole, with its time (`EngineCore.midi`), and `processor.js` holds the one
`Midi`. The time is on `performance.now()`'s clock and the engine's is in samples of the audio context, so the page turns one into the
other: `at = stamp + ahead + 6 ms`, in seconds of the context, and the worklet multiplies by the sample rate.

- `ahead` is how far what is rendered is ahead of `performance.now()`: the highest of `currentTime − performance.now()` over the
  last 2 to 4 seconds. `currentTime` stands still for a batch of blocks and then jumps, so one reading is up to a batch short,
  and the highest is right to 0.2 ms.
- **When the audio stands still, `ahead` goes back by as much.** Another output device or a starved one leaves a hole, and `currentTime` is behind by its length for good.
  The highest reading from before would play every key that much later until it is 4 seconds old. `getOutputTimestamp` gives a pair of times, of what is heard; one less the other is steady to
  0.2 ms and steps back by the hole at once, so a step of more than 1 ms moves the kept readings. The pair cannot be `ahead` itself: what is rendered is ahead of what is heard by a time that
  no browser gives exactly (`outputLatency` goes by 8 ms), and that is another for each device. With another device the readings are dropped, which shows as a step on, or as one 15 ms under the
  highest; the first keys after that can be a block early. While the audio stands still nobody knows for how long, so what comes then has no time and is played as the sound goes on; a key let go before that is not heard. Firefox makes the pair from `currentTime`, so there it tells nothing, and only a fall of 50 ms counts.
- The worklet counts its blocks itself (`clock()`), since Chromium's `currentFrame` is now and then one block behind.
- The 6 ms (`MIDI_DELAY`) is the time a message has to reach the audio thread. That takes a different time for each, and two or three
  of 45,000 took longer. Played on arrival instead, keys start up to a batch of blocks early or late; with it they are as even as they
  were struck, 6 ms behind. One that comes too late all the same is played at once, and counted (`EngineCore.midiLate`).
- A stamp more than 2 seconds ahead is refused, since it would hold its place in the queue. While the page is paused there is no
  clock, and a message takes effect as the sound goes on.

- What came first is played first, whatever the stamps and from whichever device: no message gets an earlier sample than the one before it. A key's way up that is stamped before its way down would
  otherwise go first, and the key stay down. The worklet remembers the sample, so it starts over with the context's clock.

The table is the default one for the armed process, which the page gives by name: the worklet looks up its number in each engine, so a
key that comes between a swap and the page's answer to it is not another process's. A controller that moves while an edit is being
built is played once more to the engine that takes over, since a knob whose number was edited starts from the text. The worklet tells
the page about 62 times a second which knobs controllers turned, and the page writes them in the text as a drag does.

