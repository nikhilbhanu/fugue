# Credits

Most of what is good here was worked out by others first. fugue puts two ideas side by side that other people
spent years building: Faust's way of writing signal processing as algebra, and TidalCycles' way of writing rhythm
as patterns in time. Its filters, oscillators, reverbs and amplifier models follow published papers, books and
circuit analyses, each named below with its authors.

That work was done by people, most of it long before there were AI tools to help anyone write code, much of it
unpaid, and all of it given away. If fugue is useful to you, go to the sources: learn Faust, play with Tidal and
Strudel, read the papers.

Where fugue follows someone's work it is checked against it (the stages against a Faust reference wherever Faust
has an equivalent, the patterns against traces from TidalCycles itself), and a deliberate difference is written
down in [`docs/DIVERGENCES.md`](docs/DIVERGENCES.md).

## The languages and traditions

- **[Faust](https://faust.grame.fr/)** and GRAME, Centre National de Création Musicale. Yann Orlarey,
  D. Fober and Stéphane Letz's *An Algebra for Block Diagram Languages* is the model for fugue's kernel, and the
  Faust libraries are what most stages are measured against.
- **The authors of the Faust library functions that stages were written from:** Julius O. Smith III (the delay
  lines), Bart Brouns (the plain sawtooth and the compressor's gain), Stéphane Letz (who revised the sawtooth), Yann
  Orlarey and Andrey Bundin (the envelope), Jonatan Liljedahl, Romain Michon and Dario Sanfilippo (the
  compressor's follower), and Dario Sanfilippo again (the ladder filter). Oleg Nesterov wrote the state-variable
  filter that the tests compare with.
- **[TidalCycles](https://tidalcycles.org/)**, Alex McLean and contributors: patterns as functions of time, the
  mini-notation, and the names of the transforms. The chord table is Alex McLean's and contributors', the scale
  table lvm's (Mauro) and contributors', and the spreading of `(3,8)` Rohan Drape's and contributors', from the
  hmt library. Tidal's parser names Bernard Bel's Bol Processor as its inspiration.
- **[SuperCollider](https://supercollider.github.io/)** and **[Strudel](https://strudel.cc/)**, for the tradition
  of live coding that fugue belongs to.

## The papers and books

Filters:

- **V. Zavalishin**, *The Art of VA Filter Design*: `lpf`, `hpf`, `bpf` and `ladder`.
- **A. Simper**: the state-variable form of `lpf`, `hpf` and `bpf`.
- **T. Stilson** and **J. O. Smith**, and **A. Huovilainen**: the models behind `ladder`.
- **R. Bristow-Johnson**, for the audio EQ cookbook: `peak`.
- **Engel** and co-authors, for DDSP: the soft limits on a filter's parameters.

Oscillators, noise and chance:

- **V. Välimäki** and **A. Huovilainen**, [*Antialiasing Oscillators in Subtractive
  Synthesis*](https://doi.org/10.1109/msp.2007.323276): `saw`, `square` and `pulse`.
- **F. Esqueda**, **V. Välimäki** and **S. Bilbao**, [*Rounding Corners with
  BLAMP*](https://dafx.de/paper-archive/details/xRM0GiuF-JmeN0_aaP9VNg): `tri`.
- **Voss** and **McCartney**: `noise_pink`.
- **G. L. Steele**, **D. Lea** and **C. H. Flood**, [*Fast Splittable Pseudorandom Number
  Generators*](https://doi.org/10.1145/2660193.2660195): the draw behind `?` and `degrade`.

Strings, delays and reverbs:

- **K. Karplus** and **A. Strong**, *Digital Synthesis of Plucked-String and Drum Timbres*: `karplus`.
- **J.-P. Thiran**, *Recursive Digital Filters with Maximally Flat Group Delay*: `delay_thiran`.
- **Schroeder**, and **J. O. Smith**, *Physical Audio Signal Processing*: `allpass_1`.
- **J. Stautner** and **M. Puckette**, *Designing Multi-Channel Reverberators*, and **J.-M. Jot**: `fdn8`.
- **Geraint Luff** of Signalsmith Audio, [*Let's Write A
  Reverb*](https://signalsmith-audio.co.uk/writing/2021/lets-write-a-reverb/): `fx.hall`, and the reverbs of
  `stillwater`, `evenshift` and `rainy-day`.
- **O. Niemitalo**, for the interpolation in `tape` and the [pair of allpasses](https://yehar.com/blog/hilbert) in
  `rig.barberpole`.
- **J. Dattorro**, *Effect Design, Part 2*: the pitch shifters of two rigs.

Hearing and theory:

- **Alain de Cheveigné** and **Hideki Kawahara**, [*YIN, a fundamental frequency estimator for speech and
  music*](https://doi.org/10.1121/1.1458024): the tuner in the web page's `input` button.
- **C. P. Brown** and **R. O. Duda**, [*A Structural Model for Binaural Sound
  Synthesis*](https://doi.org/10.1109/89.709673); **Woodworth** and **Schlosberg**; **D. Romblom** and
  **H. Bahu**: `binaural`.
- **M. Hasegawa**, [*Recursion from Cyclic Sharing*](https://doi.org/10.1007/3-540-62688-3_37): feedback as a
  trace, in the kernel.
- **Giannoulis**, **Massberg** and **Reiss**: the compressor that `comp_gain` is.
- **Lawson**, **Loeb** and **Remez**: the methods the short formulas for `sin`, `exp` and the rest were fitted by.
- **Nikolaus Hansen** and **Andreas Ostermeier**, [*Completely Derandomized Self-Adaptation in Evolution
  Strategies*](https://doi.org/10.1162/106365601750190398): CMA-ES, the search that found the drums' fitted presets,
  through Hansen's [`cma`](https://github.com/CMA-ES/pycma).

## The circuits

The guitar rigs, pedals and amps exist because these people took circuits apart, or measured or modelled them, and
published what they found:

- **R. G. Keen** ([*The Technology of the Tube Screamer*](http://www.geofex.com/Article_Folders/TStech/tsxtech.htm),
  [*The Technology of the Univibe*](http://www.geofex.com/article_folders/univibe/univtech.htm), *Neutron Filter*):
  the soft clippers, the photocell vibratos and the envelope filter.
- **Rob Robinette** ([*How the AB763 Works*](https://robrobinette.com/How_The_AB763_Deluxe_Reverb_Works.htm)): the
  clean combo and the high-gain amp.
- **Richard Kuehnel**, at [ampbooks.com](https://www.ampbooks.com/mobile/classic-circuits/soldano-slo/): the
  high-gain amp. The site's analyses are also behind the treble-boost combo and a check on the cranked stack.
- **[ElectroSmash](https://www.electrosmash.com/posts/tube-screamer-analysis/)**: eight of the short pedals and the
  hard clipper of a rig.
- **Kit Rae** ([*The Big Muff Pi Page*](https://www.kitrae.net/music/big_muff_history1.html)): the two-stage fuzz
  of two rigs.
- **Phillip Bryant**, at [Fuzz Central](https://fuzzcentral.ssguitar.com/fuzzface.php): the germanium fuzz.
- **Aion FX** ([*Helios*](https://aionfx.com/app/files/docs/helios_documentation.pdf),
  [*Aurora*](https://aionfx.com/app/files/docs/aurora_documentation.pdf),
  [*Lumitron*](https://aionfx.com/app/files/docs/lumitron_documentation.pdf),
  [*Solaris*](https://aionfx.com/app/files/docs/solaris_documentation.pdf)): four pedals inside the rigs.
- **General Guitar Gadgets**: a drawing of the envelope filter.
- The keepers of [voxac30.org.uk](https://www.voxac30.org.uk/vox_ac30_circuit_diagrams.html) and
  [drtube.com](https://drtube.com/schematics/marshall/1959u.gif), where the makers' own drawings can still be read.
- **Rod Elliott** ([pickups](https://sound-au.com/articles/pickups.htm),
  [spring reverbs](https://sound-au.com/articles/reverb.htm)), **Manfred Zollner** and
  [Planet Z](https://www.planetz.com/pickup-inductance/): the pickup, its cable and the spring tank.
- **D. T. Yeh**, **J. S. Abel** and **J. O. Smith**: the soft clipper, and the analysis behind the tone stacks.
- **O. Kröning**, **K. Dempwolf** and **U. Zölzer**: the compressor; Dempwolf and Zölzer also the valves.
- **C. Darabundit**, **R. Wedelich** and **P. Bischoff**, [*Digital Grey Box Model of the Uni-Vibe Effects
  Pedal*](https://ccrma.stanford.edu/~champ/files/DAFx2019_paper_31.pdf): the photocell vibratos.
- **B. Holmes**, **M. Holters** and **M. van Walstijn**: the germanium transistors.
- **J. Parker** and **S. Bilbao**: the spring reverb.
- **J. Parker** and **S. D'Angelo**: the lag of a photocell.
- **J. D. Parker**, **V. Zavalishin** and **E. Le Bivic**: keeping a fuzz from aliasing.
- **S. D'Angelo**, **L. Gabrielli** and **L. Turchet**, [*Fast Approximation of the Lambert W Function for Virtual
  Analog Modelling*](https://iris.unitn.it/bitstream/11572/250641/4/DAFx2019_paper_5.pdf): the idea of solving a
  diode junction in closed form.
- **J. Chowdhury**, [*Real-Time Physical Modelling for Analog Tape
  Machines*](https://dafx.de/paper-archive/details/Z5Ow_E5YHVxvndTAyeEuzA); **Downing** and **Terjesen**; and
  *Audio* magazine: the tape echo.
- **N. Koren**, [on valves in SPICE](http://www.normankoren.com/Audio/Tubemodspice_article.html): the amps.
- **[Guitarix](https://github.com/brummer10/guitarix)**: the tone stacks' formula, and the measured cabinets behind
  the two `cab.` items. Its cabinet file names Hermann Meyer, James Warden, Andreas Degert and Pete Shorthose.

## The recordings

The drums hold no recording. Most of their presets were found by fitting the knobs to, or measuring against, these:

- **Karoryfer Samples**: [Big Rusty Drums](https://github.com/sfzinstruments/karoryfer.big-rusty-drums), Gogodze Phu
  Vol II, Swirly Drums, The Hat With The Phat, Frankensnare and Unruly Drums.
- **Versilian Studios**: [VCSL](https://github.com/sgossner/VCSL), the Versilian Community Sample Library, and, with
  Karoryfer Samples, [Virtuosity Drums](https://github.com/sfzinstruments/virtuosity_drums).
- The makers of [`body_percussion`](https://github.com/sfzinstruments/body_percussion), whom its files do not name.
- **esentpietellem**, **Hard3eat** and **suspiciononline**, on Freesound, and Fonseca and co-authors, who collected
  their clips in [FSDKaggle2018](https://zenodo.org/records/2552860).

## The ideas behind the sketches

Some of [`examples/sketches/`](examples/sketches/) and [`examples/live/`](examples/live/) start from an idea of Roger
Shepard, Risset, Reich, Pärt, La Monte Young, Todd Barton, Rob Hordijk, Toshimaru Nakamura, David Tudor, Lorenz, Bohlen
and Pierce, viznut, Maryanne Amacher, Chowning, Don Buchla, Alvin Lucier, Terry Riley, Robert Fripp, Stephen Wolfram or Toussaint. The choir's vowels are from the
[Csound manual](https://csound.com/docs/manual/MiscFormants.html).

## The instruments that inspired the synths

These were an inspiration only: no circuit was modelled, no code or sample was taken, and no maker had a part in this.
The Sequential Prophet-6 (`synth.analog_poly`), the Roland TB-303 (`synth.acid_bass`), Xfer Records' Serum
(`synth.supersaw`), the Teenage Engineering OP-1 (`fx.shifter`), the Eventide H3000 and Valhalla SuperMassive
(`fx.space`), and the Make Noise Morphagene (`examples/effects/grains.fugue`).

## The software

- **Marijn Haverbeke** and others: CodeMirror and Lezer, the editor on the page.
- The makers of the page's typefaces: [Bricolage Grotesque](https://github.com/ateliertriay/bricolage),
  [Space Grotesk](https://github.com/floriankarsten/space-grotesk),
  [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) and [Caveat](https://github.com/googlefonts/caveat).
- **Patrick Reisert** and the RtMidi contributors: [`midir`](https://github.com/Boddlnagg/midir), which brings a MIDI
  keyboard to the player.
- The authors of Rust, of the `libm` crate, and of every other package in [`Cargo.lock`](Cargo.lock).
- The authors of ngspice, in which the short pedals' circuits were simulated.

## The name

There is an earlier Fugue. Roger Dannenberg, with Christopher Lee Fraley and Peter Velikonja, described a language of that name in 1989
and 1991, which put sound synthesis and musical scores in one language and became Nyquist. I learned of it after
this project was named and well under way. The two share a name and an idea and nothing else; theirs came first by
thirty-five years. Please check out [Nyquist](https://www.cs.cmu.edu/~music/nyquist/).

- R. B. Dannenberg and C. L. Fraley, "Fugue: Composition and Sound Synthesis with Lazy Evaluation and
  Behavioral Abstraction", International Computer Music Conference, 1989, pp. 76-79.
- R. B. Dannenberg, C. L. Fraley and P. Velikonja, "Fugue: A Functional Language for Sound
  Synthesis", *Computer* 24(7), July 1991, pp. 36-41.

## The formal record

[`NOTICE.md`](NOTICE.md) has the licences, the tables of what was taken from where and how, and the hash of every
recording; the licence texts are in [`LICENSES.txt`](host/web/static/vendor/LICENSES.txt). If your work is here
and is described wrongly, or should be here and is not, please open an issue: that is a bug.
