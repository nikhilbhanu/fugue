---
name: writing-fugue
description: Writes, changes and repairs music and sound in fugue, a live-coded language where one .fugue text file holds a whole piece, its sounds and its score. Use when the user asks for a beat, bassline, melody, pad, track, synth, drum or audio effect in fugue, opens or edits a .fugue file, pastes a fugue compiler error, or mentions fugue-play or fugue.fm.
---

# Writing fugue

fugue is a small language for music. One text file holds a whole piece, and it keeps playing while the file is
edited. A **process** makes or shapes sound; a **pattern**, in quotes, says when and what. `|>` passes a thing through
another, and `->` sends a thing into another.

It looks like TidalCycles, Strudel and Faust, and is none of them. A form you know from one of those that is not in these
files probably does not compile.

## The shape of a piece

```fugue
// Dusk: a kick, a bass that ducks under it, and a pad in a hall.
tempo = 92bpm

process kick = drums.kick { freq = 50Hz; decay = 200ms; level = 0.22 }
process pad = synth.pad { cutoff = 900Hz; level = 0.35 }
process hall = fx.hall { tail = 0.9; level = 0.5 }

process bass(note, gate, trig, duck: audio) {
    cut   = param.log(60Hz, 2kHz) 300Hz |> smooth(10ms)
    level = param.lin(0, 0.5)     0.35  |> smooth(10ms)
    dip   = 1 - min(env_follow(duck, 30ms) * 6, 0.85)
    out   = (saw(note) |> ladder(cut, 0.4)) * adsr(5ms, 150ms, 0.6, 120ms, gate, trig) * dip * level
}

chords = "<Am9 Fmaj7>"

// what each one plays
"1 ~ ~ ~ 1 ~ ~ 1"                            -> kick
chords |> n("0 ~ ~ 2 ~ ~ 4 ~") |> octave(-1) -> bass
chords |> voicing                            -> pad
300Hz + sine(0.07Hz) * 150Hz                 -> bass.cut
kick                                         -> bass.duck

// where it is heard
kick -> out
bass -> out
pad  -> out
pad  -> hall
hall -> out
```

1. **`tempo`.** One quote is one bar of four beats.
2. **Processes.** Each has a name. It is a library item with some knobs changed (`drums.kick { … }`), or a body of your own
   that ends in `out = …`.
3. **The score.** Lines that play a process, move its knobs, or feed its audio ports.
4. **Sends.** Nothing is heard until it is sent: each sound needs a path to `out`, and a process
   without one is not played.

## How to work

1. **Look up before you write.** Take every stage, knob, transform, chord and scale from the [reference](#reference). Never
   guess a signature or a knob's range.
2. **Start from the library.** Use a finished instrument or effect unless the user wants a sound of their own or none fits.
   Mix items and processes of your own freely.
3. **Write the whole file.** Asked for a piece with nothing else said, give one `.fugue` source and no prose inside it but
   `//` comments.
4. **Check it** ([below](#check-your-own-work)), mend it, and check again until it says `ok`.
5. **Say what you did not do.** There are no stored samples, imports, spectral effects or tempo changes within a piece.
   When a request needs one, write the nearest thing and say so in a `//` comment at the top.

When you change a piece that the user has, change only what they asked for. Keep the names of processes and lines: what
keeps its name keeps its sound while the piece plays.

## Rules

**Units.** A number in a call has its unit, and a number in a quote never does: `lpf(400Hz, 0.7)`, `delay(250ms)` and
`{ decay = 200ms }`, but `"400 900" -> bass.cut`, and `"0.05 0.2" -> pad.attack` in seconds. A level is not a gain: write
`x * 0.501`, not `x * -6dB`.

**`|>` binds loosest.** Bracket a chain before you multiply or add: `(saw(note) |> lpf(cut, 0.5)) * env`.

**Ports have fixed names.** `note` is a frequency in Hz (`note * 2` is an octave up), `gate` is 1 while a note is held,
`trig` is 1 for one sample at each strike, `vel` is how hard the note was struck, 0 to 1. Sound comes in through `NAME: audio`, or `NAME: (audio, audio)` to keep both
sides. There is no other kind of port. Wind, rain or a hum that no note plays has none: `process rain { … out = … }`.

- `ar(attack, release, gate)`; `karplus(freq, decay, trig)`; `adsr(a, d, s, r, gate, trig)`, with both, in that order.
- A chord needs `voices N` on its process, or only one note sounds.

**One line plays a voice.** `"c2 ~ eb2 g2" -> bass` sets the pitch and strikes each note. Do not add a second line for the
rhythm. A line into `bass.trig` is for slides, on a process of one voice. `synth.acid_bass` glides to a note that is not
struck; a body of your own **jumps** to it unless you smooth the pitch: `hz = note |> smooth(60ms)`, then `saw(hz)`. Nothing is
sent into `gate`.

**Notes, degrees and chords are different atoms.**

- A melody is note names, `"c4 eb4 g4"`; `c4` is middle C. A bare number is a frequency in Hz and not a MIDI note:
  `"60" -> lead` is 60 Hz, and compiles.
- Degrees need a scale: `"0 2 4 7" |> scale("c:minor")`.
- Chord names need `|> voicing` (all the notes) or `|> n("0 ~ 2 ~")` (one at a time), before any other transform.
- A chord of your own is `"[c4,e4,g4]"`, in square brackets.

**A rest and a zero are different.** `~` is no event, and `0` is an event whose value is zero.

| | to a drum | as a mask on a send | to a knob |
|---|---|---|---|
| `~` | no strike | silent for that step | the knob **stays where it was** |
| `0` | no strike | silent for that step | the knob goes to 0 |

In a melody a rest is `~`, and `0` is an error. In `scale` and `n`, `0` is the first note.

**A drum takes `1`, `~` and `0`, nothing else.** An accent is a pattern into `vel`, from 0 to 1:
`"[1 0.5 0.8 0.5]*2" -> hat.vel`. Every drum and `synth` of the library takes it. A process of your own does when `vel` is in its
ports, beside `gate` or `trig`, and in its `out`: `* vel`. `level` is the fader: it sets how loud the part is, and moves the
notes that ring.

**A knob has a range, a start, a `smooth` and one writer.**

- `cut = param.log(60Hz, 2kHz) 300Hz |> smooth(10ms)`, on one line, above the lines that read it. Without `smooth` a knob
  steps exactly, so one that reaches a gain or a filter clicks when it moves. `smooth(t)` is the time to arrive: 99 % of the way
  after `t`. For a knob that a hand turns, 10 to 20 ms. For a gain that a pattern throws over its whole range, 150 to 200 ms (a
  drive, a level, a pan) or 300 (a mix); for a filter or a pitch, the time it should be heard to take, from 10 ms. `param.log` is for frequencies and times, `param.lin` for amounts,
  `param.step` for whole numbers.
- One score line writes a knob. Put two movements in one expression: `600Hz + sine(0.1Hz) * 300Hz -> pad.cutoff`.
- `sine` runs from −1 to 1, so that line sweeps 300 to 900 Hz. Work out both ends: a computed value outside the range is
  **ignored without an error**.

**Every sound is sent.** `kick -> bass.duck` alone ducks the bass and leaves the kick unheard. A reverb from the library
gives only the reverb, so send the dry sound to `out` too. Every audio port of a process that is heard must be fed.

**A send carries a gain, a mask and a pan**, each at most once and the pan last: `keys * 0.5 * "<1 1 0 1>" |> pan(0.2) -> out`.
The gain and the pan are plain numbers. A pan needs two sides, `out` or an `(audio, audio)` port. A process has one send into
each place.

**Processes meet in the score, never in a body.** Write `pad -> hall` and `hall -> out`, not `out = x |> hall()`. Give a
library item a line of its own first: `process kick = drums.kick`, then `"1 ~" -> kick`.

**What is used twice gets a name**, at the top level:

- a function for what bodies share, `warm(x, amount) = x |> tanh(1 + amount * 4)`. It sees its arguments and the file's
  constants, never a port or a knob of its caller, and may not take the name of anything that ships;
- a pattern, `line = "0 2 4 7"`, and a function of one, `answer(p) = p |> rev |> octave(1)`, then `line |> every(4, answer)`;
- a second instrument like the first, `process low = lead { level = 0.3 }`. The braces hold constants.

**A transform goes outside the quote**, after `|>`: `"1*8" |> swing_by(1/6, 4)`. Its times are fractions of a bar,
`late(1/8)`, never `late(125ms)` or `late(0.125)`; a chance is a decimal, `degrade_by(0.3)`. `every(4, f)` changes bars 1, 5
and 9. `legato(1/2)` shortens notes, and goes only to a process with a `gate`.

**Count the steps.** Write a bar of sixteenths a beat to a bracket, `"[1 ~ ~ 1] [~ ~ 1 ~] [1 ~ ~ ~] [1 ~ 1 ~]"`: a row of
seventeen compiles and plays wrong. `<a b>` gives one item to each bar, `a*4` four in the space of one, and `a(3,8)` spreads
three over eight steps.

**Loops stay below 1.** The feedback of `delay_fb`, `fdn8` and `flanger`, and the decay of `karplus`, are under 1. One
`delay` holds at most 1.365 s. For echoes in time write `delay(bar / 8)`; do not make a tempo knob.

## Levels

A piece at the wrong loudness is a far more common fault than one that does not compile.

- A `level` is not a fader from 0 to 1. Each item has a range of its own: `drums.kick` stops at 0.32.
- A band that sits together: `drums.kick` 0.17, `drums.snare` 0.15, `drums.hat` 0.06, `drums.clap` 0.3, `synth.acid_bass`
  0.3, `synth.pad` 0.25, `synth.keys` 0.3.
- **Drums alone want about three times that**, more than some `level` knobs reach. Keep the band's levels and put the gain on
  every send, `kick * 3 -> out`, `hat * 3 |> pan(0.25) -> out`: a kick, a snare and hats then peak near −3 dBFS.
- End a body of your own with a gain. One oscillator: 0.25 for a single line, 0.08 for each voice of a chord of five. Two
  oscillators: 0.18 and 0.06.
- `ladder` turns everything down as `q` goes up, by `1 + 4 * q`: 8 dB at 0.35, 12 dB at 0.7. Give that back in the gain.
  `lpf` does not.
- Aim for about −20 LUFS with a true peak under −1.5 dBTP. From there up the player may turn the sound down.

## Check your own work

You cannot hear, so what you say about a sound comes from the compiler or a measurement.

```text
fugue-play --check piece.fugue                          # does it compile, and does it reach `out`
fugue-play piece.fugue --render out.wav --duration 12s  # a file to measure
fugue-play --fmt piece.fugue                            # the one layout; it changes only white space
fugue-play --library drums.kick                         # an item's source
```

1. **`--check` until it says `ok`.** An error names a line and a column. Read the whole message: most give the form to
   write. Mend that one place and check again; [reference/errors.md](reference/errors.md) has the messages that mislead.
   A note that nothing is sent to `out` comes with an `ok`, and means that the piece is silent.
2. **Render as long as the longest `<…>` lasts**; a bar is 240 / tempo seconds. For an effect add `--input-file some.wav`,
   or `live` is silent.
3. **Measure the level.** In the fugue repository `uv run scripts/lab/levels.py piece.fugue`; elsewhere, with ffmpeg,
   `ffmpeg -i out.wav -af ebur128=peak=true -f null -`. For an effect use ffmpeg on the render: `levels.py` feeds a sound
   only to a process named `main` or `amp`, and calls any other `live` effect silent.
4. **Read the piece for what compiles and is wrong:**
   - every sound has a path to `out`;
   - no bare number stands where a note name belongs;
   - every moving knob stays in its range at both ends;
   - every bar has the number of steps you meant.
5. **Report what you ran.** "It compiles and measures −19 LUFS" is a fact; "it sounds warm" is not yours to say. If you
   cannot run `fugue-play`, do step 4 and tell the user, in your reply and not in the file, that the piece has not been
   compiled.

Do not spoil the music to reach a number: a kick turned down to nothing passes a level check.

## Common requests

**A beat.** One line a drum, accents into `vel`. `"~ 1 ~ 1"` is beats two and four; the off-beats, between the beats, are
`"[~ 1]*4"`. Swing goes on **every** line with a note off the beat, the kick, the bass, the chords and the lead as well as the
hats, or they flam. A fill is a bar in `<…>`.

```fugue
tempo = 90bpm

process kick = drums.kick { freq = 50Hz; level = 0.32 }
process snare = drums.snare { level = 0.4 }
process hat = drums.hat { decay = 120ms; level = 0.25 }

"1 ~ ~ 1 ~ 1 ~ ~" |> swing_by(1/6, 4) -> kick
"~ 1 ~ <1 1 1 [1 ~ 1 1]>"             -> snare
"1*8" |> swing_by(1/6, 4)             -> hat
"[1 0.5]*4"                           -> hat.vel

kick             -> out
snare            -> out
hat |> pan(0.25) -> out
```

**A sidechain.** As in the first piece: a port `duck: audio`, a `dip` made with `env_follow`, and `kick -> bass.duck`.
`env_follow` gives the kick's own level, which is small, so scale it and hold it with `min`. To duck a library item, send it
through a process of your own that takes the item and the kick.

**A pad through a hall.** Chord names, `voicing`, and two sends: dry to `out`, and one to the hall.

**An effect on live input.** One audio port, one knob for each thing the user named, dry and wet mixed in the body. `live`
is the microphone or guitar.

```fugue
// Warm overdrive, then tremolo, then a slapback echo.
process fx(in: audio) {
    drive = param.lin(1, 12)       4     |> smooth(10ms)
    rate  = param.log(0.5Hz, 12Hz) 5Hz   |> smooth(10ms)
    depth = param.lin(0, 1)        0.4   |> smooth(10ms)
    slap  = param.lin(40ms, 250ms) 110ms |> smooth(10ms)
    wet   = param.lin(0, 1)        0.35  |> smooth(10ms)
    level = param.lin(0, 1)        0.5   |> smooth(10ms)

    warm = in |> hpf(120Hz, 0.7) |> tanh(drive) |> lpf(3kHz, 0.5)
    trem = warm * (1 - depth * (1 + sine(rate)) * 0.5)
    out  = (trem + (trem |> delay(slap)) * wet) * level
}

live -> fx -> out
```

**An arrangement, and one sound used twice.** One mask on each send, one digit a bar. A slow fade is a line of values into a
smoothed `level`.

```fugue
line = "0 2 4 <7 9>"
warm(x, amount) = x |> tanh(1 + amount * 4) |> lpf(3kHz, 0.7)

process lead(note, gate, trig) {
    level = param.lin(0, 0.5) 0.2 |> smooth(50ms)
    out   = (saw(note) |> warm(0.3)) * adsr(5ms, 100ms, 0.5, 200ms, gate, trig) * level
}
process low = lead { level = 0.3 }

line |> scale("c:minor") |> octave(1)                 -> lead
line |> scale("c:minor") |> octave(-1) |> legato(1/2) -> low

lead * 0.8 * "<0 1 1 1>" |> pan(0.2) -> out
low                                  -> out
```

## Reference

Read the file that the task needs. If this text was pasted to you as one piece, the four follow it.

- [reference/stages.md](reference/stages.md): every stage with its arguments and units, lists, feedback, operators, limits.
  **Read it before you write a body.**
- [reference/library.md](reference/library.md): every instrument and effect, its knobs, ranges and starts. **Read it before
  you name an item or a knob**; it is long, so search it for the item.
- [reference/patterns.md](reference/patterns.md): what stands in a quote, transforms, chords, scales, recipes.
- [reference/errors.md](reference/errors.md): what a message means, and natural guesses with the form to write instead.

# From an error, or a guess, to the form to write

## Messages that need a second look

| The message says | It comes from | Write |
|---|---|---|
| `pipeline target must be a stage call` | `saw(note) \|> lpf(900Hz, 0.5) * env` | `(saw(note) \|> lpf(900Hz, 0.5)) * env` |
| `expected Quantity<Hz>, found Real` | `lpf(900, 0.5)` | `lpf(900Hz, 0.5)` |
| `is not a number or note name` | `"<200Hz 600Hz>" -> v.cut` | `"<200 600>" -> v.cut` |
| the same | `"<Am7>" -> keys` | `"<Am7>" \|> voicing -> keys` |
| `is not a strike` | `"x ~ x ~" -> kick`, `"1 0.3" -> snare` | `1` and `~`; how hard goes to `snare.vel`, 0 to 1 |
| `voicing reads chord names` | `"<Am7>" \|> slow(2) \|> voicing` | `"<Am7>" \|> voicing \|> slow(2)` |
| `holds 6 voices, and each of its notes strikes by itself` | `"1 1" -> pluck.trig` beside the notes | leave that line out |
| `gate follows the notes that drive` | `"1 1" -> v.gate` | leave that line out |
| `takes no gate or trig, so it sounds all the time` | `"<d2 g2>" -> drone` | `"<d2 g2>" -> drone.note`, or add `gate` to its ports |
| `already has a route, and a knob takes one` | two lines into `v.cut` | one expression |
| `is a library item, not a stage` | `"1" -> drums.kick`, `drums.kick(…)` in a body | `process kick = drums.kick`, then `"1" -> kick` |
| `a statement ends with its line` | `a = 0.1 b = 0.2` on one line | a line each, or a `;` between them |
| `` `bpm` is the unit of `tempo` alone `` | `param.lin(60bpm, 200bpm)`, `1s * (30 / 120bpm)` | `tempo = 120bpm`, and `bar` where a time follows it |
| `is a process in this file, and a process cannot be called` | `out = in \|> hall()` | `v -> hall` in the score, or a function |
| `is not an event port` | `process k(hit)` | `note`, `gate`, `trig` or `vel`; `hit: audio` for sound |
| `does not take vel` | `"1 0.5" -> k.vel`, where `k` is `process k(trig)` | `process k(trig, vel)`, and `* vel` in its `out` |
| `expected =, found (` | a body that ends in a bare expression | `out = …` |
| `makes no process` | `bass2 = bass`, `bass2 = bass { … }` | `process bass2 = bass`, `process bass2 = bass { … }` |
| `and no pattern plays it` | an item with no line | give it a line, or take it out |
| `a whole number or a ratio of two` | `late(0.125)`, `off(125ms, f)`, `fast(1.5)` | `late(1/8)`, `off(1/16, f)`, `fast(3/2)` |
| `is not an argument of` | a function that reads a port or a knob | pass it in: `f(x, note)` |
| `moves, so a body cannot read it` | a top-level `lfo = sine(0.2Hz)` read in a body | a knob, and `lfo -> v.depth` in the score |
| `already has a send to` | `fx -> out` twice, or `a -> fx -> out` and `b -> fx -> out` | the end once: `a -> fx -> out`, then `b -> fx` |
| `shapes notes only` | `legato` on a knob, a mask or a process with no `gate` | leave it out, or add `gate` to the process's ports |
| `nothing routes into its audio port` | an effect with no source | `pad -> fx`, or `live -> fx` |

## No message at all

These compile. `--check` prints a note for the first; nothing tells you of the others.

| Written | Heard | Write |
|---|---|---|
| a piece with no path to `out` | silence | `kick -> out` |
| `"60 64 67" -> keys` | tones of 60, 64 and 67 Hz | `"c4 e4 g4" -> keys` |
| `1.2kHz + sine(0.1Hz) * 2kHz -> pad.cutoff` | the knob stands still while the value is out of range | a smaller depth |
| `"c2 eb2" -> v.note` and `"1 ~" -> v.trig`, with `saw(note)` in the body | a jump, not a slide | `saw(note \|> smooth(60ms))` |
| a bar with 17 steps for 16 | a part that drifts against the others | a beat to a bracket |
| `"<Am9>" \|> n(7)` | the chord goes on an octave up; it is not held at its top | the note you mean |
| `every(4, f)`, meant for bar 4 | bars 1, 5 and 9 | `<a a a b>`, with the fourth bar written out |
| a knob named `bpm`, with plain numbers, and `delay(1s * (30 / bpm))` | echoes that leave the beat when `tempo` is edited | `tempo = 120bpm` and `delay(bar / 8)` |

## Natural guesses

| Guess | Write |
|---|---|
| `lpf(fc)` | `lpf(fc, q)`: every argument is given |
| `noise()` | `noise(42)`; in a `par`, `noise(i + 1)` |
| `saw(note + 12)` for an octave | `saw(note * 2)` |
| `x ^ 2`; `440Hz / 48000` in a coefficient | `pow(x, 2)`; `440Hz / sr` |
| `x * -6dB` | `x * 0.501`, or `x * pow(10, level / 20dB)` for a knob in dB |
| `delay(2s)` | `delay(1s) \|> delay(1s)` |
| `ar(5ms, 200ms, note)`; `adsr(a, d, s, r, trig)` | `ar(5ms, 200ms, gate)`; `adsr(a, d, s, r, gate, trig)` |
| `feedback loop { … }` | `feedback loop = …`, or `feedback { a = …; b = … }` |
| `mix(M, x)` | `x \|> mix(M)` |
| `drums.hat { color = 0.8 }` | `color = 7kHz`: a brace value has the knob's unit |
| `kick(48Hz, trig)`, `snare(…)`, `acid_bass(…)` in a body | library items, a line each: `process kick = drums.kick { freq = 50Hz }` |
| `bass2 = bass` | `process bass2 = bass` |
| `G13`, `A7b9`, `C/E` | `G9`, `G7`: the top extension is `11`, with no altered or slash chords |
| `[~ a]!2`, `a@2`, `a/2` in a quote | the steps written out; `a _`; `\|> slow(2)` |
| `{a b, c}`, `a\|b`, `0..7` in a quote | not here; both at once is `[a,b]` |
| `c4, e4` or `<c4, e4>` | `[c4,e4]` |
| `swing`, `swingBy(x)` | `swing_by(1/6, 4)`, or `swing(4)` |
| `jux(rev)` | `off(0, rev)`; for two ears, two processes with a pan each |
| `"c4" -> v \|> pan(0.3) -> out` | two lines: `"c4" -> v`, then `v \|> pan(0.3) -> out` |
| `v \|> pan(0.3) * "<1 0>" -> out` | the pan last: `v * "<1 0>" \|> pan(0.3) -> out` |

# The library: finished instruments and effects

`process kick = drums.kick { decay = 200ms; drive = 3 }`, and from there `kick` is a process like any other. The braces hold
only the knobs you change, each a number with its unit, inside the range listed; with none changed leave them off. A pattern
or a signal goes to a knob from the score: `0.3 + sine(0.1Hz) * 0.2 -> bass.accent`. `voices N` before the braces sets how
many notes an instrument holds.

- **`fx.room`, `fx.hall`, `fx.space` and `fx.lush` give back only the reverb:** `pad -> out`, `pad -> hall`, `hall -> out`.
  The other effects stand in the line, dry sound and all: `lead -> echo -> out`.
- **A knob's name means the same in every item.** `level` is how loud it comes out, `trim` how loud it goes in; `drive` how
  dirty, `tone` how bright; `cutoff` and `q` a filter and its ring; `damp` where the echoes or the tail get dark; `tail` how
  long a reverb rings, `repeats` how long an echo goes on, `time` how far apart; `mix` from the dry sound to the effect
  alone, `wet` and `dry` one amount each.
- **Every `synth` and drum takes `vel`,** how hard each note is struck, 0 to 1: `"1 0.5" -> kick.vel`.
- An item that is made must be played, or be the original of a copy.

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

# Patterns

One quote is one cycle, and one cycle is one bar.

## In a quote

<!-- docgen:mininotation -->
| Token | Meaning |
|---|---|
| `1 2 3` | sequence — steps split the cycle evenly |
| `~` | rest (a silent step) |
| `a _` | tie — hold the previous step across this one |
| `[a b]` | subdivide one step into a sub-sequence |
| `[a,b]` | both at once: a chord on `voices N`; a side may be a row of steps |
| `<a b>` | alternate — one per cycle |
| `a*N` | play the step N× inside its slot, N whole (<a b>*2 plays a b each cycle) |
| `a(3,8)` | three strikes spread as evenly as they go over eight steps |
| `a(3,8,2)` | the same, turned two steps to the left; -2 turns it to the right |
| `a?` | drop the step ~50% of cycles (a?p for prob p) |
<!-- /docgen:mininotation -->

An atom is a number, a note (`c#3`, `bb2`, octave 3 if none is written) or a chord name.

## Transforms, after `|>`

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

<!-- docgen:transforms cat=tonal -->
| Combinator | Effect |
|---|---|
| `octave(k)` | shift pitch by k octaves |
| `scale("tonic:mode")` | map scale degrees into a named scale |
| `voicing` | expand each chord atom into its tones |
| `n(i)` | pick chord-tone i (i may be a quoted pattern) |
<!-- /docgen:transforms -->

`n` and `t` are whole numbers or fractions, `3/2` or `1/8`. `f` is a transform without its input: `every(4, rev)`,
`off(1/8, octave(1))`, or a function of your own, `every(4, answer(1))`. `scale` and `n` go on into the next octave past their
top.

**Chords**, after a root (`c` to `b`, with `#` or `b`), in octave 3:

<!-- docgen:tonal kind=chords -->
`maj` `m` `7` `maj7` `m7` `6` `m6` `9` `maj9` `m9` `11` `m11` `add9` `sus2` `sus4` `dim` `dim7` `m7b5` `aug`
<!-- /docgen:tonal -->

**Scales**, as `"tonic:mode"`, the tonic in octave 3 if none is written:

<!-- docgen:tonal kind=scales -->
`major` `minor` `dorian` `phrygian` `lydian` `mixolydian` `locrian` `harmonicminor` `melodicminor` `majpent` `minpent` `chromatic`
<!-- /docgen:tonal -->

## Recipes

- **Arrangement.** One mask on each send, one digit a bar: `bass * "<0 0 1 1>" -> out`. For a bar held several bars, write it
  out that many times in the `<…>`.
- **A fill every fourth bar.** `"~ 1 ~ <1 1 1 [1 1 1 1]>" -> snare`.
- **Off-beats.** `"[~ 1]*4"`, one between each two beats. `"~ 1 ~ 1"` is the backbeat.
- **Swing.** `swing_by(1/6, 4)` on eighths, `swing_by(1/6, 8)` on sixteenths, the same on every line with a note off the beat,
  pitched parts too. `swing(n)` is much harder.
- **Call and response.** `line = "0 2 4 7"`, `answer(p) = p |> rev |> octave(1)`, then `line |> scale("c:minor") |> every(2, answer)`.
- **A layer.** `off(1/8, octave(1))` adds a copy an eighth later and an octave up; it needs `voices N`.
- **Seven in a bar.** A bar is one cycle whatever is in it: write seven steps. `tempo` counts four beats to a bar, so eighths
  in 7/8 that should feel like 119 bpm want `tempo = 136bpm` (119 × 8 / 7).
- **Parts of 3 and 5 steps over one pulse.** `"<a3 c4 e4>" |> fast(16)` steps through its notes on the sixteenths, and drifts
  against `"<c2 g2 c3 d3 g3>" |> fast(16)`.
- **Strikes spread evenly.** `"1(3,8)"`; `"1(3,8,2)"` is the same turned two steps to the left.
- **A slide.** On a process of one voice, `"c2 eb2" -> bass.note` with `"1 ~" -> bass.trig`: the second note is not struck.
  `synth.acid_bass` glides to it; a body of your own needs `hz = note |> smooth(60ms)`.
- **A level kept by each note.** In the body `* latch(level, trig)`, with no `smooth` on that knob, and a pattern on it.

# Stages, lists, operators and limits

The tables come from the compiler. `|>` before a call means that the sound is piped into its first argument:
`x |> lpf(fc, q)` is `lpf(x, fc, q)`.

`arg:Hz` needs a frequency (`8kHz`), `arg:s` a time (`220ms`), `arg:dB` a level (`-12dB`). Every other argument is a bare
number: `q`, `mix`, `depth`, `drive`, `ratio`, `sustain`, `fb`, and also `room` of `fdn8` and `decay` of `karplus`.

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

## Names that are something else here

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

## Operators

<!-- docgen:precedence -->
| # | Operators | Assoc |
|---|---|---|
| 1 (loosest) | `\|>` | left |
| 2 | `<` `>` `<=` `>=` `==` `!=` | left |
| 3 | `+` `-` | left |
| 4 (tightest) | `*` `/` | left |
<!-- /docgen:precedence -->

A minus sign in front binds tighter than these; a call `f(…)`, an index `x[i]` and `@n(x)` tightest of all. A comparison
gives 1 or 0, and both its sides have one unit. *And* is `a * b`, *or* `max(a, b)`, *not* `1 - a`. Units multiply through:
`1 / bar` is a rate, `note / 1Hz` a plain number.

## The past

- `@n(x)` is `x`, `n` samples ago; `n` is a whole constant, 48 to the millisecond.
- `feedback y = x + (y |> delay(200ms)) * 0.6`: on the right `y` is its own last sample. Two that hear each other share a
  block, `feedback { a = …; b = … }`, in which `let` names a value of this sample.
- `bar` is the length of a bar as a time, `sr` the sample rate. `delay(bar / 8)` is an eighth note.

## Lists

- `(a, b)` is signals side by side, and stereo is a list of two; `[7ms, 3ms]` is numbers. What is done to a list is done to
  each item, and one signal spreads to many. Two different widths above one are an error.
- `par(i, N, e)` writes N copies, with `i` from 0 to N − 1; `x |> fan(N)` is N copies of one signal; `sum(xs)` adds the items.
  Seed each noise of a `par` by its number, `noise(i + 1)`, or they are one noise.
- `xs[i]` takes a signal: `steps[phasor(1 / bar) * 8]` is a step sequencer, `(a, b)[x > 0.5]` is `b` when the test holds. It
  rounds down and wraps.
- `xs |> mix(M)` sends the items through a matrix, `[[1, 0], [0, 1]]`, `hadamard(N)` or `householder(N)`.
- A list of signals has at most 64 items, one of constants 4,096; one longer than 64 can only be picked from. `out` is one
  or two wide.

```fugue
process bells(note, gate) voices 4 {
    ratio = [1.0, 2.76, 5.4, 8.93]
    out   = sum(par(i, 4, sine(note * ratio[i]) * ar(1ms, 900ms / (i + 1), gate) / (i + 1))) * 0.08
}

"c4 e4 g4 c5" -> bells -> out
```

## Limits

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
