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
