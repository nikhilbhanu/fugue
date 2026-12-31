# Examples

## Start here

- `songs/undertow.fugue`: downtempo jazz vamp in Bb minor: phased e-piano, sidechained bass, FM lead, shared room, frequency-shifted echo
- `songs/scratch-jam.fugue`: a 140 bpm sketch with stacked pattern transforms
- `songs/funk-break.fugue`: the four drum synths with every knob written out, and the score playing the knobs as hard as the hits: eight bars with two fills
- `songs/batteries.fugue`: a whole track from the built-in library: the place to start swapping things
- `songs/evenshift.fugue`: the analog-poly voice in a full arrangement with a frequency shifter and an unstable groove
- `songs/slipstream.fugue`: the patchbay tour: sidechain, one LFO on two filters, a reverb send, a mask, poly chords
- `sketches/night-field.fugue`: insects, a frog and wind, each at its own place (headphones)
- `sketches/endless-stair.fugue`: a tone that climbs for ever and never gets higher
- `sketches/endless-accelerando.fugue`: a beat that speeds up for ever and never gets faster
- `sketches/krell.fugue`: a voice that plays itself: the end of a note draws the next
- `sketches/rungler.fugue`: two oscillators and a shift register that steer each other

A test compiles every file here, renders it and checks that it makes sound
(`host/native/tests/loose_examples.rs`). Each starts with a comment that
says what it is.

**Run one** (from the repo root):

```sh
cargo run --release -p fugue-host --bin fugue-play -- examples/songs/undertow.fugue
```

It plays until you stop it and reloads when you save the file. Add
`--render out.wav --duration 16s` to write a WAV instead. Files marked
**live input** play your guitar (or any audio input) where their `live -> …`
line sends it: add `--input`, or
`--input-file dry.wav` with `--render`. `guitar/rigs.fugue`, `guitar/stacked-lead.fugue`,
`guitar/thick-fuzz.fugue` and `guitar/patterned/` are effects, and stay silent with nothing plugged in (the gates feed them
a test tone), as is `live/sing.fugue`. `guitar/play-along.fugue` plays its backing.
`guitar/conductor.fugue` and the rest of `live/` play by
themselves with a stand-in player; your input adds to it, and each header
says how to silence the stand-in.

## Songs: `songs/`

Whole pieces; the web demo opens on `undertow`.

| file | what it is |
|---|---|
| `songs/undertow.fugue` | downtempo jazz vamp in Bb minor: phased e-piano, sidechained bass, FM lead, shared room, frequency-shifted echo |
| `songs/slipstream.fugue` | the patchbay tour: sidechain, one LFO on two filters, a reverb send, a mask, poly chords |
| `songs/stillwater.fugue` | the reverb is the instrument: felt-piano chords, a plucked string and a drone into an 8-lane bank reverb |
| `songs/batteries.fugue` | a whole track from the built-in library: the place to start swapping things |
| `songs/funk-break.fugue` | the four drum synths with every knob written out, and the score playing the knobs as hard as the hits: eight bars with two fills |
| `songs/scratch-jam.fugue` | a 140 bpm sketch with stacked pattern transforms |
| `songs/evenshift.fugue` | the analog-poly voice in a full arrangement with a frequency shifter and an unstable groove |
| `songs/rainy-day.fugue` | the analog-poly voice on Gm9–Cm9–Fm9, ducked by a deep kick |

## Guitar: `guitar/`

Rigs, boards and bands to plug a guitar into.

| file | what it is |
|---|---|
| `guitar/play-along.fugue` | **live input.** A swung blues-rock loop in A minor, with a rig of the library for your guitar |
| `guitar/rigs.fugue` | **live input.** The library's thirteen guitar rigs, one line each: `rig.texas_blues` is plugged in, and the header says how to swap it |
| `guitar/stacked-lead.fugue` | **live input.** A transparent drive pushing an overdrive, then a clean combo and an echo in time, for a lead |
| `guitar/thick-fuzz.fugue` | **live input.** A sustaining wall of fuzz into a combo and a closed 4×12 |
| `guitar/conductor.fugue` | **live input.** Your guitar conducts: play harder and the pad opens and the hats come in |

### Patterned effects: `guitar/patterned/`

Guitar effects whose movement is written in quotes and stays on the bar, which a pedal cannot do. All are **live input**,
and each file's second line says what to play into it.

| file | what it is |
|---|---|
| `guitar/patterned/five_over_four.fugue` | a filter on five notes in sixteenths, its ring on four in quarters |
| `guitar/patterned/strum_splitter.fugue` | one strum handed to three echoes that take turns |
| `guitar/patterned/written_harmony.fugue` | a second guitar whose interval is written bar by bar |
| `guitar/patterned/rhythm_hall.fugue` | a hall that opens only on a written rhythm |
| `guitar/patterned/beat_in_reverse.fugue` | chosen beats come back backwards |

## Live: `live/`

Pieces that record what you play, sing or say and make their sound from it.

| file | what it is |
|---|---|
| `live/sing.fugue` | **live input.** Your voice, an echo on it and a long hall behind both (headphones) |
| `live/slicer.fugue` | **live input.** Play a bar; the next three play it back cut into beats and re-ordered |
| `live/band-samples-you.fugue` | **live input.** Drums and bass that answer each bar you play with a sixteenth-note cut-up of it |
| `live/sitting-in-a-room.fugue` | **live input.** A phrase played into a room again and again until only the room is left |
| `live/sympathy.fugue` | **live input.** Thirteen strings nobody touches, ringing with what you play |
| `live/two-tape-machines.fugue` | **live input.** What you play comes back five seconds later, darker, again and again |
| `live/live-cloud.fugue` | **live input.** The last four seconds as thirty-two grains, held at will |
| `live/frozen-breath.fugue` | **live input.** One instant of a voice, held |

## Sketches: `sketches/`

Short pieces with one idea each.

| file | what it is |
|---|---|
| `sketches/endless-stair.fugue` | a tone that climbs for ever and never gets higher |
| `sketches/endless-accelerando.fugue` | a beat that speeds up for ever and never gets faster |
| `sketches/two-marimbas.fugue` | one tune, two players, one of them a hair faster |
| `sketches/falling-scale.fugue` | one falling scale in four voices, each half as fast as the last |
| `sketches/just-drone.fugue` | sixteen sines on whole-number ratios, each breathing on its own |
| `sketches/krell.fugue` | a voice that plays itself: the end of a note draws the next |
| `sketches/rungler.fugue` | two oscillators and a shift register that steer each other |
| `sketches/no-input.fugue` | a mixer plugged into itself |
| `sketches/butterfly.fugue` | Lorenz's equations as the tone and as the hand on its filter |
| `sketches/tritave.fugue` | thirteen steps to a twelfth: a reed and an organ with no octave |
| `sketches/plain-hunt.fugue` | six bells that swap places until the row comes home |
| `sketches/one-line-of-c.fugue` | `t & (t >> 8)`, one bit a lane |
| `sketches/ear-tones.fugue` | two high sines, and a tune made in your ear |
| `sketches/west-coast.fugue` | a folded sine and a low-pass gate |
| `sketches/choir.fugue` | three or four singers with no recordings, and the vowel on a knob |
| `sketches/night-field.fugue` | insects, a frog and wind, each at its own place (headphones) |
| `sketches/little-fugue.fugue` | a fugue in three voices, with names for its subject and its answer |
| `sketches/rule-thirty.fugue` | sixteen cells and one rule: a chord that never settles |
| `sketches/necklaces.fugue` | the world's drum patterns as strikes spread evenly |
| `sketches/landslide.fugue` | one bar of drums from a walk to a blur in a minute |

## Synths: `synths/`

One instrument at a time, each with a part to play.

| file | what it is |
|---|---|
| `synths/filtered-saw.fugue` | the classic synth voice on a four-bar riff: a saw, a ladder low-pass that each note opens, and the knobs to turn |
| `synths/glass-garden.fugue` | library plucks through a ring modulator written in the file, into the library's biggest reverb |
| `synths/acid-bass.fugue` | a resonant acid bass line, and how slides are written (note and trig patterns apart) |
| `synths/analog-poly.fugue` | the library's analog-style polysynth on a slow pad, through its chorus and hall |
| `synths/supersaw-arp.fugue` | a heavy supersaw arp and pad, from the library, through a shifter echo and a big reverb (an engine load test) |
| `synths/midi-controller.fugue` | a synth and four drums for a small keyboard: its keys, its pads and its first eight knobs; add `--midi` |

## Effects: `effects/`

One effect at a time, each with something to feed it.

| file | what it is |
|---|---|
| `effects/grains.fugue` | a synth arp recorded onto a tape, then a tour of grain playback: speed, reverse, size, overlap |
| `effects/spacestation.fugue` | modulated echo taps into an 8-line Hadamard feedback delay network |
| `effects/frequency-shifter.fugue` | a single-sideband frequency shifter (Hilbert pair) into a feedback echo |
| `effects/comb-filter.fugue` | a feedback comb filter ringing at the pitch of its delay |
| `effects/delays.fugue` | one pluck, bar by bar into an echo written with `feedback` and into two delays, one per side |
| `effects/allpass-chain.fugue` | four allpasses mixed with the dry signal: fixed notches |

## Learn: `learn/`

Numbered pieces that each show one thing in the language, to judge it by ear. Each says in its header what to listen
for and one thing to change by hand. They are close to one loudness, about −20 LUFS.

| file | what it is |
|---|---|
| `learn/01-function.fugue` | functions: one electric-piano note called by three instruments, one echo called three times |
| `learn/02-pattern-names.fugue` | names and functions for patterns: one line of music played by three hands |
| `learn/03-picking.fugue` | `xs[i]` by a signal: two playheads over one list of notes, one a little faster |
| `learn/04-wavetable.fugue` | four tables of 4,096 points, crossed by hand in a pad and by a pattern in a bass |
| `learn/05-nested-list.fugue` | a list of lists: a choir, a bass and a harp that read four chords from one matrix |
| `learn/06-latch-mod-round.fugue` | `latch`, `mod`, `round`: two tunes nobody wrote, held to one scale |
| `learn/07-up-down.fugue` | `up` and `down`: a hard-clipped lead, bare for two bars and at eight points a sample for two |
| `learn/08-sends.fugue` | **live input.** A dub desk: a gain, a mask and a pan on each send; it plays by itself |
| `learn/09-chords.fugue` | `[c4,e4,g4]`: chords whose top and bottom notes walk while the rest is held |
| `learn/10-euclid.fugue` | `1(3,8)`: six players on five counts, one of them in twelve |
| `learn/11-legato.fugue` | `legato`: one arpeggio, two bars short and two bars long |
| `learn/12-gate-trig.fugue` | `trig` counted, `gate` timed and a glide in Hz: a bass that accents every third note |
| `learn/13-copies.fugue` | `process b = a { … }`: a round for three singers made from one voice |
| `learn/14-scan.fugue` | `scan`: a harp for two bars, then two bars made only of what was heard |
| `learn/15-steel-string.fugue` | `delay_thiran`: a plucked string that keeps its top; change it to `delay` and each note dulls as it rings |

### One piece, eight ways: `learn/variations/`

One small piece for four voices of keys, a bass and a kick, with no reverb: a theme, and seven versions with one thing
changed in each. The load a version adds to the theme's is what the change costs.

| file | what it is |
|---|---|
| `learn/variations/theme.fugue` | the piece the others change |
| `learn/variations/picking.fugue` | the bass counts its strikes and picks its notes from two lists |
| `learn/variations/wavetable.fugue` | the keys read two tables of 4,096 points |
| `learn/variations/chords.fugue` | the chords written note by note |
| `learn/variations/euclid.fugue` | the three rhythms as `(3,8)`, `(5,16)` and `(5,12)` |
| `learn/variations/legato.fugue` | the chords short for two bars, then running over each other for two |
| `learn/variations/copies.fugue` | the four voices as four processes, three of them made from the first |
| `learn/variations/scan.fugue` | two grains over the last two seconds of the keys |

### Lessons: `learn/curriculum/`

The first seven lessons of the web demo's Learn page, each with the settings the page opens on. The eighth plays `songs/slipstream.fugue`.

| file | what it teaches |
|---|---|
| `learn/curriculum/01-beats.fugue` | a pattern is a string of time: hits and rests into three drums |
| `learn/curriculum/02-sounds.fugue` | an instrument built with `\|>`: a saw, a filter and an envelope, with four knobs |
| `learn/curriculum/03-basslines.fugue` | note names in a pattern play pitches |
| `learn/curriculum/04-chords.fugue` | chords by name, through `voicing`, into a process with six voices |
| `learn/curriculum/05-melodies.fugue` | a line, and the transforms to try on it: `rev`, `off` and `every` |
| `learn/curriculum/06-movement.fugue` | one thing wired into another: a kick that ducks a pad, and a slow sine on its filter |
| `learn/curriculum/07-arrange.fugue` | four voices, each switched on and off by the bar |
