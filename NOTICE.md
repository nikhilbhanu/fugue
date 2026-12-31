# Credits and third-party notices

Copyright (C) 2026 Nikhil Bhanu

fugue is free software under the GNU General Public License, version 3 only
([`LICENSE`](LICENSE)). This file lists the work it builds on: code
written to match another project's output, algorithms taken from published
papers, circuits the guitar rigs were modelled on, conventions borrowed from
other tools, the libraries bundled with the web demo, and the recordings the
library's drums were measured against, one by one. The licence texts are in one file,
[`LICENSES.txt`](host/web/static/vendor/LICENSES.txt), which
the web demo serves too. [`CREDITS.md`](CREDITS.md) is the same record written for reading.

## The name

There is an earlier Fugue. Roger Dannenberg, with Christopher Lee Fraley and Peter Velikonja, described a language of that name in 1989
and 1991, which put sound synthesis and musical scores in one language and became Nyquist. I learned of it after
this project was named and well under way. The two share a name and an idea and nothing else; theirs came first by
thirty-five years. Please check out [Nyquist](https://www.cs.cmu.edu/~music/nyquist/).

- R. B. Dannenberg and C. L. Fraley, "Fugue: Composition and Sound Synthesis with Lazy Evaluation and
  Behavioral Abstraction", International Computer Music Conference, 1989, pp. 76-79.
- R. B. Dannenberg, C. L. Fraley and P. Velikonja, "Fugue: A Functional Language for Sound
  Synthesis", *Computer* 24(7), July 1991, pp. 36-41.

## What it depends on

Rust crates that fugue depends on are listed in `Cargo.lock`; each package states
its own licence, and all may be combined with work under GPL-3.0-only.

The formulas of `fugue_kernel::math` (`sin`, `cos`, `tan`, `tanh`, `exp`, `ln`,
`log10`, `pow`) were fitted here: ratios and sums of powers with the smallest
largest error, by reweighted least squares (after Lawson and Loeb) and by Remez
exchange. No published table was used. Arguments they are not made for, and the
functions not in that list, go to the `libm` crate (MIT).

`fugue-play` reads MIDI ports through [`midir`](https://github.com/Boddlnagg/midir) 0.11.2 (MIT, copyright 2015 Patrick
Reisert and the RtMidi contributors). What it brings with it is MIT, or MIT or Apache-2.0 as you choose, but for `libloading`
(ISC), on Android alone. All of these may be combined with work under GPL-3.0-only. Neither the engine, the
web demo nor the C interface has it.

## What you may do with fugue

What you make with fugue is yours. A patch you write, and the sound it makes, belong to you, and you may release
them under any terms you like. That holds when your patch calls the library's instruments and rigs by name.

The library's own text is under the GPL like the rest of fugue: if you copy an instrument's text into your patch
and change it, that copied text stays under the GPL.

If you ship the engine itself, on a board or inside a program, you are distributing GPL software: say so, and
offer its source.

This states the author's intent and is not legal advice.

## Faust

[Faust](https://faust.grame.fr/) (GRAME, Centre National de Création
Musicale) is the reference several stages are checked against, and in places
written from, and its signal algebra shaped the language. The kernel follows the
block algebra of Y. Orlarey, D. Fober and S. Letz, *An Algebra for Block Diagram
Languages* (ICMC 2002).

**No Faust source file is in this repository.** The oracle tests write small
Faust programs, compile them with an installed `faust2sndfile`, and compare the
audio. The stages below are Rust, but each follows the Faust library function
named beside it, which was read to write it: `delay_thiran` and the read of
`modulated_delay.rs` step for step, with the same constants. The licences are
those declared in the Faust libraries, checked against a local copy of
`faust/libraries` at commit `077b5b3` (April 2026) and, for `lf_sawpos`,
`onePoleSwitching`, `moogLadder` and `tonestacks.lib`, against the
published ones in December 2026:

| fugue stage (file) | Faust function it matches | Author named in the library | Licence declared there |
|---|---|---|---|
| `delay`, `delay_fb`, `comb_ff`, `allpass_1`, `binaural`'s delays, `scan`'s read (`fugue-kernel/src/prim.rs`) | `de.fdelay2` (`delays.lib`) | Julius O. Smith III | GRAME library licence: LGPL-2.1-or-later with GRAME's exception for generated code |
| `delay_thiran` (`fugue-stdlib/src/thiran_delay.rs`) | `de.fdelay1a` (`delays.lib`) | Julius O. Smith III | the same |
| `vibrato`, `chorus`, `flanger`, `delay_mod` read (`fugue-stdlib/src/modulated_delay.rs`) | `de.fdelayltv` (`delays.lib`) | Julius O. Smith III | the same |
| `noise` (`fugue-stdlib/src/noise.rs`) | `no.noise` / `no.noise_env` LCG (`noises.lib`) | GRAME | the same |
| `saw_naive` (`fugue-stdlib/src/saw_naive.rs`) | `os.lf_sawpos` (`oscillators.lib`) | Bart Brouns, revised by Stéphane Letz | STK-4.3 (MIT-style) |
| `adsr` with `trig` at 0 (`fugue-stdlib/src/adsr.rs`) | `en.adsr` event logic (`envelopes.lib`) | Yann Orlarey and Andrey Bundin | GRAME library licence, as above |
| `comp_gain` (`fugue-stdlib/src/comp_gain.rs`) | `co.peak_compression_gain_mono` (`compressors.lib`) | Bart Brouns | GPL-3.0-only |
| `comp_gain`'s detector (`fugue-stdlib/src/comp_gain.rs`) | `an.amp_follower_ar` (`analyzers.lib`), which is `si.onePoleSwitching` (`signals.lib`) | Jonatan Liljedahl, revised by Romain Michon and Dario Sanfilippo | STK-4.3 (MIT-style) |
| `ladder` linear core (`fugue-stdlib/src/va/zdf_solve.rs`) | `ve.moogLadder` (`vaeffects.lib`) | Dario Sanfilippo | STK-4.3 (MIT-style) |

`sine` is a phase accumulator and `sin`; its test writes the same two lines in Faust.

`comp_gain` was written from Bart Brouns' function, which is under version 3 of the GPL only: it is the
textbook peak compressor (Giannoulis, Massberg and Reiss, JAES 2012), that follower, then a hard knee in
decibels. It is checked today against the follower and the curve written out.

The tone stacks of six guitar rigs follow another Faust library,
`tonestacks.lib` (copyright: Guitarix project; LGPL-2.1-or-later). In
`rig.funk_quack`, `texas_blues`, `op_amp_distortion`,
`triplet_haze`, `fuzz_and_vibe` and `modern_metal` it is the formula: its
polynomials in the knobs, worked out for 48 kHz and rewritten as fugue. In
`modern_metal` the part values are also those of its `soldano` stack, the Soldano
SLO 100; the others have their own. The library credits the circuit's analysis to
D. T. Yeh and J. O. Smith, *Discretization of the '59 Fender Bassman Tone Stack*
(DAFx-06), and some part values to the CAPS plugin suite.

## TidalCycles

[TidalCycles](https://tidalcycles.org/) (GPL-3.0-or-later; Alex McLean and contributors) is the model for the
pattern engine (`fugue-pattern`): events with a whole and a part, rational
time, mini-notation, and the transforms' semantics. `fugue-tonal`'s scale and
chord names and intervals follow Tidal's `scaleTable` and `chordTable`. The
pattern tests compare against traces generated by a small Haskell program
(`crates/fugue-pattern/oracle/tidal/`) built against the `tidal` package
1.9.5; Tidal itself is not in the repository. The two tables, and the rhythms of
`(k,n)`, come from three files with these notices, all GPL-3.0-or-later:

- `Sound.Tidal.Scales`: Copyright (C) 2020, lvm (Mauro) and contributors
- `Sound.Tidal.Chords`: Copyright (C) 2020, Alex McLean and contributors
- `Sound.Tidal.Bjorklund`: Copyright (C) 2006-2020, Rohan Drape and contributors,
  taken by Tidal from the hmt library. `(k,n)` in a quote (`rhythm()` in
  `fugue-compiler/src/euclid.rs`) follows it step for step, and a test's expected
  rhythms were worked out from it by hand.

Note names are in scientific pitch (`c4` is middle C, default octave 3), not
Tidal's numbering, where middle C is `c5`.

## Algorithms from the literature

These stages implement published methods; no code was copied:

- The kernel's feedback, as a trace: M. Hasegawa, *Recursion from
  Cyclic Sharing: Traced Monoidal Categories and Models of Cyclic Lambda Calculi*
  (TLCA'97).
- Topology-preserving-transform state-variable filter (`lpf`, `hpf`, `bpf`):
  V. Zavalishin, *The Art of VA Filter Design*, and A. Simper, *Linear
  Trapezoidal State Variable Filter* (2014). The soft limits on parameters have
  the softplus form of DDSP (Engel et al., 2020).
- Zero-delay-feedback ladder (`ladder`): Zavalishin, after the transistor
  ladder circuit and the models of T. Stilson and J. O. Smith and of
  A. Huovilainen.
- PolyBLEP band-limited `saw`, `square`, `pulse`: V. Välimäki and
  A. Huovilainen, [*Antialiasing Oscillators in Subtractive
  Synthesis*](https://doi.org/10.1109/msp.2007.323276) (IEEE Signal Processing Magazine, 2007).
- `tri`: the two-sample polyBLAMP of F. Esqueda, V. Välimäki and S. Bilbao,
  [*Rounding Corners with BLAMP*](https://dafx.de/paper-archive/details/xRM0GiuF-JmeN0_aaP9VNg) (DAFx-16).
- `peak`: R. Bristow-Johnson's audio EQ cookbook formulas.
- `binaural`: the spherical-head model of C. P. Brown and R. O. Duda, [*A Structural
  Model for Binaural Sound Synthesis*](https://doi.org/10.1109/89.709673) (IEEE
  Transactions on Speech and Audio Processing, 1998), with the delay between the ears
  after Woodworth and Schlosberg and the head's shadow as revised by D. Romblom and
  H. Bahu, *A Revision and Objective Evaluation of the 1-Pole 1-Zero Spherical Head
  Shadowing Filter* (AES, 2018). No measured head data is used.
- `noise_pink`: the Voss-McCartney algorithm.
- `karplus`: the plucked string of K. Karplus and A. Strong, *Digital Synthesis of
  Plucked-String and Drum Timbres* (Computer Music Journal, 1983).
- `allpass_1`: Schroeder's allpass, in the one-delay form of J. O. Smith,
  *Physical Audio Signal Processing*.
- `delay_thiran`: the allpass interpolation of J.-P. Thiran, *Recursive Digital Filters
  with Maximally Flat Group Delay* (IEEE Transactions on Circuit Theory, 1971).
- `fdn8`: a feedback delay network after J. Stautner and M. Puckette,
  *Designing Multi-Channel Reverberators* (Computer Music Journal, 1982), and
  J.-M. Jot (1991), with a Hadamard mixing matrix.
- `?` and `degrade`: the splitmix64 finaliser (G. L. Steele, D. Lea and C. H. Flood,
  [*Fast Splittable Pseudorandom Number Generators*](https://doi.org/10.1145/2660193.2660195),
  OOPSLA 2014) as the hash that decides which events drop.
- `tape`'s read: Catmull-Rom (Hermite) interpolation as presented by
  O. Niemitalo, *Polynomial Interpolators for High-Quality Resampling of
  Oversampled Audio*. The 90-degree allpass pair in
  the library's `rig.barberpole` is also his design, with his eight
  coefficients (*Hilbert transform*, 2003, <https://yehar.com/blog/hilbert>);
  his site releases all its source code under CC0 1.0.
- The reverb of `examples/songs/stillwater.fugue`, which `evenshift` and
  `rainy-day` beside it have too, and the library's `fx.hall` follow the
  structure of the reverb described by Signalsmith Audio (Geraint Luff, [*Let's
  Write A Reverb*](https://signalsmith-audio.co.uk/writing/2021/lets-write-a-reverb/), 2021): diffusion steps of delays and a Hadamard mix, into a
  feedback delay network. The delay times, the signs and the Hadamard matrix in
  the loop are not the article's; they were chosen here.
- The pitch shifter in `rig.triplet_haze` and `one_world`: two
  sliding delay taps half a window apart, crossfaded with sin² windows. Written
  after reading J. Dattorro, *Effect Design, Part 2* (JAES 1997), MathWorks'
  description and Faust's `ef.transpose`.
- `fx.shifter`: a single-sideband shifter on a 90-degree phase-difference
  network of twelve first-order allpasses. Their cutoffs were found here, by
  coordinate descent on how far the other sideband is held down.
- `up` and `down`, and the same two filters (`UP`, `DOWN`) in six of the rigs:
  linear-phase filters at eight times 48 kHz, 41 taps up and 39 down, computed here by
  weighted least squares.

The tuner in the web page's `input` button is no stage, and it too implements a published method, with no code copied:
YIN, by A. de Cheveigné and H. Kawahara, [*YIN, a fundamental frequency estimator for speech and
music*](https://doi.org/10.1121/1.1458024) (The Journal of the Acoustical Society of America 111(4), 2002,
pp. 1917-1930).

## The library's guitar rigs

Nine of the thirteen rigs model circuits. Each block in the table was written from a
published schematic or analysis: the part values were read from it, and the
equations solved here and fitted with something cheap enough to play. No code
was copied; the tone stacks' formula is credited under [Faust](#faust).

The makers' names say which circuit was published; no maker had a part in this.

| Block | In | The published circuit of | As drawn or analysed by |
|---|---|---|---|
| clean valve combo | `rig.funk_quack`, `texas_blues`, `op_amp_distortion`, `triplet_haze` | the Fender Deluxe Reverb (AB763), vibrato channel | Fender's schematic as annotated by Rob Robinette; Robinette's [*How the AB763 Works*](https://robrobinette.com/How_The_AB763_Deluxe_Reverb_Works.htm) and [*AB763 Models*](https://robrobinette.com/AB763_Model_Differences.htm) |
| cranked valve stack | `rig.fuzz_and_vibe` | the Marshall 1959, 100 watts, its two channels joined | Unicord's [drawing 70-6-11](https://drtube.com/schematics/marshall/1959u.gif), July 1970; checked against ampbooks.com on the 50-watt [JMP50 Model 1987](https://www.ampbooks.com/mobile/classic-circuits/JMP50-1987/) |
| treble-boost valve combo | `rig.chime_echo` | the Vox AC30/6 with the Top Boost unit | the maker's drawings OS/065 (issue 4, September 1964) and OS/010, as kept at [voxac30.org.uk](https://www.voxac30.org.uk/vox_ac30_circuit_diagrams.html); [ampbooks.com](https://www.ampbooks.com/mobile/classic-circuits/vox-ac30/) |
| high-gain amp | `rig.modern_metal` | the Soldano SLO-100, overdrive channel | Richard Kuehnel at ampbooks.com, on the [channel](https://www.ampbooks.com/mobile/classic-circuits/soldano-slo/) and the [feedback](https://www.ampbooks.com/mobile/amp-technology/slo-feedback/); Rob Robinette's [article](https://robrobinette.com/How_the_Saldano_SLO-100_Works.htm) |
| op-amp soft clipper | `rig.texas_blues`, `modern_metal`, `triplet_haze` | the Ibanez Tube Screamer (TS808, TS9) | D. T. Yeh, J. S. Abel and J. O. Smith, *Simplified, Physically-Informed Models of Distortion and Overdrive Guitar Effects Pedals* (DAFx-07); R. G. Keen, [*The Technology of the Tube Screamer*](http://www.geofex.com/Article_Folders/TStech/tsxtech.htm) (1998) |
| op-amp hard clipper | `rig.op_amp_distortion` | the ProCo RAT | [ElectroSmash](https://web.archive.org/web/20221202164816/https://www.electrosmash.com/proco-rat); Aion FX, [*Helios*](https://aionfx.com/app/files/docs/helios_documentation.pdf) |
| transconductance-amp compressor | `rig.funk_quack`, `sustain_lead`, `fx.compressor` | the MXR Dyna Comp | O. Kröning, K. Dempwolf and U. Zölzer, *Analysis and Simulation of an Analog Guitar Compressor* (DAFx-11); Aion FX, [*Aurora*](https://aionfx.com/app/files/docs/aurora_documentation.pdf) |
| envelope filter | `rig.funk_quack` | the Musitronics Mu-Tron III | the maker's schematic of 1975; R. G. Keen, *Neutron Filter, a Mutron III Workalike* (GEO); General Guitar Gadgets' drawing of the Mu-Tron III (2014); first from Aion FX, [*Lumitron*](https://aionfx.com/app/files/docs/lumitron_documentation.pdf); its lamp and photocell from the VTL5C3 data sheet, and after J. Parker and S. D'Angelo (DAFx-13) |
| fuzz of two diode-clipping stages | `rig.sustain_lead`, `shoegaze` | the Electro-Harmonix Big Muff Pi, version 2 ("Ram's Head"), 1973 | Kit Rae's traced schematic ([*The Big Muff Pi Page*](https://www.kitrae.net/music/big_muff_history1.html)) |
| germanium fuzz | `rig.fuzz_and_vibe` | the Dallas-Arbiter Fuzz Face, germanium | Phillip Bryant's drawing at [Fuzz Central](https://fuzzcentral.ssguitar.com/fuzzface.php); transistor figures from B. Holmes, M. Holters and M. van Walstijn, *Comparison of Germanium Bipolar Junction Transistor Models for Real-Time Circuit Simulation* (DAFx-17); Aion FX, [*Solaris*](https://aionfx.com/app/files/docs/solaris_documentation.pdf) |
| photocell vibrato | `rig.fuzz_and_vibe` | the Shin-ei Uni-Vibe | R. G. Keen, [*The Technology of the Univibe*](http://www.geofex.com/article_folders/univibe/univtech.htm); C. Darabundit, R. Wedelich and P. Bischoff, [*Digital Grey Box Model of the Uni-Vibe Effects Pedal*](https://ccrma.stanford.edu/~champ/files/DAFx2019_paper_31.pdf) (DAFx-19); the photocells' lag after Parker and D'Angelo (DAFx-13) |

Across them: valve curves after K. Dempwolf and U. Zölzer, *A Physically-Motivated
Triode Model for Circuit Simulations* (DAFx-11), N. Koren's published SPICE models
(*Improved Vacuum Tube Models for SPICE*) and the RCA and Philips data sheets;
loudspeaker curves from Celestion's sheets (Greenback, Vintage 30, Blue) and Jensen's
(P12R); and the diode fuzz's first-order antiderivative antialiasing after J. D. Parker,
V. Zavalishin and E. Le Bivic, *Reducing the Aliasing of Nonlinear Waveshaping Using
Continuous-Time Convolution* (DAFx-16).

The pickup and its cable in `rig.texas_blues`, `triplet_haze` and
`op_amp_distortion`, and the pickup in `fuzz_and_vibe`, are a network solved here, with
values after Manfred Zollner, Rod Elliott ([*Guitar pickups*](https://sound-au.com/articles/pickups.htm))
and [Planet Z](https://www.planetz.com/pickup-inductance/). The 33 and 41 ms of the springs in
`pedal.spring` are the delays given for vintage Accutronics tanks,
from a secondary source.

`rig.fuzz_and_vibe` and `op_amp_distortion` solve a junction in closed form with the
Wright omega function, an approach read in S. D'Angelo, L. Gabrielli and L. Turchet,
[*Fast Approximation of the Lambert W Function for Virtual Analog
Modelling*](https://iris.unitn.it/bitstream/11572/250641/4/DAFx2019_paper_5.pdf) (DAFx-19).
The approximation is not theirs: it was worked out here, as ln(1 + eˣ) followed by one or
two Newton steps.

These blocks follow no particular unit:

| Block | In | Source |
|---|---|---|
| noise gate | `rig.modern_metal` | worked out here; no source followed |
| loud clean amp | `rig.sustain_lead` | worked out here; no source followed, but for its loudspeaker, which has the curve of Celestion's Greenback |
| tape echo | `fx.tape_echo` | worked out here; no source followed |
| phaser | `fx.phaser` | worked out here; no source followed |
| chorus, echo, the two with a hall, room | `fx.chorus`, `fx.echo`, `fx.lush`, `fx.room` | worked out here from fugue's own stages, by ear; no source followed |
| keys, pad, pluck | `synth.keys`, `synth.pad`, `synth.pluck` | worked out here from fugue's own stages, by ear; no source followed |

The small room at the end of `rig.funk_quack`, `fuzz_and_vibe`,
`op_amp_distortion` and `texas_blues` is a Schroeder allpass into a pair of
combs; where its delay times came from was not recorded. The halls and washes
of the rigs are fugue's own `fdn8`; how their settings were chosen was not recorded.

## The library's short pedals, amps and speakers

Each `pedal.` and `amp.` is a few lines modelled on a published circuit: the
part values were read from the analysis named, the circuit was written out
afresh and simulated in ngspice, and the lines were fitted to what came out.
No code and no netlist was copied. The makers' names say which circuit was
published; no maker had a part in this.

| Item | Modelled on the published circuit of | As analysed by |
|---|---|---|
| `pedal.mid_drive` | the Ibanez Tube Screamer (TS808) | [ElectroSmash](https://www.electrosmash.com/posts/tube-screamer-analysis/); R. G. Keen, [*The Technology of the Tube Screamer*](http://www.geofex.com/Article_Folders/TStech/tsxtech.htm) (1998) |
| `pedal.op_amp_dist` | the ProCo RAT | [ElectroSmash](https://web.archive.org/web/20221202164816/https://www.electrosmash.com/proco-rat) |
| `pedal.clean_blend` | the Klon Centaur | [ElectroSmash](https://www.electrosmash.com/posts/klon-centaur-analysis/) |
| `pedal.clean_boost` | the MXR Micro Amp | [ElectroSmash](https://web.archive.org/web/20230130143503/https://www.electrosmash.com/mxr-microamp) |
| `pedal.round_fuzz` | the Dallas Arbiter Fuzz Face, germanium | [ElectroSmash](https://www.electrosmash.com/posts/fuzz-face-analysis/), its two transistor models included |
| `pedal.wall_fuzz` | the Electro-Harmonix Big Muff Pi, version 3 | [ElectroSmash](https://www.electrosmash.com/posts/big-muff-pi-analysis/) |
| `amp.clean_us` | the Fender Deluxe Reverb (AB763), its first two triodes and tone controls | [Rob Robinette](https://robrobinette.com/How_The_AB763_Deluxe_Reverb_Works.htm) |
| `amp.chime_uk` | the Vox AC30 (the Silver Jubilee, as analysed), its Top Boost channel up to the phase inverter | [ampbooks.com](https://www.ampbooks.com/mobile/classic-circuits/vox-ac30/) |
| `cab.open_112`, `cab.closed_412` | no circuit: two cabinet responses of [Guitarix](https://github.com/brummer10/guitarix), `cab_data_1x12` for the first and `cab_data_4x12` for the second | its `gx_cabinet_data.cc`, © 2009, 2010 Hermann Meyer, James Warden, Andreas Degert, © 2011 Pete Shorthose, GPL-2.0-or-later |

The filters of the two cabinets were fitted to those responses, smoothed to a
third of an octave. Guitarix labels them "1x12" and "4x12", and does not say which
speakers they are, nor which box is open at the back: "open" and "closed" are our
description. The responses themselves are not in this repository, only 41 levels of
each. Device models:
the 2N5088 from onsemi's data sheet, the 12AX7 from [N. Koren's
article](http://www.normankoren.com/Audio/Tubemodspice_article.html), the
1N4148 as SPICE libraries give it, the 1N34A an approximation.

### The compact pedals

The other pedals hold a few lines for each idea and not a circuit: each is a formula or a
measured curve. No code was copied.

| Item | Modelled on the published analysis of |
|---|---|
| `pedal.vibe` | R. G. Keen, [*The Technology of the Univibe*](http://www.geofex.com/article_folders/univibe/univtech.htm); C. Darabundit, R. Wedelich and P. Bischoff, [*Digital Grey Box Model of the Uni-Vibe Effects Pedal*](https://ccrma.stanford.edu/~champ/files/DAFx2019_paper_31.pdf) (DAFx-19) |
| `pedal.phase` | ElectroSmash, [*MXR Phase 90 Analysis*](https://web.archive.org/web/20210116154128/https://www.electrosmash.com/mxr-phase90) |
| `pedal.chorus` | ElectroSmash, [*Boss CE-2 Analysis*](https://web.archive.org/web/20201202161442/https://www.electrosmash.com/boss-ce-2-analysis) |
| `pedal.tape_echo` | J. Chowdhury, [*Real-Time Physical Modelling for Analog Tape Machines*](https://dafx.de/paper-archive/details/Z5Ow_E5YHVxvndTAyeEuzA) (DAFx-19), for the loss of a playback head; *Audio* magazine's review of the Akai 4000DS (May 1974), for wow and flutter; Downing and Terjesen's student paper on the Roland RE-201 (University of Rochester, 2016) |
| `pedal.spring` | J. Parker, *Efficient Dispersion Generation Structures for Spring Reverb Emulation* (EURASIP 2011), for the law of the delay; J. Parker and S. Bilbao, *Spring Reverberation: A Physical Perspective* (DAFx-09) |

`pedal.shimmer`, `bloom`, `cloud` and `wide` follow no unit and no text: they are fugue's own.

## What the synths and effects took after

These follow an instrument's layout or its sound. No circuit was modelled, no code or sample was taken, and no maker had a part in this.

| Item | Took after |
|---|---|
| `synth.analog_poly` | the Sequential Prophet-6: its layout, from the operation manual. The filters are fugue's own |
| `synth.acid_bass` | the Roland TB-303 |
| `synth.supersaw` | the supersaw of Xfer Records' Serum |
| `fx.shifter`, `examples/effects/frequency-shifter.fugue` | the CWO effect of the Teenage Engineering OP-1 |
| `fx.space`, `examples/effects/spacestation.fugue` | the Eventide H3000 and Valhalla SuperMassive |
| `examples/effects/grains.fugue` | the Make Noise Morphagene |

The electronic drums set by hand follow no particular machine that was recorded.

## The library's drums

Most presets of `drums.kick`, `snare`, `clap` and `hat` were found by fitting
the knobs to recordings, every one CC0 1.0; the others were set by hand, and
each file says which. The fitting is a search by CMA-ES (N. Hansen and A. Ostermeier,
"Completely Derandomized Self-Adaptation in Evolution Strategies", *Evolutionary Computation* 9(2), 2001,
pp. 159-195), through the [`cma`](https://github.com/CMA-ES/pycma) package, which is a tool here and is not in
this repository. No recording is in this repository. [The end of this
file](#the-recordings-the-drums-are-fitted-to) names each recording, its licence
and its hash. Three are Freesound clips taken
from [FSDKaggle2018](https://zenodo.org/records/2552860) (Fonseca et al.),
which as a collection is under
[CC-BY 4.0](https://creativecommons.org/licenses/by/4.0/).

## The examples

Some of `examples/sketches/` and `examples/live/` start from someone's idea, and the header of each names the person.
The notes and the code are fugue's own. The examples and the library item that follow Geraint
Luff's reverb are under [Algorithms from the literature](#algorithms-from-the-literature).

| Piece | After | What it takes |
|---|---|---|
| `endless-stair` | Roger Shepard; Risset | the tone that climbs for ever |
| `endless-accelerando` | Risset | the beat that speeds up for ever |
| `two-marimbas` | Reich | phasing: one tune, two players, one a hair faster |
| `falling-scale` | Pärt, *Cantus* | its plan, a mensuration canon on one falling scale; the melody is not copied |
| `just-drone` | La Monte Young | a room of sustained sine waves to walk about in |
| `krell` | Todd Barton | a patch, made on a Buchla, in which the end of each note draws the next |
| `rungler` | Rob Hordijk | the Benjolin's two oscillators and shift register, steering each other |
| `no-input` | Toshimaru Nakamura; David Tudor | a mixer played with its outputs in its own inputs |
| `butterfly` | Lorenz | his weather equations, as the sound and its control |
| `tritave` | Bohlen; Pierce | their scale of thirteen steps to a twelfth |
| `one-line-of-c` | viznut | bytebeat: a piece in one line of C |
| `ear-tones` | Maryanne Amacher | tones made in the listener's ear |
| `west-coast` | Don Buchla | timbre made by shaping a wave, here by folding it, and let out through a low-pass gate |
| `choir` | Chowning; the [Csound manual](https://csound.com/docs/manual/MiscFormants.html), Appendix D | the shared vibrato that fuses partials into a voice; the resonances of the two vowels, and their levels, are the soprano "a" and "u" of the manual's formant table |
| `sitting-in-a-room` | Alvin Lucier | a phrase played back into its room until only the room is left |
| `two-tape-machines` | Terry Riley; Robert Fripp | the time-lag accumulator: two tape machines and a long delay |
| `rule-thirty` | Stephen Wolfram, *Statistical Mechanics of Cellular Automata* (Reviews of Modern Physics 55, 1983) | Rule 30, the cellular automaton |
| `necklaces` | Toussaint | the reading of Euclidean rhythms as the world's drum patterns |

## Bundled with the web demo

`host/web/static/vendor/` holds the editor and the fonts, built
from npm packages, and the visit counter's script; `vendor/README.md` gives the versions and the rebuild
commands, and `vendor/LICENSES.txt` carries each licence in full:

- CodeMirror 6 (`@codemirror/state`, `view`, `commands`, `language`, `autocomplete`),
  `@lezer/common`, `@lezer/highlight`, `@marijn/find-cluster-break`,
  `style-mod`, `w3c-keyname`: MIT.
- The typefaces Bricolage Grotesque, Space Grotesk, JetBrains Mono and Caveat
  (`@fontsource-variable/*`): SIL Open Font License 1.1.
- GoatCounter's count script (`goatcounter-count.js`), by Martin Tournoij: ISC.
- `fugue_wasm_bg.wasm`, the engine, has Rust packages compiled into it, and the
  Rust standard library: MIT, or a licence as permissive. `LICENSES.txt` lists
  them.

## The recordings the drums are fitted to

A drum here is a synth written in fugue. Its presets are knob values found by moving the knobs until
the synth sounded near one of the recordings below. No sound of theirs is
in the synth or in this repository. The program that moved the knobs, `drum_fit.py`, is not in this
repository either; its command lines below are the record of how it was run.

The table gives each file's address and hash, licence texts included, so each can be fetched and checked.

The people who recorded them and gave them away: **Karoryfer Samples** (Big Rusty Drums, Gogodze Phu
Vol II, Swirly Drums, The Hat With The Phat, Frankensnare, Unruly Drums); **Versilian Studios and
Karoryfer Samples** (Virtuosity Drums); **Versilian Studios** (VCSL, the Versilian Community Sample
Library); the makers of `body_percussion`, whom its files do not name; and, on Freesound,
**esentpietellem** (334070), **Hard3eat** (272460) and **suspiciononline** (49026). CC0 asks for no
credit; it is given here all the same.

**Every recording is CC0 1.0**, read in what was downloaded and not on a page about it:

- Nine GitHub repositories, each pinned to a commit: the `LICENSE` file at its root is the CC0 1.0 legal
  code, byte for byte Creative Commons' own.
- [FSDKaggle2018](https://zenodo.org/records/2552860), a set of Freesound clips: each clip's licence is in
  the column `license` of the two CSV files, and is `Creative Commons 0` for the three used. The set as a
  whole, as a selection, is CC-BY 4.0 (Fonseca et al.).

`fit`: a preset was fitted to it. `held`: never fitted to, only measured against. `take 2`: the same drum
struck the same way once more, to see how far apart two strokes of one drum are; the second takes of a
group of people clapping are another performance.

No recording of a drum machine is here but the hats': none was found whose licence can be read in the
download. The electronic settings of the clap, the snare and the kick are set by hand, not fitted. So are the
presets that keep the sound of a drum the library had before: the first two of the kick and
of the snare, the first of the clap and the first three of the hat.

## Licence texts

| File | Used | What | From | sha256 |
|---|---|---|---|---|
| `big-rusty-drums/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/LICENSE> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |
| `virtuosity-drums/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/LICENSE> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |
| `vcsl/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/LICENSE> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |
| `gogodze-phu-ii/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.gogodze-phu-vol-ii/69a0274cdc39c99c3098cde1bc3789690de86d62/LICENSE> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |
| `swirly-drums/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.swirly-drums/c40dafe0011cb2e54c0c220ff0fa308a11fc60f5/license> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |
| `hat-with-the-phat/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sfzinstruments/Karoryfer.TheHatWithThePhat/afa76f2c9c88e2e27d72a0c2216b1eae3c47b835/LICENSE> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |
| `fsdkaggle2018/train_post_competition.csv` | licence | column `license` | <https://zenodo.org/api/records/2552860/files/FSDKaggle2018.meta.zip/content#FSDKaggle2018.meta/train_post_competition.csv> | `02303c4fdf01ad8b35059b0cda9bbbd016fba1f083c18efaf6cb4a1409af7752` |
| `fsdkaggle2018/test_post_competition_scoring_clips.csv` | licence | column `license` | <https://zenodo.org/api/records/2552860/files/FSDKaggle2018.meta.zip/content#FSDKaggle2018.meta/test_post_competition_scoring_clips.csv> | `88ba09afc1b92e866584f3c8d69531098126e707f41bea094c1642bd32eca587` |
| `frankensnare/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/license> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |
| `body-percussion/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/LICENSE> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |
| `unruly-drums/LICENSE` | licence | CC0 1.0, the whole text | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.unruly-drums/9bf75c2a1392f190cd1c264645653629f0b3a097/LICENSE> | `a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499` |

## Hat

The presets of `drums.hat` came from these, each after `drum_fit.py <folder> fit drums.hat --evals 3000`,
and were then rounded and given a `level`:

- `--set open=0,drive=0.5 --only bright+open,jazz+half` (`bright+open` is how the item starts)
- `--set open=1,drive=0.5,snap=0.5,decay=0.1 --only loose,lofi,synth-open`
- `--set open=0,drive=0.5,tail=1.2 --only tight,casio`

| File | Used | What | From | sha256 |
|---|---|---|---|---|
| `big-rusty-drums/tight.flac` | fit | tight closed, a stick | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/hihat_14/tc/oh/ht_tc_vl4_rr1.flac> | `3296b1951cc3a411e83c54ed165c82ee8e1442c90a91b9ff557435fe2289b10b` |
| `virtuosity-drums/jazz.flac` | fit | closed, a jazz kit from a distance | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/mid/hh/mid_hh_closed_vl3_rr1.flac> | `5a747638b0acb5dc42f2e68c61b29085a489af524bdd5da180cb1de542e1bad1` |
| `vcsl/bright.wav` | fit | closed, bright and close | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Hi-Hat%20Cymbal/HiHat_HitC_v3_rr1_Mid.wav> | `b65ca06ea4f8b5209fc8d98912094be1212911f21e01bd949cc9960db049d37c` |
| `vcsl/loose.wav` | fit | not quite shut | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Hi-Hat%20Cymbal/HiHat_HitLoose_rr1_Mid.wav> | `1cc4aca0edbac1fb1027cff990f5fd1c52870daf4a2b0aee9e501af1c1a4d26d` |
| `virtuosity-drums/half.flac` | fit | half open, washy | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/mid/hh/mid_hh_half_vl3_rr1.flac> | `0c7eb972ce0cb443773c2c13614defb66dbeef9248529b6a2bac4fd0830ec94c` |
| `vcsl/open.wav` | fit | open | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Hi-Hat%20Cymbal/HiHat_HitO_rr1_Mid.wav> | `fa492ec14cc6924b43ad5fcf9e9a0f406d926998835bde2eb5847cd15ad25be7` |
| `gogodze-phu-ii/lofi.wav` | fit | open, an old-sounding kit | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.gogodze-phu-vol-ii/69a0274cdc39c99c3098cde1bc3789690de86d62/Samples/front_mic/hh_vl3_rr1.wav> | `14b2549307fb529a7c25bd0911a615a5486e8da6c2d8627adb3da6670c4c363d` |
| `swirly-drums/brush.wav` | held | closed, a brush | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.swirly-drums/c40dafe0011cb2e54c0c220ff0fa308a11fc60f5/Samples/hat_closed/hh_closed_vl8_rr1.wav> | `f1e668eb43925e00ecf4334036d6b6fcfb0b7964d355ff96eb60175899e2bb9f` |
| `hat-with-the-phat/giant.wav` | held | open, two 20-inch rides | <https://raw.githubusercontent.com/sfzinstruments/Karoryfer.TheHatWithThePhat/afa76f2c9c88e2e27d72a0c2216b1eae3c47b835/Samples/open/hat_20_open_bow_vl3_rr1.wav> | `47521ca1fb20e1fa9b87ece0c27fa2dcd9bc7f4583ccd65de1dc9fe232ec33f7` |
| `fsdkaggle2018/casio.wav` | fit | closed, an analog home keyboard (Freesound 334070) | <https://zenodo.org/api/records/2552860/files/FSDKaggle2018.audio_test.zip/content#FSDKaggle2018.audio_test/830a902c.wav> | `2949f280d289062c2d1d38609027e962b66fcc12c0ffed35d4a72bd204b55e47` |
| `fsdkaggle2018/synth-open.wav` | fit | open, three detuned oscillators (Freesound 272460) | <https://zenodo.org/api/records/2552860/files/FSDKaggle2018.audio_train.zip/content#FSDKaggle2018.audio_train/db3951cb.wav> | `fed1451e26d5f7f1c384576d7784df11e5ea416e1fa9cc56af5e80468369b41f` |
| `fsdkaggle2018/drumsynth.wav` | held | long closed, a software drum machine (Freesound 49026) | <https://zenodo.org/api/records/2552860/files/FSDKaggle2018.audio_train.zip/content#FSDKaggle2018.audio_train/880ddc3a.wav> | `5097cb67fc6ba7eb6179e4c193822360546079ee8b0e3392199eea8d21efcb8d` |
| `big-rusty-drums/tight-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/hihat_14/tc/oh/ht_tc_vl4_rr2.flac> | `0991a733e7ca8406dcfc38781ef2f618e1dc09a6eb5c0b6b2c95a440d128abdf` |
| `virtuosity-drums/jazz-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/mid/hh/mid_hh_closed_vl3_rr2.flac> | `4d4239f3050af8ec5284ee94bd914c1726a41b0c5375552c2c3f67ff5767c228` |
| `vcsl/bright-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Hi-Hat%20Cymbal/HiHat_HitC_v3_rr2_Mid.wav> | `fac6cf410239603afff803ea97aa78fc38ccae185b5f60217c3c8cd632c265bd` |
| `vcsl/loose-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Hi-Hat%20Cymbal/HiHat_HitLoose_rr2_Mid.wav> | `0836f69df5ae4c6df5f9ce1d4b3679c8e07632a01a6dd513eb9cf7371ab78cb6` |
| `virtuosity-drums/half-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/mid/hh/mid_hh_half_vl3_rr2.flac> | `848c10cdc7e3b3c0b1d28c7403c89279959297460e5300a77e3205ea68313a76` |
| `vcsl/open-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Hi-Hat%20Cymbal/HiHat_HitO_rr2_Mid.wav> | `f71f21883f6fe5466d15610ef0e9241ba3851c821858a958f8a6a75bff774760` |
| `gogodze-phu-ii/lofi-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.gogodze-phu-vol-ii/69a0274cdc39c99c3098cde1bc3789690de86d62/Samples/front_mic/hh_vl3_rr2.wav> | `3a9ca18d3d028227b547f37225d911f735b15ebc98913318c6e77345c50c01c4` |
| `swirly-drums/brush-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.swirly-drums/c40dafe0011cb2e54c0c220ff0fa308a11fc60f5/Samples/hat_closed/hh_closed_vl8_rr2.wav> | `3dafb4ccda332c48802c07e24c55dda75d76f99a40398d87d162080de33c55e8` |
| `hat-with-the-phat/giant-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/Karoryfer.TheHatWithThePhat/afa76f2c9c88e2e27d72a0c2216b1eae3c47b835/Samples/open/hat_20_open_bow_vl3_rr2.wav> | `02a709133263865839f3196602bd6960778ff2d94a05b2d04e2fae972c502d26` |

## Clap

The presets of `drums.clap` came from these, each after `drum_fit.py <folder> fit drums.clap --evals 5000
--set drive=0.5`, and were then rounded and given a `level`; `group` is how the item starts. `damp` had
twice its reach during the fit, and the values found were halved with it. "An electronic clap" was set by hand.

| File | Used | What | From | sha256 |
|---|---|---|---|---|
| `vcsl/clap-group.wav` | fit | a few people, five claps in 50 ms | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Claps/Clap_rr2.wav> | `5ae64e838b76d0658cc541f07c3c7dcfd4b08815a915f32843a8279bf2c33b9a` |
| `vcsl/clap-loose.wav` | fit | the same people, further apart | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Claps/Clap_rr1.wav> | `4c9f3fe4a34733b9be6ed9ce5e5aad48b19c1029ae9c6dd1b96294a847539e3f` |
| `vcsl/clap-dry.wav` | fit | one pair of hands, no room | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Claps/SoloClap_vl4.wav> | `6611570b169578e3f6be2c253c4148420396e4f8ec1ef3fc3c2df158484ce769` |
| `body-percussion/clap-hands.wav` | fit | one pair of hands, hard, in a room | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/Samples/body/handclap_vl2_rr3.wav> | `7855a2cfacdc7e7149dbee7ed0c58c90037fd75d0b6a524ad4d65e254955c8e5` |
| `body-percussion/clap-soft.wav` | fit | the same, cupped and soft | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/Samples/body/handclap_vl1_rr2.wav> | `afdc913718980e9e1e7e354e89d414b9fd204587fb64236137170352c9c3cb5b` |
| `body-percussion/clap-fingers.wav` | fit | fingers on a palm | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/Samples/body/fingerclap_vl2_rr4.wav> | `173758872f7d0aa3ba6cdb3bea2b662b802855b2f5ceff38a823ca70a41d2b36` |
| `vcsl/clap-close.wav` | held | the people of `group`, nearly together | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Claps/Clap_rr4.wav> | `3415613351d0af8de674ebc3e8200784c2ffc691da60698cb81ba03704ad748a` |
| `vcsl/clap-light.wav` | held | the hands of `dry`, softer | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Claps/SoloClap_vl2.wav> | `f8afd95a16e8846f1c0c831c15482af65765107cab267fa262a218a10b0297db` |
| `body-percussion/clap-light-fingers.wav` | held | the fingers, softer | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/Samples/body/fingerclap_vl1_rr3.wav> | `2ffb0d9f2558d9f7eec8446d74b19c1eb19da1119cb1c23eb2a1732d9116c95d` |
| `vcsl/clap-group-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Claps/Clap_rr6.wav> | `b48d77c53e31f251b4304cf68daec2a85260becd1a93b81010b93adb7cdcfb46` |
| `vcsl/clap-loose-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Claps/Clap_rr3.wav> | `e8c13dc41f31b479f8e3ec49e9dfc49c17d299cce36eedb657fe170f0e6fcb44` |
| `body-percussion/clap-hands-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/Samples/body/handclap_vl2_rr4.wav> | `fe7d5d78365a76968352eca824ed23482d39146c66261af5d0b0eb2b0b4d2523` |
| `body-percussion/clap-soft-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/Samples/body/handclap_vl1_rr4.wav> | `8fb6ade333014f9ad2cef710e68c090121034f18254721ebff8367bb32ef94ae` |
| `body-percussion/clap-fingers-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/Samples/body/fingerclap_vl2_rr6.wav> | `26bfa47947af3dbf57095f3a0c4775171c77a0f7476c7ca8fec7de40e8377e3d` |
| `vcsl/clap-close-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Idiophones/Struck%20Idiophones/Claps/Clap_rr5.wav> | `7117311949d6640fb0d016bfe780fe3351924c49f48e876433893f4287f692ba` |
| `body-percussion/clap-light-fingers-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/body_percussion/4ac9d8966679c648b62fa10a188179e186b97f24/Samples/body/fingerclap_vl1_rr4.wav> | `b9b8695f3da3f325c533b574acf7e00db7ad08fcd1c53433e936a36f4c899e9a` |

## Snare

The presets of `drums.snare` came from these, each after `drum_fit.py <folder> fit drums.snare --evals 5000
--set drive=0.5`, and were then rounded and given a `level`; `crack` is how the item starts, and `fat` is no
preset. `wires` was given `drive = 2.5` by hand, and "a tight electronic snare" was set by hand.

| File | Used | What | From | sha256 |
|---|---|---|---|---|
| `frankensnare/snare-crack.flac` | fit | a 14-inch, hard, from above | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/Samples/14a_basic/oh/sn_vl11_rr1.flac> | `9a9b7d686fb5361f9e804502570fe25f7e7a1f92abc07513494093b990bdfa9a` |
| `frankensnare/snare-dry.flac` | fit | a muted 14-inch, close | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/Samples/14p_muted/top/sm_vl6_rr1.flac> | `ae1e90e96b545c66684c5eb9f56d246211a91f477a5304d1ac6ea977637be118` |
| `frankensnare/snare-deep.flac` | fit | a 22-inch | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/Samples/22_basic/oh/sn_vl6_rr1.flac> | `62512821414949cd621c8cdb5eaae8c7668fcaf87525670fb018815bf171313c` |
| `frankensnare/snare-high.flac` | fit | a 10-inch | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/Samples/10_basic/oh/sn_vl6_rr1.flac> | `b00c8341d608daadde4ad65333ec681a62e55fc2fc9733aac9c2250402498191` |
| `big-rusty-drums/snare-fat.flac` | fit | a slack 14-inch | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/snare_14/center/oh/sn_center_vl9_rr1.flac> | `034948624fe5068a4c52ca4745d3350da1b1258548d3642a9c398aadcb793404` |
| `big-rusty-drums/snare-soft.flac` | fit | the same, softly | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/snare_14/center/oh/sn_center_vl3_rr1.flac> | `2bfa42eea7785a25f9b24d858df9c5a879995c2a2238d87b0b4da2332a3b8d7d` |
| `virtuosity-drums/snare-room.flac` | fit | a jazz kit across the room | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/room/snare/room_snare_center_vl34.flac> | `c65c8983a32b09d79bb672d4c8ecb98b4254e9521a1fdb60ae3e5c1b46f2ff00` |
| `virtuosity-drums/snare-wires.flac` | fit | the same stroke through a poor microphone | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/lofi/snare/lofi_snare_center_vl34.flac> | `1ec493ddb6d927f76c42f89901566ec45deb07416884e3111d9875ce8012265f` |
| `unruly-drums/snare-unruly.flac` | held | a 13-inch | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.unruly-drums/9bf75c2a1392f190cd1c264645653629f0b3a097/Samples/s13/ohl/rr1/s13_center_vl7_rr1.flac> | `87fe8fb68dc8d925dde15d42a8875c3a1c411e70d18af59975d0f484abf12e04` |
| `vcsl/snare-concert.wav` | held | an orchestra's | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Membranophones/Struck%20Membranophones/Snare%20Drum,%20Modern%201/Snare2_HitSN_v7_rr1_Mid.wav> | `e63d9ebb2d1f85456d7554448b52330031051bc45db36f5fe08ef5f5149421e6` |
| `gogodze-phu-ii/snare-old.wav` | held | an old-sounding kit | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.gogodze-phu-vol-ii/69a0274cdc39c99c3098cde1bc3789690de86d62/Samples/front_mic/sc_vl5_rr1.wav> | `d3777c0bf85fc6c56416bbc3e870ad48da7fe11d0134e7d5ec78d4540b53d626` |
| `frankensnare/snare-crack-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/Samples/14a_basic/oh/sn_vl11_rr2.flac> | `261614a9e2e564173f5bab6e5e7d303fbd337f15ea6e504219c9b0455a44766d` |
| `frankensnare/snare-dry-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/Samples/14p_muted/top/sm_vl6_rr2.flac> | `71c737043a0ee947d0c84cc20cfcb74274e112096a717fc7070621f13ba47751` |
| `frankensnare/snare-deep-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/Samples/22_basic/oh/sn_vl6_rr2.flac> | `8c7d291696259ae72210fa3bc5e1c1f62fdbd1031117645cab9314ca559a030a` |
| `frankensnare/snare-high-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.frankensnare/9151c2d79fcbb73c65d63f78918d4ba7abc91a81/Samples/10_basic/oh/sn_vl6_rr2.flac> | `fbb0abc6773ee5b983a4cd58fb8ff6d3dc51589650284ff7334bce4820d8b06d` |
| `big-rusty-drums/snare-fat-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/snare_14/center/oh/sn_center_vl9_rr2.flac> | `c3f20747a69676ea90c0b8d539c32d18af015721cf4cc58122963e9bb5ded8b3` |
| `big-rusty-drums/snare-soft-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/snare_14/center/oh/sn_center_vl3_rr2.flac> | `a23583ee3030ebdf7db44eb0c1af8db53882f335f7b59843fa4a5b8a056af6fe` |
| `virtuosity-drums/snare-room-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/room/snare/room_snare_center_vl33.flac> | `65a122ab1f2e01d6c1435c9c443df9fe6868fdccfcb9e4cb4d476ba63ce26299` |
| `virtuosity-drums/snare-wires-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/lofi/snare/lofi_snare_center_vl33.flac> | `877b569a5938faf35df9ec6b81bd6830f754da2a817be664505b0ec2650dacc8` |
| `unruly-drums/snare-unruly-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.unruly-drums/9bf75c2a1392f190cd1c264645653629f0b3a097/Samples/s13/ohl/rr2/s13_center_vl7_rr2.flac> | `83db9fa4b0d83ffe7479a148ce28d42ce1aeb4b2cdfd324c4b3ab99be76b6df1` |
| `vcsl/snare-concert-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Membranophones/Struck%20Membranophones/Snare%20Drum,%20Modern%201/Snare2_HitSN_v7_rr2_Mid.wav> | `c0ee12638c1255152d9e914c61bdbe6ff145e396d21302a91e33495d50335383` |
| `gogodze-phu-ii/snare-old-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.gogodze-phu-vol-ii/69a0274cdc39c99c3098cde1bc3789690de86d62/Samples/front_mic/sc_vl5_rr2.wav> | `287f8a00a6f73f483f0d350dc5e82cbcfa7f722991ec21cc4b98ee6c5bbe2c03` |

## Kick

The presets of `drums.kick` came from these, each after `drum_fit.py <folder> fit drums.kick --evals 4500`,
and were then rounded and given a `level`; `march` is the preset of that name, but for `bend` (0.002 found,
0.1 set, so that `sweep` is heard), and `room` is no preset. The two electronic ones, and how the item
starts, were set by hand.

| File | Used | What | From | sha256 |
|---|---|---|---|---|
| `big-rusty-drums/kick-thud.flac` | fit | a damped 24-inch, close | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/kick_24/kick/kick/k_vl10_rr1.flac> | `a43a2124efb24f21f62a79f2fa1eab99dbae800aae111e9da124830703b06720` |
| `big-rusty-drums/kick-soft.flac` | fit | the same, softly | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/kick_24/kick/kick/k_vl3_rr1.flac> | `19a4099fe35758cdc22479975c6cd9f619ed8ee2cc72601c728badaf93712a21` |
| `big-rusty-drums/kick-open.flac` | fit | the drum undamped, from above | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/kick_24_nodamp/kick/oh/k_nodamp_vl5_rr1.flac> | `82113dbd3ae9cf187675b71ed6efc8c5084d2a8e1468cd809531686f21e17269` |
| `virtuosity-drums/kick-jazz.flac` | fit | a jazz kit's, close: it rings | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/kickmic/kick/kickmic_kick_snoff_vl4_rr1.flac> | `27b2a5a46b0c361f5712c76f577076270edbb019c9c9df5b4de2d25e853ed52d` |
| `virtuosity-drums/kick-room.flac` | fit | the same stroke across the room | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/room/kick/room_kick_snoff_vl4_rr1.flac> | `31826439f3bcfddd88c12ddf3519dec1f8b629de5820b5a06b2fcb525b00926c` |
| `swirly-drums/kick-march.wav` | fit | a marching drum, from the front | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.swirly-drums/c40dafe0011cb2e54c0c220ff0fa308a11fc60f5/Samples/marching_kick/marching_kick_vl18_rr1_reso.wav> | `033354b3310aa897c0f6f11b36f7dd4d0a1c590d84e73ca4174454aa430cfaac` |
| `swirly-drums/kick-knock.wav` | fit | a cajon | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.swirly-drums/c40dafe0011cb2e54c0c220ff0fa308a11fc60f5/Samples/cajon_kick/cajon_kick_vl10_rr1_front.wav> | `0e9ab05302b412ec24fa63cd03f7fd1489f891e6e69984ed7fde47dc98f1d57c` |
| `unruly-drums/kick-unruly.flac` | held | a 20-inch, close | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.unruly-drums/9bf75c2a1392f190cd1c264645653629f0b3a097/Samples/k20/in/rr1/kick_clean_vl7_rr1.flac> | `680de4fcac92e3710aca0d0f43bf13d491757666d6ab5dc27d22e995c1908abc` |
| `vcsl/kick-concert.wav` | held | an orchestra's | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Membranophones/Struck%20Membranophones/Bass%20Drum%201/BDrumNew_hit_v5_rr1_Sum.wav> | `642aaf3375eaff1307973f7de3ccbf74d18e71fb3cf9412e021b08fc3bf1981c` |
| `gogodze-phu-ii/kick-old.wav` | held | an old-sounding kit | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.gogodze-phu-vol-ii/69a0274cdc39c99c3098cde1bc3789690de86d62/Samples/front_mic/ks_vl5_rr1.wav> | `d26f6917cd46c405fbc1cee6acaa62c7ad2acd2e26693749472c7956f320d175` |
| `big-rusty-drums/kick-thud-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/kick_24/kick/kick/k_vl10_rr2.flac> | `edb66f938549d86924ccc2506b8a987f5535b8ae3d77539160e71e5ad7d798c3` |
| `big-rusty-drums/kick-soft-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/kick_24/kick/kick/k_vl3_rr2.flac> | `1708080c0e14ba583c70850a6bd89666328694540b18bd67b1ff597b8932b039` |
| `big-rusty-drums/kick-open-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.big-rusty-drums/f07ce00df34a46b6b08375be56fe116cf15782bc/Samples/kick_24_nodamp/kick/oh/k_nodamp_vl5_rr2.flac> | `112a616aaa1c3dc964d72b35c439a41f0515f2ddd5d2e761c3ee957952d1336e` |
| `virtuosity-drums/kick-jazz-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/kickmic/kick/kickmic_kick_snoff_vl4_rr2.flac> | `69b113f5c7ceb4e7479490dab30f3af14b4210a04de92e139a96fab8710d3033` |
| `virtuosity-drums/kick-room-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/virtuosity_drums/9f04cf9a734527edfbb0a4eee1f674e45bbf71bc/Samples/room/kick/room_kick_snoff_vl4_rr2.flac> | `e1e77655d5c9f19b013f1a067e277a130510e0af67877e5a2c1717ddbca2ff75` |
| `swirly-drums/kick-march-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.swirly-drums/c40dafe0011cb2e54c0c220ff0fa308a11fc60f5/Samples/marching_kick/marching_kick_vl18_rr2_reso.wav> | `a18c0ff39eec1564ac7e5f319d7f34c7010ffc026d5eb2344d98713b8d076b27` |
| `swirly-drums/kick-knock-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.swirly-drums/c40dafe0011cb2e54c0c220ff0fa308a11fc60f5/Samples/cajon_kick/cajon_kick_vl10_rr2_front.wav> | `8c45ceef6ed9493a82f504070ff6ce161993b87bb21abe53b22f47b8e1a34c06` |
| `unruly-drums/kick-unruly-take2.flac` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.unruly-drums/9bf75c2a1392f190cd1c264645653629f0b3a097/Samples/k20/in/rr2/kick_clean_vl7_rr2.flac> | `5e63b9c62accd60fba880298c5be673821d354a12f2ebfbcf44bf4081dcc04ed` |
| `vcsl/kick-concert-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sgossner/VCSL/c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e/Membranophones/Struck%20Membranophones/Bass%20Drum%201/BDrumNew_hit_v5_rr2_Sum.wav> | `a83943f8125ae39469ef5dab1d0be2fe3145c6842c0621b27be5d86aa44b325d` |
| `gogodze-phu-ii/kick-old-take2.wav` | take 2 | the same stroke again | <https://raw.githubusercontent.com/sfzinstruments/karoryfer.gogodze-phu-vol-ii/69a0274cdc39c99c3098cde1bc3789690de86d62/Samples/front_mic/ks_vl5_rr2.wav> | `68709f628e52dc4dbb7d2e4e688a3ad5bcb8a517998c920050b9b362e5ab33af` |
