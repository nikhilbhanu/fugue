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
| `a*N` | play the step N× inside its slot, N whole (`<a b>*2` plays a b each cycle) |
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
