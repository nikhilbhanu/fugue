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
