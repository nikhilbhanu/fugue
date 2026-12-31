//! The front end on hostile input: whatever the source, `compile_to_module`
//! returns (a module or diagnostics) without panicking, overflowing the stack
//! or running away, and every diagnostic renders. Each case runs on a thread
//! with a 1 MiB stack, the stack a browser gives the WASM build, which is a
//! release build; an unoptimised build's frames are about three times larger
//! (measured: 255 nested `|>` overflow 1 MiB unoptimised, pass in 3 MiB), so a
//! debug run gets 4 MiB.

use std::time::{Duration, Instant};

/// Compile `src` and render its diagnostics on a small stack; `Ok(())` if it
/// compiled.
fn survive(src: String) -> Result<(), String> {
    std::thread::Builder::new()
        .stack_size(if cfg!(debug_assertions) { 4 << 20 } else { 1 << 20 })
        .spawn(move || match fugue_compiler::compile_to_module(&src) {
            Ok(_) => Ok(()),
            Err(diags) => {
                assert!(!diags.is_empty(), "an error with no diagnostic");
                Err(fugue_compiler::render_diagnostics(&src, &diags))
            }
        })
        .expect("spawn")
        .join()
        .unwrap_or_else(|_| panic!("the front end panicked"))
}

fn rejected(src: String) -> String {
    let started = Instant::now();
    let shown = src.chars().take(60).collect::<String>();
    let out = survive(src).expect_err("must not compile");
    // Against a hang, not for speed: a busy machine is slow too.
    assert!(started.elapsed() < Duration::from_secs(60), "too slow on {shown:?}");
    out
}

fn accepted(src: &str) {
    if let Err(e) = survive(src.to_string()) {
        panic!("must compile:\n{e}");
    }
}

const K: &str = "process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }\nk -> out\n";
const VOICE: &str = "process k(gate) { out = sine(220Hz) * ar(1ms, 100ms, gate) }\n\"1 ~\" -> k\nk -> out\n";

#[test]
fn degenerate_files() {
    // An empty file, or one of only comments, is a patch with nothing in it.
    accepted("");
    accepted("// nothing\n/* still nothing */\n");
    accepted("\u{feff}process main { out = 0.1 }\nmain -> out");
    for src in ["\"unterminated", "process {", "process k(", "(((((", "process main { out = sine(440Hz }", "}}}", ")", "->", "|>"] {
        rejected(src.to_string());
    }
}

#[test]
fn copies_of_copies() {
    let body = "process p0(gate) { out = saw(110Hz) * gate }\n";
    let line = |i: usize, from: usize| format!("process p{i} = p{from}\n");
    let chain = |n: usize| format!("{body}{}", (1..n).map(|i| line(i, i - 1)).collect::<String>());
    accepted(&chain(200));
    assert!(rejected(chain(4_000)).contains("deep"));
    // A ring that a long chain leads to, and one of every line.
    assert!(rejected(format!("{}{}", line(0, 1), chain(4_000).split_off(body.len()))).contains("nothing to start from"));
    let round: String = (0..3_000).map(|i| line(i, (i + 1) % 3_000)).collect();
    rejected(round);
    // Many copies of a long body.
    let long = format!("process p0(gate) {{ out = gate{} }}\n", " + gate * 0.5".repeat(200));
    assert!(rejected(format!("{long}{}", (1..2_000).map(|i| line(i, 0)).collect::<String>())).contains("nodes"));
}

#[test]
fn deep_and_long_sources() {
    let n = 10_000;
    let msg = rejected(format!("process main {{ out = {}1{} }}\nmain -> out", "(".repeat(n), ")".repeat(n)));
    assert!(msg.contains("nests more than"), "{msg}");
    rejected(format!("process main {{ out = {}1 }}\nmain -> out", "-".repeat(n)));
    rejected(format!("process main {{ out = sine({}1Hz{}) }}\nmain -> out", "abs(".repeat(n), ")".repeat(n)));
    rejected(format!("process main {{ out = {}1{} }}\nmain -> out", "[".repeat(n), "]".repeat(n)));
    rejected(format!("process main(in: audio) {{ out = in{} }}\nlive -> main -> out", " |> tanh(1.0)".repeat(n)));
    rejected(format!("process main {{ out = 1{} }}\nmain -> out", " + 1".repeat(100_000)));
    // Each index or call after another nests the tree one deeper.
    for tail in ["[0]", "(0)"] {
        let msg = rejected(format!("process main {{ out = x{} }}\nmain -> out", tail.repeat(300)));
        assert!(msg.contains("nests more than"), "{msg}");
    }
    // Within the bound, deep is fine.
    accepted(&format!("process main {{ out = {}1{} }}\nmain -> out", "(".repeat(100), ")".repeat(100)));
    accepted(&format!("process main(in: audio) {{ out = in{} }}\nlive -> main -> out", " |> tanh(1.0)".repeat(100)));
    // A megabyte name is just an unknown name.
    let long = "x".repeat(1 << 20);
    let msg = rejected(format!("process main {{ out = {long} }}\nmain -> out"));
    assert!(msg.contains("unknown identifier"), "{}", &msg[..200]);
    // Signal bindings that nest inside one another are bounded as a whole.
    let chain: String = (1..40).map(|i| format!("s{i} = s{} {}\n", i - 1, " + 0.001".repeat(20))).collect();
    let msg = rejected(format!("{K}s0 = 0.1\n{chain}process v() {{ c = param.lin(0, 1) 0.5\n out = c }}\ns39 -> v.c\nv -> out"));
    assert!(msg.contains("once its names and calls are written in"), "{msg}");
    // Many voices, many lines.
    let many: String = (0..500).map(|i| format!("process v{i}(gate) {{ out = sine({}Hz) * ar(1ms, 50ms, gate) }}\nv{i} -> out\n", 100 + i)).collect();
    accepted(&many);
}

/// Functions and names for patterns, one inside another: bounded in depth, in what
/// they write, and in time.
#[test]
fn deep_and_long_calls() {
    let v = "process v(note, gate) { out = saw(note) * ar(1ms, 50ms, gate) }\nv -> out\n";
    let play = |call: &str| format!("process p(in: audio) {{ out = {call} }}\nlive -> p -> out\n");
    // Each calls the one before it, plainly, inside brackets, in a loop, and twice.
    let run = |n: usize, one: &dyn Fn(usize) -> String| (1..=n).map(one).collect::<String>();
    let plain = |i: usize| format!("f{i}(x) = f{}(x)\n", i - 1);
    let within = |i: usize| format!("f{i}(x) = abs(abs(abs(abs(abs(f{}(x * 0.9 + 0.1))))))\n", i - 1);
    let round = |i: usize| format!("f{i}(x) {{\n feedback y = f{}(x + y * 0.1)\n out = y\n}}\n", i - 1);
    let twice = |i: usize| format!("f{i}(x) = f{0}(f{0}(x))\n", i - 1);
    for one in [&plain as &dyn Fn(usize) -> String, &within, &round] {
        let msg = rejected(format!("f0(x) = x\n{}{}", run(5000, one), play("f5000(in)")));
        assert!(msg.contains("nests more than 256 deep"), "{}", &msg[..400]);
    }
    accepted(&format!("f0(x) = x\n{}{}", run(50, &plain), play("f50(in)")));
    accepted(&format!("f0(x) = x\n{}{}", run(20, &within), play("f20(in)")));
    rejected(format!("f0(x) = x\n{}{}", run(5000, &twice), play("f5000(in)")));
    rejected(format!("f0(x) = f5000(x)\n{}{}", run(5000, &plain), play("in")));
    // The same of patterns.
    let turn = |i: usize| format!("f{i}(p) = p |> every(2, f{})\n", i - 1);
    let names = |i: usize| format!("a{i} = a{} |> rev\n", i - 1);
    let msg = rejected(format!("{v}f0(p) = p |> rev\n{}\"c3\" |> f5000 -> v", run(5000, &turn)));
    assert!(msg.contains("nests more than 256 deep"), "{}", &msg[..400]);
    rejected(format!("{v}f0(p) = p\n{}\"c3\" |> f5000 -> v", run(5000, &twice)));
    rejected(format!("{v}a0 = \"c3\"\n{}a5000 -> v", run(5000, &names)));
    accepted(&format!("{v}a0 = \"c3\"\n{}a100 -> v", run(100, &names)));
    rejected(format!("{v}a = b\nb = a\na -> v\nb |> rev -> v"));
    rejected(format!("{v}f(p) {{\n a = b\n b = a\n out = a\n}}\n\"c3\" |> f -> v"));
}

/// Lines that multiply are bounded for the file as a whole: lines of one
/// process, processes, and signals in the score.
#[test]
fn many_wide_lines() {
    let mix = |lines: usize| -> String {
        let body: String = (1..=lines).map(|i| format!("x{i} = x{} |> mix(H)\n", i - 1)).collect();
        format!("x0 = in |> fan(64)\n{body}out = sum(x{lines}) * 0.001\n")
    };
    accepted(&format!("H = hadamard(64)\nprocess m(in: audio) {{\n{}}}\nlive -> m -> out", mix(3)));
    let msg = rejected(format!("H = hadamard(64)\nprocess m(in: audio) {{\n{}}}\nlive -> m -> out", mix(400)));
    assert!(msg.contains("more than 32768 nodes") && msg.contains("line 2, col"), "{msg}");
    let each = |i| format!("process m{i}(in: audio) {{\n{}}}\nlive -> m{i} -> out\n", mix(1));
    let msg = rejected(format!("H = hadamard(64)\n{}", (0..50).map(each).collect::<String>()));
    assert!(msg.contains("more than 32768 nodes"), "{msg}");
    let signal = |i| format!("sum(sine({i}.5Hz) |> fan(64) |> mix(H)) * 0.001 -> m.k{i}\n");
    let knobs: String = (0..50).map(|i| format!("k{i} = param.lin(0, 1) 0.5\n")).collect();
    let sum = (0..50).map(|i| format!("k{i}")).collect::<Vec<_>>().join(" + ");
    let msg = rejected(format!("H = hadamard(64)\nprocess m(in: audio) {{\n{knobs}out = in * ({sum})\n}}\nlive -> m -> out\n{}", (0..50).map(signal).collect::<String>()));
    assert!(msg.contains("more than 32768 nodes"), "{msg}");
}

#[test]
fn odd_characters_and_spacing() {
    // CRLF line ends and tabs are whitespace.
    accepted(&VOICE.replace('\n', "\r\n").replace(' ', "\t"));
    // Any UTF-8 is fine in comments and quotes; names are ASCII.
    accepted(&format!("// héllo ✓ 音\n{VOICE}"));
    for src in ["process main { out = é }", "process 音() { out = 0.1 }", "é", "process main { out = 1 }\n✓"] {
        let msg = rejected(src.to_string());
        assert!(msg.contains("unexpected character"), "{msg}");
    }
    // A quote with multi-byte text and a broken structure still points inside it.
    rejected("process k(trig) { out = 0.0 }\n\"é [ ✓\" -> k".to_string());
    for esc in [r#""\x00""#, r#""\u{ff}""#, r#""\"#, r#""\é""#] {
        rejected(format!("process k(trig) {{ out = 0.0 }}\n{esc} -> k\nk -> out"));
    }
    rejected("process main { out = 0.1 } \0\nmain -> out".to_string());
}

#[test]
fn odd_numbers_and_units() {
    for src in [
        "process main { out = 1e999 }",
        "process main { out = 0x10 }",
        "process main { out = 1.2.3 }",
        "process main { out = 5Hz(1) }",
        "process main { out = 440Hz Hz }",
        "process main { out = sine(440bpm) }",
        "process main { out = 1e }",
        "tempo = 1e999bpm",
        "tempo = -90bpm",
        "process main { out = 1Hz + 1s }",
        "process main { out = sine(1Hz * 1Hz) }",
    ] {
        rejected(src.to_string());
    }
    // `--5` is two negations of five.
    accepted("process main { out = --5 * 0.01 }\nmain -> out");
    accepted("process main { out = 1e-999 }\nmain -> out");
}

#[test]
fn every_size_literal_at_its_extremes() {
    for lit in ["0", "-1", "1.5", "1e30", "4294967296", "18446744073709551616"] {
        rejected(format!("process p(note) voices {lit} {{ out = saw(note) }}\np -> out"));
        let at = format!("process main(in: audio) {{ out = @({lit})(in) }}\nlive -> main -> out");
        if lit == "0" { accepted(&at) } else { rejected(at); }
        rejected(format!("process main(in: audio) {{ d = in |> fan({lit})\n out = d[0] }}\nlive -> main -> out"));
        rejected(format!("process main(in: audio) {{ out = sum(par(i, {lit}, in)) }}\nlive -> main -> out"));
        rejected(format!("H = hadamard({lit})\nprocess main(in: audio) {{ out = in }}\nlive -> main -> out"));
        rejected(format!("{K}\"1 1\" |> iter({lit}) -> k"));
        rejected(format!("{K}\"1 1\" |> every({lit}, rev) -> k"));
        rejected(format!("{K}\"1 1\" |> fast({lit}) -> k"));
        rejected(format!("{K}\"1 1\" |> slow(1/{lit}) -> k"));
        rejected(format!("{K}\"1 1\" |> chunk({lit}, rev) -> k"));
    }
}

/// What compiles can be written and read back, however deep its patterns nest. The reader's
/// bound is private to `fugue_module`, so this holds the compiler's own to it from both sides.
#[test]
fn a_pattern_is_no_deeper_than_a_compiled_patch_holds() {
    use fugue_compiler::{ir_graph::{Module, PatternExpr}, limits::PATTERN_NESTING};
    fn nesting(p: &PatternExpr) -> usize {
        1 + p.children().into_iter().map(nesting).max().unwrap_or(0)
    }
    let chain = |step: &str, n: usize| {
        format!("process v(gate) {{ out = noise(1) * ar(1ms, 10ms, gate) }}\n\"1\"{} -> v\nv -> out", step.repeat(n))
    };
    // `iter` is two levels of the tree: 131 of them and the quote are 263.
    for (step, n) in [(" |> iter(1)", 253), (" |> iter(1)", 132), (" |> iter(1) |> rev", 88)] {
        let told = rejected(chain(step, n));
        assert!(told.contains(&format!("nest more than {PATTERN_NESTING} deep")), "{n} of {step}: {told}");
    }
    let deepest = chain(" |> iter(1)", 131);
    let reads = move || {
        let mut module = fugue_compiler::compile_to_module(&deepest).expect("compiles");
        assert_eq!(nesting(&module.patterns[0].expr), PATTERN_NESTING, "this is the deepest that compiles");
        let back = Module::from_bytes(&module.to_bytes()).expect("reads back");
        assert_eq!(back.patterns, module.patterns);
        let child = Box::new(module.patterns[0].expr.clone());
        module.patterns[0].expr = PatternExpr::Rev { child };
        assert!(Module::from_bytes(&module.to_bytes()).is_err(), "the reader goes deeper than the compiler");
    };
    std::thread::Builder::new().stack_size(32 << 20).spawn(reads).expect("spawn").join().expect("reads back");
}
