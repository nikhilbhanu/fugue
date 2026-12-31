//! What the compiler refuses. Each case is a source that would do
//! something other than what it says (a knob that moves nothing, a route that
//! lands on another voice, a line that is read and dropped), or that the
//! language has no meaning for. Each fails to compile with one diagnostic that
//! points at the offending text.

/// The diagnostics of a source that must not compile.
fn errors(src: &str) -> Vec<fugue_compiler::Diagnostic> {
    match fugue_compiler::compile_to_module(src) {
        Ok(_) => panic!("compiled, but must be refused:\n{src}"),
        Err(e) => e,
    }
}

/// `src` fails with a diagnostic containing `needle`, whose span covers
/// exactly `at`.
#[track_caller]
fn refused(src: &str, needle: &str, at: &str) {
    let errs = errors(src);
    let hit = errs.iter().find(|e| e.message.contains(needle)).unwrap_or_else(|| {
        panic!("no diagnostic contains {needle:?}: {:?}", errs.iter().map(|e| &e.message).collect::<Vec<_>>())
    });
    assert_eq!(&src[hit.span.clone()], at, "{}", hit.message);
}

#[track_caller]
fn compiles(src: &str) {
    if let Err(e) = fugue_compiler::compile_to_module(src) {
        panic!("must compile: {:?}\n{src}", e.iter().map(|d| &d.message).collect::<Vec<_>>());
    }
}

/// A quote's atoms are read for the place they go when the engine is built.
#[track_caller]
fn refused_when_built(src: &str, needle: &str, at: &str) {
    let module = fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("must compile: {e:?}\n{src}"));
    match fugue_eval::arrangement::build_arrangement_from_module(&module, 48_000.0) {
        Err(fugue_eval::BuildError::Pattern { message, at: Some(byte) }) => {
            assert!(message.contains(needle), "{message}");
            assert!(src[byte as usize..].starts_with(at), "{message}: at {:?}", &src[byte as usize..]);
        }
        Err(e) => panic!("another error: {e}"),
        Ok(_) => panic!("must not build:\n{src}"),
    }
}

#[track_caller]
fn builds(src: &str) {
    let module = fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("must compile: {e:?}\n{src}"));
    if let Err(e) = fugue_eval::arrangement::build_arrangement_from_module(&module, 48_000.0) {
        panic!("must build: {e}\n{src}");
    }
}

// ── a process body cannot call another process ──────────────────────────

#[test]
fn a_process_body_cannot_call_another_process() {
    let src = "process blk(x: audio) { out = x * 0.5 }\nprocess main(in: audio) { out = in |> blk() }";
    refused(src, "`blk` is a process in this file, and a process cannot be called like a function", "blk");
    refused(src, "`main -> blk.in`, then `blk -> out`", "blk");
    // A direct call, a feedback line and a call that recurses all refuse the same way.
    refused("process a(x: audio) { out = a(x) + b(x) }\nprocess b(x: audio) { out = a(x) }", "`b` is a process", "b");
    refused("process a(x: audio) { out = x }\nprocess m() { feedback y = a(y) * 0.5\n out = y }", "`a` is a process", "a");
    // A process named after a built-in is still a process to every other body.
    let kick = "process karplus(trig) { out = karplus(220Hz, 0.9, trig) }\nkarplus -> out\n";
    refused(&format!("{kick}process main(trig) {{ out = karplus(220Hz, 0.9, trig) }}\nmain -> out"), "`karplus` is a process", "karplus");
    // Inside its own body the name is the built-in.
    compiles(&format!("{kick}\"1 ~\" -> karplus"));
}

#[test]
fn a_score_line_signal_cannot_call_a_process() {
    let src = "process a(x: audio) { out = x }\nprocess v() { c = param.lin(0, 1) 0.5\n out = sine(220Hz) * c }\na(sine(1Hz)) -> v.c";
    refused(src, "`a` is a process in this file", "a");
}

/// A send carries one number, one pattern and one pan, in that order or the first two
/// turned round, wherever it goes. Anything more is no send.
#[test]
fn a_send_carries_a_gain_a_mask_and_a_pan_and_no_more() {
    let v = "half = 0.5\nholes = \"1 0\"\nlfo = sine(1Hz)\nshape(x) = x |> tanh(2)\nprocess v { k = param.lin(0, 1) 0\n out = 0.5 + k }\nprocess amp(in: audio) { out = in }\n\
             process bus(in: (audio, audio), key: audio) { out = in * key }\nlive -> bus.key\n";
    for carried in ["", " * 0.5", " * half", " * (half * 0.5)", " * \"1 0\"", " * holes", " * (holes |> fast(2))", " * -0.5 * holes", " * holes * half"] {
        for to in ["out", "amp", "bus.in"] {
            compiles(&format!("{v}v{carried} -> {to}"));
        }
        for to in ["out", "bus"] {
            compiles(&format!("{v}v{carried} |> pan(0.3) -> {to}"));
        }
        compiles(&format!("{v}live{carried} -> amp -> out"));
    }
    let stage = "a send carries at most a gain, a mask and then a pan (`v * 0.5 * \"1 0\" |> pan(0.3)`). A stage or a function is called in a body";
    for source in ["v |> shape", "v |> tanh(2)", "v * 0.5 |> lpf(1kHz, 0.7)", "v * \"1 0\" |> fast(2)", "v |> pan(0.3) |> pan(0.2)", "(v |> pan(0.3)) * 0.5", "v |> pan"] {
        for to in ["out", "amp"] {
            refused(&format!("{v}{source} -> {to}"), stage, source.trim_start_matches('('));
        }
    }
    refused(&format!("{v}live |> shape -> amp"), "(`live * 0.5 * \"1 0\"`). A stage or a function is called in a body: `process fx(in: audio) { out = in |> … }`, and `live -> fx`.", "live |> shape");
    refused(&format!("{v}live |> pan(0.3) -> bus"), "`live` takes a gain and a mask, and no pan", "live |> pan(0.3)");
    for (source, what, at) in [
        ("v * 0.5 * half", "this send of `v` already has a gain, which is one number", "half"),
        ("v * holes * 0.5 * \"0 1\"", "this send of `v` already has a mask, which is one pattern", "\"0 1\""),
        ("live * 0.5 * 0.4", "this send of `live` already has a gain", "0.4"),
        ("v * -6dB", "`v` is sent at a gain, a plain number", "-6dB"),
        ("v * lfo", "a level that moves all the time is a knob", "lfo"),
        ("v * amp |> pan(0.3)", "`v` is sent at a gain", "amp"),
        ("v |> pan(1.5)", "pan takes one position in [-1, 1]", "pan(1.5)"),
        ("v |> pan(lfo)", "pan takes one position in [-1, 1]", "pan(lfo)"),
        ("v |> pan(0.1, 0.2)", "pan takes one position in [-1, 1]", "pan(0.1, 0.2)"),
    ] {
        refused(&format!("{v}{source} -> bus"), what, at);
    }
}

/// A line of the score that starts with a list is a line of its own, and no index into
/// the end of the one above. Inside brackets the lines do not matter.
#[test]
fn a_score_line_may_start_with_a_list() {
    let k = "process k { gain = param.lin(0, 1) 0.5\n out = gain }\nk -> out\n";
    let steps = "[0.2, 0.4][phasor(2Hz) * 2] -> k.gain";
    for above in ["lfo = sine(1Hz)\nother = lfo", "xs = [1, 2]", "rate = 2Hz", "process j { out = 0.5 }\nj -> out"] {
        compiles(&format!("{k}{above}\n{steps}"));
    }
    compiles(&format!("{steps}\n{k}"));
    compiles(&format!("{k}xs = [0.1, 0.2]\n(0.5 * xs\n  [1]) -> k.gain"));
    refused(&format!("{k}xs = [1, 2]\ny = xs\n[1]\n"), "a line that starts with `-`, `(` or `[` is a statement of its own", "[1]");
}

/// A stage at the end of a signal, as in brackets round it.
#[test]
fn a_signal_goes_through_a_stage_on_its_way_to_a_knob() {
    let k = "process k { gain = param.lin(0, 1) 0.5\n out = gain }\nk -> out\nlfo = noise(1)\nhalf(x) = x * 0.5\n";
    for source in ["noise(1) |> onepole_lp(0.99)", "lfo |> onepole_lp(0.99)", "lfo * 0.5 |> half", "lfo |> half() |> abs"] {
        compiles(&format!("{k}{source} -> k.gain"));
    }
    refused(&format!("{k}lfo |> half -> out"), "`lfo` is a signal, not a process", "lfo |> half");
    refused(&format!("{k}lfo |> pan(0.3) -> k.gain"), "a signal routed to a param is one wide", "lfo |> pan(0.3)");
}

/// One lane has no sides to place a sound between.
#[test]
fn a_pan_into_one_lane_is_refused() {
    let v = "process v { out = 0.5 }\nprocess fx(key: audio, in: (audio, audio)) { out = in * key }\nprocess hall = fx.hall\nv -> fx.in\n";
    refused(
        &format!("{v}v |> pan(0.3) -> fx -> out"),
        "a pan needs two sides, and `fx.key` is one lane: make it `key: (audio, audio)`, or pan `fx` where it is sent on (`fx |> pan(0.3) -> out`)",
        "v |> pan(0.3)",
    );
    refused(
        &format!("{v}v * 0.5 |> pan(0) -> hall"),
        "a pan needs two sides, and `hall.in` is one lane: pan `hall` where it is sent on (`hall |> pan(0.3) -> out`)",
        "v * 0.5 |> pan(0)",
    );
}

#[test]
fn a_comma_plays_steps_at_once_inside_brackets() {
    let v = "process v(note, gate) voices 4 { out = saw(note) * ar(1ms, 9ms, gate) }\nv -> out\n";
    compiles(&format!("{v}\"[c4,e4,a4] [c4 d4, <g3 [e4,b4]>]?\" -> v"));
    for quote in ["c4,e4", "<c4,e4>", "c4 , e4"] {
        refused(&format!("{v}\"{quote}\" -> v"), "`,` plays steps at once inside `[…]`: write `[c4,e4]`", ",");
    }
    refused(&format!("{v}\"[c4,e4\" -> v"), "unclosed `[` subpattern", "[");
    refused(&format!("{v}\"[c4{}]\" -> v", ",c4".repeat(64)), "this group plays 65 steps at once, and 64 is the most", "]");
}

// ── the rest: one source per fault, its message, and where it points ────

#[test]
fn every_fault_is_refused_where_it_stands() {
    let cases: &[(&str, &str, &str)] = &[
        // A negative smoothing time: the knob would not be smoothed at all.
        (
            r#"process k(gate) { gain = param.lin(0, 1) 0.5 |> smooth(-10ms)
 out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }"#,
            "smooth(time) — the time cannot be negative",
            "-10ms",
        ),
        // A param shadowed by a plain binding, or declared twice: a dead knob.
        (
            r#"process k(gate) { gain = param.lin(0, 1) 0.5
 gain = 0.1
 out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }"#,
            "`gain` is a param of this process",
            "gain = 0.1",
        ),
        (
            r#"process k(gate) { gain = param.lin(0, 1) 0.5
 gain = param.lin(0, 1) 0.9
 out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }"#,
            "param `gain` is declared twice",
            "gain = param.lin(0, 1) 0.9",
        ),
        (r#"process k(trig) { trig = 1.0
 out = trig }"#, "`trig` is a port of this process", "trig = 1.0"),
        (r#"process k(trig, trig) { out = 0.0 }"#, "two ports named `trig`", "process k(trig, trig) { out = 0.0 }"),
        (r#"process k() { c = [1, 2]
 c = [3, 4]
 out = c[0] }"#, "`c` is bound twice", "c = [3, 4]"),
        // A dotted top-level binding sets nothing.
        (r#"k.gain = 0.5"#, "does not set a param: route a constant into it instead", "k.gain = 0.5"),
        // The sample rate and the channel count are not settings.
        (r#"sample_rate = 8000Hz"#, "always runs at 48 kHz", "sample_rate"),
        (r#"channels = 1"#, "always stereo", "channels"),
        // A route to a process or a param that is not there does not land on another.
        (r#"process x(gate) { out = sine(110Hz) * ar(1ms, 100ms, gate) }
process a(gate) { b_cut = param.lin(0, 1) 0.2
 out = sine(220Hz) * b_cut * ar(1ms, 100ms, gate) }
"0 1" -> a_b.cut"#, "no process named `a_b`", "a_b.cut"),
        (r#"process k(gate) { gain = param.lin(0, 1) 0.5
 out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }
"0 1" -> k.gian"#, "process `k` has no param `gian`; did you mean `gain`?", "k.gian"),
        (r#"process k(gate) { gain = param.lin(0, 1) 0.5
 out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }
sine(1Hz) -> kk.gain"#, "no process named `kk` to route to or from; did you mean `k`?", "kk.gain"),
        (r#"process kick(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1" -> kcik"#, "did you mean `kick`?", "kcik"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
k -> fx"#, "no process named `fx`", "fx"),
        // A score-line signal is checked like a body expression.
        (r#"process k(gate) { gain = param.lin(0, 1) 0.5
 out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }
bogus(1Hz) -> k.gain"#, "unknown function `bogus`", "bogus"),
        (r#"process k(gate) { gain = param.lin(0, 1) 0.5
 out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }
(sine(1Hz), sine(2Hz)) -> k.gain"#, "one wide; this one is 2 wide", "(sine(1Hz), sine(2Hz))"),
        (r#"process k(gate) { gain = param.lin(0, 1) 0.5
 out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }
a = b * 2
b = a * 2
a -> k.gain"#, "refers to itself", "a"),
        // Operators fugue does not have fail where they stand.
        (r#"process main { out = 2 ^ 3 }"#, "write a power as `pow(a, b)`", "^"),
        (r#"process main(in: audio) { out = in ! 0.5 }
live -> main -> out"#, "unexpected character", "!"),
        (r#"process main(note) { out = note == 440 }"#, "cannot compare Quantity<Hz> with Real", "note == 440"),
        // Tempo is a positive bpm, set once.
        (r#"tempo = 0"#, "above 0", "0"),
        (r#"tempo = 120"#, "a number in bpm", "120"),
        (r#"tempo = 1e6bpm"#, "at most 1000", "1e6bpm"),
        (r#"tempo = 90bpm
tempo = 100bpm"#, "`tempo` is bound twice", "tempo = 100bpm"),
        (r#"lfo = sine(1Hz)
lfo = sine(2Hz)"#, "`lfo` is bound twice", "lfo = sine(2Hz)"),
        // A param's range, default and taper.
        (r#"process k() { f = param.log(0Hz, 1000Hz) 100Hz
 out = sine(f) }"#, "must stay above zero", "f = param.log(0Hz, 1000Hz) 100Hz"),
        (r#"process k() { f = param.lin(20Hz, 1000Hz) 2000Hz
 out = sine(f) }"#, "the default lies outside its range", "f = param.lin(20Hz, 1000Hz) 2000Hz"),
        (r#"process k() { f = param.lin(1000Hz, 20Hz) 100Hz
 out = sine(f) }"#, "must run from low to high", "f = param.lin(1000Hz, 20Hz) 100Hz"),
        (r#"process k(gate) { f = param.log(20Hz, 1000Hz)
 out = sine(f) * ar(1ms, 100ms, gate) }"#, "needs a default after its range", "param.log(20Hz, 1000Hz)"),
        (r#"process k() { out = sine(param.log(20Hz, 1000Hz) 100Hz) }"#, "declared on a line of its own", "param.log"),
        // Literal pattern factors at or below zero.
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 1" |> fast(0) -> k"#, "fast's factor must be above zero", "0"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 1" |> fast(-1) -> k"#, "fast's factor must be above zero", "-1"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 1" |> slow(0/4) -> k"#, "slow's factor must be above zero", "0/4"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 1" |> legato(0) -> k"#, "legato's factor must be above zero", "0"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 1" |> legato(-1/2) -> k"#, "legato's factor must be above zero", "-1/2"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 1" |> legato(1/2000) -> k"#, "1024", "2000"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 1" |> legato(0.5) -> k"#, "`legato` takes a whole number or a ratio of two, not a decimal: write `legato(1/2)`", "0.5"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 1" |> degrade_by(1.5) -> k"#, "probability from 0 to 1", "1.5"),
        // A quote whose structure is broken fails at compile time, at its byte.
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 [ 2" -> k"#, "unclosed `[`", "["),
        // Literals that size an allocation or a loop.
        (r#"process p(note) voices 100000 { out = saw(note) }"#, "from 1 to 64", "100000"),
        (r#"process main(in: audio) { out = @100000000(in) }
live -> main -> out"#, "from 0 to 2097152", "100000000"),
        (r#"process main(in: audio) { k = param.step(0, 9) 1
 out = @k(in) }
live -> main -> out"#, "`n` is a whole constant", "k"),
        (r#"process main(in: audio) { out = @(1 / 2)(in) }
live -> main -> out"#, "`n` is a whole constant", "1 / 2"),
        (r#"process main(in: audio) { out = @(-1)(in) }
live -> main -> out"#, "`n` is a whole constant", "-1"),
        (r#"process main(in: audio) { out = @10ms(in) }
live -> main -> out"#, "with no unit", "10ms"),
        (r#"process main(in: audio) { d = in |> fan(1000000)
 out = d[0] }
live -> main -> out"#, "from 1 to 64", "1000000"),
        (r#"process main(in: audio) { out = sum(par(i, 1000000, in * i)) }
live -> main -> out"#, "`par(i, N, body)` takes", "par"),
        (r#"H = hadamard(1073741824)
process main(in: audio) { out = in }
live -> main -> out"#, "`hadamard(N)` takes one whole number N from 1 to 64", "1073741824"),
        (r#"H = hadamard(3)
process main(in: audio) { out = in }
live -> main -> out"#, "matrix `H`: hadamard(N) requires N to be a power of 2", "hadamard(3)"),
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 2" |> iter(1000000000) -> k"#, "at most 1024", "1000000000"),
        (r#"process k(note, gate) { out = saw(note) * ar(1ms, 100ms, gate) }
"a4" |> octave(400) -> k"#, "at most 10 octaves", "400"),
        // A process with no `out` makes no sound.
        (r#"process k(trig) { x = sine(220Hz) }"#, "has no `out = …` line", "process k(trig) { x = sine(220Hz) }"),
        // Sends between processes do not form a loop.
        (r#"process k(in: audio) { out = in }
k -> k"#, "`k -> k` closes a loop", "k"),
        (r#"process a(in: audio) { out = in }
process b(in: audio) { out = in }
a -> b
b -> a"#, "closes a loop", "b"),
        // A seed is a whole constant.
        (r#"process main { out = noise(sine(1Hz)) }"#, "the seed of `noise` is a whole constant", "sine(1Hz)"),
        (r#"process main { out = noise(-3) }"#, "the seed of `noise`", "-3"),
        (r#"process main { out = sum(par(i, 2, noise(i / 2))) }"#, "the seed of `noise`", "i / 2"),
        (r#"process main { k = param.step(0, 9) 1
 out = noise(k) }"#, "a whole constant", "k"),
        // A number where a unit belongs says so.
        (r#"process main { out = sine(220) }"#, "`sine`'s `freq`: expected Quantity<Hz>, found Real (a number takes its unit as a suffix: `440Hz`)", "220"),
        (r#"process main { out = saw(220Hz) |> lpf(800, 0.7) }"#, "`lpf`'s `fc`: expected Quantity<Hz>", "800"),
        // A wrong argument count names what is missing, and shows the call.
        (r#"process main { out = saw(220Hz) |> lpf(800Hz) }"#, "`lpf` is missing `q`: write `x |> lpf(fc:Hz, q)`", "lpf(800Hz)"),
        (r#"process main { out = lpf(saw(220Hz), 800Hz) }"#, "`lpf` is missing `q`: write `lpf(in, fc:Hz, q)`", "lpf(saw(220Hz), 800Hz)"),
        (r#"process main { out = adsr(1ms, 10ms, 0.5, 10ms) }"#, "`adsr` is missing `gate`, `trig`: write `adsr(attack:s, decay:s, sustain, release:s, gate, trig)`", "adsr(1ms, 10ms, 0.5, 10ms)"),
        // One left out of the middle is named, and the rest are not called wrong.
        (r#"process main(note, gate, trig) { out = saw(note) * adsr(1ms, 10ms, 20ms, gate, trig) }"#, "`adsr` is missing `sustain`: write `adsr(attack:s, decay:s, sustain, release:s, gate, trig)`", "adsr(1ms, 10ms, 20ms, gate, trig)"),
        (r#"process main(note, trig) { out = saw(note) |> tape(2s, 0s, 0.5, trig) }"#, "`tape` is missing `rec`: write `x |> tape(rec, len:s, pos:s, speed, trig)`", "tape(2s, 0s, 0.5, trig)"),
        (r#"process main { out = noise() }"#, "`noise` is missing `seed`: write `noise(seed)`", "noise()"),
        (r#"process main { out = saw(220Hz) |> lpf(800Hz, 0.7, 1) }"#, "`lpf` takes 2 arguments here, got 3: write `x |> lpf(fc:Hz, q)`", "lpf(800Hz, 0.7, 1)"),
        (r#"process main { out = saw(220Hz, 0.5) }"#, "`saw` takes 1 argument here, got 2: write `saw(freq:Hz)`", "saw(220Hz, 0.5)"),
        // A comparison where a route was meant points at the line, not past it.
        (r#"process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }
"1 ~" > k"#, "a line at the top level is a binding", "\"1 ~\" > k"),
        // Lexer faults.
        (r#"process main { out = 1e999 }"#, "too large", "1e999"),
        (r#"process main { out = é }"#, "unexpected character `é`", "é"),
        ("/* open\nprocess main { out = 0.1 }", "unclosed block comment", "/*"),
    ];
    for &(src, needle, at) in cases {
        refused(src, needle, at);
    }
}

/// A file-scope signal named alone, or scaled, routes to a param like any
/// signal expression.
#[test]
fn a_named_signal_routes_to_a_param() {
    let k = "process k(gate) { gain = param.lin(0, 1) 0.5\n out = sine(220Hz) * gain * ar(1ms, 100ms, gate) }\nk -> out\n";
    for route in ["lfo -> k.gain", "lfo * 0.5 -> k.gain", "lfo * depth -> k.gain"] {
        compiles(&format!("{k}lfo = sine(1Hz) * 0.5 + 0.5\ndepth = 0.5\n{route}"));
    }
    refused(&format!("{k}lfo = sine(1Hz)\nlfo -> out"), "`lfo` is a signal, not a process", "lfo");
}

/// An index that is not a whole number in range is refused, not rounded.
#[test]
fn a_fractional_or_out_of_range_index_is_refused() {
    refused("process main(in: audio) { c = [1, 2, 3]\n out = in * c[1.5] }\nlive -> main -> out", "a constant index into a list of 3 is a whole number from 0 to 2; a signal wraps", "1.5");
    refused("process main(in: audio) { c = [1, 2, 3]\n out = in * c[3] }\nlive -> main -> out", "a list of 3 is a whole number from 0 to 2", "3");
    refused("H = hadamard(2)\nprocess main(in: audio) { out = sum((in, in) * H[1.5]) }\nlive -> main -> out", "a list of 2 is a whole number from 0 to 1", "1.5");
    refused("H = hadamard(2)\nprocess main(in: audio) { out = sum((in, in) * H[2]) }\nlive -> main -> out", "a list of 2 is a whole number from 0 to 1", "2");
}

/// A pattern binding named as a route source is not read as a process.
#[test]
fn a_pattern_binding_is_no_process() {
    let k = "process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }\n";
    refused(&format!("{k}drums = \"1 ~\"\ndrums * 0.5 -> k"), "`drums` is a pattern, not a process: `drums -> process` plays it, and `process * drums -> out` gates a send with it", "drums * 0.5");
}

// ── a value the score alone writes into a knob is held to its range ─────

const KNOBS: &str = "process v(gate) { cut = param.log(40Hz, 8kHz) 800Hz
 t = param.lin(40ms, 800ms) 161ms
 az = param.lin(-1, 1) 0
 out = sine(cut) * az * ar(1ms, t, gate) }
v -> out
";

#[test]
fn a_constant_outside_its_knobs_range_is_refused() {
    for (route, needle, at) in [
        ("20kHz -> v.cut", "20kHz is outside `cut`'s range 40Hz to 8kHz", "20kHz"),
        ("-2 -> v.az", "-2 is outside `az`'s range -1 to 1", "-2"),
    ] {
        refused(&format!("{KNOBS}{route}"), needle, at);
    }
}

#[test]
fn a_pattern_atom_outside_its_knobs_range_is_refused() {
    for (route, needle, at) in [
        (r#""800 20000" -> v.cut"#, "20000 is outside `cut`'s range 40 to 8000", "20000"),
        (
            r#""<161 0.1>" -> v.t"#,
            "161 is outside `t`'s range 0.04 to 0.8 (a pattern value is in seconds: write 0.161 for 161ms)",
            "161",
        ),
        (r#""0.1 2" -> v.t"#, "2 is outside `t`'s range 0.04 to 0.8 (a pattern value is in seconds)", "2"),
        // An escape in the quote unmaps its bytes, so the span is the quote.
        (r#""800\n20000" -> v.cut"#, "20000 is outside", r#""800\n20000""#),
    ] {
        refused(&format!("{KNOBS}{route}"), needle, at);
    }
    assert_eq!(errors(&format!("{KNOBS}\"<161 [50 0.1]*2>\" -> v.t")).len(), 2, "every such atom is reported");
}

/// A transform that only moves events in time leaves each value as written;
/// one that maps values does not, wherever it stands in the chain.
#[test]
fn a_transformed_pattern_is_held_to_the_range_unless_its_values_are_mapped() {
    for t in [
        "rev", "degrade", "degrade_by(0.2)", "fast(2)", "slow(2)", "late(1/4)", "early(1/4)", "iter(4)",
        "palindrome", "every(4, fast(2))", "off(1/8, rev)", "chunk(4, rev)", "off(0, rev)", "swing_by(1/3, 4)",
        "swing(4)", "fast(2) |> every(2, off(1/8, rev))",
    ] {
        refused(&format!("{KNOBS}\"20000\" |> {t} -> v.cut"), "20000 is outside", "20000");
    }
    for t in ["scale(\"C:minor\")", "rev |> octave(-2)", "every(4, octave(-2))", "off(1/8, off(0, octave(-2))) |> rev"] {
        compiles(&format!("{KNOBS}\"9000\" |> {t} -> v.cut"));
    }
}

/// A function can put a quote of its own beside the one it is given: each is held to the
/// range, and told of where it is written.
#[test]
fn every_quote_that_reaches_a_knob_is_held_to_its_range() {
    let seven = "7 is outside `az`'s range -1 to 1";
    for t in ["every(2, g)", "chunk(2, g)", "off(1/4, g)", "g", "every(2, g) |> rev", "octave(-1) |> every(2, g)"] {
        refused(&format!("{KNOBS}g(p) = \"7 9\"\n\"0.2 0.4\" |> {t} -> v.az"), seven, "7");
    }
    refused(&format!("{KNOBS}g(p) = \"0.2 0.4\"\n\"7 9\" |> off(1/4, g) -> v.az"), seven, "7");
    // One that is played twice is told of once.
    assert_eq!(errors(&format!("{KNOBS}g(p) = \"0.5 9\" |> rev\n\"7 0.4\" |> off(1/4, rev) |> every(2, g) -> v.az")).len(), 2);
    for score in ["g(p) = \"0.3 1\"\n\"0.2 0.4\" |> every(2, g) -> v.az", "g(p) = \"7 9\" |> octave(-4)\n\"0.2 0.4\" |> every(2, g) -> v.az"] {
        compiles(&format!("{KNOBS}{score}"));
    }
}

#[test]
fn a_routed_value_in_range_or_not_known_compiles() {
    for route in [
        // Inside, and at each end however it is written.
        "1kHz -> v.cut", "40Hz -> v.cut", "8kHz -> v.cut", "8000 -> v.cut", "0.8s -> v.t", "800ms -> v.t",
        "-1 -> v.az", "\"200 ~ 900?\" -> v.cut", "\"40 8000\" -> v.cut", "\"0.04 0.8\" -> v.t", "\"-1 1\" -> v.az",
        // A signal is not worked out, even one that is constant.
        "800Hz + sine(1Hz) * 9000Hz -> v.cut", "10kHz + 10kHz -> v.cut", "top -> v.cut\ntop = 20kHz",
        "-top -> v.cut\ntop = 20kHz",
    ] {
        compiles(&format!("{KNOBS}{route}"));
    }
}

/// A knob has one writer: with two lines into it, neither says where it stands.
#[test]
fn a_second_route_into_a_knob_is_refused() {
    let why = "`v.cut` already has a route, and a knob takes one. Write both in one line \
               (`800Hz + lfo * 400Hz -> v.cut`), or give `v` a second knob and add the two inside it";
    for (first, second) in [
        ("800Hz", "900Hz"),
        ("\"200 900\"", "800Hz + sine(1Hz) * 400Hz"),
        ("sine(1Hz) * 100Hz + 800Hz", "\"200\" |> slow(2)"),
    ] {
        let src = format!("{KNOBS}{first} -> v.cut\n1 -> v.az\n{second} -> v.cut");
        assert_eq!(errors(&src).iter().map(|e| e.message.as_str()).collect::<Vec<_>>(), [why]);
        assert_eq!(errors(&src)[0].span.start, src.rfind("v.cut").unwrap(), "it points at the second line");
    }
    // Two processes with a knob of the same name are not that.
    compiles(&format!("{KNOBS}process w() {{ cut = param.lin(0, 1) 0.5\n out = cut }}\n1kHz -> v.cut\n1 -> w.cut\nw -> out"));
}

/// An address holds a dot and a process name does not, so no two knobs share one.
#[test]
fn knobs_that_would_flatten_to_one_name_compile() {
    let m = fugue_compiler::compile_to_module(
        "process a() { b_cut = param.lin(0, 1) 0.2\n out = b_cut }\n\
         process a_b() { cut = param.lin(0, 1) 0.9\n a_b_cut = param.lin(0, 1) 0.9\n out = cut * a_b_cut }\n\
         a -> out\n\
         a_b -> out",
    )
    .expect("compiles");
    let names: Vec<&str> = m.signal.params.params.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["a.b_cut", "a_b.cut", "a_b.a_b_cut"]);
}

// ── `live`, the host's input ────────────────────────────────────────────

#[test]
fn live_goes_into_an_audio_port_and_nowhere_else() {
    let fx = "process fx(in: audio, key: audio) { amt = param.lin(0, 1) 0.5\n out = in * key * amt }\nlive -> fx\nlive -> fx.key\n";
    for (line, message, at) in [
        ("live |> pan(0.3) -> fx.key", "`live` takes a gain and a mask, and no pan: put the pan inside the process it goes into", "live |> pan(0.3)"),
        (
            "live -> out",
            "`live` goes into a process, and the process to `out` (`process thru(in: audio) { out = in }`, `live -> thru -> out`)",
            "live",
        ),
    ] {
        let src = format!("{fx}{line}\n");
        let errs = errors(&src);
        let hit = errs.iter().find(|e| e.message == message);
        let hit = hit.unwrap_or_else(|| panic!("{line}: {:?}", errs.iter().map(|e| &e.message).collect::<Vec<_>>()));
        assert_eq!(&src[hit.span.clone()], at, "{line}");
    }
    compiles(&format!("{fx}fx -> out"));
    let why = "`live` goes into a process's audio port (`live -> fx`), so an expression reads it through the port";
    refused(&format!("{fx}0.5 + live * 0.1 -> fx.amt"), why, "live");
    refused("process v() { out = live * 0.5 }", why, "live");
    refused(&format!("{fx}live -> fx.amt"), "`amt` is not an audio-input port on process `fx` (ports: in, key)", "fx.amt");
}

/// `@n(x)` is a signal like `x |> delay(10ms)`, and a signal may be a line's source.
#[test]
fn a_score_line_may_start_with_a_sample_delay() {
    let k = "process k { g = param.lin(0, 1) 0.5\n out = sine(220Hz) * g }\nk -> out\nlfo = sine(1Hz)\n";
    compiles(&format!("{k}@480(lfo) -> k.g"));
    refused("* 3 -> k.g", "expected a process, a function, a binding or a route, found `*`", "*");
}

#[test]
fn a_misplaced_word_is_marked_itself() {
    refused("process p() -> stereo { out = 1 }", "found `stereo`", "stereo");
    refused("process p() -> (audio, mono) { out = 1 }", "found `mono`", "mono");
    refused("1 + 2 = 3", "binding LHS must be a name", "1 + 2");
}

/// `live`, `bar` and `sr` are the language's own: no process, binding, knob or port
/// takes one of the names.
#[test]
fn a_source_name_is_taken_by_nothing_else() {
    for (name, what) in [
        ("live", "the live input (`live -> fx`)"),
        ("bar", "the length of one bar (`delay(bar / 8)`)"),
        ("sr", "the sample rate (`440Hz / sr`)"),
    ] {
        let why = format!("`{name}` is the language's own name for {what}, so nothing else takes it");
        let process = format!("process {name}() {{ out = sine(1Hz) }}");
        refused(&process, &why, &process);
        let port = format!("process v({name}: audio) {{ out = {name} }}");
        refused(&format!("{port}\nlive -> v -> out"), &why, &port);
        for line in [format!("{name} = sine(1Hz)"), format!("{name} = \"1 0\"")] {
            refused(&format!("process v() {{ out = 0.0 }}\n{line}\nv -> out"), &why, &line);
        }
        for line in [format!("{name} = param.lin(0, 1) 0.5"), format!("{name} = sine(1Hz)"), format!("feedback {name} = {name} * 0.5")] {
            refused(&format!("process v() {{ {line}\n out = {name} }}\nv -> out"), &why, &line);
        }
        let block = format!("feedback {{\n {name} = z * 0.5\n z = {name} * 0.5\n }}");
        refused(&format!("process v() {{ {block}\n out = {name} }}\nv -> out"), &why, &format!("{name} = z * 0.5"));
        compiles(&format!("process v() {{ {name}_in = param.lin(0, 1) 0.5\n out = {name}_in }}\nv -> out"));
    }
}

/// Forms the language does not have: each reads as any other word the compiler
/// does not know.
#[test]
fn a_form_the_language_does_not_have_is_not_known() {
    let v = "process v(trig) { out = karplus(220Hz, 0.9, trig) }\nv -> out\n";
    refused(&format!("{v}\"1 ~\" |> jux(rev) -> v"), "`jux` is not a transform of a pattern; there are: ", "jux(rev)");
    let knob = "process v { k = param.exp(1Hz, 2kHz) 1kHz\n out = sine(k) }\nv -> out";
    refused(knob, "`param.exp` is not a param taper", "param.exp");
    refused("process v { out = sin(1rad / 1rad) }\nv -> out", "unknown unit suffix `rad`", "rad");
    refused(
        "process v(trig: event) { out = karplus(220Hz, 0.9, trig) }\n\"1\" -> v -> out",
        "expected port type `audio` or `(audio, audio)` after `:`",
        "event",
    );
    refused("process v { out = mix(sine(1Hz), 0.5, 0.2) }\nv -> out", "`mix(M)` takes a list and a matrix", "mix(sine(1Hz), 0.5, 0.2)");
    refused(
        "M = identity(2)\nprocess v { out = fan(sine(1Hz), 2) |> mix(M) }\nv -> out",
        "`mix(M)` takes a list and a matrix",
        "mix(M)",
    );
    refused(
        "M = hadamard(2)\nprocess v { out = dot(M[0], fan(sine(1Hz), 2)) }\nv -> out",
        "unknown function `dot`",
        "dot",
    );
    for unnamed in ["process { out = sine(1Hz) }", "process (in: audio) { out = in }"] {
        refused(unnamed, "expected identifier", &unnamed[8..9]);
    }
    let bare = "process v(in) { out = in }";
    refused(&format!("{bare}\nlive -> v -> out"), "`in` is not an event port", bare);
    // Both are ordinary names.
    for name in ["analog", "record"] {
        compiles(&format!("process {name} {{ out = sine(1Hz) }}\n{name} -> out"));
        compiles(&format!("process v {{ {name} = param.lin(0, 1) 0.5\n out = {name} }}\nv -> out"));
    }
}

/// A voice's pitch comes from its pattern or from a signal, not from both: the
/// signal would replace every note one sample after it was struck.
#[test]
fn a_signal_does_not_play_over_a_voices_notes() {
    let v = "process v(note, trig) { out = saw(note) }\nv -> out\n";
    let bend = "300Hz + sine(3Hz) * 20Hz -> v.note";
    for notes in ["\"c3 e3\" -> v", "\"c3 e3\" -> v.note"] {
        for score in [format!("{notes}\n{bend}"), format!("{bend}\n{notes}")] {
            refused(
                &format!("{v}{score}"),
                "`v` takes its notes from a pattern, and a signal into `v.note` would replace every one: \
                 bend them through a knob (`bend = param.lin(0.5, 2) 1` and `note * bend` in `v`, then `… -> v.bend`)",
                "v.note",
            );
            assert_eq!(errors(&format!("{v}{score}")).len(), 1, "{score}");
        }
    }
    compiles(&format!("{v}{bend}"));
    compiles(&format!("{v}{bend}\n\"1 0 1\" -> v.trig"));
    compiles("process v(note, gate) { bend = param.lin(0.5, 2) 1\n out = saw(note * bend) * ar(1ms, 1s, gate) }\n\"c3 e3\" -> v\n1 + sine(3Hz) * 0.1 -> v.bend\nv -> out");
}

/// A pattern feeds `trig` (docs/SPEC.md §6). A signal into it would never strike.
#[test]
fn a_signal_does_not_strike_a_trig_port() {
    let k = "process k(trig) { out = karplus(220Hz, 0.99, trig) }\nk -> out\n";
    for signal in ["sine(2Hz) > 0", "0.7", "clock"] {
        let src = format!("clock = sine(2Hz)\n{k}{signal} -> k.trig");
        refused(&src, "a pattern strikes `k` (`\"1 ~ 1 1\" -> k`), and a signal into `k.trig` does not", "k.trig");
        assert_eq!(errors(&src).len(), 1, "{signal}");
    }
    compiles(&format!("{k}\"1 ~ 1 1\" -> k.trig"));
    // What the message says to write.
    compiles("process k() { out = karplus(220Hz, 0.99, sine(2Hz) > 0) }\nk -> out");
}

/// A `param.step` knob stands on whole numbers: a range, a default or a routed
/// number between two of them is refused.
#[test]
fn a_step_knob_takes_whole_numbers() {
    let v = |knob: &str| format!("process v() {{ mode = {knob}\n out = mode }}\nv -> out\n");
    for knob in ["param.step(0, 2.5) 1", "param.step(0.5, 2) 1", "param.step(0, 2) 0.5", "param.step(0ms, 2ms) 1ms"] {
        let src = v(knob);
        refused(&src, "`mode` is a `param.step` knob, which stands on whole numbers", &format!("mode = {knob}"));
        assert_eq!(errors(&src).len(), 1, "{knob}");
    }
    for (line, at) in [("0.5 -> v.mode", "0.5"), ("-1 * -0.5 -> v.mode", ""), ("\"0 1.5 2\" -> v.mode", "1.5"), ("\"0 1.5\" |> fast(2) -> v.mode", "1.5")] {
        let src = format!("{}{line}", v("param.step(0, 2) 1"));
        // Only a number written out is known here; the engine rounds the rest.
        match at {
            "" => compiles(&src),
            _ => refused(&src, &format!("`mode` is a `param.step` knob, which stands on whole numbers, and {at} is not one"), at),
        }
    }
    compiles(&format!("{}\"0 1 2\" -> v.mode", v("param.step(0.0, 2.0) 1.0 |> smooth(5ms)")));
    compiles(&v("param.step(-12dB, 12dB) 0dB").replace("out = mode", "out = saw(220Hz) |> peak(1kHz, mode, 1)"));
}

/// A repeat count is a whole number: what runs on past it is no note.
#[test]
fn a_repeat_count_is_whole() {
    let v = "process v(note, gate) { out = saw(note) * ar(1ms, 100ms, gate) }\nv -> out\n";
    refused(&format!("{v}\"a2*1.5 c3\" -> v"), "`*N` repeats a step a whole number of times, and `1.5` is not one", "1");
    compiles(&format!("{v}\"a2*2 c3\" |> fast(3/2) -> v"));
}

/// `v.gate` is the port a pattern drives, so no knob has that address.
#[test]
fn a_knob_is_not_named_after_an_event_port() {
    for name in ["note", "gate", "trig", "vel"] {
        let knob = format!("{name} = param.lin(0, 1) 0.5");
        for args in ["", name] {
            refused(
                &format!("process v({args}) {{ {knob}\n out = sine(220Hz) * {name} }}\nv -> out"),
                &format!("`{name}` is an event port, driven by a pattern (`process v({name})`): give the knob another name (`{name}_knob`)"),
                &knob,
            );
        }
    }
}

/// `vel` is how hard a strike is: a process has to take it, and to be struck.
#[test]
fn a_strength_goes_to_a_process_that_takes_it() {
    let bare = "process v(trig) { level = param.lin(0, 1) 1\n out = karplus(220Hz, 0.9, trig) * level }\n\"1 1\" -> v -> out\n";
    let why = "`v` does not take `vel`, how hard each note is struck: add `vel` to its ports and multiply its sound by it (`out = … * vel`)";
    for source in ["\"1 0.5\"", "0.5", "0.5 + sine(1Hz) * 0.5"] {
        refused(&format!("{bare}{source} -> v.vel"), why, "v.vel");
    }
    // A row of numbers goes to a knob.
    builds(&format!("{bare}\"1 0.5\" -> v.level"));
    // Nobody can add a port to an item: it is told what it has.
    refused("process r = fx.room\nlive -> r -> out\n1 -> r.vel", "process `r` has no param `vel`", "r.vel");

    let head = "process v(vel) { out = sine(220Hz) * vel }";
    refused(&format!("{head}\nv -> out"), "nothing strikes this process: add `gate` or `trig` to its ports", head);
    refused("process v(hit) { out = hit }\nv -> out", "must be `note`, `gate`, `trig`, or `vel`", "process v(hit) { out = hit }");
    // It strikes nothing by itself.
    let kick = "process k = drums.kick";
    refused(&format!("{kick}\n\"1 0.5\" -> k.vel\nk -> out"), "no pattern plays it: write `\"1 ~ ~ ~\" -> k`", kick);
}

/// What is written into `vel` runs from 0 to 1, and one line writes it.
#[test]
fn a_strength_is_one_number_from_0_to_1() {
    let v = "process v(note, gate, trig, vel) { out = saw(note) * adsr(1ms, 9ms, 0.5, 9ms, gate, trig) * vel }\n\"c3 e3\" -> v -> out\n";
    for number in ["1.01", "2", "-0.5", "100"] {
        refused(&format!("{v}\"1 [0.5 {number}]\" |> rev -> v.vel"), &format!("{number} is outside `vel`'s range 0 to 1"), number);
        refused(&format!("{v}{number} -> v.vel"), &format!("{number} is outside `vel`'s range 0 to 1"), number);
    }
    refused(
        &format!("{v}\"1 0.5\" -> v.vel\n0.5 -> v.vel"),
        "`v.vel` already has a route, and a strike has one strength: keep one `-> v.vel`",
        "v.vel",
    );
    refused(&format!("{v}\"1 0.5\" |> legato(1/2) -> v.vel"), "`v.vel` holds none", "legato(1/2)");
    for line in ["\"1 0 0.5 ~\"", "0.3", "0.5 + sine(1Hz) * 0.5", "\"[1,0.5]\" |> every(2, rev)"] {
        builds(&format!("{v}{line} -> v.vel"));
    }
}

#[test]
fn an_audio_port_with_no_line_into_it_is_refused() {
    refused(
        "process fx(in: audio) { out = in }\nfx -> out",
        "process `fx` is played, but nothing routes into its audio port `in`, so the port reads silence: \
         route into the port (`source -> fx.in`, or `live -> fx.in` for the microphone or guitar), or remove the port",
        "process fx(in: audio) { out = in }",
    );
    compiles("process fx(in: audio) { out = in }\nlive -> fx\nfx -> out");
    // Through another process it is heard too, by its sound or as a sidechain.
    let bus = "process fx(in: audio) { out = in }\nprocess bus(in: audio, duck: audio) { out = in * duck }\nbus -> out\n";
    for sends in ["fx -> bus\nlive -> bus.duck", "live -> bus\nfx -> bus.duck"] {
        refused(&format!("{bus}{sends}"), "process `fx` is played", "process fx(in: audio) { out = in }");
    }
    // Unheard, it may wait for its line.
    compiles("process fx(in: audio) { out = in }");
    compiles("process fx(in: audio) { out = in }\nprocess v { out = sine(1Hz) }\nv -> out");
    compiles("process amp = rig.shoegaze");
}

/// A loop that gives back all it holds never dies away. A number that says so
/// is refused, under a name or in a bank too; a knob or a signal is left to the
/// stage, which holds it below 1 as it plays.
#[test]
fn a_loop_gain_of_one_or_more_is_refused() {
    let fx = |call: &str| format!("process main(in: audio) {{ out = {call} }}\nlive -> main -> out");
    let why = "gives back all it holds, so nothing in it dies away";
    for (call, arg, at) in [
        ("in |> fdn8(3.0, 4kHz, 1.0)", "`fdn8`'s `fb`", "1.0"),
        ("in |> fdn8(3.0, 4kHz, -1)", "`fdn8`'s `fb`", "-1"),
        ("fdn8(in, 3.0, 4kHz, 1.2)", "`fdn8`'s `fb`", "1.2"),
        ("in |> delay_fb(375ms, 1)", "`delay_fb`'s `fb`", "1"),
        ("in |> flanger(0.3Hz, 0.7, 1.5)", "`flanger`'s `fb`", "1.5"),
        ("in * karplus(220Hz, 1.0, in)", "`karplus`'s `decay`", "1.0"),
        ("fan(in, 2) |> delay_fb(375ms, [0.5, 1.0])", "`delay_fb`'s `fb`", "[0.5, 1.0]"),
    ] {
        refused(&fx(call), arg, at);
        refused(&fx(call), why, at);
        assert_eq!(errors(&fx(call)).len(), 1, "{call}");
    }
    refused("process main(in: audio) { hold = 1.0\n out = in |> fdn8(3.0, 4kHz, hold) }\nlive -> main -> out", why, "hold");

    for call in [
        "in |> fdn8(3.0, 4kHz, 0.999)", "in |> fdn8(3.0, 4kHz, -0.93)", "in |> delay_fb(375ms, 0.9999)",
        // An allpass gives back what it takes in at any gain, so it cannot pile up.
        "in |> allpass_1(5ms, 1.0)", "in |> comb_ff(5ms, 1.0)", "in |> fdn8(3.0, 4kHz, in)",
    ] {
        compiles(&fx(call));
    }
    compiles("process main(in: audio) { hold = param.lin(0, 1) 1.0\n out = in |> fdn8(3.0, 4kHz, hold) }\nlive -> main -> out");
}

/// Past what a stage's buffer holds, a delay would come out shorter than it says:
/// `delay(2s)` as 1.365 s. A written time that long is refused, under a name,
/// in a bank and in arithmetic too, and so is a knob that can be turned there.
/// A signal, and arithmetic on a knob, are held at the limit as they play.
#[test]
fn a_time_longer_than_the_stage_holds_is_refused() {
    let fx = |call: &str| format!("process main(in: audio) {{ out = {call} }}\nlive -> main -> out");
    let line = "holds at most 1.365s";
    for (call, says, at) in [
        ("in |> delay(2s)", "`delay`'s `time` is 2s here, and its buffer holds at most 1.365s: write less, or add up shorter ones (`x |> delay(1s) |> delay(1s)`)", "2s"),
        ("in |> delay(5000ms)", "`x |> delay(1.25s) |> delay(1.25s) |> delay(1.25s) |> delay(1.25s)`", "5000ms"),
        ("in |> delay_fb(1.5s, 0.4)", "`delay_fb`'s `time` is 1.5s", "1.5s"),
        ("in |> comb_ff(2s, 0.4)", "`delay`'s `time` is 2s", "2s"),
        ("in |> allpass_1(2s, 0.4)", "`allpass_1`'s `time` is 2s", "2s"),
        ("in |> delay_thiran(2s)", "`delay_thiran`'s `time` is 2s", "2s"),
        ("in |> delay_mod(2s, 1ms, 1Hz)", "`delay_mod`'s `time` plus `depth` is 2.001s", "2s"),
        ("in |> delay_mod(1s, 1s, 1Hz)", "`delay_mod`'s `time` plus `depth` is 2s", "1s"),
        ("in |> delay(1s * 1.5)", "`time` is 1.5s", "1s * 1.5"),
        ("in |> delay(1s + 96000 / sr)", "`time` is 3s", "1s + 96000 / sr"),
        ("in |> fan(2) |> delay([1ms, 2000ms])", "`time` is 2s", "[1ms, 2000ms]"),
        ("sum(par(i, 3, in |> delay(1s * i)))", "`time` is 2s", "1s * i"),
        ("in |> tape(1.0, 60s, 0s, 1.0, in)", "`tape`'s `len` is 60s here, and its buffer holds at most 43.69s: write less", "60s"),
    ] {
        refused(&fx(call), says, at);
        assert_eq!(errors(&fx(call)).len(), 1, "{call}");
        if !call.contains("tape") {
            refused(&fx(call), line, at);
        }
    }
    refused("process main(in: audio) { long = 2s\n out = in |> delay(long) }\nlive -> main -> out", line, "long");
    // The bar is a time like another: 2 s at the default tempo.
    refused(&fx("in |> delay(bar)"), "`time` is 2s", "bar");
    compiles(&format!("tempo = 240bpm\n{}", fx("in |> delay(bar)")));
    // In a score line's signal too.
    let k = "process k() { g = param.lin(0, 1) 0.5\n out = sine(220Hz) * g }\nk -> out\n";
    refused(&format!("{k}delay(sine(1Hz), 2s) -> k.g"), line, "2s");

    let knob = |hi: &str, sm: &str, call: &str| format!("process main(in: audio) {{ echo = param.lin(1ms, {hi}) 300ms{sm}\n out = {call} }}\nlive -> main -> out");
    for sm in ["", " |> smooth(50ms)"] {
        refused(
            &knob("2s", sm, "in |> delay_fb(echo, 0.4)"),
            "`echo` goes up to 2s, and `delay_fb`'s buffer holds at most 1.365s: end the knob's range there or below",
            "echo",
        );
        compiles(&knob("1.3s", sm, "in |> delay_fb(echo, 0.4)"));
    }
    refused(&knob("2s", "", "in |> delay_mod(echo, 1ms, 1Hz)"), "`echo` goes up to 2s", "echo");
    for held in ["in |> delay(1.365s)", "in |> delay(1s + 1s * sine(1Hz))", "in |> tape(1.0, 43.69s, 0s, 1.0, in)"] {
        compiles(&fx(held));
    }
    compiles(&knob("2s", "", "in |> delay(echo * 0.5)"));
}

/// A time with picks from lists in it is refused at the longest that any of their items
/// make it, and at nothing longer. `t` and `u` move apart from each other; `t` and `v`,
/// whose indexes both read `x`, do not.
#[test]
fn a_time_is_as_long_as_its_longest_pick() {
    let fx = |time: &str| format!(
        "process main(x: audio, y: audio) {{ k = param.lin(0, 1) 0.5\n n = param.step(0, 1) 0\n t = [0.5, 1][x]\n u = [0, 0.5][y]\n v = [0.5, 1][x + 1]\n m = [0, 1, 2][x]\n \
         pair = ([0.1, 0.2], [0.3, 2])[x]\n out = x |> delay({time}) |> sum }}\nlive -> main.x\nlive -> main.y\nmain -> out"
    );
    for (time, says) in [
        ("2s - t * 1s", "`time` is 1.5s here"),
        ("1s / t", "`time` is 2s here"),
        ("2s + t * -1s", "`time` is 1.5s here"),
        ("2s + -t * 1s", "`time` is 1.5s here"),
        ("t * 2s", "`time` is 2s here"),
        ("lerp(1s, 1.5s, t)", "`time` is 1.5s here"),
        // Two lists that pull opposite ways.
        ("0.5s + t * 1s - u * 1s", "`time` is 1.5s here"),
        ("2s - t * 1s + u * 0.4s", "`time` is 1.7s here"),
        // Longest at an item in the middle.
        ("m * (2 - m) * 1.5s", "`time` is 1.5s here"),
        // Lists of a list, of times, of `bar` (2 s), and of what a signal picks.
        ("pair * 1s", "`time` is 2s here"),
        ("[0.1s, 1.5s, 0.2s][x]", "`time` is 1.5s here"),
        ("(bar / 4, bar)[x]", "`time` is 2s here"),
        ("(t * 1s, u * 3s)[n]", "`time` is 1.5s here"),
        // The same knob is the same index wherever it is read, and another knob another.
        ("[1, 0][n] * 1s + [0.5, 0][n] * 1s", "`time` is 1.5s here"),
        ("[0, 1][n] * 1s + [0.5, 0][k] * 1s", "`time` is 1.5s here"),
        // Whatever `x` is, `v` is no less than 0.5.
        ("t * 1s + v * 1s", "`time` is 1.5s here"),
    ] {
        refused(&fx(time), says, time);
    }
    for time in [
        "1.5s - t * 1s", "0.5s / t", "1.5s + t * -1s", "lerp(1s, 1.3s, t)", "(t - 0.5) * 1s / (t - 0.5)",
        "0.3s + t * 1s - u * 1s", "m * (2 - m) * 1.3s", "min(t * 5s, 1.3s)",
        // One pick read twice, by one name or by two, is one item.
        "1s + t * 1s - t * 1s", "1s + [0, 1][n] * 1s - [0, 1][n] * 1s", "1s + [0, 1][n + 1] * 1s - [0, 1][n + 1] * 1s",
        // Always 1.2 s, for the one list is at the item the other is not.
        "t * 0.8s + v * 0.8s",
        // A signal among the items is held as it plays.
        "(1s, y * 9s)[x]",
    ] {
        compiles(&fx(time));
    }
    // `delay_mod` is asked for both its times at once.
    let sway = |depth: &str| format!("process main(x: audio) {{ t = [0, 1][x]\n out = x |> delay_mod(1.2s - t * 1s, {depth}, 1Hz) }}\nlive -> main -> out");
    compiles(&sway("t * 1s"));
    refused(&sway("0.2s"), "`time` plus `depth` is 1.4s here", "1.2s - t * 1s");
    // The knob is at its top only where the list is at its last item.
    compiles("process main(in: audio) { k = param.lin(0s, 1s) 0s\n out = in |> delay_mod([0.8, 0][k / 0.5s] * 1s, k, 1Hz) }\nlive -> main -> out");
}

/// Up to the last sample that `delay` holds, as a number, by a sum and out of a list.
#[test]
fn a_time_is_refused_from_one_sample_past_the_buffer() {
    let (_, _, holds) = fugue_compiler::stdlib_sigs::held_time("delay").unwrap();
    for (samples, fits) in [(holds, true), (holds + 1, false)] {
        for time in [format!("{samples} / sr"), format!("[0.1, {samples} / 48000][in] * 1s"), format!("2s - [2, 2 - {samples} / 48000][in] * 1s")] {
            let src = format!("process main(in: audio) {{ out = in |> delay({time}) }}\nlive -> main -> out");
            assert_eq!(fugue_compiler::compile_to_module(&src).is_ok(), fits, "{time}");
        }
    }
}

/// A knob inside arithmetic is held at the buffer's end as it plays (docs/CHEATSHEET.md,
/// Limits), and with it a time that a list alone would make too long.
#[test]
fn a_knob_inside_arithmetic_is_not_a_written_time() {
    for time in ["1.5s - k * 1s", "k * 2s", "1s / k", "t * 1s + k * 1s"] {
        compiles(&format!("process main(in: audio) {{ k = param.lin(0, 1) 0.5\n t = [1, 1.3][in]\n out = in |> delay({time}) }}\nlive -> main -> out"));
    }
}

/// Past `limits::TIME_WORK` a time is not worked out, and is held as it plays.
#[test]
fn a_time_with_too_many_picks_is_held_as_it_plays() {
    let src = |lists: usize| {
        let of = |f: &dyn Fn(usize) -> String, between: &str| (0..lists).map(f).collect::<Vec<_>>().join(between);
        format!(
            "process main({}) {{ out = x0 |> delay({}) }}\n{}\nmain -> out",
            of(&|i| format!("x{i}: audio"), ", "),
            of(&|i| format!("[0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 1][x{i}] * 1s"), " + "),
            of(&|i| format!("live -> main.x{i}"), "\n"),
        )
    };
    assert!(fugue_compiler::compile_to_module(&src(4)).is_err());
    compiles(&src(7));
}

/// The work is also in how many picks there are, whatever they pick from: each is looked at once for every
/// other. A few are worked out, and a sum that is too long is refused; many are held as they play.
#[test]
fn a_time_of_too_many_picks_of_one_item_is_held_as_it_plays() {
    // Eight picks to a binding, since a long sum nests too deep to parse.
    let src = |picks: usize| {
        let rows = (0..picks / 8).map(|r| {
            let sum = (1..=8).map(|k| format!("[35ms][in + {}]", r * 8 + k)).collect::<Vec<_>>().join(" + ");
            format!("    t{r} = {sum}\n")
        });
        let all = (0..picks / 8).map(|r| format!("t{r}")).collect::<Vec<_>>().join(" + ");
        format!("process main(in: audio) {{\n{}    out = in |> delay({all})\n}}\nlive -> main -> out", rows.collect::<String>())
    };
    assert!(fugue_compiler::compile_to_module(&src(40)).is_err(), "1.4 s of 40 picks is worked out, and is too long");
    for picks in [64, 800] {
        compiles(&src(picks));
    }
}

/// A time with no end says what makes it so.
#[test]
fn a_time_divided_by_zero_is_refused_plainly() {
    let fx = |time: &str| format!("process main(in: audio) {{ out = in |> delay({time}) }}\nlive -> main -> out");
    for time in ["1s / [0, 1][in]", "1s / 0", "0s / 0", "1s / [1, 2, 0][in] - 5s"] {
        let says = "`delay`'s `time` is divided by 0 here, or by a list with a 0 in it, so it has no end, and its buffer holds at most 1.365s: divide by what is never 0";
        refused(&fx(time), says, time);
        assert_eq!(errors(&fx(time)).len(), 1);
    }
    for time in ["-1s / [0, 1][in]", "min(1s / [0, 1][in], 1s)", "0s / [0, 1][in]"] {
        compiles(&fx(time));
    }
}

/// A time for `delay`, and what it is worth by hand: `a` and `c` pick by one input, `b` by another.
#[derive(Debug, Clone)]
enum T {
    Is(f64),
    A,
    B,
    C,
    Knob,
    Two(&'static str, Box<T>, Box<T>),
    Lerp(Box<T>, Box<T>, Box<T>),
}

const A: [f64; 3] = [0.0, 1.5, 0.5];
const B: [f64; 2] = [0.25, 1.0];
const C: [f64; 3] = [1.0, 0.0, 0.75];

impl T {
    /// One of the trees at most `deep` deep, by the numbers that `below` draws.
    fn any(deep: usize, below: &mut dyn FnMut(usize) -> usize) -> T {
        let arm = |below: &mut dyn FnMut(usize) -> usize| Box::new(T::any(deep - 1, below));
        match below(if deep == 0 { 9 } else { 18 }) {
            n @ 0..3 => T::Is([0.5, 1.0, 2.0][n]),
            3 | 4 => T::A,
            5 | 6 => T::B,
            7 => T::C,
            8 => T::Knob,
            n @ 9..16 => T::Two(["+", "-", "*", "/", "+", "-", "*"][n - 9], arm(below), arm(below)),
            _ => T::Lerp(arm(below), arm(below), arm(below)),
        }
    }
    fn text(&self) -> String {
        match self {
            T::Is(v) => format!("{v:?}"),
            T::A => "a".into(),
            T::B => "b".into(),
            T::C => "c".into(),
            T::Knob => "k".into(),
            T::Two(op, l, r) => format!("({} {op} {})", l.text(), r.text()),
            T::Lerp(a, b, t) => format!("lerp({}, {}, {})", a.text(), b.text(), t.text()),
        }
    }
    fn at(&self, x: usize, y: usize, k: f64) -> f64 {
        let v = |t: &T| t.at(x, y, k);
        match self {
            T::Is(v) => *v,
            T::A => A[x % 3],
            T::B => B[y % 2],
            T::C => C[(x + 1) % 3],
            T::Knob => k,
            T::Two("+", l, r) => v(l) + v(r),
            T::Two("-", l, r) => v(l) - v(r),
            T::Two("*", l, r) => v(l) * v(r),
            T::Two(_, l, r) => v(l) / v(r),
            T::Lerp(a, b, t) => {
                // As the language has it, where what is not a number gives way.
                let u = 1f64.min(v(t).max(0.0));
                v(a) * (1.0 - u) + v(b) * u
            }
        }
    }
}

/// Random times over two inputs, three lists and a knob, against every item and the knob's
/// ends: none is refused that never gets too long, and of those with no knob and no two
/// indexes that move together none that does gets by.
#[test]
fn a_time_is_refused_when_some_item_makes_it_too_long() {
    let mut seed = 5u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 20) as usize % n
    };
    let holds = 65534.0 / 48_000.0;
    let (mut over, mut within, mut missed) = (0, 0, 0);
    for _ in 0..6000 {
        let t = T::any(1 + below(3), &mut below);
        let all: Vec<f64> = (0..12).map(|n| t.at(n % 3, n / 3 % 2, (n / 6) as f64)).collect();
        // Rounding decides these.
        if all.iter().any(|v| (v - holds).abs() < 1e-4 || (v.is_finite() && v.abs() > 1e6)) {
            continue;
        }
        let text = t.text();
        let src = format!(
            "process main(x: audio, y: audio) {{ k = param.lin(0, 1) 0.5\n a = [0.0, 1.5, 0.5][x]\n b = [0.25, 1.0][y]\n c = [1.0, 0.0, 0.75][x + 1]\n \
             out = x |> delay({text} * 1s) }}\nlive -> main.x\nlive -> main.y\nmain -> out"
        );
        let refused = match fugue_compiler::compile_to_module(&src) {
            Ok(_) => false,
            Err(e) => {
                assert!(e.iter().all(|e| e.message.contains("buffer holds")), "{text}: {e:?}");
                true
            }
        };
        let too_long = all.iter().any(|v| *v > holds) || all.iter().all(|v| v.is_nan());
        assert!(too_long || !refused, "{text} is never too long: {all:?}");
        let sure = !text.contains('k') && !(text.contains('a') && text.contains('c'));
        assert!(refused || !too_long || !sure, "{text} gets too long: {all:?}");
        over += usize::from(too_long && sure);
        within += usize::from(!too_long);
        missed += usize::from(too_long && !refused);
    }
    assert!(over > 500 && within > 500 && missed > 50, "{over} {within} {missed}");
}

/// `bar` is a time, in a body and in the score, and stays one through
/// arithmetic; one over it is a rate. `smooth`, `min`, `max`, `clamp` and `mix`
/// hand on the unit of what they are given, and take it all in one unit.
#[test]
fn a_bar_is_a_time_and_a_unit_passes_through() {
    let k = "process k(note, gate) { g = param.lin(0, 9) 0.5\n out = saw(note) * ar(1ms, 100ms, gate) * g }\n\"c3\" -> k\nk -> out\n";
    for body in [
        "in |> delay(bar / 8)", "in |> delay_fb(bar * 3/16, 0.4)", "in * sine(1 / bar)", "in * phasor(4 / bar)",
        "in |> delay(bar / 8 + 2ms)", "in |> delay(1 / 4Hz)", "in * (1kHz * 2ms)",
        "in |> delay(min(bar, 1s))", "in |> delay(bar / 8 |> smooth(20ms))", "in |> delay(clamp(bar / 4, 1ms, 1s))",
        "in |> lpf(lerp(200Hz, 2kHz, 0.5), 0.7)", "in |> peak(1kHz, max(-6dB, -12dB), 1.0)",
    ] {
        compiles(&format!("process main(in: audio) {{ out = {body} }}\nlive -> main -> out"));
    }
    compiles("process k(note, gate) { out = saw(note |> smooth(80ms)) * ar(1ms, 100ms, gate) }\n\"c3\" -> k\nk -> out");
    for route in ["bar -> k.g", "bar * 0.5 -> k.g", "sine(1 / bar) -> k.g", "x = 2 / bar\nsine(x) -> k.g"] {
        compiles(&format!("{k}{route}"));
    }
    for (body, says, at) in [
        ("in * sine(bar)", "`sine`'s `freq`: expected Quantity<Hz>, found Quantity<s>", "bar"),
        ("in |> delay(1 / bar)", "`delay`'s `time`: expected Quantity<s>, found Quantity<Hz>", "1 / bar"),
        ("in |> delay(min(bar, 2))", "`min`'s `b`: expected Quantity<s>, found Real", "2"),
        ("in * smooth(bar, 2)", "`smooth`'s `time`: expected Quantity<s>", "2"),
        ("in * max(in, -6dB)", "`-6dB` is a level, not a gain", "-6dB"),
        ("sum(par(bar, 4, in * bar))", "`par(i, N, body)` takes a plain name for `i`", "par"),
    ] {
        refused(&format!("process main(in: audio) {{ out = {body} }}\nlive -> main -> out"), says, at);
    }
}

/// `-6dB` is the number −6, so as a factor it flips the wave and makes it six
/// times louder. Where a gain is read, a value in dB is refused with the gain
/// it stands for; where a stage or a knob is in dB, arithmetic on one is fine.
#[test]
fn a_level_in_db_is_not_a_gain() {
    let level = |what: &str, gain: &str| format!("`{what}` is a level, not a gain: the gain is `{gain}`");
    let half = level("-6dB", "0.501");
    for (src, message, at) in [
        ("process v() { out = saw(220Hz) * -6dB }", &half, "-6dB"),
        ("process v() { out = -6dB * saw(220Hz) }", &half, "-6dB"),
        ("process v() { out = saw(220Hz) * -6dB |> pan(0.2) }", &half, "-6dB"),
        ("process v() { out = (saw(220Hz) * -6dB, saw(221Hz) * -6dB) }", &half, "-6dB"),
        ("process v() { a = saw(220Hz)\n out = a + a * -6dB }", &half, "-6dB"),
        ("process v() { feedback y = saw(220Hz) + @1(y) * -6dB\n out = y }", &half, "-6dB"),
        ("process v() { feedback y = @1(y) * -6dB\n out = y }", &half, "-6dB"),
        ("process v() { out = saw(220Hz) |> delay_fb(1ms, -6dB) }", &half, "-6dB"),
        ("H = hadamard(2)\nprocess v() { out = (saw(220Hz) * -6dB) |> fan(2) |> mix(H) }", &half, "-6dB"),
        ("process v() { out = saw(220Hz) * (env_follow(saw(3Hz), 5ms) > -20dB) }", &level("-20dB", "0.100"), "-20dB"),
        ("process v() { out = saw(220Hz) / 12dB }", &level("12dB", "3.98"), "12dB"),
        (
            "process v() { g = param.lin(-60dB, 0dB) -6dB\n out = saw(220Hz) * g }",
            &level("g", "pow(10, g / 20dB)"),
            "g",
        ),
        // The score holds a knob to the same rule.
        ("process v() { g = param.lin(-9, 9) 0\n out = saw(220Hz) * g }\n-6dB -> v.g", &half, "-6dB"),
        ("process v() { g = param.lin(-9, 9) 0\n out = saw(220Hz) * g }\nsine(1Hz) * -6dB -> v.g", &half, "-6dB"),
    ] {
        let hits: Vec<_> = errors(src).into_iter().filter(|e| e.message.contains(message.as_str())).collect();
        let [hit] = &hits[..] else { panic!("{src}: {:?}", errors(src).iter().map(|e| &e.message).collect::<Vec<_>>()) };
        // The last one written is the one that stands as a gain.
        assert_eq!((&src[hit.span.clone()], errors(src).len()), (at, 1), "{src}");
    }
    let knob = "process v() { g = param.lin(-24dB, 6dB) 0dB\n out = saw(220Hz) |> peak(1kHz, g, 1.0) }\nv -> out\n";
    for src in [
        "process v() { out = saw(220Hz) * pow(10, -6dB / 20dB) }\nv -> out",
        "process v() { g = param.lin(-60dB, 0dB) -6dB\n out = saw(220Hz) * pow(10, g / 20dB) }\nv -> out",
        "process v() { out = saw(220Hz) |> peak(1kHz, sine(1Hz) * 6dB - 3dB, 1.0) }\nv -> out",
        &format!("{knob}sine(1Hz) * 6dB -> v.g"),
        &format!("{knob}-6dB -> v.g"),
        &format!("{knob}\"-6 3\" -> v.g"),
    ] {
        compiles(src);
    }
}

/// `gate` (a held level) and `trig` (a one-sample impulse) are different
/// types: a stage takes the one it reads, and the other wire is refused at the
/// argument. A computed signal still fits either slot.
#[test]
fn gate_and_trig_are_not_interchangeable() {
    let (held, impulse) = ("reads a held level: pass `gate`, not `trig`", "fires on an impulse: pass `trig`, not `gate`");
    refused("process k(note, trig) { out = saw(note) * ar(2ms, 100ms, trig) }", &format!("`ar` {held}"), "trig");
    refused("process k(gate) { out = karplus(180Hz, 0.9, gate) }", &format!("`karplus` {impulse}"), "gate");
    // An alias is still the wire.
    refused("process k(trig) { t = trig\n out = ar(2ms, 100ms, t) }", &format!("`ar` {held}"), "t");

    let swapped = "process k(note, gate, trig) { out = saw(note) * adsr(1ms, 1ms, 0.5, 1ms, trig, gate) }";
    refused(swapped, &format!("`adsr` {held}"), "trig");
    refused(swapped, &format!("`adsr` {impulse}"), "gate");
    assert_eq!(errors(swapped).len(), 2);

    // The wire is the last argument of every stage a trigger plays, and one in
    // another place is told the order, once.
    for (call, order) in [
        ("karplus(trig, 180Hz, 0.9)", "karplus(freq:Hz, decay, trig)"),
        ("karplus(180Hz, trig, 0.9)", "karplus(freq:Hz, decay, trig)"),
    ] {
        let src = format!("process k(trig) {{ out = {call} }}\nk -> out");
        refused(&src, &format!("`trig` goes last: write `{order}`"), "trig");
        assert_eq!(errors(&src).len(), 1, "{call}");
    }
    refused("process k(note, gate) { out = saw(note) * ar(gate, 2ms, 100ms) }", "`gate` goes last: write `ar(attack:s, release:s, gate)`", "gate");
    for (name, sig) in fugue_compiler::stdlib_sigs::registry() {
        let event = |arg: &str| matches!(arg, "gate" | "trig");
        let after = sig.args.iter().skip_while(|(arg, _)| !event(arg));
        assert!(after.into_iter().all(|(arg, _)| event(arg)), "`{name}`: an event wire is not last");
    }

    // One later is still the wire, and so are two of them in a list; a sum with one is a number.
    refused("process k(trig) { out = ar(2ms, 100ms, @480(trig)) }", &format!("`ar` {held}"), "@480(trig)");
    refused("process k(trig) { out = ar(2ms, 100ms, (trig, trig)) }", &format!("`ar` {held}"), "(trig, trig)");
    compiles("process k(gate, trig) { out = ar(2ms, 100ms, max(trig, @480(trig))) * gate + ar(2ms, 100ms, trig + gate) }\nk -> out");
    compiles("process k(gate, trig) { b = (gate, trig, 0.5)\n out = b[0] + -trig * b[2] }\nk -> out");
    // A number may be a held gate where the strike stands in its own place.
    compiles("process k(x: audio, gate, trig) { out = tape(x, gate, 1s, 0s, 1, trig) }\nlive -> k\nk -> out");
    refused("process k(gate, note) { out = saw(note) * (gate + 2Hz) }\nk -> out", "cannot `+` quantities of different units: Real + Quantity<Hz>", "gate + 2Hz");
    refused("process k(gate, note) { out = saw(max(gate, note)) }\nk -> out", "expected Real, found Quantity<Hz>", "note");

    compiles("process k(note, gate) { out = saw(note) * ar(2ms, 100ms, gate) }\nk -> out");
    compiles("process k(trig) { out = karplus(220Hz, 0.9, trig) }\nk -> out");
    compiles("process k(note, gate, trig) { out = saw(note) * adsr(1ms, 1ms, 0.5, 1ms, gate, trig) }\nk -> out");
    compiles("process k(x: audio) { out = ar(2ms, 100ms, x > 0.5) + karplus(220Hz, 0.9, x > 0.5) }\nlive -> k\nk -> out");
}

// ── a natural wrong guess is told the real form ─────────────────────────

#[test]
fn a_guessed_stage_name_is_told_the_real_one() {
    refused("process main { out = lfo(2Hz) }", "no `lfo`: an LFO is a slow `sine(freq)`", "lfo");
    refused("process main(in: audio) { out = in |> comp(-12dB, 4) }\nlive -> main -> out", "`x * comp_gain(x, thresh, ratio, attack, release)`", "comp");
    // A near miss that is no table entry keeps its spelling hint.
    refused("process main(in: audio) { out = env_folow(in, 10ms) }\nlive -> main -> out", "did you mean `env_follow`?", "env_folow");
    refused("M = hadamard(2)\nprocess main(in: audio) { out = in |> fan(2) |> mx(M) |> sum }\nlive -> main -> out", "`mix`", "mx");
}

/// No entry of the wrong-name table is a stage or a transform (a stage that
/// takes one of these names takes its entry out), each gives its own advice,
/// and every stage call the advice shows is a real one, with all its arguments.
#[test]
fn the_wrong_name_table_is_true() {
    let (stages, shipped) = (fugue_compiler::stdlib_sigs::registry(), fugue_compiler::parser::parse(fugue_compiler::library::FUNCTIONS).unwrap());
    let transform = |n: &str| fugue_pattern::mininotation::TRANSFORMS.iter().any(|t| t.split('(').next() == Some(n));
    for (names, advice) in fugue_compiler::check::WRONG_NAMES {
        for name in *names {
            assert!(!stages.contains_key(*name) && !transform(name) && !fugue_compiler::library::FUNCTION_NAMES.contains(name), "`{name}` is real: remove its entry");
            refused(&format!("process main {{ out = {name}(0.5) }}\nmain -> out"), &format!("no `{name}`: {advice}"), name);
        }
        for (open, _) in advice.match_indices('(').filter(|(i, _)| advice[..*i].ends_with(char::is_alphanumeric)) {
            let stage = advice[..open].rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap();
            let args = advice[open..].split(')').next().unwrap().split(',').count();
            let text = shipped.items.iter().find_map(|i| if let fugue_compiler::surface::TopItem::Function(f) = i { (f.name == stage).then_some(f.args.len()) } else { None });
            assert_eq!(stages.get(stage).map(|s| s.args.len()).or(text), Some(args), "`{stage}` in: {advice}");
        }
    }
}

/// `|>` binds loosest, so an operator after the stage takes the stage first.
/// Without its brackets a stage is still that stage, and what it lacks is named.
#[test]
fn a_bare_stage_that_needs_settings_says_which() {
    let v = |body: &str| format!("process v(in: audio) {{ k = 0.5\n out = {body} }}\nlive -> v -> out");
    refused(&v("in |> lpf"), "`lpf` is missing `fc`, `q`: write `x |> lpf(fc:Hz, q)`", "lpf");
    refused(&v("in |> k"), "pipeline target must be a stage call", "k");
    refused(&v("in * abs"), "`abs` is a stage", "abs");
}

/// A line of a body reads the lines above it, a knob's among them.
#[test]
fn a_knob_is_read_below_its_line() {
    let v = |body: &str| format!("process v(in: audio) {{ {body} }}\nlive -> v -> out");
    refused(
        &v("wet = in * amount\n amount = param.lin(0, 1) 0.5\n out = wet"),
        "`amount` stands below this line, and a line of a body reads only the lines above it",
        "amount",
    );
    refused(&v("out = in * amount\n amount = param.lin(0, 1) 0.5"), "`amount` stands below", "amount");
    // A counter of that name is another thing.
    compiles(&v("wet = sum(par(i, 2, in * i))\n i = param.lin(0, 1) 0.5\n out = wet * i"));
}

#[test]
fn a_pipeline_into_a_product_is_told_to_parenthesise() {
    let voice = |body: &str| format!("process v(note, gate) {{ out = {body} }}\n\"a2\" -> v\nv -> out");
    refused(
        &voice("saw(note) |> lpf(800Hz, 0.5) * ar(1ms, 100ms, gate)"),
        "write `(x |> lpf(…)) * …`",
        "lpf(800Hz, 0.5) * ar(1ms, 100ms, gate)",
    );
    // The operator named is the one next to the stage.
    refused(&voice("saw(note) |> lpf(800Hz, 0.5) * 0.5 + 0.1"), "write `(x |> lpf(…)) * …`", "lpf(800Hz, 0.5) * 0.5 + 0.1");
    // No stage call on the left: parentheses would not help, so none are offered.
    let plain = errors(&voice("saw(note) |> 0.5 * 2.0"));
    assert!(plain.iter().any(|e| e.message == "pipeline target must be a stage call (e.g. `x |> f(...)`)"), "{plain:?}");
}

#[test]
fn a_function_of_a_pattern_is_given_what_it_takes() {
    let v = "process v(note, gate) voices 4 { k = param.lin(0, 1) 0\n out = saw(note) * ar(1ms, 100ms, gate) }\nv -> out\nanswer(p, k) = p |> rev |> octave(k)\n";
    let not_given = "`answer` is missing `k`: write `p |> answer(k)`";
    refused(&format!("{v}\"c3\" |> answer -> v"), not_given, "answer");
    refused(&format!("{v}\"c3\" |> every(4, answer) -> v"), not_given, "answer");
    refused(&format!("{v}\"c3\" |> every(4, answer(1, 2)) -> v"), "`answer` takes 1 argument here, got 2", "answer(1, 2)");
    refused(&format!("{v}\"c3\" |> answer(sine(1Hz)) -> v"), "`answer` is given a pattern, so what else it reads is a pattern or a constant", "sine(1Hz)");
    refused(&format!("{v}\"c3\" |> answer(0.5) -> v"), "expected an integer argument", "0.5");
    // One that makes a signal is no transform, and a pattern is no signal.
    refused(&format!("{v}wob(r) = sine(1Hz) * r\n\"c3\" |> every(4, wob) -> v"), "`wob` makes a signal, and here a pattern is wanted", "wob");
    refused(&format!("{v}loud(p) {{ feedback y = y\n out = p }}\n\"c3\" |> loud -> v"), "a pattern has no last sample to feed back", "feedback y = y");
    refused(&format!("{v}line = \"0 1\"\n0.5 + line -> v.k"), "`line` is a pattern, and no part of a signal", "line");
    // A pattern that is itself, and one that doubles.
    refused(&format!("{v}a = \"c3\" |> n(a)\na -> v"), "`a` refers to itself", "a");
    let doubles: String = (1..60).map(|i| format!("a{i} = a{0} |> n(a{0})\n", i - 1)).collect();
    let src = format!("{v}a0 = \"c3\"\n{doubles}a59 -> v");
    assert!(errors(&src).iter().any(|e| e.message.contains("more than 32768 nodes")), "{:?}", errors(&src));
    // A process there is told what a send carries.
    refused(&format!("{v}v |> rev -> out"), "a send carries at most a gain, a mask and then a pan", "v |> rev");
}

#[test]
fn a_strike_is_one_or_nothing() {
    let hit = "process hit(trig) { out = karplus(220Hz, 0.9, trig) }\nprocess v(note, gate, trig) { level = param.lin(0, 1) 1\n out = saw(note) * adsr(1ms, 9ms, 0.5, 9ms, gate, trig) * level }\nhit -> out\nv -> out\n";
    for number in ["0.5", "2", "-1", "110", "1.01", "nan"] {
        let quote = format!("\"1 0 [1 {number}]\"");
        for route in [format!("{quote} -> hit"), format!("{quote} |> rev |> fast(2) -> hit"), format!("\"c3 e3\" -> v\n{quote} -> v.trig")] {
            refused_when_built(&format!("{hit}{route}"), &format!("`{number}` is not a strike"), number);
        }
        refused_when_built(&format!("{hit}{quote} -> hit"), "How hard each one is goes to `vel`, from 0 to 1: `\"1 0.5\" -> kick.vel`", number);
    }
    // A word or a note name is no strike: a drum has no pitch to give it.
    for word in ["x", "c4", "bb2", "Am7", "hh"] {
        let quote = format!("\"1 ~ [1 {word}(3,8)]\"");
        for route in [format!("{quote} -> hit"), format!("{quote} |> rev |> octave(1) -> hit"), format!("\"c3 e3\" -> v\n{quote} -> v.trig")] {
            refused_when_built(&format!("{hit}{route}"), &format!("`{word}` is not a strike"), word);
        }
        refused_when_built(&format!("{hit}{quote} -> hit"), "Write `1`", word);
    }
    builds(&format!("{hit}\"1 0 1.0 0.0 ~ 1(3,8)\" -> hit\n\"0.5 0 2\" |> scale(\"c:minor\") -> v\n\"0.5 0\" -> v.level"));
    builds(&format!("{}v * \"0.3 0\" -> out", hit.replace("v -> out\n", "")));
}

/// A quote is read whatever else is wrong with the piece, in the words that it gets when
/// nothing else is: an item that no line plays does not hide an `x` sent to the kick.
#[test]
fn a_mistake_in_a_quote_is_told_whatever_else_is_wrong() {
    let piece = "process kick = drums.kick\nprocess keys = synth.keys\nprocess bass = synth.acid_bass\nkick -> out\nkeys -> out\nbass -> out\n";
    let told = |src: &str| -> Vec<(String, usize)> {
        let module = match fugue_compiler::compile_to_module(src) {
            Err(errors) => return errors.into_iter().map(|e| (e.message, e.span.start)).collect(),
            Ok(module) => module,
        };
        match fugue_eval::arrangement::build_arrangement_from_module(&module, 48_000.0) {
            Err(fugue_eval::BuildError::Pattern { message, at: Some(at) }) => vec![(message, at as usize)],
            other => panic!("a quote here is wrong, and: {:?}\n{src}", other.err()),
        }
    };
    let rest = [("kick", "\"1\" -> kick\n"), ("keys", "\"c3\" -> keys\n"), ("bass", "\"c3\" -> bass\n")];
    for (line, wrong) in [
        ("\"x ~ x ~\" -> kick", "x ~ x"),
        ("\"1 0.3\" |> rev |> off(1/8, fast(2)) -> kick", "0.3"),
        ("\"c3 zz9(3,8)\" -> keys", "zz9"),
        ("\"c3 0\" |> octave(1) -> keys", "0\""),
        ("\"c3\" -> bass.note\n\"1 c3\" -> bass.trig", "c3\" -> bass.trig"),
        ("\"c3\" -> bass\n\"0.5 x\" -> bass.accent", "x"),
        ("\"1\" -> kick\nkick * \"1 x\" -> bus", "x"),
        ("\"0 x\" |> scale(\"c:minor\") -> keys", "x\""),
        ("\"<Am7 H7>\" |> voicing -> keys", "H7"),
        ("\"<Am7>\" |> n(\"0 x\") -> keys", "x"),
        ("\"1 [1 1\" -> kick", "[1 1"),
        ("\"1\" |> every(0, rev) -> kick", "0, rev"),
    ] {
        let others: String = rest.iter().filter(|(name, _)| !line.contains(&format!("-> {name}"))).map(|(_, l)| *l).collect();
        let piece = format!("{piece}{others}process bus(in: audio) {{ out = in }}\nbus -> out\nkeys -> bus\n{line}");
        let alone = told(&piece);
        assert_eq!(alone.len(), 1, "{line}: {alone:?}");
        assert!(piece[alone[0].1..].starts_with(wrong), "{line}: at {:?}", &piece[alone[0].1..]);
        for (fault, says) in [
            // Found as the checker runs, as names are read, and as the score is lowered.
            ("process snare = drums.snare", "no pattern plays it"),
            ("process hum { out = saw(3) }", "expected Quantity<Hz>"),
            ("tune = 1\ntune = 2", "bound twice"),
            ("process low = drums.kick { decay = 9s }\n\"1\" -> low", "is outside that"),
            ("\"1\" -> kic", "did you mean `kick`"),
        ] {
            let both = told(&format!("{piece}\n{fault}"));
            assert!(both.contains(&alone[0]), "{line}, beside {fault}: {both:?}");
            assert!(both.iter().any(|(m, _)| m.contains(says)), "{line}, beside {fault}: {both:?}");
            assert_eq!(both.len(), 2, "{line}, beside {fault}: {both:?}");
        }
    }
    // What a quote may hold is not known where the ports are not.
    let ports = errors("process k(nte, trig) { out = karplus(220Hz, 0.9, trig) }\n\"c4\" -> k -> out");
    assert_eq!(ports.len(), 1, "{ports:?}");
}

/// Notes that a transform makes are notes as much as written ones: a process with no
/// `note` would strike at each and drop its pitch.
#[test]
fn notes_go_only_where_there_is_a_note_port() {
    let v = "process hit(trig) { level = param.lin(0, 9000) 1\n out = karplus(220Hz, 0.9, trig) * level }\nprocess thump(gate, duck: audio) { out = sine(50Hz) * ar(1ms, 50ms, gate) * (1 - duck) }\n\
             process tom(note, trig) { out = karplus(note, 0.9, trig) }\nprocess kick = drums.kick\nprocess low = hit\n\
             tom -> thump.duck\nhit -> out\nthump -> out\nkick -> out\nlow -> out\nmelody(p) = p |> rev |> scale(\"c:minor\")\n";
    let rest = |but: &str| if but.contains("-> kick") { "" } else { "\n\"1\" -> kick" };
    let made = [
        ("\"0 2 ~ 4\" |> scale(\"c:minor\")", "scale"),
        ("\"0 2\" |> melody", "scale"),
        ("\"<Am7 Dm7>\" |> voicing", "voicing"),
        ("\"<Am7 Dm7>\" |> n(\"0 ~ 2\")", "n"),
        ("\"<Am7>\" |> n(0) |> fast(4) |> octave(1)", "n"),
        ("\"0 1\" |> scale(\"c:minor\") |> degrade_by(0.2) |> late(1/8) |> swing(4)", "scale"),
        // Some of them are.
        ("\"1 1\" |> every(4, scale(\"c:minor\"))", "scale"),
        ("\"1 1\" |> off(1/8, scale(\"c:minor\"))", "scale"),
        ("\"1 1\" |> chunk(4, scale(\"c:minor\"))", "scale"),
    ];
    for (notes, by) in made {
        for (to, voice, mend) in [
            ("hit", "hit", "add `note` to the ports of `hit` and give its sound that pitch"),
            ("thump", "thump", "add `note` to the ports of `thump` and give its sound that pitch"),
            ("hit.trig", "hit", "add `note` to the ports of `hit` and give its sound that pitch"),
            // A copy has the ports of its original.
            ("low", "low", "add `note` to the ports of `hit` and give its sound that pitch"),
            ("kick", "kick", "play them on a process that has one"),
        ] {
            let line = format!("{notes} -> {to}");
            let src = format!("{v}{line}{}", rest(&line));
            let says = format!("`{voice}` has no `note` input, so it would strike at each note that `{by}` makes and drop its pitch: {mend}, or send it strikes (`\"1 ~ 1 1\" -> {voice}`)");
            assert_eq!(errors(&src).len(), 1, "{line}: {:?}", errors(&src));
            refused(&src, &says, to);
        }
        // With a `note` it is played, and a knob takes a frequency.
        for to in ["tom", "tom.note", "hit.level"] {
            let line = format!("{notes} -> {to}\n\"1\" -> hit");
            builds(&format!("{v}{line}{}", rest(&line)));
        }
    }
    // Strikes through a transform that makes no notes.
    for strikes in ["\"1 0 ~ 1\"", "\"1 1\" |> octave(1)", "\"1 1\" |> every(4, fast(2))"] {
        builds(&format!("{v}{strikes} -> hit\n{strikes} -> kick"));
    }
}

/// `legato` sets how long a note is held. A knob, a mask, a strike and a process with no
/// `gate`, whether or not it takes `note`, hold none, and there it is refused.
#[test]
fn legato_goes_where_there_are_notes() {
    let v = "process hit(trig) { out = karplus(220Hz, 0.9, trig) }\nprocess v(note, gate, trig) { level = param.lin(0, 1) 1\n out = saw(note) * adsr(1ms, 9ms, 0.5, 9ms, gate, trig) * level }\n\
             process thump(gate) { out = sine(50Hz) * ar(1ms, 50ms, gate) }\nprocess fx(in: audio) { out = in }\nprocess pluck(note, trig) { out = karplus(note, 0.9, trig) }\npluck -> out\nhalf(p) = p |> rev |> legato(1/2)\nhit -> fx -> out\nthump -> out\n";
    let why = |place: &str| format!("`legato` shapes notes only: it sets how long each one is held, and {place} holds none");
    for (line, place) in [
        ("\"1 0\" |> P -> v.level", "`v.level`"),
        ("\"c3\" -> v\n\"1 ~\" |> P -> v.trig", "`v.trig`"),
        ("v * (\"1 0\" |> P) -> out", "a mask on `v`"),
        ("v * 0.5 * (\"1 0\" |> P) -> fx.in", "a mask on `v`"),
        ("live * (\"1 0\" |> P) -> fx", "a mask on `live`"),
    ] {
        for (p, at) in [
            ("legato(1/2)", "legato(1/2)"), ("legato(2) |> rev", "legato(2)"), ("every(2, legato(3))", "legato(3)"),
            ("off(1/8, legato(3))", "legato(3)"), ("chunk(4, legato(3)) |> fast(2)", "legato(3)"), ("half", "legato(1/2)"),
        ] {
            refused(&format!("{v}{}", line.replace('P', p)), &why(place), at);
        }
        compiles(&format!("{v}{}", line.replace('P', "rev")));
    }
    for (route, name) in [("\"c3 ~\" |> P -> pluck", "pluck"), ("\"c3 ~\" |> P -> pluck.note", "pluck"), ("\"1 ~\" |> P -> hit", "hit")] {
        let why = why(&format!("`{name}`")) + " without a `gate`: add `gate` to its ports, or drop `legato`";
        for (p, at) in [("legato(1/2)", "legato(1/2)"), ("every(2, legato(3))", "legato(3)"), ("half", "legato(1/2)")] {
            refused(&format!("{v}{}", route.replace('P', p)), &why, at);
        }
        compiles(&format!("{v}{}", route.replace('P', "rev")));
    }
    for route in ["\"c3\" |> half -> v", "\"c3\" |> half -> v.note", "\"1\" |> half -> thump", "\"<Am7>\" |> n(\"0 2\") |> legato(1/2) -> v"] {
        compiles(&format!("{v}{route}"));
    }
}

#[test]
fn a_rest_in_a_melody_is_a_tilde() {
    let v = "process v(note, gate) { cut = param.log(50Hz, 5kHz) 500Hz\n out = saw(note) |> lpf(cut, 0.7) |> gain(gate) }\ngain(x, g) = x * g\nv -> out\n";
    for number in ["0", "0.0", "-110"] {
        for route in ["-> v", "|> octave(1) -> v", "|> off(1/8, rev) -> v.note"] {
            refused_when_built(&format!("{v}\"c3 [e3 {number}]\" {route}"), &format!("`{number}` is not a note"), number);
        }
        refused_when_built(&format!("{v}\"c3 [e3 {number}]\" -> v"), "a rest is written `~`", number);
    }
    builds(&format!("{v}\"c3 ~ 110 [55.5 1]\" -> v"));
    builds(&format!("{v}\"0 -3 2\" |> scale(\"c:minor\") -> v"));
    builds(&format!("{v}\"<Am7 Dm7>\" |> n(\"0 2\") -> v"));
}

#[test]
fn a_euclid_takes_two_whole_numbers_and_a_turn() {
    let k = "process k(note, gate) { out = saw(note) * ar(1ms, 100ms, gate) }\nk -> out\n";
    compiles(&format!("{k}\"a2(3,8) [a2 b2](5, 8)*2? <a2 c3>(1,1) a2(3,8,2) a2(3, 8, -9)\" -> k"));
    for count in ["8,3", "0,8", "3", "<3 5>,8", "3.5,8", "3,65", "-3,8", "3,8,<1 2>", "3,8,1.5", "3,8,1,1"] {
        refused(&format!("{k}\"a2({count})\" -> k"), "`a(3,8)` spreads 3 strikes over 8 steps: it takes two whole numbers, the first from 1 up to the second, and the second at most 64", "(");
    }
    refused(&format!("{k}\"a2(3,8,<0 2>)\" -> k"), "at most 64. A third, any whole number, turns the rhythm that many steps to the left", "(");
    assert!(errors(&format!("{k}\"a2(<3 5>,8)\" -> k"))[0].message.ends_with("at most 64"));
    refused(&format!("{k}\"a2*2(3,8)\" -> k"), "`(k,n)` goes right after its step, before a `*` or a `?`", "(");
    refused(&format!("{k}\"(a2 b2)\" -> k"), "group steps with `[…]`", "(");
}

/// The steps are written out before anything reads them, and a mistake is still said
/// once, where it was written.
#[test]
fn a_euclid_is_read_as_it_was_written() {
    let v = "process v(note, gate) { cut = param.log(40Hz, 8kHz) 800Hz\n out = saw(note) * ar(1ms, 100ms, gate) |> lpf(cut, 0.7) }\nv -> out\n";
    let errs = errors(&format!("{v}\"800(3,8) [20000 900](5,8) 9000\" -> v.cut"));
    assert_eq!(errs.iter().map(|e| e.message.split(' ').next().unwrap()).collect::<Vec<_>>(), ["20000", "9000"]);
    refused(&format!("{v}\"800(3,8) [20000 900](5,8)\" -> v.cut"), "20000 is outside `cut`'s range", "20000");
    refused_when_built(&format!("{v}\"c3(3,8) [e3 hh](2,3)\" -> v"), "hh", "hh](2,3)");
    // What a few characters can stand for has an end.
    refused(&format!("{v}\"[[c3(64,64)](64,64)](64,64)\" -> v"), "written out this quote is longer than 16384 characters", "(");
    let layers = " |> off(1/8, rev)".repeat(3);
    refused(&format!("{v}\"[c3(64,64)](64,64)\"{layers} -> v"), "`off` makes this pattern longer than 16384 parts", "off(1/8, rev)");
}

/// Two sends into one place would add up, and nothing on either line says so.
#[test]
fn a_process_has_one_send_into_each_place() {
    let v = "process v { out = 0.5 }\nprocess fx(in: audio, key: audio) { out = in * key }\n";
    refused(&format!("{v}v * \"1 0\" -> out\nv * \"0 1\" -> out"), "`v` already has a send to `out`, and a second would add to it", "v * \"0 1\"");
    refused(&format!("{v}v |> pan(0.3) -> out\nv |> pan(-0.3) -> out"), "already has a send to `out`", "v |> pan(-0.3)");
    // The port by its name and without, and the end of a chain written twice.
    refused(&format!("{v}v -> fx.key\nv -> fx -> out\nv * 0.5 -> fx.in"), "`v` already has a send to `fx.in`", "v * 0.5");
    refused(&format!("{v}live -> fx\nlive * 0.5 -> fx\nv -> fx.key"), "`live` already has a send to `fx.in`", "live * 0.5");
    refused(&format!("{v}process w {{ out = 0.5 }}\nv -> fx.key\nv -> fx -> out\nw -> fx -> out"), "`fx` already has a send to `out`", "fx");
    compiles(&format!("{v}process w {{ out = 0.5 }}\nv * \"1 0\" -> out\nw * \"0 1\" -> out\nv -> fx\nw -> fx\nv * 0.5 -> fx.key\nlive -> fx\nfx -> out"));
}

#[test]
fn nothing_routes_into_the_gate_port() {
    let v = "process v(note, gate) { out = saw(note) * ar(5ms, 100ms, gate) }\n\"c3 ~\" -> v\nv -> out\n";
    refused(&format!("{v}\"0 1\" -> v.gate"), "`gate` follows the notes", "v.gate");
    refused(&format!("{v}0.5 + square(1kHz) * 0.5 -> v.gate"), "`gate` follows the notes", "v.gate");
    compiles(v);
}

/// A line that uses a library item: what is wrong with it is said in terms of
/// that line, never of the item's body, which the reader is not looking at.
#[test]
fn a_library_line_is_refused_where_it_is_wrong() {
    let play = "\n\"1\" -> k";
    for (line, needle, at) in [
        ("process k = drums.kik", "no `drums.kik` in the library; did you mean `drums.kick`?", "drums.kik"),
        ("process k = kick", "did you mean `drums.kick`?", "kick"),
        ("process k = fx.kick", "did you mean `drums.kick`?", "fx.kick"),
        ("process k = drums.gong", "`drums` has `drums.kick`, `drums.snare`", "drums.gong"),
        ("process k = fx.reverb", "`fx.room`, `fx.hall`", "fx.reverb"),
        ("process k = pads.warm", "an item is `synth.…`, `drums.…`", "pads.warm"),
        ("process k = drums.kick { decai = 90ms }", "`drums.kick` has no knob `decai`; did you mean `decay`?", "decai = 90ms"),
        ("process k = drums.kick { wobble = 1 }", "its knobs: `freq`, `bend`, `sweep`", "wobble = 1"),
        ("process k = drums.kick { decay = 9s }", "`decay` of `drums.kick` runs from 30ms to 5s, and 9s is outside that", "9s"),
        ("process k = drums.kick { decay = 90 }", "write it with its unit (`decay = 566ms`)", "90"),
        ("process k = drums.kick { drive = 90ms }", "write it as a plain number (`drive = 0.5`)", "90ms"),
        ("process k = drums.kick { drive = sine(1Hz) }", "routed into it (`… -> k.drive`)", "sine(1Hz)"),
        ("process k = drums.clap { claps = 2.5 }", "stands on whole numbers", "2.5"),
        ("process k = drums.kick { drive = 2; drive = 3 }", "`drive` is set twice", "drive = 3"),
        ("process k = drums.kick { drive = 2, decay = 90ms }", "a `;` or a new line goes between two knobs", ","),
        ("process k = drums.kick { drive }", "expected `=` and a value (`drive = …`)", "}"),
        ("process k = drums.kick { 3 }", "these braces hold the knobs you change", "3"),
        ("process k = drums.kick(90ms)", "`drums.kick` is not called here: its knobs go in braces", "("),
        ("process k(trig) = drums.kick", "has the ports of that one", "="),
        ("process = drums.kick", "needs a name of yours", "="),
        ("process k = \"1\"", "takes the name of a library item", "\"1\""),
        ("process k = drums.kick voices 0", "a whole number of voices", "0"),
    ] {
        let src = format!("{line}{play}");
        refused(&src, needle, at);
        assert_eq!(errors(&src).len(), 1, "{line}");
    }
    // Ports that nothing fits.
    let line = |item: &str| format!("process k = {item}");
    let alone = |item: &str, needle: &str| refused(&line(item), needle, &line(item));
    alone("drums.kick", "`k` is `drums.kick`, and no pattern plays it: write `\"1 ~ ~ ~\" -> k`");
    alone("synth.acid_bass", "`\"~\" -> k` to play it from a keyboard alone");
    let unfed = format!("{}\nk -> out", line("rig.texas_blues"));
    refused(&unfed, "nothing is: write `live -> k` for the microphone or guitar, or `process -> k`", &line("rig.texas_blues"));
    refused(&format!("{unfed}{play}"), "plays what is routed into it", &line("rig.texas_blues"));
    refused(&format!("{}\nlive -> k", line("drums.kick")), "no pattern plays it", &line("drums.kick"));
    // The matrices an item brings along are not what is there twice.
    let twice = "process k = fx.hall\nprocess k = fx.space\nlive -> k";
    refused(twice, "process `k` is defined twice", "process k = fx.space");
    assert_eq!(errors(twice).len(), 1);
    compiles("process k = synth.acid_bass\n\"~\" -> k\nk -> out");
    compiles("process k = synth.acid_bass\n\"c2 c3\" -> k.note\n\"1 ~\" -> k.trig\nk -> out");
}

/// `scan` holds a constant `len`, whose buffer is taken when the engine is built.
#[test]
fn the_len_of_a_scan_is_a_constant_time() {
    let v = |call: &str| format!("two = 2s\nloop(x, len) {{ out = scan(x, 1, len, 0s) }}\nprocess v(in: audio, note, gate) {{ k = param.lin(1ms, 4s) 1s\n half = bar / 2\n out = in |> {call} }}\nlive -> v\n\"1\" -> v -> out");
    for (call, needle, at) in [
        ("scan(1, k, 0s)", "the `len` of `scan` is a constant time above 0 (`2s`, `bar / 2`); what may move is `pos`", "k"),
        ("scan(1, bar * k / 1s, 0s)", "is a constant time above 0", "bar * k / 1s"),
        ("scan(1, bar - bar, 0s)", "is a constant time above 0", "bar - bar"),
        ("scan(1, [1s, 2s][sine(1Hz)], 0s)", "is a constant time above 0", "[1s, 2s][sine(1Hz)]"),
        ("scan(1, note, 0s)", "`scan`'s `len`", "note"),
        // Two seconds to the bar at 120 bpm.
        ("scan(1, bar * 3, 0s)", "`scan`'s `len` is 6s here, and its buffer holds at most 4s: write less", "bar * 3"),
        ("scan(1, bar * bar, 0s)", "`scan`'s `len`", "bar * bar"),
        ("scan(1, 1s + sine(1Hz) * 1s, 0s)", "is a constant time above 0", "1s + sine(1Hz) * 1s"),
        ("scan(1, 0s, 0s)", "is a constant time above 0", "0s"),
        ("scan(1, -1s, 0s)", "is a constant time above 0", "-1s"),
        ("scan(1, 4.5s, 0s)", "`scan`'s `len` is 4.5s here, and its buffer holds at most 4s: write less", "4.5s"),
        ("scan(1, two * 3, 0s)", "is 6s here", "two * 3"),
        ("scan(1, 2, 0s)", "`scan`'s `len`", "2"),
        ("scan(1, 2s, 0.5)", "`scan`'s `pos`", "0.5"),
        ("scan(2s, 0s)", "is missing", "scan(2s, 0s)"),
    ] {
        refused(&v(call), needle, at);
        assert_eq!(errors(&v(call)).len(), 1, "{call}: {:?}", errors(&v(call)));
    }
    for call in ["scan(1, 4s, 0s)", "scan(gate, two * 2, k)", "scan(1 - gate, 10ms, bar)", "scan(1, two, [1ms, 2ms]) |> sum",
        "scan(1, bar, 0s)", "scan(1, bar / 2, 0s)", "scan(1, 2 * bar, bar)", "scan(1, half * 3, half)", "scan(1, bar * [0.5, 1], 0s) |> sum", "scan(1, min(bar, two), 0s)", "loop(bar / 4)"] {
        builds(&v(call));
    }
    // A slower piece has a longer bar, and at one that is too long the edit is refused.
    builds(&format!("tempo = 60bpm\n{}", v("scan(1, bar, 0s)")));
    refused(&format!("tempo = 59bpm\n{}", v("scan(1, bar, 0s)")), "is 4.067s here", "bar");
}

/// A line that makes a process from another of the file.
#[test]
fn a_copy_is_refused_where_it_is_wrong() {
    let top = "top = 2kHz\nhalf = 0.5\n\
        process a(gate) { cut = param.log(100Hz, top) 900Hz\n n = param.step(1, 4) 2\n out = saw(110Hz) * gate * n |> lpf(cut, half) }\n";
    let rest = "\n\"1\" -> a\n\"1\" -> b\na -> out\nb -> out";
    for (line, needle, at) in [
        ("process b = c", "no process `c` in this file; did you mean `a`?", "c"),
        ("process b = lead", "no process `lead` in this file, and an item of the library is two words", "lead"),
        ("process b = a { cat = 1 }", "`a` has no knob `cat`; did you mean `cut`?", "cat = 1"),
        ("process b = a { gate = 1 }", "`a` has no knob `gate` (its knobs: `cut`, `n`)", "gate = 1"),
        // The range is written with a name, and holds all the same.
        ("process b = a { cut = 3kHz }", "`cut` of `a` runs from 100Hz to 2kHz, and 3kHz is outside that", "3kHz"),
        ("process b = a { cut = 300 }", "write it with its unit (`cut = 900Hz`)", "300"),
        ("process b = a { cut = half }", "write it with its unit", "half"),
        ("process b = a { n = 1.5 }", "stands on whole numbers", "1.5"),
        ("process b = a { cut = sine(1Hz) }", "set to one number (`cut = 900Hz`); a pattern or a signal is routed into it (`… -> b.cut`)", "sine(1Hz)"),
        ("process b = a(3)", "`a` is not called here: its knobs go in braces", "("),
        ("process b(trig) = a", "has the ports of that one", "="),
        ("process b = b", "`b` is made from `b`, so there is nothing to start from: give one of them a body", "b"),
        ("process b = c\nprocess c = d\nprocess d = b\nprocess e = d", "`b` is made from `c`, `c` is made from `d`, `d` is made from `b`, so there is nothing", "c"),
        // A fault on the way is told of once, where it is.
        ("process b = c { n = 3 }\nprocess c = a { n = 9 }", "`n` of `a` runs from 1 to 4, and 9 is outside that", "9"),
        ("process b = c\nprocess c = lead", "no process `lead`", "lead"),
    ] {
        let src = format!("{top}{line}{rest}");
        refused(&src, needle, at);
        assert_eq!(errors(&src).len(), 1, "{line}: {:?}", errors(&src));
    }
    refused("process kick = kick\n\"1\" -> kick", "nothing to start from: the library's is `drums.kick`", "kick");
    // What is wrong in the body is told of there, and not again for its copies: names,
    // units, the knob's own line, a time that is too long.
    for (body, needle, at) in [
        ("lfo = sine(1Hz)\nprocess a(gate) { out = saw(110Hz) * gate * lfo }", "`lfo` moves", "lfo"),
        ("process a(gate) { out = saw(3) * gate }", "found Real", "3"),
        ("process a(gate) { k = param.lin(0, 1) 2\n out = saw(110Hz) * gate * k }", "the default lies outside its range", "k = param.lin(0, 1) 2"),
        ("process a(gate) { x = saw(110Hz) * gate }", "process `a` has no `out", "process a(gate) { x = saw(110Hz) * gate }"),
        ("process a(gate) { out = saw(110Hz) * gate |> delay(3s) }", "holds at most 1.365s", "3s"),
    ] {
        let src = format!("process b = c voices 2\nprocess c = a\n{body}{rest}");
        refused(&src, needle, at);
        assert_eq!(errors(&src).len(), 1, "{body}: {:?}", errors(&src));
    }
    // The original's own name is a stage to it, and so to its copy.
    compiles("process karplus(note, trig) { out = karplus(note, 0.9, trig) }\nprocess b = karplus\n\"c3\" -> b -> out");
}

/// A second instrument written as a plain binding, which names a value and makes none.
#[test]
fn a_binding_does_not_make_a_process() {
    let v = "process v(note, gate) { level = param.lin(0, 1) 0.2\n out = saw(note) * ar(1ms, 100ms, gate) * level }\n\"c3\" -> v\nv -> out\n";
    let says = |from: &str| format!(
        "`bass2 = {from}` makes no process: write `process bass2 = {from}`, with any knobs you change in braces \
         (`process bass2 = {from} {{ knob = value }}`)"
    );
    let play = "\n\"c2\" -> bass2\nbass2 -> out";
    for from in ["v", "synth.keys", "low"] {
        for braces in ["", " {}", " { level = 0.1 }"] {
            for played in [play, ""] {
                let src = format!("process low = v\n{v}bass2 = {from}{braces}{played}");
                refused(&src, &says(from), &format!("bass2 = {from}"));
                assert_eq!(errors(&src).len(), 1, "{:?}", errors(&src));
            }
            // What it says to write.
            compiles(&format!("process low = v\n{v}process bass2 = {from}{braces}{play}"));
        }
    }
    // An item by its last word alone.
    refused(&format!("{v}bass2 = keys{play}"), &says("synth.keys"), "bass2 = keys");
    // A name for a value stays one, and so does a stage's or a line's that an item shares.
    compiles(&format!("{v}keys = 0.3\nloud = keys\nloud -> v.level"));
    refused(&format!("{v}lfo = sine(1Hz)\nlfo -> out"), "`lfo` is a signal, not a process", "lfo");
}

/// An item that is there to be copied needs no part of its own, but its copies do.
#[test]
fn an_original_need_not_be_played() {
    compiles("process low = drums.kick { freq = 45Hz }\nprocess k = low { drive = 3 }\n\"1\" -> k -> out");
    compiles("process a(in: audio) { out = in * 0.5 }\nprocess b = a\nlive -> b -> out");
    let src = "process low = drums.kick { freq = 45Hz }\nprocess k = low { drive = 3 }";
    refused(src, "`k` is `drums.kick`, and no pattern plays it", "process k = low { drive = 3 }");
    assert_eq!(errors(src).len(), 1);
}

/// An item's own name in the score, or called in a body as `kick(…)`:
/// one error, with the line to write.
#[test]
fn a_library_item_has_a_line_of_its_own() {
    let line = "give it a line of its own, `process kick = drums.kick`, and route into that (`\"1 ~ ~ ~\" -> kick -> out`)";
    for (src, at) in [
        ("\"1 ~\" -> drums.kick -> out", "drums.kick"),
        ("process a(in: audio) { out = in }\ndrums.kick * 0.5 -> a", "drums.kick"),
        ("process k(trig) { out = kick(48Hz, 105Hz, 160ms, 2.4, trig) * 0.5 }", "kick"),
        ("process kick(trig) { out = kick(48Hz, 105Hz, 160ms, 2.4, trig) }\n\"1\" -> kick", "kick"),
        ("process k(trig) { out = drums.kick(trig) }", "drums.kick"),
    ] {
        assert_eq!(errors(src).len(), 1, "{src}");
        let e = &errors(src)[0];
        assert!(e.message.contains(line) && e.message.contains("`body`, `decay`"), "{}", e.message);
        assert_eq!(&src[e.span.clone()], at);
    }
    refused("process b(note, gate, trig) { out = acid_bass(note, 420Hz, 0.8, 3, 90ms, 0, gate, trig) }", "`process acid_bass = synth.acid_bass`", "acid_bass");
    refused("live -> rig.texas_blues -> out", "`live -> texas_blues -> out`", "rig.texas_blues");
    // A process of that name is the file's own.
    refused("process drums(trig) { out = karplus(220Hz, 0.9, trig) }\n\"1 ~\" -> drums.kick", "process `drums` has no param `kick`", "drums.kick");
}

/// A factor or a time of a transform is a whole number or a ratio. One written otherwise
/// is told so, with the ratio that it is where that is a plain one.
#[test]
fn a_decimal_for_a_ratio_is_told_the_ratio() {
    let v = "process v(note, gate) { out = saw(note) * ar(1ms, 100ms, gate) }\nv -> out\n";
    let counts = |name: &str| match name {
        "late" | "early" | "off" => format!("`{name}` counts in bars, as a whole number or a ratio of two"),
        _ => format!("`{name}` takes a whole number or a ratio of two"),
    };
    for (call, at, says) in [
        ("late(0.125)", "0.125", ", not a decimal: write `late(1/8)`"),
        ("early(-0.25)", "-0.25", ", not a decimal: write `early(-1/4)`"),
        ("off(0.0625, rev)", "0.0625", ", not a decimal: write `off(1/16, …)`"),
        ("swing_by(0.2, 4)", "0.2", ", not a decimal: write `swing_by(1/5, …)`"),
        ("fast(1.5)", "1.5", ", not a decimal: write `fast(3/2)`"),
        ("slow(0.75)", "0.75", ", not a decimal: write `slow(3/4)`"),
        ("legato(0.95)", "0.95", ", not a decimal: write `legato(19/20)`"),
        ("every(4, late(0.375))", "0.375", ", not a decimal: write `late(3/8)`"),
        // A sum, or a side of the ratio, that is no whole number.
        ("late(1/4 + 1/8)", "1/4 + 1/8", ", not a decimal: write `late(3/8)`"),
        ("late(0.5/4)", "0.5/4", ", not a decimal: write `late(1/8)`"),
        ("slow(3/1.5)", "3/1.5", ", not a decimal: write `slow(2)`"),
        // No plain ratio.
        ("late(0.1234)", "0.1234", ", not a decimal: write a ratio such as `late(1/8)`"),
        ("swing_by(0.1667, 4)", "0.1667", ", not a decimal: write a ratio such as `swing_by(1/6, …)`"),
        ("late(125ms)", "125ms", ", with no unit: write a ratio such as `late(1/8)`"),
        ("off(60ms, rev)", "60ms", ", with no unit: write a ratio such as `off(1/8, …)`"),
        ("slow(2s)", "2s", ", with no unit: write a ratio such as `slow(3/2)`"),
        ("late(bar / 8)", "bar / 8", ": write a ratio such as `late(1/8)`"),
    ] {
        let src = format!("{v}\"c3 e3\" |> {call} -> v");
        let name = call.rsplit("4, ").next().and_then(|c| c.split('(').next()).unwrap_or_default();
        refused(&src, &format!("{}{says}", counts(if call.starts_with("swing_by") { "swing_by" } else { name })), at);
        assert_eq!(errors(&src).len(), 1, "{call}");
    }
    // What is told is a form that compiles, and so are other ratios and whole numbers.
    for call in ["late(1/8)", "early(-1/4)", "off(1/16, rev)", "swing_by(1/6, 4)", "fast(3/2)", "slow(2)", "legato(19/20)", "late(-1)", "late(4/2)"] {
        compiles(&format!("{v}\"c3 e3\" |> {call} -> v"));
    }
    refused(&format!("{v}\"c3\" |> fast(-0.5) -> v"), "fast's factor must be above zero", "-0.5");
    refused(&format!("{v}\"c3\" |> late(1/0) -> v"), "a ratio cannot be over zero", "1/0");
    // A count of slots, cycles or octaves is a whole number, and no ratio is offered.
    refused(&format!("{v}\"c3\" |> every(2.5, rev) -> v"), "expected an integer argument", "2.5");
}

/// A call one argument short has one fault, however the rest shift.
#[test]
fn a_left_out_argument_is_the_only_fault() {
    let short = errors("process main(note, trig) { out = saw(note) |> tape(2s, 0s, 0.5, trig) }");
    assert_eq!(short.len(), 1, "{short:?}");
    // Two short, or one short and one wrong, is not a gap: each misfit is still said.
    assert!(errors("process main(note, trig) { out = saw(note) |> tape(2s, 0s, trig) }").len() > 1);
    assert!(errors("process main(note, trig) { out = saw(note) |> tape(2s, 0s, 1Hz, trig) }").len() > 1);
}

/// `voicing` and `n` read chord names, which only the quote holds.
#[test]
fn a_transform_ahead_of_voicing_is_refused() {
    let pad = "process pad(note, gate) voices 4 { out = saw(note) * ar(1ms, 1s, gate) }\npad -> out\n";
    refused(&format!("{pad}\"<Am7 Dm7>\" |> slow(2) |> voicing -> pad"), "`voicing` reads chord names, so it goes straight after the quote", "voicing");
    refused(&format!("{pad}\"<Am7 Dm7>\" |> rev |> n(\"0 2\") -> pad"), "`\"<Am7 Dm7>\" |> n(\"0 2\") |> slow(2)`", "n(\"0 2\")");
    compiles(&format!("{pad}\"<Am7 Dm7>\" |> voicing |> slow(2) -> pad"));
    compiles(&format!("{pad}\"<Am7 Dm7>\" |> n(\"0 2\") |> rev -> pad"));
}

/// A voice with no strike wire is a drone: the refusal says how its pitch moves.
#[test]
fn a_bare_drive_into_a_drone_names_the_note_route() {
    let drone = "process drone(note) { out = saw(note) }\ndrone -> out\n";
    refused(&format!("{drone}\"<d2 g2>\" -> drone"), "`\"…\" -> drone.note` moves its pitch, or add `gate` to its ports", "drone");
    compiles(&format!("{drone}\"<d2 g2>\" -> drone.note"));
    refused("process hum { out = sine(50Hz) }\n\"1 0\" -> hum", "no note strikes it: add `gate` to its ports", "hum");
}

// ── names ───────────────────────────────────────────────────────────────

/// A body reads the file's constants. What moves would be a copy in each body,
/// and the copies could fall out of step after an edit, so it is sent.
#[test]
fn a_moving_signal_of_the_file_is_not_read_in_a_body() {
    let v = "lfo = sine(1Hz)\nprocess v { out = saw(110Hz) * lfo }\nv -> out";
    refused(v, "`lfo` moves, so a body cannot read it: give the body a knob and send it there (`depth = param.lin(-1, 1) 0`, then `lfo -> v.depth`)", "lfo");
    // Under another name, or in a sum, it moves all the same.
    refused("lfo = sine(1Hz)\nwob = lfo * 0.5 + 0.5\nprocess v { out = saw(110Hz) * wob }\nv -> out", "`wob` moves", "wob");
    refused("line = \"1 0\"\nprocess v { out = saw(110Hz) * line }\nv -> out", "`line` is a pattern, which the score plays: give the body a knob and send it there", "line");
    // A name that nothing reads is allowed.
    compiles("lfo = sine(1Hz)\nspare = 3\nprocess v { out = saw(110Hz) }\nv -> out");
    // A library item is a piece of its own: the file's names are not in it.
    compiles("level = 0.1\ntail = 0.2\nx = 5\nprocess h = fx.hall\nlive -> h -> out");
}

/// Names that go round in a circle, or double at every step, end in an error.
#[test]
fn names_that_never_end_are_refused() {
    refused("a = b * 2\nb = a * 2\nprocess v { out = saw(110Hz) * a }\nv -> out", "refers to itself", "a");
    let doubles: String = (1..60).map(|i| format!("s{i} = s{0} + s{0}\n", i - 1)).collect();
    let src = format!("s0 = 0.1\n{doubles}process v {{ out = saw(110Hz) * s59 }}\nv -> out");
    assert!(errors(&src).iter().any(|e| e.message.contains("more than 32768 nodes")), "{:?}", errors(&src));
}

/// A matrix has as many rows and columns as a list of signals has lanes, at most.
#[test]
fn a_written_matrix_has_a_size_limit() {
    let row = |n: usize| format!("[{}]", vec!["0.01"; n].join(", "));
    let matrix = |rows: usize, columns: usize| format!("[{}]", vec![row(columns); rows].join(", "));
    let named = |m: &str| format!("W = {m}\nprocess v(in: audio) {{ out = sum(in |> mix(W)) }}\nlive -> v -> out");
    let in_place = |m: &str| format!("process v(in: audio) {{ out = sum(in |> mix({m})) }}\nlive -> v -> out");
    for src in [&named as &dyn Fn(&str) -> String, &in_place] {
        compiles(&src(&matrix(64, 1)));
        let tall = matrix(65, 1);
        refused(&src(&tall), "a matrix has at most 64 rows, and this has 65", &tall);
        refused(&src(&matrix(2, 65)), "a matrix has at most 64 columns, and this has 65", &row(65));
    }
    compiles(&format!("W = {}\nprocess v(in: audio) {{ out = in |> fan(64) |> mix(W) }}\nlive -> v -> out", matrix(1, 64)));
}

/// A whole number where one must stand is told from one that is not.
#[test]
fn a_constant_place_takes_a_constant() {
    let v = |body: &str| format!("process v(in: audio) {{ k = param.lin(1, 4) 2\n {body} }}\nlive -> v -> out");
    refused(&v("out = in |> fan(k)"), "N must be a whole constant from 1 to 64", "k");
    refused(&v("out = sum(par(i, k, in))"), "`par(i, N, body)` takes", "par");
    refused(&v("out = in * [1, k]"), "elements must be", "k");
    refused("W = [[1, 0], [0, w]]\nw = sine(1Hz)\nprocess v { out = saw(110Hz) }\nv -> out", "must be numbers", "sine(1Hz)");
}

// ── functions ───────────────────────────────────────────────────────────

/// A process that plays `x |> f(…)`, with `defs` above it.
fn with(defs: &str, call: &str) -> String {
    format!("{defs}\nprocess v(in: audio) {{ k = param.lin(0, 1) 0.5\n out = {call} }}\nlive -> v -> out")
}

#[test]
fn a_function_has_a_name_of_its_own() {
    for (def, name) in [
        ("lpf(x, k) = x * k", "lpf"),
        ("lerp(a, b, t) = a + b * t", "lerp"),
        ("sum(x) = x", "sum"),
        ("hadamard(n) = n", "hadamard"),
        ("rev(x) = x", "rev"),
    ] {
        let src = with(def, "in");
        refused(&src, &format!("`{name}` ships with fugue, and a name means one thing in every file"), def.split(" =").next().unwrap());
    }
    for name in fugue_compiler::library::FUNCTION_NAMES {
        let head = format!("{name}(x)");
        refused(&with(&format!("{head} = x"), "in"), &format!("`{name}` ships with fugue"), &head);
        // It is free for a value, as a stage's name is.
        compiles(&with(&format!("{name} = 0.5"), &format!("in * {name}")));
    }
    for name in ["bar", "sr", "live"] {
        let head = format!("{name}(x)");
        refused(&with(&format!("{head} = x"), "in"), &format!("`{name}` is the language's own name"), &head);
    }
    refused(&with("v(x) = x", "in"), "`v` is a process and a function", "v(x)");
    refused(&with("f = 2\nf(x) = x", "in"), "`f` is bound twice at the top level", "f(x)");
    refused(&with("f(x) = x\nf(x, k) = x * k", "in"), "`f` is bound twice at the top level", "f(x, k)");
    // A library item's name is free, and so is a guess at a stage.
    compiles(&with("kick(x) = x * 0.5\nfold(x) = x", "in |> kick() |> fold"));
}

/// A fault in the body of a function that ships is one in how it is called, told once
/// and there: the file it stands in is not the one being looked at.
#[test]
fn a_shipped_function_is_told_of_at_its_call() {
    refused(&with("", "in |> latch"), "`latch` is missing `t`: write `x |> latch(t)`", "latch");
    refused(&with("", "in * round"), "`round` is a function: call it with its arguments (`round(x)`)", "round");
    refused(&with("", "saw(round(440Hz * k))"), "in `round`: `abs`'s `x`: expected Real, found Quantity<Hz>", "round(440Hz * k)");
    refused(&with("", "in * mod(440Hz * k, 12)"), "in `mod`: ", "mod(440Hz * k, 12)");
    refused(&with("", "in |> fan(2) |> up |> down"), "in `up`: ", "up");
    refused(&with("", "in |> lacth(k)"), "did you mean `latch`?", "lacth");
    for src in [with("", "in |> fan(2) |> up |> sum"), with("", "in * round(440Hz * k)")] {
        let errs = errors(&src);
        assert_eq!(errs.len(), 1, "{errs:?}");
    }
}

#[test]
fn a_function_does_not_reach_itself() {
    refused(&with("f(x) = f(x) * 0.5", "in"), "`f` calls itself", "f(x)");
    refused(&with("f(x) = x |> g\ng(x) = h(x)\nh(x) = f(x)", "in |> f"), "`f` calls `g`, `g` calls `h`, `h` calls `f`", "f(x)");
    // Two that go round are one fault, wherever they are called.
    let errs = errors(&with("f(x) = g(x) + g(x)\ng(x) = f(x) + f(x)", "f(in) + g(in)"));
    assert_eq!(errs.len(), 1, "{errs:?}");
}

#[test]
fn a_function_is_given_what_it_takes() {
    let warm = "warm(x, amount) = x * amount";
    refused(&with(warm, "warm(in)"), "`warm` is missing `amount`: write `warm(x, amount)`", "warm(in)");
    refused(&with(warm, "in |> warm"), "`warm` is missing `amount`: write `x |> warm(amount)`", "warm");
    refused(&with(warm, "in |> warm(1, 2)"), "`warm` takes 1 argument here, got 2: write `x |> warm(amount)`", "warm(1, 2)");
    refused(&with(warm, "warm(in, 1, 2)"), "`warm` takes 2 arguments, got 3: write `warm(x, amount)`", "warm(in, 1, 2)");
    refused(&with(warm, "in * warm"), "`warm` is a function: call it with its arguments (`warm(x, amount)`)", "warm");
    let hiss = "hiss() = noise(3)";
    refused(&with(hiss, "in |> hiss()"), "`hiss` takes no input: write `hiss()`", "hiss()");
    refused(&with(hiss, "in |> hiss"), "`hiss` takes no input: write `hiss()`", "hiss");
    refused(&with(hiss, "hiss(1)"), "`hiss` takes 0 arguments, got 1: write `hiss()`", "hiss(1)");
    refused(&with(hiss, "in + hiss"), "`hiss` is a function: call it with its arguments (`hiss()`)", "hiss");
    refused(&with(warm, "in |> wram(1)"), "did you mean `warm`?", "wram");
    // The faults of a body are told of where they stand in it, once.
    let cut = "cut(x, f) = x |> lpf(f, 0.7)";
    let errs = errors(&with(cut, "cut(in, 0.5) + cut(in, 0.5)"));
    assert_eq!(errs.len(), 2, "one for each call: {errs:?}");
    refused(&with("cut(x) = x |> lpf(800, 0.7)", "cut(in) + cut(in)"), "`lpf`'s `fc`: expected Quantity<Hz>", "800");
    assert_eq!(errors(&with("cut(x) = x |> lpf(800, 0.7)", "cut(in) + cut(in)")).len(), 1);
}

#[test]
fn a_function_sees_its_arguments_and_the_constants_of_the_file() {
    refused(&with("f(x) = x * k", "in |> f"), "`k` is not an argument of `f`, which sees its own arguments and lines and the constants of the file: pass it in (`f(x, k)`)", "k");
    refused(&with("f(x) = x * lfo\nlfo = sine(1Hz)", "in |> f"), "`lfo` is not an argument of `f`", "lfo");
    // Whether it is called or not.
    refused(&with("f(x) = x * k", "in"), "`k` is not an argument of `f`", "k");
    refused(&with("f(x) { d = param.lin(0, 1) 0.5\n out = x * d }", "in"), "a function has no knobs of its own: give it an argument (`f(x, d)`)", "d = param.lin(0, 1) 0.5");
    refused(&with("f(x) { y = x }", "in"), "`f` has no `out = …` line", "f(x)");
    refused(&with("f(x) { x = 2\n out = x }", "in"), "`x` is an argument of `f`; a name is bound once", "x = 2");
    refused(&with("f(x) { y = 2\n y = 3\n out = x * y }", "in"), "`y` is bound twice in this body", "y = 3");
    refused(&with("f(x, x) = x", "in"), "`f` has two arguments named `x`", "f(x, x)");
    refused(&with("f(bar) = bar", "in"), "`bar` is the language's own name for the length of one bar", "f(bar)");
    refused(&with("f(2) = 2", "in"), "a function's arguments are plain names", "2");
    refused(&with("f() = x", "in"), "`x` is not an argument of `f`, which sees its own arguments and lines and the constants of the file: pass it in (`f(x)`)", "x");
    refused(&with("room(x) = v(x)", "in"), "`v` is a process in this file", "v");
}

/// Calls in calls are bounded as the rest of a file is.
#[test]
fn a_call_that_grows_without_end_is_refused() {
    let doubles: String = (1..60).map(|i| format!("f{i}(x) = f{0}(x) + f{0}(x)\n", i - 1)).collect();
    let src = with(&format!("f0(x) = x\n{doubles}"), "f59(in)");
    assert!(errors(&src).iter().any(|e| e.message.contains("more than 32768 nodes")), "{:?}", errors(&src));
    let nest: String = (1..400).map(|i| format!("f{i}(x) = f{}(x * 0.9)\n", i - 1)).collect();
    let src = with(&format!("f0(x) = x\n{nest}"), "f399(in)");
    assert!(errors(&src).iter().any(|e| e.message.contains("nests more than 256 deep")), "{:?}", errors(&src));
    // A loop in a loop in a loop is settled once for each width, not over again.
    let loops: String = (1..40).map(|i| format!("f{i}(x) {{ feedback y = f{}(x + y * 0.1)\n out = y }}\n", i - 1)).collect();
    compiles(&with(&format!("f0(x) = x * [1, 2]\n{loops}"), "f39(in)"));
}

/// A loop whose line gives another unit than it is given has none, and says so.
#[test]
fn a_loop_with_no_unit_is_refused() {
    let v = |body: &str| format!("process v {{ {body}\n out = saw(220Hz) }}\nv -> out");
    refused(&v("feedback y = y * 2Hz"), "with `y` as Real, the line is Quantity<Hz>", "y * 2Hz");
    refused(&v("feedback y = 1 / (y + 1ms)"), "cannot `+` quantities of different units: Real + Quantity<s>", "y + 1ms");
    refused(&v("feedback y = y + 1ms + 440Hz"), "cannot `+` quantities of different units: Quantity<s> + Quantity<Hz>", "y + 1ms + 440Hz");
    refused(&v("feedback { a = b * 2Hz; b = a }"), "has none that fits", "b * 2Hz");
    // A level in a loop is a level after it.
    refused(
        "process v { feedback g = g + (-6dB - g) * 0.01\n out = saw(220Hz) * g }\nv -> out",
        "`g` is a level, not a gain: the gain is `pow(10, g / 20dB)`",
        "g + (-6dB - g) * 0.01",
    );
    compiles("process v { feedback g = g + (-6dB - g) * 0.01\n out = saw(220Hz) * pow(10, g / 20dB) }\nv -> out");
    // Through functions, one inside another, each loop with a unit that never settles.
    let deep: String = (1..40).map(|i| format!("f{i}(x) {{ feedback y = f{}(x * x * y * 1Hz + y)\n out = y }}\n", i - 1)).collect();
    assert!(!errors(&format!("f0(x) = x\n{deep}process v {{ out = f39(saw(220Hz)) }}\nv -> out")).is_empty());
}

// ── picking, and lists of constants and of lists ─────────────────────────

/// `body` with a list of signals, a long list of constants and a signal to pick by.
fn picks(body: &str) -> String {
    format!("wave = par(i, 100, i * 0.01)\nprocess v(in: audio) {{ i = in * 9\n xs = (in, in * 0.5)\n {body} }}\nlive -> v -> out")
}

#[test]
fn a_constant_index_is_a_whole_number_inside_the_list() {
    for (list, k, last) in [("xs", "2", 1), ("xs", "-1", 1), ("xs", "0.5", 1), ("xs", "1Hz", 1), ("wave", "100", 99), ("(xs, xs)", "2", 1), ("[1, 2]", "7", 1)] {
        refused(&picks(&format!("out = in * {list}[{k}]")), &format!("is a whole number from 0 to {last}; a signal wraps"), k);
    }
    refused(&picks("out = in * i[1]"), "a constant index into one signal is 0", "1");
    refused(&picks("out = in * wave[in * 220Hz]"), "an index counts items, so it is a plain number, and this is Quantity<Hz>", "in * 220Hz");
    for good in ["xs[0]", "xs[i]", "wave[99]", "wave[i]", "xs[in > 0.5]", "wave[xs]", "i[0]", "hadamard(2)[i]", "(xs, xs)[i]", "[1, 2][i]"] {
        compiles(&picks(&format!("out = in * {good}")));
    }
}

#[test]
fn a_long_list_is_a_table_and_is_only_picked_from() {
    let table = "a list of 100 numbers is a table, which can only be picked from: `xs[i]`";
    for whole in ["in * wave", "sum(wave)", "in |> delay(wave)", "wave"] {
        refused(&picks(&format!("out = {whole}")), table, "wave");
    }
    refused(&picks("out = sum(par(i, 65, in * i))"), "`par` makes at most 64 signals. More, up to 4096, is a table, and this is no constant", "in * i");
    refused(&picks("t = par(i, 65, sine(1Hz * i))\n out = t[in]"), "and this is no constant", "sine(1Hz * i)");
    refused(&picks("out = in * par(i, 4097, i)[in]"), "a whole number from 1 to 64 for `N`, or to 4096 if the copies are constants", "par");
    compiles(&picks("out = in * par(i, 4096, i)[in]"));
    let numbers = |n: usize| vec!["1"; n].join(", ");
    refused(&picks(&format!("out = in * ({}, in)[in]", numbers(64))), "a list of 65: one of signals has at most 64, and one of constants, all in one unit, at most 4096", &format!("({}, in)", numbers(64)));
    refused(&picks(&format!("out = in * [{}, 1Hz][in]", numbers(64))), "all in one unit", &format!("[{}, 1Hz]", numbers(64)));
    refused(&picks(&format!("out = in * [{}][in]", numbers(4097))), "a list of 4097", &format!("[{}]", numbers(4097)));
    compiles(&picks(&format!("out = in * [{}][in]", numbers(65))));
}

#[test]
fn a_list_of_lists_is_only_picked_from_or_added_up() {
    let only = "a list of lists can only be picked from (`xs[i]`) or added up (`sum(xs)`)";
    refused(&picks("v = (xs, xs)\n out = v"), only, "v");
    refused(&picks("v = (xs, xs)\n out = sum(v * 2)"), only, "v");
    refused(&picks("v = (xs, xs)\n out = v[0] |> lpf(2kHz, v)"), only, "v");
    refused(&picks("out = ((xs, xs), (xs, xs))[0]"), only, "(xs, xs)");
    refused(&picks("feedback y = (xs, y)\n out = xs"), only, "(xs, y)");
    refused(&picks("out = (xs, in)[in > 0]"), "all of one width: the first is 2 wide and this one 1 (`fan(x, 2)` widens a mono one)", "in");
    compiles(&picks("v = (xs, xs)\n out = sum(v) + v[1] + v[in]"));
}

/// A table is worked out as the file is compiled, and that has an end.
#[test]
fn a_table_that_takes_too_long_to_work_out_is_refused() {
    let deep = "par(i, 4096, sum(par(j, 64, sum(par(k, 64, sin(i * j * k))))))[in]";
    let told = errors(&picks(&format!("out = in * {deep}")));
    assert!(told[0].message.contains("the tables of this file take more than 2097152 steps to work out"), "{}", told[0].message);
}

/// Past a limit names stand for 0, so what would be said of them is not said.
#[test]
fn the_limit_on_tables_is_told_of_alone() {
    let voice = "process v { out = t[phasor(1Hz)] }\nv -> out";
    for body in ["sum(par(j, 64, sum(par(k, 64, s[0]))))", "sum(par(j, 64, s[1] * j * i + s[0] * j))"] {
        let told = errors(&format!("s = [1, 2]\nt = par(i, 4096, {body})\n{voice}"));
        let told: Vec<&str> = told.iter().map(|e| e.message.as_str()).collect();
        assert!(matches!(told[..], [one] if one.contains("more than 2097152 steps")), "{told:?}");
    }
}

#[test]
fn a_sum_of_constant_lanes_is_a_constant() {
    // Padded, so that what follows is at the same place.
    let table = |item: &str| {
        let src = format!("t = par(i, 100, {item:<60})\nprocess v {{ out = t[phasor(1Hz) * 100] * 0.001 }}\nv -> out");
        fugue_compiler::compile_to_module(&src).map(|m| m.to_bytes()).unwrap_or_else(|e| panic!("{item}: {e:?}"))
    };
    for (written, plain) in [
        ("sum(par(j, 4, i * j) * 2)", "i * 12"),
        ("sum(2 * par(j, 4, i * j) + [1, 2, 3, 4])", "i * 12 + 10"),
        ("sum(abs(par(j, 4, i * j) * -1))", "i * 6"),
        ("sum(par(j, 3, sum(par(k, 2, k + 1) * j)) * i)", "i * 9"),
    ] {
        assert!(table(written) == table(plain), "{written} is not {plain}");
    }
    let no = "and this is no constant";
    for item in ["sum([1, 2] * [1, 2, 3])", "sum(par(j, 4, i * j) * in)", "sum([1, 2] * 2, [3, 4])"] {
        refused(&picks(&format!("t = par(i, 100, {item})\n out = t[in]")), no, item);
    }
}

#[test]
fn two_statements_on_one_line_need_a_semicolon() {
    let needle = "a statement ends with its line";
    let body = |lines: &str| format!("process v() {{\n{lines}\n}}\nv -> out");
    refused(&body("a = 1 b = 2\nout = a * b"), needle, "b = 2");
    refused(&body("a = 1 out = a"), needle, "out = a");
    refused(&body("a = 1 feedback y = y * 0.5 + a\nout = y"), needle, "feedback y = y * 0.5 + a");
    refused(&body("feedback { y = z * 0.5 z = y * 0.5 }\nout = y"), needle, "z = y * 0.5");
    refused("process k = drums.kick { decay = 200ms drive = 3 }\n\"1\" -> k\nk -> out", needle, "drive = 3");
    // The same at the top level.
    refused("a = 1 b = 2\nprocess v() { out = a * b }\nv -> out", needle, "b = 2");
    refused("process v() { out = 0.1 } v -> out", needle, "v -> out");
    refused("tempo = 90bpm process v() { out = 0.1 }\nv -> out", needle, "process v() { out = 0.1 }");

    compiles(&body("a = 1; b = 2; out = a * b"));
    compiles(&body("a = 1\nb = 2\nout = a * b;"));
    compiles("a = 1; b = 2; process v() { out = a * b }; v -> out;");
    compiles("process k = drums.kick { decay = 200ms; drive = 3 }; \"1\" -> k; k -> out");
    // A comment that holds the line's end ends it too.
    compiles(&body("a = 1 /* one\n*/ b = 2 // two\nout = a * b"));
    // A line that goes on from the one above.
    compiles(&body("a = saw(110Hz)\n    |> lpf(1kHz, 0.7)\nb = a\n    + 0.1\n    - 0.1\nout = b"));
}

#[test]
fn a_number_in_bpm_is_only_a_tempo() {
    let needle = "`bpm` is the unit of `tempo` alone";
    let body = |lines: &str| format!("process v() {{\n{lines}\n}}\nv -> out");
    refused(&body("out = saw(110Hz) * 2bpm"), needle, "2bpm");
    refused(&body("out = saw(110bpm)"), needle, "110bpm");
    refused(&body("out = saw(110Hz) * [1bpm, 2bpm][0]"), needle, "1bpm");
    refused(&body("out = @4bpm(saw(110Hz))"), needle, "4bpm");
    refused(&body("k = param.lin(0bpm, 9bpm) 2bpm\nout = saw(110Hz) * k"), needle, "0bpm");
    // In a binding, in a function that nothing calls, among an item's knobs and on a score line.
    refused("speed = 90bpm\nprocess v() { out = 0.1 * speed }\nv -> out", needle, "90bpm");
    refused("f(x) = x * 2bpm\nprocess v() { out = 0.1 }\nv -> out", needle, "2bpm");
    refused("process k = drums.kick { drive = 3bpm }\n\"1\" -> k\nk -> out", needle, "3bpm");
    refused("process v() { out = 0.1 }\nv * 0.5bpm -> out", needle, "0.5bpm");
    refused("process v(trig) { out = trig * 0.1 }\n\"1 1\" |> fast(2bpm) -> v\nv -> out", needle, "2bpm");

    compiles("process v() { out = saw(1 / bar) }\nv -> out\ntempo = 92bpm");
    compiles("tempo = 92.5bpm; process v() { out = 0.1 }; v -> out");
    // On the tempo's own line, its own message.
    refused("tempo = -92bpm", "tempo is a number in bpm, above 0", "-92bpm");
}
