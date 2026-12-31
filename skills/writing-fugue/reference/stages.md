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
