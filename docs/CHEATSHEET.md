# Fugue — language reference & cheat sheet

*A small language for live-coded music. Synthesis you design, patterns you
sequence, wired together in one file. Plays in a browser, hot-swaps as you edit.*

> The reference for writing by hand: what compiles right now. The tables of stages, library items,
> transforms, chords and scales are **generated from the compiler** by `fugue-docgen`, and a test fails when
> they part. The language's shape and the reasons for it → [`SPEC.md`](./SPEC.md); how it works
> inside → [`DESIGN.md`](./DESIGN.md).

---

## The whole thing in one breath

```fugue
process blip(gate) { out = sine(330Hz) * ar(2ms, 180ms, gate) }

"1 ~ 1 ~" -> blip -> out
```

Hear it: paste it into the playground, or save it and run `fugue-play blip.fugue`.
`--check` only compiles; `--render out.wav --duration 20s` writes a file, with
`--input-file guitar.wav` as its `live` and `--events keys.txt` as a keyboard.

Define a sound. Route a pattern into it. Route it to the speakers. Every Fugue
program is that shape, scaled up.

## The model — two blocks, two verbs

Fugue is **"Faust with patterns."** Two kinds of thing you write, two ways to join them:

| | **`process`** | the **file** (a *fugue*) |
|---|---|---|
| is | a building block — a pure DSP function | the score — the whole piece |
| holds | a signal pipeline | routing lines |
| about | *space* (timbre) | *time* (arrangement) |

| verb | means | lives |
|---|---|---|
| `\|>` | **compose** left-to-right | a `process` body *and* pattern transforms |
| `->` | **connect** a source into a port | file scope (the score) |

A `process` is your building block; the stages (`saw`, `lpf`, `adsr`, …) are
what it is built from, and the [library](#the-library--finished-instruments-in-one-line) has
finished ones. **From Tidal?**
No `#` — transform a pattern by leaving the quote and piping with `|>`.

## Anatomy — a whole patch

A `.fugue` file is **definitions** (`process` blocks) followed by a **score**
(loose routing lines). This one is `examples/learn/curriculum/07-arrange.fugue`, played by
the tests and gated by its render:

<!-- docgen:example path=examples/learn/curriculum/07-arrange.fugue -->
```fugue
// Lesson 7, arrange: a song is a grid of on and off. Multiply a voice by a slow pattern of `1`s and `0`s
// and it plays only in those bars.
tempo = 124bpm

process kick = drums.kick { freq = 50Hz; punch = 0.2; decay = 100ms; drive = 4; level = 0.2 }
process hat(gate, trig) {
    tone = param.log(6kHz, 13kHz) 9kHz |> smooth(8ms)
    out  = (noise(13) |> bpf(tone, 0.6)) * adsr(1ms, 60ms, 0.0, 5ms, gate, trig) * 0.13
}
process bass(note, gate) {
    out = (saw(note) |> ladder(780Hz, 0.5) |> tanh(1.6)) * ar(6ms, 180ms, gate) * 0.28
}
process keys(note, gate, trig) voices 6 {
    out = (saw(note) |> ladder(1.9kHz, 0.4)) * adsr(20ms, 600ms, 0.5, 700ms, gate, trig) * 0.085
}

"1 ~ ~ ~ 1 ~ ~ ~"         -> kick
"~ ~ 1 ~ ~ ~ 1 1"         -> hat
"bb1 ~ bb1 f1 ~ ab1 f1 ~" -> bass
"<Bbm9 Fm9>" |> voicing   -> keys

kick * "<1 1 1 1 1 1 1 0>" -> out
hat  * "<0 0 1 1 1 1 1 0>" -> out
bass * "<0 1 1 1 1 1 0 0>" -> out
keys * "<1 0 0 1 1 1 1 1>" -> out
```
<!-- /docgen:example -->

The shape of any `process` (`[voices N]` is optional):

```text
tempo = 84bpm                          // optional global

process name(note, gate) [voices N] {  // a building block
    cut = param.log(40Hz, 8kHz) 800Hz |> smooth(10ms)
    out = (saw_naive(note) |> lpf(cut, 0.4)) * ar(5ms, 200ms, gate)
}

"1 ~ 1 ~" |> every(4, rev) -> name     // the score
name -> out                            // and into the speakers
```

- **`out = …` is the output.** No `out` ⇒ a compile error. `out = (l, r)` ⇒ stereo.
- **`|>` threads into the *first* arg:** `x |> lpf(fc, q)` ⇒ `lpf(x, fc, q)`.
- **Parenthesise a pipeline before `*`/`+`.** `|>` binds *loosest* (see
  precedence), so `saw(note) |> lpf(c, q) * ar(…)` reads as `saw(note) |> (lpf(c,
  q) * ar(…))` and errors *pipeline target must be a stage call*. Write
  `(saw(note) |> lpf(c, q)) * ar(…)`.

## `process` — ports, params, feedback, poly

| thing | how | note |
|---|---|---|
| event port | `process k(trig)` / `(note, trig, vel)` | `note`, `gate`, `trig` or `vel` |
| audio-in port | `process fx(in: audio)` | `: audio` required |
| stereo audio-in port | `process bus(in: (audio, audio))` | two wide: `in[0]`, `in[1]`; a mono source feeds both |
| declared output | `process bus(…) -> (audio, audio)` | optional; checked against `out` |
| polyphony | `process pad(note) voices 6 { }` | explicit pool, default 1 |
| feedback loop | `feedback loop = (in + loop * fb) \|> delay(375ms)` | `loop` = 1-sample-delayed output |
| mutual feedback | `feedback { let v = (in - s) * g; s = s + 2.0 * v }` | wires read each other's last sample; `let` = this sample's value, shared, no memory |

- **`live` is the host's input** (the microphone, a guitar, an input file). Route it like
  a process: `live -> fx`, or `live -> fx.in`. With no input it is silent, so don't divide
  by it. It can feed several ports, with a gain and a mask on each send
  (`live * 0.5 * "1 0" -> fx`); a pan goes inside the process.
- **Nothing is heard until it is sent.** `kick -> out` sends the kick to the speakers. `kick -> bass.duck`
  alone only ducks the bass. A process that reaches `out` by no road is not played and costs no time,
  so one may be there only to be copied. In the playground a signal on a knob of such a process stays lit and
  does not pulse, since the knob stands still. When nothing reaches `out` the
  host says so. Every process has a name.
- **An audio port of a process that is heard must be fed by a route,** whether it reaches `out` itself
  or through others.
- **`note` arrives as a frequency in Hz** — arithmetic works directly: `note * 2` =
  octave up, `note * 1.5` = a fifth, `saw(note + bend)` detunes. It is *not* a MIDI
  or degree number by the time it reaches the body.
- **Four reserved event ports.** `note` = pitch (Hz), `gate` = a held level (high
  while a note sounds), `trig` = a one-frame impulse at each onset, `vel` = how hard the
  note was struck, 0 to 1. A voice declares
  the subset it uses; **any other non-audio arg is a compile error**, and no knob takes
  one of the four names. A bare
  `"…" -> v` drive fans out to every port the voice declares but `vel`.
  - `ar` follows the gate: `process bass(note, gate)`.
  - `adsr` reads both — it attacks on a gate rise **or** a trig edge, so touching
    notes (`"1 1"`) re-strike: `process lead(note, gate, trig)`.
  - The struck string `karplus` fires on the trig
    edge alone: `process pluck(note, trig)`.
  - A stage takes its wire last: `ar(attack, release, gate)`, `karplus(freq, decay, trig)`.
  - The two wires are different types: `ar(…, trig)` and `karplus(…, gate)` are compile
    errors. A computed signal (`x > 0.5`) fits either slot.
  - In arithmetic both are numbers, 1 or 0: `saw(note) * gate`, `feedback n = n + trig` (counts the
    notes), `max(trig, @1200(trig))` (each strike twice, 25 ms apart).
- **`vel` is fed by a line of its own**, `"1 0.5" -> v.vel`, and the body multiplies by it: `out = … * vel`. Each strike
  reads the step (or signal) that is current, and its voice holds that until it is struck again, so a step with no strike
  under it is not heard. With no line it is 1. A note slid to by a `.trig` line keeps the `vel` it has. All the notes of
  a chord take one value, the first of `"[1,0.5]"`. A `vel` needs a `gate` or `trig` beside it.
- **One route plays a voice.** `"c2 ~ eb2" -> b` strikes every note in it; there is no second line
  for the rhythm. A pattern into `b.trig` is for **slide**, on a one-voice instrument (`voices 1`):
  `"c2 eb2" -> b.note` with `"1 ~" -> b.trig` moves to `eb2` under one held gate, with no
  re-strike. It jumps there unless the body smooths the pitch (`sine(note |> smooth(60ms))`);
  `synth.acid_bass` has that glide written in. Nothing is routed into `b.gate`: it is as long as the note. A voice with neither
  wire sounds all the time, and only `"…" -> b.note` moves its pitch. So does a process that no pattern plays, as one voice
  whatever its `voices N`.
- **A signal into `note` bends a voice that no pattern gives notes to** (a drone, or one
  struck by `-> v.trig`). Notes and a bend together: `bend = param.lin(0.5, 2) 1`,
  `saw(note * bend)`, `1 + sine(5Hz) * 0.01 -> v.bend`.
- **Each voice of a poly process has its own noise.** `noise(7)` in `voices 6` is six
  streams, the same six every time. Two `noise(7)` in one body are one stream. `karplus` is struck
  with a noise of its own in each voice too.
- **`live`, `bar` and `sr` are kept names:** no process, port, knob, function or binding is called that.
- A process may reuse a stage's name (`process karplus(note, trig) { out = karplus(…) }`); inside
  its own body the call still resolves to the stdlib.
- **A process cannot be called inside another.** Processes connect in the score:
  `pad -> room.in` then `room -> out`, with `process room(in: audio)`. Calling
  another process of the same file like a stage (`in |> room()`) is a compile error. What
  you want to call is a function:

## Functions

A name with arguments, at the top level, on one line or in a block that ends in `out`:

```fugue
warm(x, amount) = x |> tanh(1 + amount * 4) |> lpf(3kHz, 0.7)

echo(x, time) {
    feedback y = x + (y |> delay(time)) * 0.6
    out = y
}

process lead(note, gate) {
    drive = param.lin(0, 1) 0.3
    out   = saw(note) * ar(5ms, 200ms, gate) |> warm(drive) |> echo(bar / 8)
}

"c4 e4 g4 ~" -> lead -> out
```

- **Call it as a stage:** `x |> warm(0.3)` is `warm(x, 0.3)`; with one argument, `x |> soft`,
  and a stage of one input is the same: `x |> abs`. A function with no arguments, `wobble() = sine(0.2Hz)`,
  is called `wobble()`. Each
  call has its own memory, and an argument is worked out once however often the body reads it.
- **It sees its arguments,** the top-level constants and functions, `bar` and `sr`; never the ports or
  knobs of the process that calls it. Pass them in. It has no `param` of its own.
- **Width and unit come from what it is given:** one definition serves mono, stereo and eight lanes. For the count
  of a `par` or a `fan`, or a matrix, give it a constant.
- **It cannot reach itself,** directly or through another, and **cannot take the name of anything that ships**
  (`lpf`, `lerp`, `rev`) or of a process.
- **In the score** a function makes a signal for a knob: `wobble(r) = sine(r) * 0.5`, then `wobble(3Hz) -> v.k`.

## Params (declared in body)

```text
name = param.lin(lo, hi) default          // linear
name = param.log(lo, hi) default          // log taper (UI hint)
name = param.step(lo, hi) default         // whole numbers, lo and hi among them
name = param.log(...) 800Hz |> smooth(20ms)   // de-zipper: 99% of the way after 20 ms
```

- Holds the default until the score drives **`voice.<thisname>`** (`sine(0.2Hz) -> bass.cut`).
- **`smooth(t)` is the time to arrive:** after `t` the value has gone 99 % of the way, on a knob and on a wire alike. Shorter is
  snappier and clicks more. **A knob with no `smooth` steps exactly.** One step of a controller is under −60 dBc from 5 ms on a
  gain and 10 to 20 on a filter. A pattern that throws a gain over its whole range takes 150 ms (a drive), 200 (a level, a pan)
  or 300 (a mix) to be; a filter thrown so sweeps, and has no edge from 10 to 50 ms.
- **`smooth` glides every move but one:** a pattern's step that lands with a strike on a silent voice is there on the note's
  first sample. Where notes touch, the voice still sounds and the step glides.
- **Pattern values are bare SI numbers**: a time param takes seconds (`"0.05 0.2" -> v.rel`,
  not `50`), a frequency param Hz.
- **A value outside the param's `(lo, hi)`** is a compile error when it is written out (a
  lone number, or an atom of a quote no `scale` / `octave` / `voicing` / `n` maps). Any other is **ignored** as it plays: the param keeps its
  last value.
- **A `param.step` knob stands on whole numbers.** A signal, a hand or a controller lands on
  the nearest one; a range, a default or a routed number written between two is an error.
- The dotted suffix is the param's *own name* — there is no literal `.param` suffix.
- **Checked at compile time:** `lo < hi`; the default inside `lo…hi`; a `log`
  range above zero (use `lin` to reach 0); the default on the same line as the range.
- **A name is bound once per process** — a binding can't reuse a param's or a port's
  name (`gain = param.lin(0, 1) 0.5` then `gain = 0.1` is an error, not a dead knob).
- **A knob has one address,** `process.knob` (one knob for all notes of a poly voice),
  **and one writer.** If a score line drives it, the score has it. Otherwise it stays where a hand, a controller or a preset
  last put it, or at its default. Editing its default moves it there.
- **A second route into one knob is an error:** write one expression
  (`800Hz + lfo * 400Hz -> bass.cut`), or add a second knob.

## Operators & precedence

`->` connects source → target (the score). `|>` composes/transforms left→right
(DSP body **and** pattern transforms). Arithmetic is the usual infix set. Binding
power, loosest → tightest (generated from the parser):

<!-- docgen:precedence -->
| # | Operators | Assoc |
|---|---|---|
| 1 (loosest) | `\|>` | left |
| 2 | `<` `>` `<=` `>=` `==` `!=` | left |
| 3 | `+` `-` | left |
| 4 (tightest) | `*` `/` | left |
<!-- /docgen:precedence -->

Prefix unary `-` binds tighter than every binary; postfix call `f(…)` and index
`x[i]` bind tightest of all.

In a process body:

- **Comparisons** `a > b`, `a < b`, `a >= b`, `a <= b`, `a == b`, `a != b` give `1.0` or `0.0`; both sides
  need the same unit. `==` is exact, so ask it of whole steps (`floor(x * 8) == 3`), not of a moving
  sound. There is no `^`: write `pow(x, y)` for powers.
  Parenthesise inside arithmetic: `(x > 0.2) * g`.
- **`bar`** is the length of one bar as a time, from the file's `tempo`:
  `in |> delay(bar / 8)` (an eighth note), `delay_fb(bar * 3/16, 0.4)` (a dotted eighth),
  `sine(1 / bar)` (once a bar). The score's signals have it too (`sine(1 / bar) * 0.2 -> v.pan`).
  Edit `tempo` while it plays and `bar` glides to the new length, so nothing clicks.
  **Do not make a `bpm` knob.**
- **`sr`** is the sample rate, always 48000 Hz: `exp(-6.2832 * 720Hz / sr)`.
- **Units multiply through.** `1 / bar` is a rate, `1 / 220Hz` a time. `smooth`, `min`, `max`,
  `clamp`, `lerp`, `mod` and `latch` give back the unit they are given: `delay(min(bar / 4, 1s))`.
- **`@n(x)`** delays `x` by exactly `n` samples, 48 to the millisecond (a `feedback` loop
  adds 1 of its own). `n` is a whole constant from 0, with no unit: a number, a name for one (`@gap(x)`), or an
  expression in brackets (`@(48 * i)(x)`). `x` is any signal (a bank delays per lane). It starts at
  zero and is feed-forward only — recursion goes through `feedback`.

## Score / routing

| line | meaning |
|---|---|
| `pat -> voice` | bare target = trigger/note input |
| `pat -> voice.cut` | dotted = named param |
| `sine(0.2Hz) -> v.cut` | signal → param |
| `0.6 -> v.gain` | a constant into a param |
| `lfo -> v.cut` | a top-level signal binding (`lfo = sine(0.2Hz)`) → param. A body cannot read `lfo`; it reads a top-level **constant** (`root = 55Hz`, `ratio = [1, 2.76]`, `H = hadamard(8)`, `eighth = bar / 8`) by its name |
| `live -> fx` | the host's input (microphone, guitar) → a process's audio port |
| `kick -> bass.duck` | voice out → another's audio port (sidechain) |
| `bass -> reverb -> out` | route through an effect |
| `v * "<1 0>" -> out` | gating = arrangement / mute |
| `v \|> pan(0.3) -> out` | placed from −1 (left) to 1 (right); `pan(0)` is the middle, 3 dB down, as in a body |
| `v * 0.5 * "<1 0>" \|> pan(0.3) -> bus` | all three on one send, into `out` or a port |
| `-> out` | stereo speakers; many lines into `out` sum |
| `a -> fx`, `b -> fx` | several voices into one audio port also sum (an `audio` port folds stereo to mono; `(audio, audio)` keeps the sides) |

- **Feed and output are separate lines.** Feed once (`"pat" -> bass`), then reference
  by name for output (`bass -> out`, `bass \|> pan(x) -> out`, `bass -> reverb`). A voice
  may fan out to many consumers; a feed line needn't reach `out`.
- **A send carries a gain, a mask and a pan,** each at most once and the pan last, into `out` and into
  a port alike: `v * 0.3 -> hall`. The gain is a plain number, the mask a pattern (one with a transform stands
  in brackets, `v * ("1 0" |> slow(2))`), the pan a number. The mask multiplies the *audio output*, not
  the note pattern. It is all the way there on its step, by a ramp in the 2 ms before: no click on a held sound, and a
  drum struck on the step is whole. A slow fade, or a level that moves, is a knob.
- **A pan needs two sides:** `out`, or a port that is `(audio, audio)`. Into an `audio` port it is an error.
- **One send from a process into each place.** `v -> fx` written twice is an error, and so is the end of
  a chain: write `a -> fx -> out` once, then `b -> fx`.
- **`sine(hz)` is bipolar (±1)** — drive a param as `800Hz + sine(0.2Hz) * 400Hz` (sweeps 400…1200 Hz).

## Patterns — mini-notation (inside quotes)

The tokens that parse inside a quote — one quote = one cycle = one bar:

<!-- docgen:mininotation -->
| Token | Meaning |
|---|---|
| `1 2 3` | sequence — steps split the cycle evenly |
| `~` | rest (a silent step) |
| `a _` | tie — hold the previous step across this one |
| `[a b]` | subdivide one step into a sub-sequence |
| `[a,b]` | both at once: a chord on `voices N`; a side may be a row of steps |
| `<a b>` | alternate — one per cycle |
| `a*N` | play the step N× inside its slot, N whole (`<a b>*2` plays a b each cycle) |
| `a(3,8)` | three strikes spread as evenly as they go over eight steps |
| `a(3,8,2)` | the same, turned two steps to the left; -2 turns it to the right |
| `a?` | drop the step ~50% of cycles (a?p for prob p) |
<!-- /docgen:mininotation -->

**Value atoms are bare numbers — no unit suffix in a quote.** Write `"<200 600>" -> v.cut`,
never `"<200Hz 600Hz>"`; the target param supplies the unit (the reverse of a *call
argument*, where the unit **is** required — `lpf(3000Hz, 0.4)`).

**Write a bar of sixteenths a beat to a bracket:** `"[1 ~ ~ 1] [~ ~ 1 ~] [1 ~ ~ ~] [1 ~ 1 ~]"` is
the same as the sixteen steps in a row, where one too many makes a bar of seventeen.

**Triggers:** at a trigger port `1` is a hit and `~` a rest.
Adjacent onsets re-strike (`"1 1"` = two hits); `_` ties them (`"1 _"` = one). An `ar`
follower stays legato; `adsr` and percussion re-trigger per onset.

**A strike fires on an event that is not zero.** `~` is no event, and `0` is an event whose value is zero. At a strike
and in a mask the two are alike; at a knob they are not:

| Quote | to a knob (`-> pad.level`) | as a mask (`pad * "…" -> out`) | to a drum (`-> kick`) |
|---|---|---|---|
| `"1 ~ 1 1"` | 1, and it stays 1 through the rest | off for step 2 | strikes on steps 1, 3, 4 |
| `"1 0 1 1"` | 1, then 0, then 1 | off for step 2 | strikes on steps 1, 3, 4 |

So one name serves all three when its offs are written `0`:

```text
beat = "1 0 1 1"
beat -> kick            // the kick strikes where the row says 1
beat -> bass.level      // and the bass is up on the same steps, down on the 0
```

A strike has no loudness and no pitch: any number but `1` and `0` at a drum or a `.trig` is an error, and so is a word or a
note name. How hard goes to `vel`, `"1 0.5" -> kick.vel`. A scale degree (`"0 2 4" |> scale`) and a chord note
(`n("0 2")`) count from `0`. In a melody of note names or frequencies a `0` is an error: a rest there is `~`.

## Pattern transforms (piped with `|>`, outside the quote)

The `f` in `every(n, f)` / `off(t, f)` / `chunk(n, f)` is **another transform**, args and
all — `every(4, fast(2))`, `every(4, off(1/8, rev))` both work, and so does one of your own.

**A name for a pattern stands wherever a quote may:** sent to a voice or a knob, as a mask, before a `|>`, and in
`scale(key)` or `n(picks)`. **A function of a pattern** is written like any other:

```fugue
tempo = 100bpm
line  = "0 2 4 <7 9>"
key   = "c:minor"
beat  = "1 0 1 1"
answer(p, k) = p |> rev |> octave(k)

process lead(note, gate) {
    level = param.lin(0, 1) 1
    out   = saw(note) * ar(5ms, 150ms, gate) * level * 0.3
}

line |> scale(key) |> every(4, answer(1)) -> lead
beat                                      -> lead.level
lead                                      -> out
```

What such a function is given besides is a pattern or a constant, and each of its lines is one.

<!-- docgen:transforms cat=rhythm -->
| Combinator | Effect |
|---|---|
| `rev` | reverse each cycle |
| `degrade` | drop ~50% of events (cycle-stable) |
| `degrade_by(p)` | drop a fraction p of events |
| `fast(n)` | n× faster (n may be a/b) |
| `slow(n)` | n× slower |
| `late(t)` | shift later by t cycles |
| `early(t)` | shift earlier by t cycles |
| `iter(n)` | rotate start by 1/n each cycle |
| `palindrome` | play the cycle, then its reverse |
| `every(n, f)` | apply f every nth cycle |
| `off(t, f)` | layer a copy shifted by t, transformed by f |
| `chunk(n, f)` | apply f to one of n slots, advancing each cycle |
| `swing_by(x, n)` | delay the off-beat of each of n pairs by x of a pair: swing_by(1/6, 4) swings eighths like a triplet |
| `swing(n)` | Tidal's swing, swing_by(1/3, n): very hard. For triplet swing write swing_by(1/6, n) |
| `legato(x)` | hold each note x times as long: legato(1/2) is staccato |
<!-- /docgen:transforms -->

- **`n`/`t` are cycle counts** — an integer or `a/b` ratio: `late(1/8)`, `slow(2)`,
  `fast(3/2)`. Not seconds, not a decimal (`late(0.125)`, `late(125ms)` both fail).
- **`every(n, f)` fires on cycles 0, n, 2n …** (Tidal's `when`) — `every(4, …)` lands
  on bars 1, 5, 9, *not* bar 4.
- **A bar held for several bars is written out that many times** in `<…>`; `*` plays it faster
  instead. A snare with a fill in every fourth bar: `"~ 1 ~ <1 1 1 [1 1 1 1]>"`. A part that waits
  two bars: `"<~ ~ [e4 g4] [a4 _]>"`.
- **`swing_by(1/6, n)` is the usual triplet swing**, `n` the pairs in a bar: 4 for eighths, 8 for
  sixteenths. Put the same one on every part with off-beats, or they clash.
- **`legato(x)` sets how long each note is held**, as a part of its step: `legato(1/2)` is staccato, and `legato(2)` runs
  over the next note on `voices N`. In one voice the next note ends it. It needs a process with a `gate`;
  on a knob, a mask, a `.trig` or a process without one it is an error.
- **`off(0, f)` plays the pattern and `f` of it together.** For width, give the two to two
  processes and pan their sends.

## Tonal — chord-name / scale-degree quotes → notes (Hz)

<!-- docgen:transforms cat=tonal -->
| Combinator | Effect |
|---|---|
| `octave(k)` | shift pitch by k octaves |
| `scale("tonic:mode")` | map scale degrees into a named scale |
| `voicing` | expand each chord atom into its tones |
| `n(i)` | pick chord-tone i (i may be a quoted pattern) |
<!-- /docgen:transforms -->

- `voicing` is **required** to turn a chord-name quote into poly notes; it stacks the
  chord's tones (close position, up from the root) across the `voices N` pool. No drop/spread
  variants. A chord of your own is written note by note: `"[c4,e4,b4]" -> pad`, up to 64 at once.
- A bass sits around `e1` to `c3`: `n("0 ~ 4 ~") |> octave(-1)`; at `octave(-2)` a C is 33 Hz.
- `n(i)` and `scale` **wrap past the top up an octave** (euclidean): degree 7 of a
  7-note scale, or `n(5)` of a 5-note chord, is the tonic/root one octave up — never
  clamped. `voicing` / `n` read **chord names**, so they stand straight after the quote and
  every other transform after them (`"<Am7 Dm7>" |> voicing |> slow(2)`); `scale` reads **numbers**.

```text
"<Bbm9 Fm9>" |> voicing                        -> epiano   // poly chord (needs `voices N`)
"<Bbm9 Fm9>" |> n("0 ~ 4 ~") |> octave(-1)     -> bass     // chord-tones, octave down
"0 2 4 7 4 2" |> slow(2) |> scale("C:minor")   -> lead     // scale degrees (bare ints)
```

**Chord qualities** — append to a root (`c`–`b` + `#`/`b`; `s` is *not* sharp here).
Roots sit at octave 3 — move with `octave(k)`.

<!-- docgen:tonal kind=chords -->
`maj` `m` `7` `maj7` `m7` `6` `m6` `9` `maj9` `m9` `11` `m11` `add9` `sus2` `sus4` `dim` `dim7` `m7b5` `aug`
<!-- /docgen:tonal -->

**Scales** — spec is `"tonic:mode"` (or `"tonic mode"`); tonic defaults to octave 3.

<!-- docgen:tonal kind=scales -->
`major` `minor` `dorian` `phrygian` `lydian` `mixolydian` `locrian` `harmonicminor` `melodicminor` `majpent` `minpent` `chromatic`
<!-- /docgen:tonal -->

**Note names** — pitch class + accidentals + octave (default 3); `c4` = middle C,
`a4` = 440 Hz. (`s` *is* sharp in a note name, unlike in a chord root.)

## The library — finished instruments in one line

```fugue
process kick = drums.kick { decay = 200ms; drive = 3 }
process hat = drums.hat
process bass = synth.acid_bass { cutoff = 300Hz }

"1 ~ ~ 1 ~ ~ 1 ~"       -> kick -> out
"~ 1" |> fast(4)        -> hat  -> out
"c2 c2 eb2 [c2 g1]"     -> bass.note
"1 1 ~ [1 1]"           -> bass.trig  // no strike on the eb2: it slides
0.5 + sine(0.1Hz) * 0.4 -> bass.accent
bass                    -> out
```

- **`process name = space.item { knob = value }`.** The braces hold only the knobs you
  change, one to a line or parted by `;`. With none changed they are left off.
- The name on the left is yours; the score uses that name (`"1 ~" -> kick -> out`), never the
  item's. The same item under two names is two instruments, each with its own knobs.
- From there it is a process like any other: route into it, sidechain it, automate
  `kick.drive`, mix it with processes you wrote. `voices N` before the braces sets how many
  notes an instrument holds.
- **`process b = a { knob = value }` copies a process of the file** in the same way: the body of `a`
  under the name `b`, with its own memory and knobs and none of the score of `a`. A copy may be
  copied. `a` need not be played or sent.
- **A value in the braces is a number inside the knob's range**, or a name for one, with the unit the table
  shows. A pattern or a signal goes to a knob as a score line: `0.3 + lfo * 0.2 -> bass.accent`.
- An item is written in fugue. `fugue-play --library drums.kick` prints its source.
- **Reverbs give back only the reverb** (`fx.room`, `fx.hall`, `fx.space`, `fx.lush`): send the dry
  sound to `out` as well (`pad -> out`, `pad -> hall`, `hall -> out`). The other effects stand in the
  line, dry sound and all: `lead -> echo -> out`.
- **A knob's name means the same in every item.** `level` is how loud it comes out, and what to
  mix with; `trim` how loud it goes in. `drive` is how dirty; `tone` how bright, `cutoff` and `q` a
  filter and its ring; `damp` where the echoes or the tail get dark. `tail` is how long a reverb
  rings, `repeats` how long an echo goes on, `time` how far apart. `mix` goes from the dry sound to
  the effect alone; `wet` and `dry` are one amount each. On a rig, `volume` is the amp's,
  `od_level` the pedal's (`od_on = 0` takes it out), `reverb` and `echo` how much of each, `cable`
  the lead's capacitance in pF (more is darker), `sens` how much soft playing counts.
- **Mixing.** The number at which a `level` is right differs from item to item, so start from the
  item's own and move it by ear. A band that sits well: `drums.kick` 0.17, `snare` 0.15, `hat` 0.06,
  `clap` 0.3, `synth.acid_bass` 0.3, `pad` 0.25, `keys` 0.3, `rig.texas_blues` 0.035. There is
  no master level: aim for a true peak under -1.5 dBTP (from there up the page and `fugue-play` may turn
  the sound down) and about -20 LUFS. Drums with nothing else take about twice those levels.
- **Accents** are a pattern into `vel`, 0 to 1: `"[1 0.5]*8" -> hat.vel`. Every `synth` and drum takes it. Each hit keeps
  its own while it rings, and the loudest is at `level`.
- **Mutes and fades** are a pattern or a signal on `level`, a fader over the whole part, the notes that ring too:
  `"<0 0 0.3 0.3>" -> pad.level`. That is heard everywhere the part is sent; a mask is on one send.
- `synth.keys voices 1` is a one-voice lead.
- **A rig wants a guitar that peaks near 0.4** of full scale (-8 dBFS); `trim` makes up for one
  that does not. It takes a synth as well: `pluck -> rig -> out`.
- `synth`, `drums`, `fx`, `rig`, `pedal`, `amp` and `cab` are not kept words: `process rig = rig.texas_blues` is fine.
- The sound of an item can still change.

| | |
|---|---|
| `synth.…` | pitched instruments: route notes in |
| `drums.…` | drums: route a rhythm in |
| `fx.…` | effects: route audio in |
| `rig.…` | whole guitar chains, pedals to speaker: route `live` in |
| `pedal.…`, `amp.…`, `cab.…` | one pedal, one amplifier, one speaker cabinet, to chain into a board of your own: route `live` in |

<!-- docgen:library -->
| Item | What it is | Knobs: lowest to highest, and where each starts |
|---|---|---|
| `synth.acid_bass(note, gate, trig, vel)` | A squelchy one-voice bass: a saw, a resonant filter that opens on every strike, and glide. | `cutoff` 60Hz to 4kHz, 420Hz; `q` 0 to 0.95, 0.84; `env_amt` 0 to 10, 3.6; `decay` 40ms to 1s, 170ms; `accent` 0 to 1, 0; `level` 0 to 0.75, 0.42 |
| `synth.keys(note, gate, trig, vel) voices 6` | A two-oscillator polysynth with one page of knobs: comping chords, stabs, leads. | `shape` 0 to 2, 1; `detune` 0 to 50, 6; `sub` 0 to 1, 0.35; `cutoff` 100Hz to 12kHz, 900Hz; `q` 0 to 0.9, 0.2; `env` 0 to 1, 0.4; `attack` 1ms to 2s, 6ms; `release` 20ms to 4s, 350ms; `level` 0 to 0.8, 0.406 |
| `synth.pad(note, gate, trig, vel) voices 6` | A warm, simple chord pad: detuned saws and a sub through a soft filter and a chorus. | `cutoff` 300Hz to 6kHz, 1.1kHz; `chorus` 0 to 1, 0.4; `attack` 1ms to 8s, 60ms; `release` 20ms to 10s, 1.4s; `level` 0 to 0.9, 0.4 |
| `synth.supersaw(note, gate, trig, vel) voices 8` | Seven detuned saws, a sub and a snappy filter: big trance arps, stabs and leads. | `cutoff` 200Hz to 9kHz, 1.4kHz; `q` 0 to 0.92, 0.55; `detune` 0 to 0.6, 0.22; `vibrato` 0Hz to 80Hz, 8Hz; `drive` 1 to 6, 2.4; `attack` 1ms to 2s, 2ms; `release` 20ms to 4s, 240ms; `level` 0 to 0.37, 0.291 |
| `synth.pluck(note, trig, vel) voices 6` | A plucked string: guitar-like picked lines and arpeggios, dark to bright. | `decay` 0.9 to 0.999, 0.996; `cutoff` 500Hz to 8kHz, 3.5kHz; `level` 0 to 0.5, 0.45 |
| `synth.analog_poly(note, gate, trig, vel) voices 6` | A six-voice analog-style polysynth: two morphing oscillators, two filters, poly-mod; set as a slow pad. | `shape1` 0 to 2, 1; `shape2` 0 to 2, 1; `pw` 0.05 to 0.95, 0.5; `det2` 0.25 to 4, 1; `fine2` 0.97 to 1.03, 1.0035; `slop` 0 to 1, 0.12; `osc1_lvl` 0 to 1, 0.85; `osc2_lvl` 0 to 1, 0.85; `sub_lvl` 0 to 1, 0.35; `noise_lvl` 0 to 1, 0; `mix_drive` 0.5 to 6, 1; `hp_cut` 20Hz to 4kHz, 120Hz; `hp_res` 0 to 0.9, 0.15; `hp_env` -1 to 1, 0; `lp_cut` 30Hz to 18kHz, 1.2kHz; `lp_res` 0 to 0.95, 0.5; `lp_env` -1 to 1, 0.35; `track` 0 to 1, 0.5; `f_atk` 0.5ms to 8s, 1.2s; `f_dec` 1ms to 10s, 2s; `f_sus` 0 to 1, 0.4; `f_rel` 1ms to 10s, 2.5s; `a_atk` 0.5ms to 8s, 600ms; `a_dec` 1ms to 10s, 800ms; `a_sus` 0 to 1, 1; `a_rel` 1ms to 10s, 3.5s; `lfo_rate` 0.05Hz to 20Hz, 0.3Hz; `lfo_pitch` 0 to 1, 0; `lfo_pw` 0 to 1, 0; `lfo_lp` 0 to 1, 0.15; `lfo_amp` 0 to 1, 0; `pm_env_osc1` -1 to 1, 0; `pm_env_pw` -1 to 1, 0; `pm_osc2_osc1` -1 to 1, 0; `pm_osc2_lp` -1 to 1, 0; `level` 0 to 0.9, 0.5 |
| `drums.kick(trig, vel)` | A kick drum, from a dry thud to a long electronic boom: a sine that falls in two steps, and a beater. | `freq` 25Hz to 200Hz, 77Hz; `bend` 0 to 4, 0.47; `sweep` 20ms to 500ms, 24ms; `punch` 0 to 1, 1; `body` 0 to 1, 0.53; `decay` 30ms to 5s, 566ms; `snap` 0 to 1, 0.98; `hold` 0 to 1, 0.91; `tick` 0 to 1, 0.32; `color` 300Hz to 10kHz, 420Hz; `air` 0 to 1, 0.19; `tone` 0 to 1, 1; `drive` 0.5 to 8, 0.5; `level` 0 to 0.32, 0.28 |
| `drums.snare(trig, vel)` | A snare drum: a skin of two tuned tones that sag in pitch, wires of noise under it, and a stick. | `freq` 80Hz to 500Hz, 180Hz; `bend` 0 to 1, 0.7; `ring` 20ms to 2s, 460ms; `wires` 0 to 1, 0.4; `decay` 20ms to 2s, 490ms; `snap` 0 to 1, 0.92; `tick` 0 to 1, 0.2; `color` 300Hz to 10kHz, 300Hz; `q` 0 to 1, 0.53; `cutoff` 100Hz to 4kHz, 470Hz; `tone` 0 to 1, 0.55; `drive` 0.5 to 8, 0.5; `level` 0 to 0.4, 0.3 |
| `drums.clap(trig, vel)` | A handclap, from one dry pair of hands to a few people in a room: bursts of noise and their ring. | `claps` 1 to 4 in whole numbers, 4; `spread` 3ms to 40ms, 12ms; `loose` 0 to 1, 1; `burst` 1ms to 30ms, 5.2ms; `snap` 0 to 1, 0.51; `decay` 20ms to 2s, 280ms; `color` 300Hz to 6kHz, 1.1kHz; `q` 0 to 1, 0.44; `cutoff` 100Hz to 4kHz, 210Hz; `tone` 0 to 1, 0.79; `damp` 0 to 1, 0.3; `drive` 0.5 to 8, 0.5; `level` 0 to 0.6, 0.38 |
| `drums.hat(trig, vel)` | A hi-hat from shut tight to wide open: six metallic tones and noise. | `freq` 100Hz to 1kHz, 250Hz; `metal` 0 to 1, 0.3; `cutoff` 100Hz to 8kHz, 240Hz; `color` 2kHz to 14kHz, 6.6kHz; `q` 0 to 1, 0.03; `tone` 0 to 1, 0.97; `tick` 0 to 1, 0.02; `snap` 0 to 1, 0.03; `decay` 10ms to 1s, 250ms; `open` 0 to 1, 0; `tail` 100ms to 6s, 1.8s; `hold` 0 to 1, 0; `drive` 0.5 to 8, 0.5; `level` 0 to 0.4, 0.09 |
| `fx.echo(in: audio)` | Echoes in time with `tempo` that cross from side to side: dotted eighths left, quarters right. | `wet` 0 to 1, 0.6; `repeats` 0 to 0.8, 0.5; `damp` 500Hz to 12kHz, 5kHz; `level` 0 to 1.5, 1 |
| `fx.tape_echo(in: audio)` | An echo with the pitch wobble of a worn tape, short slap to long dub throw. | `time` 40ms to 500ms, 320ms; `repeats` 0 to 0.82, 0.45; `wobble` 0ms to 25ms, 2ms; `rate` 0.05Hz to 4Hz, 0.6Hz; `mix` 0 to 1, 0.4; `level` 0 to 2, 1 |
| `fx.room(in: audio)` | A plain room, small to large, light on the machine: only the reverb comes out. | `size` 0.5 to 4, 2.2; `tail` 0 to 0.95, 0.84; `damp` 1kHz to 10kHz, 3.2kHz; `level` 0 to 1, 0.35 |
| `fx.hall(in: audio)` | A wide, dense stereo hall: only the reverb comes out, so route the dry sound to `out` too. | `tail` 0 to 0.95, 0.85; `damp` 500Hz to 12kHz, 5kHz; `level` 0 to 2, 1 |
| `fx.space(in: audio)` | A huge, slowly drifting reverb for pads and drones: only the reverb comes out until `mix` is down. | `time` 60ms to 800ms, 250ms; `tail` 0 to 0.95, 0.78; `damp` 400Hz to 8kHz, 2.4kHz; `wobble` 0ms to 15ms, 3ms; `shimmer` 0ms to 12ms, 4ms; `mix` 0 to 1, 1; `level` 0 to 1, 0.6 |
| `fx.chorus(in: audio)` | A chorus: a second copy of the sound, always a little late and out of tune, for width and shine. | `rate` 0.05Hz to 5Hz, 0.5Hz; `depth` 0ms to 8ms, 2ms; `time` 3ms to 20ms, 8ms; `mix` 0 to 1, 0.5; `level` 0 to 2, 1 |
| `fx.phaser(in: audio)` | A phaser: two notches that sweep slowly up and down, for keys, guitars and hats. | `rate` 0.05Hz to 5Hz, 0.4Hz; `depth` 0 to 0.9, 0.5; `freq` 200Hz to 4kHz, 800Hz; `mix` 0 to 1, 0.5; `level` 0 to 2, 1 |
| `fx.shifter(in: audio)` | Moves every frequency up or down by the same few Hz, into an echo: detuned, metallic, or ringing. | `shift` 1Hz to 800Hz, 40Hz; `side` 0 to 1, 0.85; `time` 40ms to 800ms, 240ms; `repeats` 0 to 0.88, 0.55; `mix` 0 to 1, 0.85; `level` 0 to 1, 0.5 |
| `fx.lush(in: audio)` | Chorus, echo and a long hall in one, to thicken a synth: route the dry sound to `out` too. | `drive` 1 to 3, 1; `rate` 0.05Hz to 4Hz, 0.4Hz; `depth` 0 to 1, 0.5; `time` 60ms to 1000ms, 375ms; `repeats` 0 to 0.9, 0.35; `echo` 0 to 1, 0; `size` 0.5 to 4, 3; `damp` 1kHz to 10kHz, 4.2kHz; `reverb` 0 to 2, 0.6; `level` 0 to 2, 1 |
| `fx.compressor(in: audio)` | A compressor pedal: evens out picking and holds notes up, for a guitar or a plucked line. | `squeeze` 0 to 1, 0.5; `level` 0 to 0.55, 0.144 |
| `rig.texas_blues(in: audio)` | A mild overdrive pedal pushing a clean American-style combo to the edge of breakup: Texas blues. | `trim` 0 to 4, 1; `cable` 100 to 3000, 600; `od_on` 0 to 1 in whole numbers, 1; `drive` 0 to 1, 0.2; `tone` 0 to 1, 0.5; `od_level` 0 to 1, 0.8; `volume` 1 to 10, 5; `treble` 0 to 1, 0.5; `bass` 0 to 1, 0.5; `bright` 0 to 1 in whole numbers, 1; `level` 0 to 1, 0.0769 |
| `rig.chime_echo(in: audio)` | A chiming British combo on the edge of breakup with two crossing echoes: big ringing chords. | `trim` 0 to 4, 1; `volume` 0 to 10, 3; `treble` 0 to 1, 0.5; `bass` 0 to 1, 0.4; `cut` 0 to 1, 0; `echo` 0 to 1, 0.7; `repeats` 0 to 0.8, 0.35; `level` 0 to 1, 0.239 |
| `rig.op_amp_distortion(in: audio)` | A hard-clipping op-amp distortion pedal at half gain into a clean combo: chunky rock rhythm. | `trim` 0 to 4, 1; `cable` 100 to 3000, 600; `od_on` 0 to 1 in whole numbers, 1; `drive` 0 to 1, 0.5; `tone` 0 to 1, 0.5; `od_level` 0 to 1, 0.5; `volume` 1 to 10, 5; `treble` 0 to 1, 0.5; `bass` 0 to 1, 0.5; `bright` 0 to 1 in whole numbers, 1; `level` 0 to 1, 0.0614 |
| `rig.modern_metal(in: audio)` | A noise gate and a tight boost into a high-gain amp and a 4x12: modern metal rhythm. | `trim` 0 to 4, 1; `thresh` 0 to 0.05, 0.006; `drive` 0 to 1, 0; `tone` 0 to 1, 0.6; `od_level` 0 to 1, 0.9; `gain` 0 to 1, 0.4; `bass` 0 to 1, 0.4; `mid` 0 to 1, 0.5; `treble` 0 to 1, 0.6; `master` 0 to 1, 0.3; `presence` 0 to 1, 0.5; `resonance` 0 to 1, 0.4; `level` 0 to 1, 0.593 |
| `rig.fuzz_and_vibe(in: audio)` | A germanium fuzz and a swirling photocell vibrato into a cranked British stack: late-sixties lead. | `trim` 0 to 4, 1; `guitar` 0 to 1, 1; `drive` 0 to 1, 0.8; `speed` 0.5Hz to 7.6Hz, 1.6Hz; `vibe` 0 to 1, 1; `volume` 0 to 10, 8; `treble` 0 to 1, 0.6; `mid` 0 to 1, 0.6; `bass` 0 to 1, 0.5; `presence` 0 to 1, 0.5; `level` 0 to 1, 0.0832 |
| `rig.sustain_lead(in: audio)` | A compressor and a thick fuzz into a clean loud amp, an echo and a hall: long singing leads. | `trim` 0 to 4, 1; `squeeze` 0 to 1, 0.5; `output` 0 to 1, 0.144; `drive` 0 to 1, 0.65; `tone` 0 to 1, 0.63; `echo` 0 to 1, 0.4; `repeats` 0 to 0.8, 0.4; `reverb` 0 to 1, 0.3; `level` 0 to 1, 0.204 |
| `rig.shoegaze(in: audio)` | A wall of fuzz that drifts in pitch, with reversed-style swells and a long wash: shoegaze. | `trim` 0 to 8, 2; `sens` 1 to 30, 8; `drive` 0 to 1, 0.7; `tone` 0 to 1, 0.49; `glide` 0 to 2, 1; `reverse` 0 to 1.5, 0.8; `reverb` 0 to 1.5, 0.7; `bloom` 0 to 1, 0.6; `level` 0 to 1, 0.159 |
| `rig.triplet_haze(in: audio)` | An edge-of-breakup combo with octave shimmer echoes in quarter-note triplets, into a long hall. | `trim` 0 to 4, 1; `cable` 100 to 3000, 600; `od_on` 0 to 1 in whole numbers, 1; `drive` 0 to 1, 0.12; `tone` 0 to 1, 0.5; `od_level` 0 to 1, 0.7; `volume` 1 to 10, 4.5; `treble` 0 to 1, 0.5; `bass` 0 to 1, 0.5; `bright` 0 to 1 in whole numbers, 1; `level` 0 to 1, 0.0836; `echo` 0 to 1, 0.5; `repeats` 0 to 0.85, 0.55; `shimmer` 0 to 1, 0.5; `glow` 0 to 1, 0.3; `reverb` 0 to 1, 0.45 |
| `rig.funk_quack(in: audio)` | A compressor and an envelope filter that quacks as you dig in, into a clean amp: funk. | `trim` 0 to 4, 1; `volume` 1 to 10, 4; `treble` 0 to 1, 0.5; `bass` 0 to 1, 0.5; `bright` 0 to 1 in whole numbers, 1; `level` 0 to 1, 0.19; `squeeze` 0 to 1, 0.6; `output` 0 to 1, 0.137; `sens` 0 to 1, 0.6; `peaky` 0 to 1, 0.9; `mode` 0 to 2 in whole numbers, 1; `range` 0 to 1 in whole numbers, 1; `down` 0 to 1 in whole numbers, 0 |
| `rig.barberpole(in: audio)` | Echoes that spiral up (or down) in pitch and dissolve, each repeat a few Hz further on. | `trim` 0 to 4, 1; `volume` 0.5 to 10, 2; `shift` -50Hz to 50Hz, 4Hz; `time` 50ms to 1.3s, 300ms; `repeats` 0 to 0.95, 0.75; `wet` 0 to 1.5, 0.8; `level` 0 to 1, 0.517 |
| `rig.grain_cloud(in: audio)` | Scatters your last 1.3 s as a cloud of short grains, an octave down to an octave up. | `trim` 0 to 4, 1; `volume` 0.5 to 10, 2; `hold` 0 to 1 in whole numbers, 0; `density` 1 to 40, 6; `spread` 0 to 1, 0.7; `pitchy` 0 to 1, 0.6; `damp` 1kHz to 16kHz, 7kHz; `wet` 0 to 2, 0.8; `dry` 0 to 1, 0.7; `level` 0 to 1, 0.621 |
| `rig.one_world(in: audio)` | A clean amp that shimmers an octave up, into a long dark hall, with a slow chorus. | `trim` 0 to 4, 1; `volume` 0.5 to 10, 2; `level` 0 to 1, 0.334 |
| `rig.chord_strings(in: audio)` | Six tuned strings that ring along with anything you play: A minor 9 for a bar, then F major 9. | `trim` 0 to 4, 1; `volume` 0.5 to 10, 2; `ring` 0.9 to 0.998, 0.99; `damp` 1kHz to 12kHz, 5kHz; `wet` 0 to 2, 0.8; `dry` 0 to 1, 0.7; `level` 0 to 1, 0.401 |
| `pedal.clean_boost(in: audio)` | A clean boost, up to 26.7 dB: louder and nothing else, until it runs out of battery at 3 V. | `drive` 0 to 1, 0.5; `level` 0 to 1, 0.6 |
| `pedal.clean_blend(in: audio)` | A transparent drive: the clean guitar with a clipped middle blended under it. | `drive` 0 to 1, 0.5; `tone` 0 to 1, 0.5; `level` 0 to 1, 0.1 |
| `pedal.mid_drive(in: audio)` | A mid-hump overdrive: the clean note, plus its middle clipped soft. | `drive` 0 to 1, 0.5; `tone` 0 to 1, 0.5; `level` 0 to 1, 0.32 |
| `pedal.op_amp_dist(in: audio)` | A hard distortion, from grit to a wall: a slow amplifier into diodes, then one filter. | `drive` 0 to 1, 0.5; `tone` 0 to 1, 0.5; `level` 0 to 1, 0.12 |
| `pedal.round_fuzz(in: audio)` | A round, woolly fuzz of two germanium transistors that cleans up with the guitar's volume. | `drive` 0 to 1, 0.5; `level` 0 to 1, 0.35 |
| `pedal.wall_fuzz(in: audio)` | A sustaining wall of fuzz: a push into two soft clippers in a row, then a scoop. | `drive` 0 to 1, 0.5; `tone` 0 to 1, 0.5; `level` 0 to 1, 0.32 |
| `pedal.vibe(in: audio)` | A photocell vibe: four unequal all-pass stages that one lamp sweeps, for a slow throb. | `rate` 0.3Hz to 7.6Hz, 1.6Hz; `depth` 0 to 1, 0.7; `mix` 0 to 1, 0.5; `level` 0 to 2, 1.3 |
| `pedal.phase(in: audio)` | A four-stage phaser: two notches that sweep together, and a hump between them. | `rate` 0.05Hz to 8Hz, 0.5Hz; `depth` 0 to 1, 0.5; `q` 0 to 0.6, 0.4; `level` 0 to 2, 1 |
| `pedal.chorus(in: audio)` | A bucket-brigade chorus: one short delay that slides at an even pace, darker than the sound it doubles. | `rate` 0.1Hz to 3.5Hz, 0.8Hz; `depth` 0 to 1, 0.5; `mix` 0 to 1, 0.5; `level` 0 to 2, 1.3 |
| `pedal.tape_echo(in: audio)` | A tape echo: repeats that waver, darken and soften, up to an echo that never stops. | `time` 60ms to 600ms, 330ms; `repeats` 0 to 1.1, 0.45; `wobble` 0 to 5, 1; `damp` 800Hz to 8kHz, 2kHz; `mix` 0 to 1, 0.35; `level` 0 to 2, 1.3 |
| `pedal.spring(in: audio)` | A spring reverb: each echo is a chirp, for the highs run slower along a coil than the lows. | `tail` 0 to 0.95, 0.9; `tone` 1kHz to 5kHz, 4kHz; `mix` 0 to 1, 0.3; `level` 0 to 2, 1.2 |
| `pedal.shimmer(in: audio)` | A hall whose tail climbs: each time round, what is ringing goes back in an octave higher. | `shine` 0 to 1, 0.6; `tail` 0 to 0.95, 0.85; `damp` 1kHz to 10kHz, 4kHz; `mix` 0 to 1, 0.4; `level` 0 to 1.5, 1.2 |
| `pedal.bloom(in: audio)` | A reverb that swells up behind a note after it is struck, and never answers at once. | `tail` 0.5 to 0.95, 0.85; `damp` 800Hz to 10kHz, 3kHz; `mix` 0 to 1, 0.4; `level` 0 to 2, 1.4 |
| `pedal.cloud(in: audio)` | What you just played in grains, out of order, some of them an octave up; `hold` keeps it. | `size` 40ms to 500ms, 180ms; `reach` 20ms to 1s, 700ms; `high` 0 to 1, 0.3; `hold` 0 to 1 in whole numbers, 0; `mix` 0 to 1, 0.5; `level` 0 to 2, 1.2 |
| `pedal.wide(in: audio)` | One ear hears you a few cents sharp and the other as much flat, a moment late. | `detune` 0 to 25, 9; `time` 5ms to 40ms, 14ms; `mix` 0 to 1, 0.5; `level` 0 to 2, 1.2 |
| `amp.clean_us(in: audio)` | A clean American combo, without its speaker: deep lows, a scooped middle and glassy treble. | `volume` 0 to 1, 0.5; `treble` 0 to 1, 0.5; `bass` 0 to 1, 0.5; `level` 0 to 1, 0.5 |
| `amp.chime_uk(in: audio)` | A chiming British combo, without its speaker: thin lows, bright, and breaking up early. | `volume` 0 to 1, 0.5; `treble` 0 to 1, 0.5; `bass` 0 to 1, 0.5; `level` 0 to 1, 0.5 |
| `cab.open_112(in: audio)` | A 1x12 guitar cabinet, for a clean combo: a bump at 120 Hz and a bite at 3 kHz. | `bright` 0 to 1, 0.5; `level` 0 to 1, 0.5 |
| `cab.closed_412(in: audio)` | A 4x12 guitar cabinet, for a loud amp: thick lows, a dip at 1 kHz, a hard top. | `bright` 0 to 1, 0.5; `level` 0 to 1, 0.5 |
<!-- /docgen:library -->

## Stdlib stages

`|>` = takes the piped signal as its first arg. **Args are dimensioned**: `arg:Hz`
needs a frequency literal (`8kHz`), `arg:s` a time (`220ms`), `arg:dB` a level
(`-12dB`). A bare number is a dimensionless `Real` and **won't coerce** —
`delay(0.25)` fails with `expected Quantity<s>, found Real`; write `delay(250ms)`.
Unmarked args (q, mix, depth, drive, ratio, sustain, fb) are bare `Real`s.

**A dB value is a level, not a gain.** It goes where a stage or a knob is in dB
(`peak`'s `gain`, `comp_gain`'s `thresh`). `saw(note) * -6dB` is an error: write the gain,
`saw(note) * 0.501`, or `x * pow(10, level / 20dB)` for a knob in dB.

<!-- docgen:stages -->
**Sources**

| Call | Notes |
|---|---|
| `saw(freq:Hz)` |  |
| `saw_naive(freq:Hz)` | cheap; aliases above ~2 kHz |
| `square(freq:Hz)` |  |
| `tri(freq:Hz)` | bipolar ±1; an LFO at sub-audio rates |
| `pulse(freq:Hz, width)` | width 0..1 duty |
| `sine(freq:Hz)` | bipolar ±1; an LFO at sub-audio rates |
| `phasor(freq:Hz)` | raw 0..1 ramp |
| `noise(seed)` | white; seed is a const, and 0 is silent |
| `noise_pink(seed)` | pink, -3 dB/oct |

**Filters**

| Call | Notes |
|---|---|
| `\|> lpf(fc:Hz, q)` |  |
| `\|> hpf(fc:Hz, q)` |  |
| `\|> bpf(fc:Hz, q)` |  |
| `\|> ladder(fc:Hz, q)` | 4-pole ladder low-pass; self-osc near q=1 |
| `\|> onepole_lp(pole)` | pole 0..1, not Hz: nearer 1 is darker |
| `\|> allpass_fc(fc:Hz)` |  |
| `\|> peak(fc:Hz, gain:dB, q)` | parametric bell; gain in dB |
| `\|> dc_block()` | removes DC offset |

**Envelopes**

| Call | Notes |
|---|---|
| `ar(attack:s, release:s, gate)` |  |
| `adsr(attack:s, decay:s, sustain, release:s, gate, trig)` | attack on gate-rise or trig-edge; struck by `trig` alone it finishes the attack, then releases |
| `\|> env_follow(time:s)` | amplitude follower |
| `\|> smooth(time:s)` | one-pole glide, 99% of the way after `time` |

**Saturation & shaping**

| Call | Notes |
|---|---|
| `\|> tanh(drive)` | soft clip |
| `\|> tape_sat(drive, bias)` | asymmetric |

**Dynamics**

| Call | Notes |
|---|---|
| `comp_gain(key, thresh:dB, ratio, attack:s, release:s)` | a gain ≤ 1, not audio: x * comp_gain(x, …); hard knee |

**Delay & reverb**

| Call | Notes |
|---|---|
| `\|> delay(time:s)` | fractional, by a parabola through three samples; at most 1.365 s, as all of these but `scan`, `tape` and `fdn8` |
| `\|> delay_fb(time:s, fb)` | feedback, below 1 |
| `\|> delay_thiran(time:s)` | fractional, by an all-pass: level at every pitch, so a string looped through it keeps its top |
| `\|> delay_mod(time:s, depth:s, rate:Hz)` | modulated tap |
| `\|> scan(rec, len:s, pos:s)` | the last `len` (a constant or a part of `bar`, at most 4 s), read `pos` back; records while `rec` is above 0.5, else keeps what it has; `pos` wraps at `len`, with a 3.5 ms fade; while recording, a `pos` falling into the head is blended across it (5 ms) |
| `\|> tape(rec, len:s, pos:s, speed, trig)` | a loop `len` long: `rec` 1 records, 0 keeps what is there; `trig` jumps the playing to `pos`; `speed` 1 as played, 0.5 half, -1 backwards |
| `\|> allpass_1(time:s, gain)` | Schroeder allpass |
| `\|> fdn8(room, damp:Hz, fb)` | 8-line FDN, wet only; damp in Hz; fb below 1 sets the decay |

**Modulation**

| Call | Notes |
|---|---|
| `\|> tremolo(rate:Hz, depth)` |  |
| `\|> vibrato(rate:Hz, depth)` |  |
| `\|> chorus(rate:Hz, depth)` |  |
| `\|> flanger(rate:Hz, depth, fb)` | feedback, below 1 |
| `\|> phaser(rate:Hz, depth, stages)` |  |

**Stereo (mono → stereo)**

| Call | Notes |
|---|---|
| `\|> pan(pos)` | equal-power; pos -1..1 |
| `\|> binaural(az, el)` | spherical-head spatialiser; az/el -1..1 |

**Composite voices**

| Call | Notes |
|---|---|
| `karplus(freq:Hz, decay, trig)` | decay is bare, below 1 |

**Math & utility**

| Call | Notes |
|---|---|
| `sin(x)` |  |
| `cos(x)` |  |
| `exp(x)` |  |
| `ln(x)` | natural log |
| `tan(x)` |  |
| `sqrt(x)` |  |
| `pow(x, y)` | x to the power y |
| `abs(x)` |  |
| `floor(x)` | round toward -inf |
| `min(a, b)` |  |
| `max(a, b)` |  |

**Written in fugue**

| Call | Notes |
|---|---|
| `clamp(x, lo, hi)` | `x` held between `lo` and `hi`; if they cross, `lo` wins |
| `lerp(a, b, t)` | from `a` to `b` as `t` goes from 0 to 1, and held there |
| `mod(a, b)` | what is left of `a` after whole `b`s: never negative for a positive `b`, so -1 becomes 11 in 12 |
| `fract(x)` | how far `x` is above the whole number below it |
| `ceil(x)` | the next whole number up |
| `sign(x)` | -1, 0 or 1 |
| `round(x)` | the nearest whole number, a half going away from 0 |
| `latch(x, t)` | `x` as it was when `t` last rose past 0.5, and 0 before that: `latch(noise(3), trig)` is a new number for each note |
| `comb_ff(x, t, g)` | `x + g * (x \|> delay(t))`, `g` held between -1 and 1 |
| `bit_crush(x, bits)` | `x` on a grid of that many bits, 1 to 24 |
| `rc_low(x, fc)` | `x` through one resistor and one capacitor: what is under `fc`, falling 6 dB an octave above it |
| `rc_high(x, fc)` | the rest of `x`: what is over `fc`, falling 6 dB an octave below it |
| `up(x)` | eight points of each sample of a mono `x`, for a clipper to work on: `x \|> up \|> tanh(9) \|> down` |
| `down(xs)` | those eight back to one, the two together five samples late: the dry sound beside it is `@5(x)` |
| `diodes(x, top)` | a mono `x` clipped soft, as by two diodes: never over `top`, antialiased, and as late as `down` |
| `rails(x, low, high)` | a mono `x` cut flat at `low` and at `high`, antialiased, and as late as `down` |
<!-- /docgen:stages -->

> ⚠ `fdn8`'s `room` (`fdn8(2.5, 3kHz, 0.4)`) and `karplus`'s `decay` are bare `Real`s, not times.

> ⚠ **A loop's gain is below 1.** `fb` in `fdn8`, `delay_fb` and `flanger`, and
> `karplus`'s `decay`, written as 1 or more (or −1 or less) is a compile error: the
> loop would never die away. 0.93 is a long hall in `fdn8`, 0.999 all but a freeze. A
> knob or a signal that gets to 1 as it plays is held at 0.999 (`flanger`: 0.99).

## Banks — width-N signals

A **bank** is N scalar wires travelling together under one name — a width-N
signal. **Brackets = data, parens = signals:** `(a, b, …)` builds a bank from N
signals; `[…]` is compile-time-const data (numbers
only). Width is inferred, never declared — mono is `bank(1)`, **stereo is a
`bank(2)`** (`pan` / `binaural` produce one).

| form | width | meaning |
|---|---|---|
| `(e1, …, eN)` | N | **bank construction** — N signals side by side |
| `[c1, …, cN]` | N | **const vector** — compile-time numbers; zips per lane; `coefs[i]` folds |
| `[[…],[…]]` | — | **const matrix** — named at the top level (`W = [[…],[…]]`) or written in place (`mix([[…],[…]])`); so are `hadamard(N)`, `householder(N)` |
| `x \|> fan(N)` | N | **widen** 1→N — N copies of one wire (zero cost); input must be width 1 |
| `bank \|> mix(M)` | rows(M) | **cross-lane mix** through a compile-time matrix; input width = cols(M) |
| `xs[i]` | 1 | **item `i`** of any list, counting from 0. A constant `i` is a whole number inside the list; a signal is rounded down and wraps |
| `M[k]` | cols(M) | **a row of a matrix**, as a const vector; `sum(bank * M[k])` is one row of `mix(M)` |
| `sum(bank)` | 1 | fold the lanes with `+` |
| `par(i, N, body)` | N | **N numbered copies** of `body`, one a lane; `i` is 0 … N−1 in them, a compile-time number |

- **Pointwise lift with 1-broadcast — the one composition rule.** Binary ops and
  stage calls lift over lanes: operands unify to the widest width W, a width-1 side
  **broadcasts** to W, and two differing widths > 1 are an error (*width mismatch:
  8-wide × 7-wide (widths must match, or one side must be width 1)*). A `[…]` param
  zips element i into lane i — `x |> delay([7ms, 3ms, 12ms])` is three delays, and a
  width-1 `x` widens to match.
- **Only `mix`, `sum`, `fan` and `xs[i]` cross lanes.** Pointwise ops never mix lanes.
  `mix(M)` does **not** broadcast — the input width must equal cols(M) exactly
  (*mix does not broadcast; use fan(8)*). `M` is a
  compile-time matrix, by its name or written in place.
- **A signal picks:** `steps[phasor(1 / bar) * 8]` is a step sequencer, `wave[phasor(note) * 256]` a wave table,
  `(a, b, c)[mode]` a choice and `(a, b)[x > 0.5]` an if: `b` when the test holds. The items all run,
  whichever is heard. With 8 items 8 is item 0 and −1 the last; an index that is no finite number reads item 0.
- **A list of constants may hold up to 4,096 numbers,** and one longer than 64 can only be picked from:
  `wave = par(i, 256, sin(6.2831853 * i / 256))`. Its items are made of numbers, `par` counters, names of constants,
  arithmetic, and stages with no memory (`sin`, `pow`, `abs`, `max`, …), and share one unit. A list of signals has at most 64.
- **A list may hold lists,** one level down and all of one width, to be picked from or added up and nothing else:
  `sum(par(i, 8, v[i] |> pan(p[i])))`, `((dry, dry), (l, r))[k]`.
- **`out` is width 1 or 2.** Anything wider is an error (*collapse with mix(M) —
  hardware out is stereo*).
- **Feedback wires may be banks.** A `feedback { }` block width-infers by fixpoint;
  a single-binding block is legal (equals `feedback name = value`).
- **A feedback wire has the unit of its line:** `feedback f = f + (note - f) * 0.001` is a frequency. A line that
  gives another unit than it is given (`feedback y = y * 2Hz`) is an error.
- **`let` inside `feedback { }`** names a value several wires share. It may read any
  wire (last sample's value) and any `let` above it, is computed once per sample, and
  is visible after the block like the wires are. `let` is only special there.

```fugue
H8 = hadamard(8)  // 8×8 matrix, named once

// one diffuser step: widen → per-lane delays → polarity flip → Hadamard mix
s1 = in |> fan(8) |> delay([7ms, 3ms, 12ms, 5ms, 14ms, 2ms, 10ms, 6ms]) |> mix(H8)
s2 = (s1 |> delay([23ms, 13ms, 29ms, 17ms, 11ms, 26ms, 15ms, 21ms]))
        * [1, -1, 1, 1, -1, 1, -1, 1]
    |> mix(H8)
```

- **`par` writes a stack of voices once:** partials, detuned oscillators, a filter bank.
  In the body `i` counts, indexes a list (`ratio[i]`) and seeds a noise
  (`noise(i + 1)`: copies with one seed are one noise). `sum(par(…))` brings them back
  to one wire.

```fugue
process bells(note, gate) voices 4 {
    ratio = [1.0, 2.76, 5.4, 8.93]
    out   = sum(par(i, 4, sine(note * ratio[i]) * ar(1ms, 900ms / (i + 1), gate) / (i + 1))) * 0.2
}
"c4 e4 g4 c5" -> bells -> out
```

The whole Signalsmith reverb is `verb` in `examples/songs/stillwater.fugue`.

## Literals

Unit suffixes (call args only): `Hz kHz us ms s dB` · `bpm` is the unit of `tempo` alone
(`tempo = 120bpm`) · notes: `c4 fs3 bb1` (`c4` = middle C) ·
chords: `Bbm9 Cmaj7`. Inside a pattern quote, numbers are bare (no suffix).

## Limits

Literals that size memory or a loop have a ceiling; past it the line is a compile
error that names the bound.

<!-- shared:limits -->
| literal | at most |
|---|---|
| `voices N` | 64 |
| `@n(x)` | 2097152 samples (`1 << 21`, 43.69 s) |
| the time of `delay`, `delay_fb`, `comb_ff`, `allpass_1`, `delay_thiran`; `delay_mod`'s `time` plus `depth` | 1.365 s |
| `tape`'s `len` | 43.69 s |
| `scan`'s `len`, a constant or a part of `bar` | 4 s |
| `fan(N)`, `par(i, N, …)`, `hadamard(N)`, `householder(N)`; the rows and the columns of `[[…],[…]]` | 64 lanes |
| `tempo` | 1000bpm (and above 0) |
| an integer in a pattern transform (`iter(n)`, `every(n, f)`, each side of `a/b`) | 1024 |
| `octave(k)` | ±10 |
| one pattern: the copies `off`, `every`, `chunk`, `palindrome` and `iter` make of it, multiplied along the pipeline | 16384 parts |
| one pattern: the steps it may play in one block of audio (128 frames in the browser), every layer counted; `rev` reads its cycle whole | 65536 |
| the graph of one file: every number, knob, operator and stage is a node, once per lane, before `voices` copies it | 32768 nodes |
| working out the tables of one file, all together: every number, name and operator of an item is a step, once per item | 2097152 steps |
| a quote with its `a(k,n)` rhythms written out | 16384 characters |
| nesting in one expression (each bracket, call and chained operator is a level) | 256 |
| nesting in one pattern, its quote and its transforms (`iter` counts as two) | 263 |
<!-- /shared:limits -->

A knob passed straight to one of those times must end its range inside the limit. A
signal, or a knob inside arithmetic, that goes past it as it plays is held at the limit.
A time picked from a list counts for its longest item, and one that a division by 0 makes
endless, the 0 written or in a list, is refused.
For a longer echo add delays up: `x |> delay(1s) |> delay(1s)`.

## Live editing

- **⌘↵ / Ctrl+Enter (playground) or a save (`fugue-play`) recompiles the whole file.** What was
  there keeps its state (oscillator phase, envelopes, delay tails, held notes); what the
  edit adds starts fresh. An edit that does not compile is reported and the last good
  version keeps playing.
- **A stage is known by its line's name and its number among its kind, from the source on.**
  Put `|> tremolo(3Hz, 0.5)` or `* 0.5` at the end, a stage in the middle, or `0.5 *` in front:
  the rest plays on. Rename a line, or put `env *` or `y +` in front, and it starts again.
- **A pattern edit is heard at its next step, in the bar that is playing.** The place in
  the bar stays; a note already sounding plays to its end.
- **`//` comments a line.** Commenting a voice's *feed* line (`"…" -> bass`) silences a
  triggered voice. Commenting its *send* (`bass -> out`) mutes it: the voice goes on unheard
  until the file is started again, and the send put back before then finds it where it has got to.
- **Stop** — the playground's stop button closes the audio; Play starts the file from the top.

## Layout

A statement ends with its line, and two on one line need a `;` between them. A line that starts
with `|>`, `->`, `+`, `*`, `/` or a comparison goes on from the one above. A line that starts with
`-`, `(` or `[` is a new statement in the score (`-lfo -> v.k`), and goes on from the one above
inside a body or any bracket. So a long route breaks before its operators, except before a `-`.

There is one way to lay a patch out and no options. **⇧⌥F** (Shift+Alt+F) in the
playground and `fugue-play --fmt <file>…` apply it.

- Four spaces for a body, one space round `=`, `->`, `|>` and the arithmetic
  operators, one after a comma: `[1, 2]`. `3/2` is one number and stays shut.
- Neighbouring lines form a table: the `=`, a knob's default and its `|>`, a route's
  `->`, trailing comments. A blank line ends the table; you choose where those go. `process`
  lines are not one: `process kick = drums.kick` has one space round its `=`.
- Code is at most 100 columns wide. A longer line breaks before its loosest operator,
  and at every other one as loose (a `-` in the score excepted). A line that a table would push past 100 is left out
  of it. Only a long quote, list or knob runs over.
- Break a line yourself and it stays broken, in the same way; join it and it stays joined.

It changes white space and nothing else (a `;` counts as white space). The
patch it gives back is the same patch, every comment is where it was, and a second run
changes nothing. A file that does not compile is left as it is, with the error.

## Not here (so you aren't surprised)

No stored samples (every sound is made while it plays; a piece is text), no imports, no
song-form construct beyond masks on sends, no spectral effects, and one tempo for a piece. See [`SPEC.md`](./SPEC.md#9-what-is-not-here).

---

## Coming from Tidal or Faust

What you may write first, and what fugue has for it. Each form on the left is an error, or plays something else.

| From | You may write | Write |
|---|---|---|
| Tidal | `"bd ~ sn ~"`, `"x ~ x ~"` | a drum is a process, and takes `1` and `~`: `"1 ~ 1 ~" -> kick` |
| Tidal | `a!3`, `a@2`, `a/2` in a quote | `a a a`, written out; `a _`, held over the next step; `\|> slow(2)` outside the quote |
| Tidal | `{a b, c}`, `a\|b`, `0..7`; `a, b` and `<a, b>` | none of the first three is here; both at once is `[a,b]`, in square brackets |
| Tidal | `late(0.125)`, `off(125ms, f)` | parts of a cycle, as fractions: `late(1/8)`, `off(1/16, f)` |
| Tidal | `# lpf 800`, `jux rev` | a pattern on a knob, `"800" -> v.cut`; `off(0, rev)`, or two processes with a pan each |
| Tidal | a chord name straight into a process | `"<Am7>" \|> voicing -> keys`, and `voices N` on the process |
| Tidal | `note` as a number of semitones | it is a frequency in Hz: `note * 2` is an octave up |
| Faust | `saw(note) \|> lpf(c, q) * env` | `(saw(note) \|> lpf(c, q)) * env`: `\|>` binds loosest |
| Faust | `process = …;`, a last line that is the output | `process v() { out = … }`, then `v -> out` |
| Faust | `lpf(800, 0.5)`, `delay(0.25)` | a number in a call has its unit: `lpf(800Hz, 0.5)`, `delay(250ms)` |
| Faust | `x ^ 2`, `x'`, `x@10` | `pow(x, 2)`, `@1(x)`, `@10(x)` |
| Faust | `x \|> room()`, one process inside another | a function, `room(x) = …`; or two processes and a send, `pad -> room` |

### Names that are something else here

<!-- docgen:wrong-names -->
| natural guess | real form |
|---|---|
| `lfo` | an LFO is a slow `sine(freq)`, bipolar ±1; drive a param as `center + sine(freq) * depth` |
| `follow` | write `env_follow(sig, time)`, the signal first |
| `compress` / `comp` | gain reduction is `x * comp_gain(x, thresh, ratio, attack, release)`; `comp_gain` returns a gain, not audio |
| `limit` | a limiter is `x * comp_gain(x, thresh, ratio, attack, release)` with a high ratio and a short attack |
| `clip` | clip hard with `clamp(x, lo, hi)` or softly with `tanh(x, drive)` |
| `fold` | there is no wavefolder; shape with `abs(x)`, `min(a, b)`, `max(a, b)` or `clamp(x, lo, hi)` |
| `comb` | write `comb_ff(x, time, gain)` for a feed-forward comb, `delay_fb(x, time, fb)` for one with feedback |
| `svf` / `biquad` | write the response you want: `lpf(x, fc, q)`, `hpf(x, fc, q)`, `bpf(x, fc, q)`, or `peak(x, fc, gain, q)` for a bell |
| `perlin` | the random source is `noise(seed)`, its seed a whole number (`noise(42)`) |
| `perc` | a percussive envelope is `ar(attack, release, gate)`, or `adsr(attack, decay, sustain, release, gate, trig)` to re-strike |
<!-- /docgen:wrong-names -->

Whole pieces to read: `examples/songs/slipstream.fugue` for the routing, and
`examples/learn/curriculum/07-arrange.fugue` for parts brought in and out by the bar. A test renders every example.
