# fugue

*Sound and score in one text file. It keeps playing while you change it.*

> Every `fugue` block here is a whole piece, and a test compiles it. The list of every stage, library item and limit is
> `docs/CHEATSHEET.md`.

## 1. What fugue is

A whole piece of music, its sounds and its song, is one text file. A **process** makes or shapes sound. A **pattern**,
in quotes, says when and what. `|>` passes a thing through another, and `->` sends a thing into another.

```fugue
tempo = 92bpm

process kick = drums.kick { decay = 200ms; drive = 3 }
process hall = fx.hall { level = 0.5 }

process bass(note, gate, trig, duck: audio) {
    cut = param.log(60Hz, 1kHz) 185Hz |> smooth(10ms)
    dip = 1 - min(env_follow(duck, 60ms) * 4, 0.8)
    out = (saw(note) |> ladder(cut, 0.5)) * adsr(10ms, 100ms, 0.6, 300ms, gate, trig) * dip * 0.6
}

process keys(note, gate, trig) voices 6 {
    out = (saw(note) |> lpf(1.2kHz, 0.5)) * adsr(20ms, 400ms, 0.4, 900ms, gate, trig) * 0.1
}

// what each one plays
"1 ~ ~ ~ 1 ~ ~ 1" |> every(4, rev)                  -> kick
"<Am9 Fmaj7>" |> n("0 ~ ~ 2 ~ ~ 4 ~") |> octave(-1) -> bass
"<Am9 Fmaj7>" |> voicing                            -> keys
185Hz + sine(0.07Hz) * 100Hz                        -> bass.cut
kick                                                -> bass.duck

// where it is heard
kick             -> out
bass             -> out
keys |> pan(0.2) -> out
keys             -> hall
hall             -> out
```

Nothing is heard until it is sent: without `kick -> out`, the kick only ducks the bass.

The language stands on five pillars, a section to each: **signals and the past**, **names and functions**, **lists**,
**patterns**, and **processes and the score**. Definitions and score lines stand in any order. Inside a body, a line
reads only the lines above it. In each place a name is bound once. A statement ends with its line, and two on one
line need a `;` between them. A line that starts with `|>`, `->`, `+`, `*`, `/` or a comparison goes on from the line
above. One that starts with `-`, `(` or `[` is a new statement in the score, and goes on from the line above inside a
body or any bracket. `//` and `/* */` are comments. A piece runs at 48,000 samples a second and comes out in stereo, and
the same file gives the same samples on every machine.

## 2. Signals and the past

**A signal is one number for every sample.** A constant is a signal that never changes. A knob is one that a hand or the
score moves. A gate is 1 while a note is held, and a trigger is 1 for one sample; both are ordinary numbers in
arithmetic. There is no second kind of value, and no second rate to choose. The compiler works out a signal's
**width**, how many lanes it has (§4), and its **unit**.

**Units are checked, and multiply through.** `440Hz` and `2kHz` are frequencies; `5ms`, `0.5s`, `500us` times; `-12dB` a
level; `0.7` a plain number. `delay(0.25)` is an error, `delay(250ms)` is not. One over a time is a rate, and the
reverse: `sine(1 / bar)`, `delay(1 / note)`. A level is not a gain: for `x * -6dB` write `x * 0.501`. To drop a unit,
divide by it: `note / 1Hz`.

**Operators, loosest first:** `|>`; then `<` `>` `<=` `>=` `==` `!=`, which give 1 or 0; then `+` `-`; then `*` `/`;
then a minus sign; then a call, an index and `@`. `x |> f(a)` is `f(x, a)`. Since `|>` is loosest, a chain is bracketed
before it is multiplied: `(saw(note) |> lpf(1kHz, 0.7)) * env`. *And* is `a * b`, *or* `max(a, b)`, *not* `1 - a`.

**A stage is a function of signals that ships with fugue**: `saw`, `lpf`, `adsr`, `delay`. The sound it shapes comes
first, so it stands in a chain. An LFO is a slow `sine`, from −1 to 1. `bar` is the length of a bar as a time, so
`delay(bar / 8)` is an eighth note; when an edit changes `tempo` it glides. `sr` is 48000Hz.

**`@n(x)` is `x`, n samples ago**, and zero before the start. `n` is a whole constant: `@480(x)`, or by name or in
brackets, `@gap(x)`, `@(48 * i)(x)`, `@0(x)`. **`feedback y = …` lets `y` stand on its own right-hand side, meaning its
last sample.** After the line, `y` is this sample's. Its unit is that of its right-hand side. Every filter, oscillator,
envelope and echo can be written with these two.

```fugue
// a plucked string: a burst that goes round a delay one period long
process string(gate) {
    freq = param.log(110Hz, 880Hz) 220Hz
    pick = noise(7) * ar(0.1ms, 1ms, gate) * 0.4
    feedback s = pick + (s |> lpf(4kHz, 0.5)) * 0.99 |> delay(1 / freq)
    out  = s * 0.5
}

"1 ~ ~ ~" -> string -> out
```

Signals that hear each other share a block, `feedback { a = …; b = … }`. In it, `let` names a value of this sample that
they share, with no memory of its own.

**A strike can be counted, delayed and joined.** `feedback n = n + trig` counts, and is already 1 on the first strike;
`@1200(trig)` is the strike 25 ms later; `max(a, b)` joins two. A slot that waits for a strike fires when its input
rises past 0.5, so any signal can strike: `karplus(220Hz, 0.99, sine(2Hz) > 0)`. The bare `trig` where a gate belongs,
or the reverse, is an error. **`latch(x, t)` is `x` as it was when `t` last struck**, and 0 before the first strike:
`latch(noise(3), trig)` is a new random number for each note.

| Stage | For | Holds | Reads |
|---|---|---|---|
| `delay(x, t)` | echoes, vibrato | 1.365 s, always recording | `t` ago |
| `scan(x, rec, len, pos)` | grains, freezing, a wave table made of sound | up to 4 s; can be frozen | `pos` behind the record head |
| `tape(x, rec, len, pos, speed, trig)` | a long looper | up to 43.69 s, round and round | from a play head that moves at `speed`; `trig` sends it to `pos` |

`t` and `pos` may move every sample, and both read between samples: `x |> delay(5ms + sine(1Hz) * 2ms)` is a vibrato.
**`scan`** records while `rec` is above 0.5, and a fixed `pos` is then a fixed distance in the past. Otherwise its head
stops, and `pos` from 0 (what was last recorded) to `len` reaches all that is held. `pos` wraps at `len`. Where it
wraps, and where `rec` starts or stops, the old sound fades into the new for 3.5 ms; a jump of `pos` inside `len` is not
faded, so a grain has a window of its own. While it records, a `pos` that falls is about to go through the head,
from the newest sound to the oldest: over the last 5 ms of the way what is `len` further back is blended in, and no
click is left. A `pos` that comes so close and turns back has heard some of it too, unless it falls by under an
eightieth of a sample a sample. `len` is a constant, `bar`, or arithmetic on the two (`bar / 2`), of at most
4 s: a loop of one bar stays one at any tempo from 60bpm up. Each lane has a buffer of its own, so eight grains over 2 s
are eight buffers of 2 s.

```fugue
grain(x, rec, speed, i) {
    rate = 4Hz + i * 0.7Hz
    p    = phasor(rate)                                  // this grain's life, 0 to 1
    from = latch(noise(i + 1), @1(p) > p) * 0.4s + 0.7s  // a new place each time round
    out  = scan(x, rec, 2s, from + (speed - rec) * (1 - p) / rate) * sin(3.1416 * p)
}

process cloud(in: audio) {
    hold = param.step(0, 1) 0
    out  = sum(par(i, 8, in |> grain(1 - hold, 2, i) |> pan(i / 3.5 - 1))) * 0.4
}

live -> cloud -> out
```

To play at `speed`, `pos` falls by `speed - rec` seconds each second, for the head itself moves at `rec`. So the cloud
is an octave up both live and frozen.

## 3. Names and functions

**A name means its definition.** Where a thing may be written, a name for it may be written instead. A name bound nearer
wins: an argument, port, knob or line of the body, then the file's own, then what ships with fugue. `live`, `bar` and
`sr` are the language's own, and nothing else takes them. A top-level name that nothing reads is allowed.

| At the top level | Is seen in |
|---|---|
| a constant: a number, a list of numbers, a matrix | the score, bodies and functions |
| a pattern, `line = "0 2 4"` | the score, wherever a quote may stand |
| a moving signal, `lfo = sine(0.2Hz)` | the score only: a copy in each body could fall out of step after an edit |
| a function | everywhere |

**With arguments, a name is a function**, on one line or in a block that ends in `out`.

```fugue
root = 55Hz

warm(x, amount) = x |> tanh(1 + amount * 4) |> lpf(3kHz, 0.7)

wah(x, amount) {
    swell = env_follow(x, 20ms) * amount
    out   = x |> bpf(400Hz + swell * 2kHz, 2)
}

process lead(note, gate, trig) {
    tone = (saw(note) + saw(root)) |> wah(0.8) |> warm(0.3)
    out  = tone * adsr(5ms, 100ms, 0.5, 200ms, gate, trig)
}
```

1. A call is replaced by its definition when the file is compiled. No function exists while it plays.
2. An argument is worked out once, however often the body reads it. Each call has its own memory.
3. Width and unit come from the arguments, so one definition serves mono, stereo and eight lanes. An argument used where
   a constant must stand (the count of `par` or `@`, a seed, a matrix) must be constant in the call.
4. It sees its arguments, the top-level constants and functions, `bar` and `sr`. It does not see the ports or knobs
   of the process that calls it: pass them. It has none of its own.
5. It is defined at the top level and may not reach itself, directly or round a loop.
6. It may not take the name of anything that ships, `lpf` and `lerp` among them: that is an error. A name means one
   thing in every file.
7. A name before `(` is a function, and any other is a value. So a knob called `mix` hides nothing.

**A function of a pattern is the same thing**, in either form: `answer(p, k) = p |> rev |> octave(k)`. **Some of what
ships is itself fugue text** and is called no differently.

| Ships as text | Meaning |
|---|---|
| `clamp(x, lo, hi)`, `lerp(a, b, t)` | held between two values; from `a` to `b` as `t` goes from 0 to 1, and held there |
| `mod(a, b)`, `fract(x)` | `a - b * floor(a / b)`, never negative for a positive `b`; `x - floor(x)` |
| `round(x)`, `ceil(x)`, `sign(x)` | the nearest whole number, a half going away from 0; the next above; −1, 0 or 1 |
| `latch(x, t)`, `comb_ff(x, t, g)` | above; `x + g * (x \|> delay(t))` |
| `bit_crush(x, bits)` | `x` rounded to a grid of that many bits |
| `up(x)`, `down(xs)` | eight points of each sample, for a clipper to work on, and back to one |
| `rc_low(x, fc)`, `rc_high(x, fc)` | what one resistor and one capacitor keep under `fc`, and over it: 6 dB an octave |
| `diodes(x, top)` | a soft clipper that never passes `top`, antialiased and so five samples late |
| `rails(x, low, high)` | `x` cut flat at both, antialiased and as late |

A hard clipper makes overtones too high for the sample rate, which fold back as tones nobody played.
`x |> up |> tanh(20) |> down` keeps most of them out, and comes five samples late: the dry sound beside it is `@5(x)`.
What stands between the two has no memory. A loop that clips inside itself is a function of one step, called eight
times.

## 4. Lists

**A list is many signals under one name, and what you do to it you do to each.** Mono is a list of one, stereo of two.

| Form | Gives |
|---|---|
| `(a, b, c)`; `[1, 2, 3]` | signals side by side; numbers, fixed when the file is compiled |
| `par(i, N, e)` | N copies of `e`; in them `i` is 0, 1, … N−1, a constant |
| `x \|> fan(N)` | N copies of `x` |
| `xs[i]`; `sum(xs)` | item `i`; the items added |
| `xs \|> mix(M)` | one output for each row of the matrix `M`: `sum(xs * M[0])`, `sum(xs * M[1])`, … |

**Work goes lane by lane, one lane spreads to many, and two different widths above one are an error.** So
`x |> delay([7ms, 3ms, 12ms])` is three delays of one sound, and `sum(par(i, 3, sine(note * ratio[i]) / (i + 1)))` is
the start of a bell. Only `sum`, `mix` and `xs[i]` let lanes meet. All the items of a list share one unit. A list of
signals has at most 64 lanes, and the `out` of a process one or two.

**A list may hold lists, one level down and all of one width.** Such a list can be picked from or summed, and nothing
else: `sum(par(i, 8, v[i] |> pan(p[i])))` is a stereo mix, `(dry, wet)[k]` a choice of two stereo sounds. If all its
numbers are constant it is a matrix, and `M[k]` is a row.

**A matrix is a way for lanes to hear each other.** It is a list of rows, `[[1, 0], [0, 1]]`, or one that is made for
you. In `hadamard(N)` every lane hears every lane, equally loud (N a power of two); in `householder(N)` every lane hears
itself and, equally, the sum of all. Both give back the energy they are
given. A matrix is named at the top level or written where it is used. This is the library's hall, with its four rounds
of echoes as one function called four times:

```fugue
diffuse(x, times, signs) = (x |> delay(times)) * signs |> mix(hadamard(8))
W = [[1, 0, 1, 0, 1, 0, 1, 0], [0, 1, 0, 1, 0, 1, 0, 1]]

process hall(in: audio) {
    tail  = param.lin(0.0, 0.95)    0.85 |> smooth(20ms)
    damp  = param.log(500Hz, 12kHz) 5kHz |> smooth(15ms)
    level = param.lin(0.0, 2.0)     1.0  |> smooth(20ms)

    s1 = in |> diffuse([7ms, 3ms, 12ms, 5ms, 14ms, 2ms, 10ms, 6ms], 1)
    s2 = s1
        |> diffuse([23ms, 13ms, 29ms, 17ms, 11ms, 26ms, 15ms, 21ms], [1, -1, 1, 1, -1, 1, -1, 1])
    s3 = s2
        |> diffuse([42ms, 55ms, 29ms, 49ms, 33ms, 59ms, 38ms, 51ms], [-1, 1, 1, -1, 1, -1, 1, 1])
    s4 = s3
        |> diffuse([78ms, 61ms, 104ms, 88ms, 69ms, 96ms, 58ms, 110ms], [1, 1, -1, 1, -1, 1, 1, -1])

    feedback y = delay(s4 + lpf(y |> mix(hadamard(8)), damp, 0.5) * tail,
                       [120ms, 128ms, 139ms, 149ms, 158ms, 172ms, 184ms, 198ms])

    // even lanes left, odd lanes right
    out = ((y |> mix(W)) * 0.25 + (s1 |> mix(W)) * 0.06) * level
}

live -> hall -> out
```

Written out by hand, the four rounds sound the same bit for bit. Eight echoes that hear
each other through the same matrix are one line, `y`, because a feedback signal may be a list. Since the matrix neither
adds nor loses energy, `tail` and `damp` alone set how the hall dies away.

**`xs[i]` takes any signal for `i`.** A signal is rounded down and wraps, so with eight items 8 is item 0 and −1 the
last; one that is not a finite number reads item 0. A constant index is a whole number inside the list, or an error.

```fugue
steps = [0, 3, 7, 10, 12, 10, 7, 3]
wave  = par(i, 256, sin(6.2831853 * i / 256))

process arp() {
    freq = 110Hz * pow(2, steps[phasor(1 / bar) * 8] / 12)
    mode = param.step(0, 2) 0
    out  = (saw(freq), square(freq), wave[phasor(freq) * 256])[mode] * 0.2
}

arp -> out
```

`steps` is a step sequencer, `wave` a wave table and `(a, b, c)[mode]` a choice, whose items all run whichever is heard.
`(a, b)[x > 0.5]` is `b` when the test holds and `a` when it does not.

**A list is a table when every item is constant**: made of numbers, a `par` counter, names of constants, arithmetic,
comparisons, and functions with no memory such as `sin`. A table holds up to 4,096 numbers, and one longer than 64 can
only be picked from. To read between two entries: `read(t, p) = lerp(t[p], t[p + 1], fract(p))`.

## 5. Patterns

**A pattern is a function of the cycle.** Ask it about any bar and it answers with events. It has no memory, so bar 500
does not depend on bar 499. One quote is one cycle, one cycle is one bar, and a bar is four beats at `tempo`. The model,
names and timing are TidalCycles', tested event for event; `docs/DIVERGENCES.md` has the differences.

| In a quote | |
|---|---|
| `a b c`; `[a b]` | steps that share the cycle evenly; steps inside one step |
| `~`; `_` | a rest: no event at this step; hold the step before |
| `[a,b]` | both at once: `[c4,e4]`. Each side of the comma may be a row of steps |
| `<a b>`; `a*3` | one each cycle, in turn; three in the space of one |
| `a(3,8)`; `a(3,8,2)` | three strikes spread as evenly as they go over eight steps; the same turned two steps to the left (`-2`, to the right) |
| `a?`, `a?0.3` | dropped half the time, or 0.3 of it |

An atom is a number, a note (`c#3`, `bb2`; `c4` is middle C) or a chord (`Bbm9`). **A number in a call has its unit; a
number in a quote never does.** Where the quote goes gives the unit, in Hz or in seconds: `lpf(400Hz, 0.7)`, but
`"400 900" -> bass.cut`, and `"0.05 0.2" -> pad.attack` is 50 ms and 200 ms.

| A quote sent to | reads a number as |
|---|---|
| a knob; a mask on a send | the knob's value; a gain |
| `scale` or `n` | a degree of the scale, or a note of the chord, from 0 |
| a process with a `note` port | a frequency above 0, in Hz. Melodies are written in note names |
| a process with only strikes, or a `.trig` | `1`, a strike; `0`, no strike. Any other number is an error that names `vel`, and a word or a note name is one that says to write `1` |

The notes that `scale`, `voicing` and `n` make are an error too at a process with no `note`, which would strike at each and
drop its pitch. A knob takes them, as numbers of Hz.

**A rest and a zero are different things.** `~` is no event: nothing is said at that step. `0` is an event whose value
is zero. What each does depends on where the quote goes (each cell was rendered):

| Quote | sent to a knob (`-> pad.level`) | as a mask (`pad * "…" -> out`) | sent to a drum (`-> kick`) |
|---|---|---|---|
| `"1 ~ 1 1"` | 1, and it **stays 1** through the rest: a knob holds its last value | off for step 2: a mask is open only while an event that is not zero sounds | strikes on steps 1, 3, 4 |
| `"1 0 1 1"` | 1, then 0, then 1 | off for step 2 | strikes on steps 1, 3, 4 |

A strike fires on an event that is not zero, and a mask opens on one, so there the two quotes are alike. At a knob they
are not: a rest leaves the knob where it was, and only a zero brings it down. Write `~` for a silence in a melody or a
rhythm. Write `0` when the pattern is a row of ons and offs, because then one name serves a drum, a mask and a knob:

```fugue
process kick = drums.kick
process bass() {
    level = param.lin(0, 1) 0.5
    out   = saw(55Hz) * level
}

beat = "1 0 1 1"
beat -> kick        // the kick strikes where the row says 1
beat -> bass.level  // and the bass is up on the same steps, down on the 0

kick -> out
bass -> out
```

With `~` in place of the `0` the kick would play the same and the bass would never come down. In a quote of degrees or
chord notes (`scale`, `n`) a `0` is the first one, and in a melody of frequencies it is an error: a rest there is `~`.

**A transform stands outside the quote**, after `|>`: for time, `fast(n)` `slow(n)` `late(t)` `early(t)` `rev` `iter(n)`
`palindrome` `swing_by(x, n)` `swing(n)`; for chance, `degrade` `degrade_by(p)`; now and then, `every(n, f)` `chunk(n, f)`; for
layers, `off(t, f)`; for length, `legato(x)`; for pitch, `scale("c:minor")` `octave(k)` `voicing` `n(i)`.

- **Times are counted in cycles**, not seconds, and written as fractions: `late(1/8)` is an eighth of a bar later. Each
  side of the fraction is at most 1024.
- **`f` is a transform without its input**, as `x |> f(a)` is `f(x, a)`: `every(4, rev)`, `off(1/8, octave(1))`, or one
  of your own, `every(4, answer(1))`. `every(4, f)` changes bars 1, 5 and 9.
- **`legato(x)`** makes each note `x` times as long: `legato(1/2)` is staccato, and above 1 a note runs over the next. In one
  voice the next strike takes over. It moves the end of the gate and nothing else, so it is an error where no note is held: on a knob,
  a mask, a `.trig`, or a process with no `gate`.
- **`voicing`** turns a chord into its notes. **`n(i)`** picks from them: `i` is a number, or a quote whose rhythm then
  plays. Both read chord names, so they come first. `scale` and `n` go on into the next octave past their top.
- **`swing_by(1/6, 4)`** is triplet swing on eighths, and `swing_by(1/6, 8)` on sixteenths; `swing(n)` is
  `swing_by(1/3, n)`, `early(t)` is `late` the other way, and `degrade` is `degrade_by(0.5)`. **Chance is fixed** by a
  step's time and its place in the quote, so a piece is the same each time it plays.

**A named pattern stands wherever a quote may.** What its atoms mean is settled where it is used.

```fugue
process bass = synth.acid_bass
process keys = synth.keys
process snare = drums.snare

line = "0 2 4 <7 9>"
answer(p, k) = p |> rev |> octave(k) |> legato(1/2)

line |> scale("c:minor") |> octave(-1)          -> bass
line |> scale("c:minor") |> every(2, answer(1)) -> keys
"~ 1 ~ [1 1(3,8)]"                              -> snare
"1 1 1 [1 0.3]"                                 -> snare.vel

bass  -> out
keys  -> out
snare -> out
```

**An accent is a pattern into `vel`**, as `snare.vel` is here, for a drum and a pitched voice alike: how hard each note is
struck, from 0 to 1. A note takes the step that is current when it is struck.

## 6. Processes and the score

`process NAME(PORTS) -> WIDTH voices N { BODY }` makes a process. The clauses stand in that order, and `-> WIDTH` and
`voices N` may be left out. Every process has a name and one `out`.

| Port | Carries | Read by |
|---|---|---|
| `note` | pitch in Hz, held from each onset | `saw(note)`; `note * 2` is an octave up |
| `gate`; `trig` | 1 while the note is held; 1 for one sample at each strike | `ar`; `karplus`, `latch`; `adsr` reads both, and struck by `trig` alone it finishes its attack |
| `vel` | how hard the note was struck, 0 to 1, held from its strike to the next; 1 when nothing feeds it | `out = … * vel` |
| `NAME: audio` | one lane of sound | any stage |
| `NAME: (audio, audio)` | two lanes: a stereo sound keeps its sides, a mono one feeds both | `in`, or `in[0]` and `in[1]` |

A pattern feeds the first four, whose names are fixed: no knob takes one. `WIDTH` is `audio` or `(audio, audio)`, a check on `out`.

**`vel` belongs to a note, and a knob to the process.** `"1 0.5" -> keys.vel` is read once by each strike, and every voice holds
its own until it is struck again; a step with no strike under it, or a rest, changes nothing that sounds. A `level` is a
fader over all the voices: moved while a note rings, it moves that note. A signal into `vel` is read at the strike too.
The notes of a chord are struck alike, with the first of the strengths there: `"[1,0.5]" -> keys.vel` is 1 for each.

**A knob** is a line with a range and a start: `cut = param.log(60Hz, 1kHz) 185Hz |> smooth(10ms)`. `smooth(t)` is
the time to arrive: after `t` the value has gone 99 % of the way, on a knob and on a wire of the body alike. Without it the knob
jumps, and a jump in a gain or a filter clicks. `param.lin` is even along its range, `param.log` even in ratio (for
frequencies and times), and `param.step` stands on whole numbers only. A pattern's step that lands with a strike is there on
the note's first sample if the voice was silent, `smooth` or no; if it still sounds, the step glides.

**`voices N`** gives a process N copies, up to 64. Each strike takes a free one, or else the oldest released, or else
the oldest. All share the knobs, and `noise(7)` is different in each. With no pattern into it, a drone or an effect, one copy sounds
all the time, and the first key played takes it over.

**`process b = a { knob = value }` makes a new process from a finished one**: a library item such as `drums.kick`, which
is itself fugue text (`synth`, `drums`, `fx`, `rig`, `pedal`, `amp`, `cab`), or another process of the file. The braces hold constants and
move where its knobs start. It has its own name, memory and knobs, and none of the score of `a`. A copy may be copied.
The original is a process like any other: send it and it is heard, leave it and it is a template.

**A process is what the score plays; a function is what a body uses.** So no process, and no library item, is called in
a body. They meet in the score, where `->` connects a source to a place.

| Line | |
|---|---|
| `"1 ~ 1 1" -> kick` | plays it: each step sets `note`, strikes `trig`, holds `gate` |
| `"200 900" -> bass.cut` | steps a knob: each value holds until the next |
| `400Hz + lfo * 200Hz -> bass.cut` | moves a knob all the time; `0.5 -> bass.gain` holds one still |
| `"c2 eb2" -> bass.note` with `"1 ~" -> bass.trig` | strikes apart from the notes: the unstruck note changes pitch with no new strike, on one voice, and slides if the body smooths `note` |
| `kick -> bass.duck` | sound into an audio port; with only one, `pad -> hall` is enough |
| `live -> rig` | the host's input: a microphone, a guitar. It takes a gain and a mask, and never goes straight to `out` |
| `pad -> room -> out` | two lines in one |

**A knob has one name, `process.knob`, and one writer.** A second line into it is an error. With no line it stays where
a hand put it, or at its start. A value outside its range is an error if written, and ignored if computed.

**A send may carry a gain, a mask and a pan.**

```fugue
process keys = synth.keys
process hall = fx.hall

process master(in: (audio, audio)) -> (audio, audio) {
    level = param.lin(0, 2) 1 |> smooth(20ms)
    key   = max(abs(in[0]), abs(in[1]))
    out   = in * comp_gain(key, -12dB, 4, 5ms, 120ms) * level
}

"<Am9 Fmaj7>" |> voicing             -> keys
keys * 0.5 * "<1 1 0 1>" |> pan(0.2) -> master
keys * 0.3                           -> hall
hall                                 -> master
master                               -> out
"<1 1 1 0.2>" |> slow(4)             -> master.level
```

- `|>` binds loosest, so the gain and the mask come before the pan. Each stands at most once. The gain is a number, the
  mask a pattern, the pan a number from −1 to 1. A level or a place that moves all the time is a knob.
- **A mask is how a piece is arranged**: `bass * "<0 0 1 1>" -> out` brings the bass in at the third bar. It is a gain,
  on the sound and not on the notes, and it is there on its step: the 2 ms before go to it, so a held sound does not click and a
  drum struck on the step is whole. A slow fade is a knob.
- **A pan needs two sides**, so it goes into `out` or a `(audio, audio)` port, and is an error into one lane. It places
  a mono sound with equal power, and balances a stereo one.
- **Sends add.** A stereo sound into a one-lane port arrives as the average of its sides. A process has one send into
  each place, and sends may not make a loop.
- **A process that nothing hears is not played.** It is heard if it is sent to `out`, or into one that is heard; a muted
  one still is. So an original that is there to be copied costs no time. One that was playing goes on when an edit takes
  its last send out, until the piece is started again: a send taken out and put back is a mute that keeps its place. When nothing reaches `out` the host says so. An audio port must be fed only on a process that reaches `out`,
  directly or through others.
- **The master is an ordinary process** that everything is sent to. Every level is a number in the file.

## 7. Editing while it plays

An edit compiles whole and then takes over. The place in the bar does not move. An edit that does not compile changes
nothing: the last good version plays on. **What keeps its name keeps its sound.** The compiler gives every stage a name:
its process, its line, and its number among its own kind along that line.

| Edit | What is heard |
|---|---|
| Change a number | everything rings on |
| Add a stage to the end or middle of a line | the rest of the line rings on; the new one starts fresh |
| Rename a line or a process | it starts again |
| Change a function's body | every use changes; the lines inside a call are named under the caller's |
| Take out a process's last send | it goes on unheard until the piece is started again; sent again, it is heard from where it has got to |
| Send a process that nothing heard | it starts, and plays from its next step; a knob a pattern steps is on the step of now |
| Change a pattern | from its next step, in this bar; a note already sounding plays to its end |
| Change a knob's start | the knob goes there; if you did not, it stays where your hand put it |

## 8. The laws

Each line is two ways to write one sound. `≈` means that they differ by less than one part in 10,000,000 (140 dB), the last
bit of a sum; every other law holds to the last bit. `host/native/tests/laws.rs` renders both ways and compares
every sample, for each law but those marked **°**, which have no test there.

| | Law | |
|---|---|---|
| **The past** | `@3(@5(x))` = `@8(x)`; `@480(x)` = `x \|> delay(10ms)` ° | delays add; samples and time agree |
| | `x \|> onepole_lp(p)` = `feedback y = x * (1 - p) + y * p` ° | a stage is text |
| | `x \|> scan(1, 2s, t)` = `x \|> delay(t)`, for `t` from 0 to 1.365 s that does not fall into the head | a head that never stops is a delay |
| | `latch(latch(x, t), t)` = `latch(x, t)` | what is held is held |
| **Names** | `x \|> f(a)` = `f(x, a)` ° | through is application |
| | `y = e`, then `y + y` = `2 * e` ° | a name is one signal, however often it is read |
| | `f(x) = e`, then `f(a)` = `x = a`, then `e` | a call is its body, with the argument bound first |
| | `process b = item` = the item's own text, named `b` | a library is only text |
| **Lists** | `(a, b) \|> f` = `(a \|> f, b \|> f)`, for a stage `f` °; `x * (a, b)` = `(x * a, x * b)` ° | what you do to a list you do to each; one spreads to many |
| | `xs \|> mix(M)` = `(sum(xs * M[0]), sum(xs * M[1]))`, for two rows | a matrix is its rows |
| | `xs \|> mix(hadamard(N)) \|> mix(hadamard(N))` ≈ `xs` ° | nothing gained, nothing lost |
| | `xs[i]` = `xs[i + N]`, for a signal `i` and N items | an index wraps |
| **Patterns** | `p \|> rev \|> rev` = `p` °; `"[a b]*2"` = `"a b" \|> fast(2)` ° | backwards twice is forwards; a quote and its transforms agree |
| | `p \|> fast(2) \|> fast(3)` = `p \|> fast(6)` °; `p \|> legato(a) \|> legato(b)` = `p \|> legato(a * b)` | speeds multiply, and lengths |
| **The score** | the top-level lines in another order ≈ the same piece | a score is a set |
| | `a -> f -> out` = `a -> f` and `f -> out` | a chain is its links |
| | `a -> f` and `b -> f` = one process whose `out` is both of theirs added, into `f` | sends add |
| | `v \|> pan(p) -> out` = the same pan at the end of `v`'s `out`, for a mono `v` | a pan is a pan |
| | `0.3 -> v.k` = `k` starting at 0.3, for a knob with no `smooth` | a line stands in for a hand |

## 9. What is not here

There is one way to do each thing, and a second is left out. Two rows also give up an ability, and say so.

| Not here | Why |
|---|---|
| A Fourier transform | Its bins are complex and its frames a second rate, and the language has one. **Gives up: spectral effects.** |
| A tempo that changes within a piece | One tempo for a piece. **Gives up: a piece that speeds up.** |
| `seq`, a chain of N; oversampling as a construct | A chain doubles with functions: two, four, eight, in three lines. `up` and `down` are text. |
| A loudness written beside each note, `c4:0.5`; presets; a form for songs | A pattern into `vel` accents. A process under a new name is a preset. A mask on a send arranges. |
| Adding one pattern to another; `!`, `@`, `/`, `\|` in quotes; a decimal for a fraction | Each is a second way to write something. |
| `jux` | TidalCycles' puts the copy in the other ear, and an event here has no side. `off(0, f)` is the layer; two processes and two pans are the width. |
| A number for each voice; a ramp on a mask | `noise(7)` already differs in each voice. A mask has one ramp, of 2 ms, that ends on the step; a slow fade is a knob. |
| `ply`, `arp`, `chop`, `slice`; a pattern into `gate` | No example wants them, and two are for samples. `legato` is note length. |
| Transforms and arithmetic inside a quote | What takes an argument stands outside, where an error can point at it. |
| Patterns, processes or library items inside a body | A pattern says when and a body says what; the score plays a process. |
| `out -> glue -> out` | It reads as a loop and is not one. Send everything to `glue`, and `glue` to `out`. |
| Lambdas; a function given to a signal function; recursion | What is worth passing is worth a name. A piece is known whole before it plays. |
| A whole-number type, bit functions, arc functions | No piece needs them. Whole numbers are exact to 16,777,216. |
| Rates written by the user | The sound is the same either way, so it is the compiler's business. |
| Stored samples; imports; native code | A piece is one text file. Every sound is made or played in while it runs. |
| Another sample rate; surround; mid and side as a feature | 48 kHz and stereo, always. Mid and side are two lines of arithmetic. |
| Notes out, an editor protocol, plugins, video, meters; a formal proof | A host's business: the language is audio. The laws are tests. |

fugue is pre-alpha: the language and the sound of an instrument can change. `docs/CHANGELOG.md` says what did.

## Appendix: from Faust

What a Faust program is made of, and what to write here. There are no 32-bit whole numbers and no recursive definitions
(§9), so a program that rests on either has no direct translation. Where the two sound different on purpose is in
`docs/DIVERGENCES.md`.

| Faust | fugue |
|---|---|
| `A : B`; `A , B`; `A <: B`; `A :> B` | `a \|> b`; `(a, b)`; use the name twice, or `fan(N)`; `sum(xs)`, `mix(M)` |
| `A ~ B`, `letrec`; `_`, `!`, `route` | `feedback`; a name, a name not used, `(x[1], x[0])` |
| `f(x, y) = …`, `with { … }`; `\(x).(…)`, `case` | the same; name it, `(a, b)[c]` |
| `par`, `sum`; `seq`, `prod` | `par`, `sum(par(…))`; write the chain, doubling it |
| `mem`, `x'`, `x @ n` | `@1(x)`, `@n(x)`; `delay(x, t)` when it moves |
| `rdtable`, `waveform`; `select2(c, a, b)`; `ba.if(c, a, b)` | `xs[i]`; `(a, b)[c]`; `(b, a)[c]` |
| `rwtable` | `scan` or `tape` for sound in order; a `feedback` list for up to 64 places |
| `ba.sAndH`; `%`, `^`, `rint`, `==` | `latch`; `mod`, `pow`, `round`, `==` |
| `hslider`, `button`, `checkbox`, `nvoices`, `ma.SR` | `param.lin(lo, hi) d`, `gate`, `param.step(0, 1) 0`, `voices N`, `sr` |
