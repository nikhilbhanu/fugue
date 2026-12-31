//! Two ways to write one sound (`docs/SPEC.md`): each test renders both and
//! compares every sample.

use fugue_eval::arrangement::build_arrangement_from_module;

/// Two seconds of `src`, both sides interleaved.
#[track_caller]
fn render(src: &str) -> Vec<f32> {
    let module = fugue_compiler::compile_to_module(src)
        .unwrap_or_else(|e| panic!("must compile:\n{}\n{src}", fugue_compiler::render_diagnostics(src, &e)));
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("builds");
    let mut out = vec![0.0; 96_000 * engine.output_arity()];
    out.chunks_mut(256 * engine.output_arity()).for_each(|block| engine.step_block(block));
    out
}

/// `a` and `b` give the same samples, and are not silent.
#[track_caller]
fn same(a: &str, b: &str) {
    let (left, right) = (render(a), render(b));
    assert!(left.iter().any(|v| v.abs() > 1e-3), "silent:\n{a}");
    assert_eq!(left.len(), right.len());
    if let Some(i) = left.iter().zip(&right).position(|(a, b)| a.to_bits() != b.to_bits()) {
        panic!("differ at sample {i}: {} and {}\n{a}\n--- and ---\n{b}", left[i], right[i]);
    }
}

/// `body` as the inside of a process that is heard, `x` its sound.
fn piece(top: &str, body: &str) -> String {
    format!("{top}\nprocess v {{\n x = noise(7) * 0.4 + saw(110Hz) * 0.3\n {body}\n}}\nv -> out\n")
}

/// The check can fail: a gain a hair off is another sound.
#[test]
#[should_panic(expected = "differ at sample")]
fn another_number_is_another_sound() {
    same(&piece("", "out = x * 0.5"), &piece("", "out = x * 0.5000001"));
}

#[test]
fn a_top_level_number_is_its_value() {
    same(&piece("half = 0.5", "out = x * half"), &piece("", "out = x * 0.5"));
    for (top, by_name, written) in [
        // A unit, a name for a name, arithmetic, and what is steady as it plays.
        ("root = 55Hz\nup = root * 3", "out = saw(root) + sine(up) * x", "out = saw(55Hz) + sine(55Hz * 3) * x"),
        ("eighth = bar / 8", "out = x |> delay(eighth)", "out = x |> delay(bar / 8)"),
        ("gap = pow(2, 7 / 12)", "out = saw(110Hz * gap)", "out = saw(110Hz * pow(2, 7 / 12))"),
        // Lists, whole and by the item, and with names in them.
        ("times = [7ms, 3ms]", "out = x |> delay(times)", "out = x |> delay([7ms, 3ms])"),
        ("far = 3ms\ntimes = [7ms, far * 2]", "out = x |> delay(times[1])", "out = x |> delay(6ms)"),
        ("ratios = [1, 2.76, 5.4]", "out = sum(par(i, 3, sine(110Hz * ratios[i])))", "out = sum(par(i, 3, sine(110Hz * [1, 2.76, 5.4][i])))"),
        // Where only a constant may stand.
        ("n = 3", "out = sum(par(i, n, sine(110Hz * (i + 1))))", "out = sum(par(i, 3, sine(110Hz * (i + 1))))"),
        ("n = 2", "out = (x |> fan(n)) * [1, 0.5]", "out = (x |> fan(2)) * [1, 0.5]"),
        ("top = 2kHz", "cut = param.log(100Hz, top) 900Hz\n out = x |> lpf(cut, 0.7)", "cut = param.log(100Hz, 2kHz) 900Hz\n out = x |> lpf(cut, 0.7)"),
        // A matrix by its name, by a name for its size, and where it is used.
        ("n = 2\nH = hadamard(n)", "out = (x, saw(70Hz)) |> mix(H)", "out = (x, saw(70Hz)) |> mix(hadamard(2))"),
        ("a = 0.3\nM = [[1, a], [-a, 1]]", "out = (x, saw(70Hz)) |> mix(M)", "out = (x, saw(70Hz)) |> mix([[1, 0.3], [-0.3, 1]])"),
        ("M = [[1, 0.3], [0.2, 1]]", "out = (x, x) * M[1]", "out = (x, x) * [0.2, 1]"),
        // The nearer name wins.
        ("half = 0.1", "half = 0.5\n out = x * half", "out = x * 0.5"),
    ] {
        same(&piece(top, by_name), &piece("", written));
    }
    // In the score: a gain, a pan, and a signal's own numbers.
    let v = "process v { k = param.lin(0, 1) 0.5\n out = saw(110Hz) * k }\n";
    same(&format!("half = 0.5\n{v}v * half -> out"), &format!("{v}v * 0.5 -> out"));
    same(&format!("left = -0.4\n{v}v |> pan(left) -> out"), &format!("{v}v |> pan(-0.4) -> out"));
    same(&format!("rate = 3Hz\n{v}v -> out\n0.5 + sine(rate) * 0.4 -> v.k"), &format!("{v}v -> out\n0.5 + sine(3Hz) * 0.4 -> v.k"));
}

/// The arguments first, once each, then the body under names of its own.
#[test]
fn a_call_is_its_body() {
    for (function, by_name, written) in [
        ("warm(x, amount) = x |> tanh(1 + amount * 4) |> lpf(3kHz, 0.7)", "out = x |> warm(0.3)", "out = x |> tanh(1 + 0.3 * 4) |> lpf(3kHz, 0.7)"),
        // An argument that moves is one signal, however often it is read.
        ("ring(x, k) = x * k + @3(k) * 0.1", "out = ring(x, noise(3))", "k = noise(3)\n out = x * k + @3(k) * 0.1"),
        // Names in the body and in the caller do not meet.
        ("swell(x, k) {\n a = k * 2\n out = x * a\n}", "a = 0.1\n out = swell(x, a) + a", "a = 0.1\n b = a * 2\n out = x * b + a"),
        // Each call has its own memory, and a loop may stand in one.
        (
            "ring(x, t) {\n feedback y = x + (y |> delay(t)) * 0.5\n out = y\n}",
            "out = x |> ring(7ms) |> ring(11ms)",
            "feedback a = x + (a |> delay(7ms)) * 0.5\n feedback b = a + (b |> delay(11ms)) * 0.5\n out = b",
        ),
        // A call in a loop, and a loop in it.
        (
            "lag(x) {\n feedback y = x * 0.1 + y * 0.9\n out = y\n}",
            "feedback z = x + lag(z) * 0.5\n out = z",
            "feedback {\n  let y = z * 0.1 + m * 0.9\n  z = x + y * 0.5\n  m = y\n }\n out = z",
        ),
        // Width comes from the argument, and may come out another.
        ("half(x) = x * 0.5", "out = half((x, saw(70Hz)))", "out = (x, saw(70Hz)) * 0.5"),
        ("spread(x, p) = x |> pan(p)", "out = x |> spread(0.5)", "out = x |> pan(0.5)"),
        (
            "wide(x) {\n feedback y = (x, @5(x)) + y * 0.5\n out = y\n}",
            "z = x * 0.9\n out = wide(z)",
            "z = x * 0.9\n feedback y = (z, @5(z)) + y * 0.5\n out = y",
        ),
        // Where only a constant may stand, a constant argument does.
        (
            "stack(f, n, gains) = sum(par(i, n, sine(f * (i + 1)) * gains[i]))",
            "out = stack(110Hz, 3, [1, 0.5, 0.2]) * x",
            "g = [1, 0.5, 0.2]\n out = sum(par(i, 3, sine(110Hz * (i + 1)) * g[i])) * x",
        ),
        ("two(k) = k * 2", "out = x |> fan(two(1)) |> mix(hadamard(two(1)))", "out = x |> fan(2) |> mix(hadamard(2))"),
        ("turn(k) = [[1, k], [-k, 1]]", "out = (x, x) |> mix(turn(0.3))", "out = (x, x) |> mix([[1, 0.3], [-0.3, 1]])"),
        // A function calls another, defined below it, and reads the file's constants.
        ("twice(x) = once(once(x))\nonce(x) = x * k\nk = 0.7", "out = twice(x)", "out = x * 0.7 * 0.7"),
        // An argument may be called as a function is, one that ships or not.
        ("f(x, g) = x * g\ng(x) = f(x, 0.5) |> comb_ff(3ms, 0.5)", "out = g(x)", "z = x * 0.5\n out = z + 0.5 * delay(z, 3ms)"),
        // With no arguments, a name for something each call has of its own.
        ("wobble() = sine(3Hz)", "out = x * wobble()", "out = x * sine(3Hz)"),
        ("hiss() {\n feedback y = noise(3) * 0.1 + y * 0.9\n out = y\n}", "out = hiss()", "feedback y = noise(3) * 0.1 + y * 0.9\n out = y"),
        ("fade(x) = x * sine(1 / bar) * (1000Hz / sr) * 40", "out = fade(x)", "out = x * sine(1 / bar) * (1000Hz / sr) * 40"),
    ] {
        same(&piece(function, by_name), &piece("", written));
    }
    // In the score.
    let v = "process v { k = param.lin(-1, 1) 0.5\n out = saw(110Hz) * k }\nv -> out\n";
    same(&format!("wob(r, d) = 0.5 + sine(r) * d\n{v}wob(3Hz, 0.4) -> v.k"), &format!("{v}0.5 + sine(3Hz) * 0.4 -> v.k"));
    same(&format!("wob() = 0.5 + sine(3Hz) * 0.4\n{v}wob() -> v.k"), &format!("{v}0.5 + sine(3Hz) * 0.4 -> v.k"));
    same(&format!("line() = \"0 0.3 1\"\n{v}line() -> v.k"), &format!("{v}\"0 0.3 1\" -> v.k"));
    same(&format!("wob(r) = sine(r)\nlfo = wob(3Hz)\n{v}lfo * 0.5 -> v.k"), &format!("{v}sine(3Hz) * 0.5 -> v.k"));
}

/// Two copies of `noise(3)` sound alike, so this counts them: the argument is
/// built once, and each call builds its own.
#[test]
fn an_argument_is_worked_out_once() {
    let count = |body: &str| {
        let src = piece("ring(x, k) = x * k + @3(k) * 0.1\nhiss() = noise_pink(3)", body);
        let module = fugue_compiler::compile_to_module(&src).unwrap_or_else(|e| panic!("{}", fugue_compiler::render_diagnostics(&src, &e)));
        let is_noise = |n: &&fugue_module::Node| matches!(&n.op, fugue_module::Op::Stage { name } if name == "noise_pink");
        module.signal.graph.nodes.iter().filter(is_noise).count()
    };
    assert_eq!(count("out = ring(x, noise_pink(3))"), 1);
    assert_eq!(count("out = ring(x, noise_pink(3)) + ring(x, noise_pink(3))"), 2);
    assert_eq!(count("out = hiss() + hiss()"), 2);
}

/// A stage of one input needs no brackets after `|>`, nor does a function of one.
#[test]
fn a_stage_of_one_input_needs_no_brackets() {
    for (bare, called) in [
        ("out = x |> abs", "out = abs(x)"),
        ("out = x |> dc_block |> abs |> lpf(900Hz, 0.7)", "out = abs(dc_block(x)) |> lpf(900Hz, 0.7)"),
        ("out = (x, x * 0.5) |> sum", "out = sum((x, x * 0.5))"),
        // A knob or a line of the same name is a value, and no stage.
        ("abs = 0.5\n out = x |> abs", "out = abs(x)"),
    ] {
        same(&piece("", bare), &piece("", called));
    }
    same(&piece("fold(x) = x |> abs", "out = x |> fold"), &piece("", "out = abs(x)"));
}

#[test]
fn one_line_is_a_block() {
    let body = "out = x |> dirt(3)";
    same(&piece("dirt(x, k) = tanh(x, k) * 0.5", body), &piece("dirt(x, k) { out = tanh(x, k) * 0.5 }", body));
}

const KEYS: &str = "process v(note, gate) voices 4 { k = param.lin(0, 1) 0.5\n out = saw(note) * ar(2ms, 90ms, gate) * k }\n";

#[test]
fn a_named_quote_is_its_quote() {
    let piece = |top: &str, score: &str| format!("tempo = 240bpm\n{top}\n{KEYS}{score}\n");
    for (top, by_name, written) in [
        ("c = \"<Am7 Dm7>\"", "c |> voicing -> v\nv -> out", "\"<Am7 Dm7>\" |> voicing -> v\nv -> out"),
        ("c = \"c3 e3 g3\"", "c -> v\nv -> out", "\"c3 e3 g3\" -> v\nv -> out"),
        // Below its use, by way of another name, and with a transform in it.
        ("", "c |> octave(1) -> v\nv -> out\nc = d |> rev\nd = \"c3 e3 g3\"", "\"c3 e3 g3\" |> rev |> octave(1) -> v\nv -> out"),
        // To a knob, as a mask, and in a transform's brackets.
        ("c = \"0 0.3 1\"", "\"c3*4\" -> v\nc -> v.k\nv -> out", "\"c3*4\" -> v\n\"0 0.3 1\" -> v.k\nv -> out"),
        ("m = \"1 0\" |> fast(2)", "\"c3\" -> v\nv * m -> out", "\"c3\" -> v\nv * (\"1 0\" |> fast(2)) -> out"),
        ("i = \"0 2 1\"", "\"<Am7 Dm7>\" |> n(i) -> v\nv -> out", "\"<Am7 Dm7>\" |> n(\"0 2 1\") -> v\nv -> out"),
        ("key = \"c:minor\"\nk = 2", "\"0 2 4\" |> scale(key) |> octave(k - 3) -> v\nv -> out", "\"0 2 4\" |> scale(\"c:minor\") |> octave(-1) -> v\nv -> out"),
        ("t = 1/8", "\"c3 e3\" |> late(t) |> off(t, rev) -> v\nv -> out", "\"c3 e3\" |> late(1/8) |> off(1/8, rev) -> v\nv -> out"),
    ] {
        same(&piece(top, by_name), &piece("", written));
    }
}

/// A call is its body for a function of a pattern too, and it may be the argument of a transform.
#[test]
fn an_argument_is_a_stage() {
    let piece = |top: &str, chain: &str| format!("tempo = 480bpm\n{top}\n{KEYS}\"c3 e3 [g3 a3]\"{chain} -> v\nv -> out\n");
    let answer = "answer(p, k) = p |> rev |> octave(k)";
    same(&piece(answer, " |> answer(1)"), &piece("", " |> rev |> octave(1)"));
    same(&piece("answer(p, k) {\n back = p |> rev\n up = k + 1\n out = back |> octave(up)\n}", " |> answer(0)"), &piece("", " |> rev |> octave(1)"));
    for (given, named) in [("every(4, answer(1))", "every(4, g)"), ("off(1/8, answer(1))", "off(1/8, g)"), ("chunk(2, answer(1))", "chunk(2, g)")] {
        let other = format!("{answer}\ng(p) = p |> answer(1)");
        same(&piece(answer, &format!(" |> {given}")), &piece(&other, &format!(" |> {named}")));
        // And as it would be with the ones that ship, which take one step each.
        let twice = given.replace("answer(1)", "lift");
        same(&piece("lift(p) = p |> octave(1)", &format!(" |> {twice}")), &piece("", &format!(" |> {}", given.replace("answer(1)", "octave(1)"))));
    }
    // One in another, and one that is given a second pattern.
    same(
        &piece(&format!("{answer}\ng(p) = p |> every(2, answer(1))"), " |> every(2, g)"),
        &piece("g(p) = p |> every(2, h)\nh(p) = p |> rev |> octave(1)", " |> every(2, g)"),
    );
    same(
        &format!("{KEYS}pick(p, i) = p |> n(i)\n\"<Am7 Dm7>\" |> pick(\"0 2\") -> v\nv -> out"),
        &format!("{KEYS}\"<Am7 Dm7>\" |> n(\"0 2\") -> v\nv -> out"),
    );
}

/// `@0(x)` is `x`; and the count of `@` by name and in brackets.
#[test]
fn no_delay_is_nothing() {
    same(&piece("", "out = @0(x)"), &piece("", "out = x"));
    same(&piece("", "out = @(3 - 3)((x, saw(70Hz)))"), &piece("", "out = (x, saw(70Hz))"));
    same(&piece("gap = 480", "out = x + @gap(x)"), &piece("", "out = x + @480(x)"));
    same(&piece("", "gap = 48 * 10\n out = x + @gap(x)"), &piece("", "out = x + @480(x)"));
    same(&piece("", "out = sum(par(i, 3, @(48 * i)(x)))"), &piece("", "out = @0(x) + @48(x) + @96(x)"));
    same(&piece("tap(x, n) = x + @n(x) * 0.5", "out = tap(x, 7)"), &piece("", "out = x + @7(x) * 0.5"));
}

/// A seed is a constant like any other, so each copy of a `par` can have its own.
#[test]
fn a_seed_may_be_worked_out() {
    same(&piece("", "out = sum(par(i, 3, noise(i + 1))) * 0.2"), &piece("", "out = (noise(1) + noise(2) + noise(3)) * 0.2"));
    same(&piece("s = 40", "out = noise(s + 2) * 0.2"), &piece("", "out = noise(42) * 0.2"));
    same(&piece("hiss(x, s) = x + noise_pink(s)", "out = x |> hiss(7)"), &piece("", "out = x + noise_pink(7)"));
}

/// By hand: 1 for exactly the samples where a staircase stands on 3.
#[test]
fn equal_is_two_comparisons() {
    let steps = "n = floor(phasor(9Hz) * 8)\n";
    for (one, other) in [
        ("n == 3", "(n <= 3) * (n >= 3)"),
        ("n == 3", "(n > 2.5) * (n < 3.5)"),
        ("n != 3", "1 - (n <= 3) * (n >= 3)"),
        ("n + 1 == 2 * 2", "n == 3"),
        ("(n, x) == (3, x)", "(n == 3, x == x)"),
    ] {
        same(&piece("", &format!("{steps}out = {one}")), &piece("", &format!("{steps}out = {other}")));
    }
    same(&piece("", "out = sum(par(i, 4, x * i * (i == 2)))"), &piece("", "out = x * 2"));
    same(&piece("k = 3", "out = @(480 * (k != 2))(x)"), &piece("", "out = @480(x)"));
}

/// A gate is 1 while it is held and a strike is 1 for one sample, and both are
/// numbers in arithmetic.
#[test]
fn a_strike_is_a_number() {
    let struck = |body: &str| {
        format!("tempo = 120bpm\nprocess v(note, gate, trig) {{\n {body}\n}}\n\"[c3 ~] [~ ~ e3 ~] [g3 ~ ~ c4] ~\" -> v\nv -> out\n")
    };
    let pluck = "karplus(220Hz, 0.9, trig)";
    for (one, other) in [
        // The rests between the notes let the gate fall, so it rises at each strike.
        ("feedback n = n + trig\n out = n * 0.1", "feedback n = n + (gate > @1(gate))\n out = n * 0.1"),
        ("feedback n = n + trig\n out = (n == 3) * 0.3", "feedback n = n + trig\n out = (n > 2) * (n < 4) * 0.3"),
        ("out = saw(note) * gate * 0.3", "out = saw(note) * (gate > 0.5) * 0.3"),
        ("out = saw(note) * (1 - gate) * 0.3", "out = saw(note) * (gate < 0.5) * 0.3"),
        ("out = -gate * 0.3 + trig - 0.5", "out = -0.5 - gate * 0.3 + trig"),
        (&format!("out = {pluck}"), "out = karplus(220Hz, 0.9, trig * 1)"),
        (&format!("out = {pluck}"), "out = karplus(220Hz, 0.9, max(trig, trig * 0.5))"),
        (&format!("out = {pluck}"), "out = karplus(220Hz, 0.9, gate > @1(gate))"),
        ("out = saw(note) * ar(2ms, 50ms, gate)", "out = saw(note) * ar(2ms, 50ms, max(gate, 0))"),
        ("out = karplus(220Hz, 0.9, @1200(trig))", "late = @1200(trig)\n out = karplus(220Hz, 0.9, late + 0)"),
        ("out = trig |> lpf(1kHz, 0.7)", "out = (trig + 0) |> lpf(1kHz, 0.7)"),
    ] {
        same(&struck(one), &struck(other));
    }
}

/// A loop has the unit of its right-hand side: each is the same loop as a plain
/// number, with the unit put on where it is read.
#[test]
fn a_loop_has_the_unit_of_its_line() {
    for (one, other) in [
        ("feedback f = f + (440Hz - f) * 0.001\n out = saw(f) * 0.3", "feedback f = f + (440 - f) * 0.001\n out = saw(f * 1Hz) * 0.3"),
        ("feedback f = f * 0.999 + 0.44Hz\n out = saw(f) * 0.3", "feedback f = f * 0.999 + 0.44\n out = saw(f * 1Hz) * 0.3"),
        ("feedback t = min(t + 0.01ms, 20ms)\n out = x |> delay(t)", "feedback t = min(t + 0.00001, 0.02)\n out = x |> delay(t * 1s)"),
        ("feedback t = max(t * 0.5, 5ms)\n out = x |> delay(t)", "feedback t = max(t * 0.5, 0.005)\n out = x |> delay(t * 1s)"),
        ("out = saw(@480(220Hz)) * 0.3", "out = saw(@480(220) * 1Hz) * 0.3"),
        (
            "feedback { a = b * 0.5 + 100Hz; b = a * 0.5 }\n out = saw(a + b) * 0.3",
            "feedback { a = b * 0.5 + 100; b = a * 0.5 }\n out = saw((a + b) * 1Hz) * 0.3",
        ),
    ] {
        same(&piece("", one), &piece("", other));
    }
    let slide = "glide(f, k) {\n feedback y = y + (f - y) * k\n out = y\n}";
    same(&piece(slide, "out = saw(glide(330Hz, 0.01)) * 0.3"), &piece(slide, "out = saw(glide(330, 0.01) * 1Hz) * 0.3"));
}

#[test]
fn a_matrix_is_its_rows() {
    let rows = |m0: &str, m1: &str| format!("xs = (x, saw(70Hz))\n out = (sum(xs * {m0}), sum(xs * {m1}))");
    for m in ["[[1, 0.3], [-0.2, 0.5]]", "hadamard(2)", "householder(2)"] {
        let top = format!("M = {m}");
        same(&piece(&top, "out = (x, saw(70Hz)) |> mix(M)"), &piece(&top, &rows("M[0]", "M[1]")));
    }
    same(&piece("M = [[1, 0.3], [-0.2, 0.5]]", &rows("M[0]", "M[1]")), &piece("", &rows("[1, 0.3]", "[-0.2, 0.5]")));
}

#[test]
fn an_index_wraps() {
    // From -9 to 15, a whole number at a time.
    let i = "i = floor(phasor(3Hz) * 24) - 9";
    for (list, n) in [
        ("[1, 0.3, -0.2, 0.7, 0.1, -1, 0.5, 0.9]", 8),
        ("(x, saw(70Hz), sine(200Hz))", 3),
        ("((x, saw(70Hz)), (sine(200Hz), x * 0.1), (x, x))", 3),
        ("M", 2),
        ("wave", 256),
        ("x", 1),
    ] {
        let top = "M = [[1, 0.3], [-0.2, 0.5]]\nwave = par(k, 256, sin(6.2831853 * k / 256) + 0.1)";
        let pick = |by: String| piece(top, &format!("{i}\n xs = {list}\n out = {}[{by}] * x", if ["M", "wave"].contains(&list) { list } else { "xs" }));
        let pick = |by: String| pick(by).replace(" xs = M\n", "").replace(" xs = wave\n", "");
        same(&pick("i".into()), &pick(format!("i + {n}")));
        same(&pick("i".into()), &pick(format!("i - {}", 2 * n)));
    }
    // Between two whole numbers it is the one below, and a constant index is its item.
    for (list, n) in [("[1, 0.3, -0.2]", 3), ("(x, saw(70Hz), sine(200Hz))", 3)] {
        same(&piece("", &format!("i = phasor(5Hz) * {n}\n out = {list}[i] * x")), &piece("", &format!("i = floor(phasor(5Hz) * {n})\n out = {list}[i] * x")));
        same(&piece("", &format!("out = {list}[1] * x")), &piece("", &format!("i = floor(sine(1Hz) * 0.1 + 1.5)\n out = {list}[i] * x")));
    }
}

#[test]
fn a_choice_is_arithmetic() {
    for c in ["x > 0.1", "sine(3Hz) > 0"] {
        same(&piece("", &format!("b = saw(70Hz)\n out = (x, b)[{c}]")), &piece("", &format!("b = saw(70Hz)\n c = {c}\n out = x * (1 - c) + b * c")));
        // Of two stereo sounds.
        same(
            &piece("", &format!("b = saw(70Hz)\n out = ((x, b), (b * 0.5, x * 0.2))[{c}]")),
            &piece("", &format!("b = saw(70Hz)\n c = {c}\n out = (x, b) * (1 - c) + (b * 0.5, x * 0.2) * c")),
        );
    }
}

/// However it is written, a list of constants is the table of its numbers.
#[test]
fn a_list_of_constants_is_a_table() {
    let p = "p = phasor(3Hz) * 8";
    for (top, by_name, written) in [
        ("steps = [0, 3, 7, 10]", "out = saw(110Hz * pow(2, steps[p] / 12))", "out = saw(110Hz * pow(2, [0, 3, 7, 10][p] / 12))"),
        ("", "out = x * par(i, 4, i * 0.1 + 0.1)[p]", "out = x * [0.1, 0.2, 0.3, 0.4][p]"),
        // A unit comes along, and the items may be lines and names.
        ("low = 55Hz", "f = (low, low * 2, 220Hz)\n out = saw(f[p])", "out = saw([55Hz, 110Hz, 220Hz][p])"),
        ("times = [1ms, 2ms, 5ms]", "out = x |> delay(times[p])", "out = x |> delay([1ms, 2ms, 5ms][p])"),
        // Functions with no memory, and one of the file's own.
        ("half(k) = k * 0.5", "out = x * (half(1), abs(-0.25), max(0.1, 0.2), pow(2, -1))[p]", "out = x * [0.5, 0.25, 0.2, 0.5][p]"),
        ("t = par(i, 100, (i > 49) * 0.5 + 0.1)", "out = x * t[p * 12]", "out = x * ((floor(p * 12) > 49) * 0.5 + 0.1)"),
        // Given to a function, which reads between two entries of it.
        (
            "read(t, p) = lerp(t[p], t[p + 1], fract(p))\nw = [0.1, 0.5, 1, 0.2, 0, -0.5, 0.3, 0.9]",
            "out = x * read(w, p)",
            "w = [0.1, 0.5, 1, 0.2, 0, -0.5, 0.3, 0.9]\n out = x * lerp(w[p], w[p + 1], p - floor(p))",
        ),
        // An item of a long one is a constant.
        ("t = par(i, 1000, i)", "out = sum(par(i, t[3], x * t[500])) * 0.001", "out = sum(par(i, 3, x * 500)) * 0.001"),
        // By a list of indices, a list.
        ("steps = [0.1, 0.5, 1]", "out = x * steps[(p, p + 1)]", "out = (x * steps[p], x * steps[p + 1])".replace("steps", "[0.1, 0.5, 1]").leak()),
    ] {
        same(&piece(top, &format!("{p}\n {by_name}")), &piece("", &format!("{p}\n {written}")));
    }
    let v = "process v { k = param.lin(0, 1) 0.5\n out = saw(110Hz) * k }\nv -> out\n";
    same(&format!("w = [0.1, 0.9]\n{v}w[phasor(4Hz) * 2] -> v.k"), &format!("{v}1 * [0.1, 0.9][phasor(4Hz) * 2] -> v.k"));
}

/// A list of lists is added up item by item, and picked from item by item.
#[test]
fn a_list_may_hold_lists() {
    for (nested, flat) in [
        (
            "v = (x, saw(70Hz), sine(200Hz))\n p = [-1, 0.2, 0.8]\n out = sum(par(i, 3, v[i] |> pan(p[i])))",
            "v = (x, saw(70Hz), sine(200Hz))\n out = (v[0] |> pan(-1)) + (v[1] |> pan(0.2)) + (v[2] |> pan(0.8))",
        ),
        ("v = par(i, 3, (x, x * i))\n out = sum(v) * 0.2", "out = ((x, x * 0) + (x, x * 1) + (x, x * 2)) * 0.2"),
        ("v = par(i, 3, (x, x * i))\n out = v[2]", "out = (x, x * 2)"),
        // The loop finds its own width.
        ("feedback y = ((x, @5(x)), y * 0.9)[sine(9Hz) > 0]\n out = y", "c = sine(9Hz) > 0\n feedback y = ((x, @5(x)), y * 0.9)[c]\n out = y"),
    ] {
        same(&piece("", nested), &piece("", flat));
    }
    same(&piece("both(v) = sum(v)", "out = both(((x, x * 0.5), (saw(70Hz), x)))"), &piece("", "out = (x, x * 0.5) + (saw(70Hz), x)"));
}

/// `call` of a function that ships as text is `by_hand` of the signals in `reads`, at
/// every sample. `lines` stand above them.
#[track_caller]
fn is_by_hand(lines: &str, call: &str, reads: &[&str], by_hand: &mut dyn FnMut(&[f32]) -> f32) {
    let out = |e: &str| piece("", &format!("{lines}\n out = {e}"));
    let (got, reads) = (render(&out(call)), reads.iter().map(|e| render(&out(e))).collect::<Vec<_>>());
    for i in 0..got.len() {
        let read: Vec<f32> = reads.iter().map(|r| r[i]).collect();
        let want = by_hand(&read);
        assert!(got[i] == want, "{} is not {want}: sample {i} of {call}, from {read:?}, under\n{lines}", got[i]);
    }
}

/// `v` from `lo` to `hi`, and `or` where it is no number.
fn held(v: f32, lo: f32, hi: f32, or: f32) -> f32 {
    if v.is_nan() { or } else { v.clamp(lo, hi) }
}

#[test]
fn clamp_is_text() {
    let by_hand = &mut |v: &[f32]| {
        let below = if v[0] > v[2] { v[2] } else { v[0] };
        if below < v[1] { v[1] } else { below }
    };
    for (lo, hi) in [("-0.2", "0.1"), ("0", "1"), ("0.3", "-0.3"), ("sine(3Hz) * 0.3", "sine(5Hz) * 0.3"), ("x / 0 * 0", "0.1"), ("-0.1", "x / 0 * 0")] {
        is_by_hand(&format!("lo = {lo}\n hi = {hi}"), "clamp(x, lo, hi)", &["x", "lo", "hi"], by_hand);
    }
    // In the unit of what it is given.
    same(
        &piece("", "f = 300Hz + sine(2Hz) * 250Hz\n out = saw(clamp(f, 100Hz, 0.4kHz)) * 0.3"),
        &piece("", "f = 300 + sine(2Hz) * 250\n out = saw(clamp(f, 100, 400) * 1Hz) * 0.3"),
    );
    same(&piece("", "out = sum(x |> fan(clamp(9, 1, 3)))"), &piece("", "out = sum(x |> fan(3))"));
}

#[test]
fn lerp_is_text() {
    let by_hand = &mut |v: &[f32]| {
        let t = held(v[2], 0.0, 1.0, 0.0);
        (1.0 - t) * v[0] + t * v[1]
    };
    for t in ["0.3", "0", "1", "-0.5", "1.5", "sine(3Hz) * 0.5 + 0.5", "sine(3Hz) * 2", "x / 0 * 0"] {
        is_by_hand(&format!("b = saw(70Hz)\n t = {t}"), "lerp(x, b, t)", &["x", "b", "t"], by_hand);
    }
    same(
        &piece("", "out = saw(lerp(100Hz, 200Hz, sine(3Hz))) * 0.3"),
        &piece("", "out = saw(lerp(100, 200, sine(3Hz)) * 1Hz) * 0.3"),
    );
}

/// `delay` is held to its own oracle.
#[test]
fn comb_ff_is_text() {
    let by_hand = &mut |v: &[f32]| v[0] + v[2].clamp(-1.0, 1.0) * v[1];
    for (t, g) in [
        ("7.3ms", "0.5"),
        ("10ms", "-1"),
        ("7.3ms", "1.7"),
        ("7.3ms", "sine(3Hz) * 2"),
        ("5ms + sine(1Hz) * 2ms", "0.7"),
        ("5ms + sine(200Hz) * 1ms", "0.7"),
        ("5ms + (sine(9Hz) > 0) * 30ms", "0.7"),
        ("1.365s + sine(1Hz) * 1ms", "0.7"),
        ("sine(3Hz) * 2ms", "0.7"),
    ] {
        is_by_hand(&format!("t = {t}\n g = {g}"), "comb_ff(x, t, g)", &["x", "x |> delay(t)", "g"], by_hand);
    }
    // Round a loop, and from a knob that a pattern steps.
    same(
        &piece("", "feedback y = comb_ff(x + y * 0.4, 3ms, 0.5) * 0.5\n out = y"),
        &piece("", "feedback {\n  let s = x + y * 0.4\n  y = (s + 0.5 * delay(s, 3ms)) * 0.5\n }\n out = y"),
    );
    let stepped = |comb: &str| format!("process v {{ t = param.lin(1ms, 20ms) 5ms\n x = noise(7)\n out = {comb} }}\nv -> out\n\"0.002 0.009 0.004\" -> v.t\n");
    same(&stepped("comb_ff(x, t, 0.6)"), &stepped("x + 0.6 * delay(x, t)"));
}

/// The nearest whole number, a half going away from 0.
fn round(x: f32) -> f32 {
    x.round()
}

#[test]
fn bit_crush_is_text() {
    let by_hand = &mut |v: &[f32]| {
        let steps = ((1u32 << (held(v[1], 1.0, 24.0, 24.0) as u32 - 1)) - 1).max(1) as f32;
        round(v[0] * steps) / steps
    };
    for bits in ["2", "5", "5.7", "8", "12", "16", "24", "1", "0", "30", "10 + sine(2Hz) * 15", "x / 0 * 0"] {
        is_by_hand(&format!("bits = {bits}"), "bit_crush(x, bits)", &["x", "bits"], by_hand);
    }
    // On the halves themselves: 7 steps, and x at every fourteenth.
    is_by_hand("h = (floor(phasor(9Hz) * 28) - 14) / 14\n bits = 4", "bit_crush(h, bits)", &["h", "bits"], by_hand);
}

#[test]
fn small_maths_is_text() {
    // Noise, and a staircase that stands on 0, on whole numbers and on halves.
    let lines = "n = x * 9\n h = floor(phasor(3Hz) * 24) * 0.5 - 6\n b = saw(70Hz) + 3";
    for x in ["n", "h", "h * 0.99999994"] {
        let check = |name: &str, f: fn(f32) -> f32| is_by_hand(&format!("{lines}\n v = {x}"), &format!("{name}(v)"), &["v"], &mut |v| f(v[0]));
        check("fract", |x| x - x.floor());
        check("ceil", f32::ceil);
        check("round", round);
        check("sign", |x| if x == 0.0 { 0.0 } else { x.signum() });
        let by_hand = &mut |v: &[f32]| v[0] - v[1] * (v[0] / v[1]).floor();
        is_by_hand(&format!("{lines}\n v = {x}"), "mod(v, b)", &["v", "b"], by_hand);
        is_by_hand(&format!("{lines}\n v = {x}"), "mod(v, 1.5)", &["v", "1.5"], by_hand);
    }
    // -1 mod 12 is 11, a pitch below is one of the same octave, and constants fold.
    same(&piece("", "out = x * mod(-1, 12)"), &piece("", "out = x * 11"));
    same(&piece("", "out = sum(par(i, round(2.5), x * i))"), &piece("", "out = x * 0 + x * 1 + x * 2"));
    same(&piece("", "out = saw(mod(330Hz, 100Hz)) * sign(-3Hz)"), &piece("", "out = saw(30Hz) * -1"));
}

#[test]
fn latch_holds_from_strike_to_strike() {
    for t in ["sine(40Hz)", "noise(5)", "sine(40Hz) > 0", "phasor(9Hz)", "(sine(3Hz) > 0) * 0.5"] {
        // 0 until `t` first rises past a half.
        let (mut held, mut before) = (0.0, 0.0);
        let by_hand = &mut |v: &[f32]| {
            if v[1] > 0.5 && before <= 0.5 {
                held = v[0];
            }
            before = v[1];
            held
        };
        if t.ends_with("* 0.5") {
            // Which this one never does.
            assert!(render(&piece("", &format!("out = latch(x + 1, {t})"))).iter().all(|v| *v == 0.0));
            continue;
        }
        is_by_hand(&format!("t = {t}"), "latch(x, t)", &["x", "t"], by_hand);
    }
    same(&piece("", "out = latch((x, saw(70Hz)), sine(9Hz))"), &piece("", "out = (latch(x, sine(9Hz)), latch(saw(70Hz), sine(9Hz)))"));
    same(
        &piece("", "out = saw(latch(300Hz + x * 100Hz, sine(9Hz))) * 0.3"),
        &piece("", "out = saw(latch(300 + x * 100, sine(9Hz)) * 1Hz) * 0.3"),
    );
}

#[test]
fn what_is_held_is_held() {
    for t in ["sine(40Hz)", "noise(5)", "phasor(9Hz)"] {
        same(&piece("", &format!("t = {t}\n out = latch(latch(x, t), t)")), &piece("", &format!("t = {t}\n out = latch(x, t)")));
    }
}

/// On a ramp that rises by 1 a sample, so that how late a point of it is can
/// be read off: the eight points of `up` stand an eighth of a sample apart, and `down`
/// brings them back five samples late. (That the rigs sound as they did is K-Golden's.)
#[test]
fn up_makes_eight_points_and_down_one() {
    let late = |of: &str| {
        let body = |out: &str| piece("", &format!("r = phasor(1Hz) * 48000\n out = {out}"));
        let (ramp, of) = (render(&body("r")), render(&body(of)));
        let off: Vec<f32> = (100..4000).map(|i| ramp[i] - of[i]).collect();
        assert!(off.iter().all(|v| (v - off[0]).abs() < 0.01), "{:?}", &off[..9]);
        off[0]
    };
    for k in 0..8 {
        let at = late(&format!("up(r)[{k}]"));
        assert!((at - 2.5 - k as f32 / 8.0).abs() < 0.01, "point {k} is {at} late");
    }
    let at = late("r |> up |> down");
    assert!((at - 5.0).abs() < 0.01, "{at} late");
}

/// The hall of the library, whose rounds of echoes are one function called four
/// times, and the same with each written out.
#[test]
fn the_hall_is_four_diffusers() {
    let by_hand = "H8 = hadamard(8)
        W = [[1, 0, 1, 0, 1, 0, 1, 0], [0, 1, 0, 1, 0, 1, 0, 1]]
        process hall(in: audio) {
            tail  = param.lin(0.0, 0.95)    0.85 |> smooth(20ms)
            damp  = param.log(500Hz, 12kHz) 5kHz |> smooth(15ms)
            level = param.lin(0.0, 2.0)     1.0  |> smooth(20ms)
            s1 = in |> fan(8) |> delay([7ms, 3ms, 12ms, 5ms, 14ms, 2ms, 10ms, 6ms]) |> mix(H8)
            s2 = (s1 |> delay([23ms, 13ms, 29ms, 17ms, 11ms, 26ms, 15ms, 21ms])) * [1, -1, 1, 1, -1, 1, -1, 1] |> mix(H8)
            s3 = (s2 |> delay([42ms, 55ms, 29ms, 49ms, 33ms, 59ms, 38ms, 51ms])) * [-1, 1, 1, -1, 1, -1, 1, 1] |> mix(H8)
            s4 = (s3 |> delay([78ms, 61ms, 104ms, 88ms, 69ms, 96ms, 58ms, 110ms])) * [1, 1, -1, 1, -1, 1, 1, -1] |> mix(H8)
            feedback y = delay(s4 + lpf(y |> mix(H8), damp, 0.5) * tail, [120ms, 128ms, 139ms, 149ms, 158ms, 172ms, 184ms, 198ms])
            out = ((y |> mix(W)) * 0.25 + (s1 |> mix(W)) * 0.06) * level
        }";
    // Bursts of noise, half a second apart, and a hall in a file with names like its own.
    let score = "process v { out = noise(7) * (phasor(2Hz) < 0.05) }\nv -> hall -> out";
    let in_spec = include_str!("../../../docs/SPEC.md");
    let in_spec = &in_spec[in_spec.find("diffuse(x, times, signs)").expect("the hall in the spec")..];
    let in_spec = &in_spec[..in_spec.find("live -> hall").unwrap()];
    for hall in ["process hall = fx.hall", in_spec, "diffuse(x, k) = x * k\nH8 = 3\nprocess hall = fx.hall"] {
        same(&format!("{hall}\n{score}"), &format!("{by_hand}\n{score}"));
    }
}

/// Lengths multiply; and what a length is: the end of the gate moves and nothing else.
#[test]
fn lengths_multiply() {
    let v = |voices: u32| {
        format!("tempo = 240bpm\nprocess v(note, gate, trig) voices {voices} {{ out = saw(note) * adsr(2ms, 20ms, 0.5, 30ms, gate, trig) }}\nv -> out\n")
    };
    let line = "\"c4 [e4 g4] ~ <a4 [b4,d5]>\"";
    for (chain, one) in [
        ("legato(1)", ""),
        ("legato(1/2) |> legato(3/2)", " |> legato(3/4)"),
        ("legato(3) |> legato(1/3)", ""),
        ("legato(5/3) |> rev |> fast(3/2) |> legato(1/2)", " |> rev |> fast(3/2) |> legato(5/6)"),
        ("every(2, legato(1/2)) |> octave(1)", " |> octave(1) |> every(2, legato(1/2))"),
    ] {
        for voices in [1, 4] {
            same(&format!("{}{line} |> {chain} -> v", v(voices)), &format!("{}{line}{one} -> v", v(voices)));
        }
    }
    // Written out: shorter, longer, and longer in one voice, where the next strike takes over.
    for (voices, short, long) in [
        (1, "\"c4 [e4 g4]\" |> legato(1/2)", "\"[c4 ~] [[e4 ~] [g4 ~]]\""),
        (4, "\"c4 e4 ~ ~\" |> legato(2)", "\"[c4 _ ~ ~, ~ e4 _ ~]\""),
        (1, "\"c4 e4 ~ ~\" |> legato(2)", "\"c4 e4 _ ~\""),
        (1, "\"c4 [e4 ~ ~ ~] ~ ~\" |> legato(3)", "\"c4 [e4 _ _ ~] ~ ~\""),
    ] {
        same(&format!("{}{short} -> v", v(voices)), &format!("{}{long} -> v", v(voices)));
    }
}

/// In one voice the next strike ends the note before it, however long that one had
/// left. With a voice for each, both ring on.
#[test]
fn in_one_voice_the_next_strike_takes_over() {
    let v = |voices: u32, line: &str| {
        format!("tempo = 240bpm\nprocess v(note, gate, trig) voices {voices} {{ out = saw(note) * adsr(2ms, 20ms, 0.5, 30ms, gate, trig) }}\n{line} -> v\nv -> out\n")
    };
    for (overlapping, written) in [
        ("\"[c4 _ _ ~, ~ e4 ~ ~]\"", "\"c4 e4 ~ ~\""),
        // The first note does not come back when the second is over.
        ("\"[c4 _ _ _, ~ e4 ~ g4]\"", "\"c4 e4 ~ g4\""),
        ("\"[c4 _ _ _, ~ e4 _ ~, ~ ~ g4 ~]\"", "\"c4 e4 g4 ~\""),
        // Struck at one instant, the one written last is the note, with its own end.
        ("\"[c4 _, e4 ~]\"", "\"e4 ~\""),
        // The layers of an `off` overlap too: this echo is a quarter as long as its note.
        ("\"c4 ~\" |> off(1/8, legato(1/4))", "\"[c4 c4] ~ ~ ~\""),
    ] {
        same(&v(1, overlapping), &v(1, written));
        assert!(render(&v(4, overlapping)) != render(&v(4, written)), "in four voices the notes overlap: {overlapping}");
    }
}

/// A process that no pattern plays, a drone or an effect, is one voice that sounds all
/// the time, however many `voices` it has.
#[test]
fn a_drone_sounds_as_one_voice_whatever_its_voices() {
    let drone = |voices: &str| format!("process d(note, gate, trig) {voices} {{ out = (saw(110Hz) + noise(3)) * 0.2 |> lpf(900Hz, 0.7) }}\nd -> out\n");
    let room = |voices: &str| {
        format!("process hit(trig) {{ out = karplus(220Hz, 0.9, trig) }}\nprocess room(in: audio, gate) {voices} {{ out = in + delay(in, 90ms) * 0.5 }}\n\"1 ~ ~ 1\" -> hit\nhit -> room\nroom -> out\n")
    };
    // What one signal writes into `note` bends the voice there is.
    let bent = |voices: &str| format!("process d(note) {voices} {{ out = sine(note) }}\n220Hz + 5Hz * sine(3Hz) -> d.note\nd -> out\n");
    for voices in ["voices 1", "voices 2", "voices 16"] {
        same(&drone(""), &drone(voices));
        same(&room(""), &room(voices));
        same(&bent(""), &bent(voices));
    }
    // A pattern, even one of rests, has the voices to itself.
    let rests = render(&drone("voices 2").replace("d -> out", "\"~\" -> d\nd -> out"));
    assert!(rests.iter().all(|&x| x == 0.0), "no voice sounds until a note");
}

/// One row of ons and offs for a drum, a knob and a mask. A strike fires on an
/// event that is not zero; a knob takes a 0 and holds through a `~`.
#[test]
fn a_zero_is_said_and_a_rest_is_not() {
    let piece = |beat: &str, score: &str| {
        format!("tempo = 240bpm\nbeat = \"{beat}\"\nprocess hit(trig) {{ out = karplus(220Hz, 0.9, trig) }}\nprocess bass {{ level = param.lin(0, 1) 0.5\n out = saw(55Hz) * level }}\n{score}\n")
    };
    let hit = "beat -> hit\nhit -> out";
    let knob = "beat -> bass.level\nbass -> out";
    let mask = "bass * beat -> out";
    for score in [hit, mask] {
        same(&piece("1 0 1 1", score), &piece("1 ~ 1 1", score));
    }
    // The second step is samples 12,000 to 24,000: silent with the 0, held with the `~`.
    let (zero, rest) = (render(&piece("1 0 1 1", knob)), render(&piece("1 ~ 1 1", knob)));
    let peak = |x: &[f32]| x[12_100..23_900].iter().fold(0.0_f32, |m, v| m.max(v.abs()));
    assert_eq!(peak(&zero), 0.0);
    assert!(peak(&rest) > 0.4, "{}", peak(&rest));
    same(&piece("1 ~ 1 1", knob), &piece("1 _ 1 1", knob));
    // Both at once, by the one name.
    let both = render(&piece("1 0 1 1", "beat -> hit\nhit -> out\nbeat -> bass.level\nbass -> out"));
    let one = render(&piece("1 0 1 1", hit));
    assert!(both.iter().zip(&one).zip(&zero).all(|((b, h), k)| (b - (h + k)).abs() < 1e-5));
    assert!(peak(&one) > 0.0);
}

/// Euclid's rhythm, as strikes and as notes.
#[test]
fn euclid_is_written_out() {
    let v = "tempo = 240bpm\nprocess hit(trig) { out = karplus(220Hz, 0.9, trig) }\nprocess v(note, gate, trig) { out = saw(note) * adsr(2ms, 20ms, 0.5, 30ms, gate, trig) }\nhit -> out\nv -> out\n";
    for (short, long) in [
        ("1(3,8)", "1 ~ ~ 1 ~ ~ 1 ~"),
        ("1(5,8) ~ 1", "[1 ~ 1 1 ~ 1 1 ~] ~ 1"),
        ("1(3,8)*2", "[1 ~ ~ 1 ~ ~ 1 ~]*2"),
        ("1(3,8,2)", "~ 1 ~ ~ 1 ~ 1 ~"),
        ("1(3,8,-2) 1", "[1 ~ 1 ~ ~ 1 ~ ~] 1"),
    ] {
        same(&format!("{v}\"{short}\" -> hit"), &format!("{v}\"{long}\" -> hit"));
        let melody = |q: &str| format!("{v}\"{}\" -> v", q.replace("1(", "<c4 e4>(").replace("1 ", "<c4 e4> "));
        same(&melody(&format!("{short} ")), &melody(&format!("{long} ")));
    }
}

/// A chord: each side of a comma is a line of its own, on a voice of its own.
#[test]
fn a_chord_is_its_notes() {
    let v = |name: &str, voices: u32| {
        format!("process {name}(note, gate, trig) voices {voices} {{ out = saw(note) * adsr(2ms, 50ms, 0.5, 30ms, gate, trig) * 0.3 }}\n{name} -> out\n")
    };
    for (chord, sides) in [
        ("[c4,e4]", ["c4", "e4"]),
        ("[c4,e4] [f4,a4] [e4,g4]", ["c4 f4 e4", "e4 a4 g4"]),
        ("<[c4,g4] [d4,b4]>*4", ["<c4 d4>*4", "<g4 b4>*4"]),
        ("[c4 d4, e4 g4]", ["c4 d4", "e4 g4"]),
    ] {
        let [one, two] = sides;
        same(
            &format!("tempo = 240bpm\n{}\"{chord}\" -> v", v("v", 2)),
            &format!("tempo = 240bpm\n{}{}\"{one}\" -> v\n\"{two}\" -> w", v("v", 1), v("w", 1)),
        );
    }
}

/// Three voices, `a` and `c` mono and `b` stereo, each with its notes, and an effect.
const BAND: &str = "process a(note, gate) voices 3 { out = saw(note) * ar(2ms, 90ms, gate) * 0.3 }
process b(gate) { out = (noise(3), saw(70Hz)) * ar(1ms, 60ms, gate) * 0.2 }
process c { out = sine(330Hz) * 0.25 }
process fx(in: audio) { cut = param.log(100Hz, 8kHz) 900Hz\n out = in |> lpf(cut, 0.7) }
";

/// For a time that stands and one that moves, to the end of what `delay` holds.
/// A time that falls to within reach of the head (240 samples for each sample it fell by
/// on the last) is blended with what is `len` behind, so it is not in the law.
#[test]
fn a_running_scan_is_a_delay() {
    for t in [
        "0s", "10ms", "5.3ms", "0.1ms", "1.365s", "bar / 4", "[7ms, 900ms]",
        "5ms + sine(1Hz) * 2ms", "0.6825s + sine(3Hz) * 0.67s", "phasor(0.7Hz) * 1.365s", "noise(3) * 1ms + 12ms", "-1ms * 0",
        "1ms + sine(5Hz) * 1ms",
    ] {
        same(&piece("", &format!("out = x |> scan(1, 2s, {t}) |> sum")), &piece("", &format!("out = x |> delay({t}) |> sum")));
    }
    // `rec` is on above a half, and `len` a constant by any name.
    same(&piece("long = 1s", "k = param.lin(0, 1) 0.51\n out = x |> scan(k, long * 2, 30ms)"), &piece("", "out = x |> delay(30ms)"));
}

/// Stopped, the head keeps what it has: a place is one sample for ever, places wrap at
/// `len`, and one that moves back by a second each second is the past backwards.
#[test]
fn a_stopped_scan_is_the_past() {
    // The first second is recorded; `k` counts the samples after it.
    let head = "feedback n = n + 1\n rec = n <= 48000\n k = max(n - 48000, 0)\n";
    let play = |line: &str| render(&piece("", &format!("{head} {line}")));
    let x = play("out = x");
    let wide = x.len() / 96_000;
    let at = |out: &[f32], n: usize| out[n * wide];

    let still = play("out = x |> scan(rec, 1s, 0.25s)");
    // Once the 168 samples are over in which it goes over to standing.
    assert!((48_168..96_000).all(|n| at(&still, n) == at(&x, 47_999 - 12_000)), "a place that stands");
    // Past the fade, as above. To the sample: a time in seconds is not always a whole number of samples.
    let near = |a: f32, b: f32| (a - b).abs() < 2e-3;
    assert_eq!(still, play("out = x |> scan(rec, bar / 2, 0.25s)"), "half a bar is a second at 120 bpm");
    let (back, on) = (play("out = x |> scan(rec, 1s, k / sr)"), play("out = x |> scan(rec, 1s, -k / sr)"));
    for k in 169..47_999 {
        let (n, was) = (47_999 + k, 47_999 - k);
        assert!(near(at(&back, n), at(&x, was)), "{k} back: {} and {}", at(&back, n), at(&x, was));
        // Below 0 is the far end: the second again, forwards.
        assert!(near(at(&on, n), at(&x, k - 1)), "{k} on: {} and {}", at(&on, n), at(&x, k - 1));
    }
}

/// A copy is the text of its original under its own name, with memory of its own.
/// Both play at once, each its own part.
#[test]
fn a_copy_is_its_text() {
    let string = |name: &str, k: &str, voices: &str| {
        format!(
            "process {name}(note, gate, trig) -> (audio, audio){voices} {{\n k = param.lin(0, 1) {k}\n t = param.log(1ms, top) 173ms |> smooth(5ms)\n \
             feedback y = karplus(note, 0.99, trig) + noise(5) * ar(1ms, 9ms, gate) + (y |> delay(t)) * k\n out = y * 0.2 |> wide(k)\n}}\n"
        )
    };
    let top = "top = 400ms\nwide(x, k) = x |> pan(k - 0.5)\n";
    let score = "\"c3 ~ e3 ~\" -> a\n\"~ [c4,g4] ~ c5\" -> b\na * 0.7 -> out\nb -> out\n";
    for (line, k, voices) in [
        ("process b = a { k = 0.2 }", "0.2", ""),
        ("process b = a", "0.6", ""),
        ("process b = a { }", "0.6", ""),
        ("process b = a voices 3 { k = 0.2 }", "0.2", " voices 3"),
        // A copy of a copy, in any order; the nearer braces win, and the nearer `voices`.
        ("process b = c { k = 0.2 }\nprocess c = a voices 2 { k = 0.9 }", "0.2", " voices 2"),
        ("process b = c voices 2\nprocess c = a voices 5 { k = 0.9 }", "0.9", " voices 2"),
        // The braces hold constants, by name or worked out.
        ("low = 0.1\nprocess b = a { k = low * 2 }", "0.2", ""),
    ] {
        let written = match line.split_once("process c = ") {
            // What stands between is a process too, and is not heard.
            Some((_, c)) => format!("{}process c = {c}\n", string("b", k, voices)),
            None => string("b", k, voices),
        };
        let a = string("a", "0.6", "");
        same(&format!("{top}{a}{line}\n{score}"), &format!("{top}{a}{written}{score}"));
        same(&format!("{score}{line}\n{a}{top}"), &format!("{score}{written}{a}{top}"));
    }
    // An original that no line sends is a template, and is not heard.
    let (a, b) = (string("a", "0.6", ""), string("b", "0.2", ""));
    let alone = "\"~ [c4,g4] ~ c5\" -> b\nb -> out\n";
    same(&format!("{top}{a}process b = a {{ k = 0.2 }}\n{alone}"), &format!("{top}{b}{alone}"));
    // An audio port, and one that is made from a library item.
    let fx = |name: &str, g: &str| format!("process {name}(in: audio) {{\n g = param.lin(0, 1) {g}\n out = delay_fb(in, 31ms, 0.6) * g\n}}\n");
    let play = "process src { out = noise(7) * 0.2 * square(2Hz) }\nsrc -> f\nsrc -> g\nf -> out\ng -> f\n".replace("g -> f", "g |> pan(1) -> out");
    same(&format!("{}process g = f {{ g = 0.1 }}\n{play}", fx("f", "0.8")), &format!("{}{}{play}", fx("f", "0.8"), fx("g", "0.1")));
    let kick = "\"1 ~ 1 1\" -> low\n\"1 1\" -> k\nlow -> out\nk |> pan(1) -> out\n";
    same(
        &format!("process low = drums.kick {{ freq = 45Hz; drive = 3 }}\nprocess k = low {{ drive = 1 }}\n{kick}"),
        &format!("process low = drums.kick {{ freq = 45Hz; drive = 3 }}\nprocess k = drums.kick {{ freq = 45Hz; drive = 1 }}\n{kick}"),
    );
    // So does an item with functions and matrices of its own.
    let hall = "process src { out = noise(7) * 0.2 * square(2Hz) }\nsrc -> near\nsrc -> far\nnear -> out\nfar -> out\n";
    same(&format!("process near = fx.hall\nprocess far = near\n{hall}"), &format!("process near = fx.hall\nprocess far = fx.hall\n{hall}"));
}

/// The wrong twin of [`a_copy_is_its_text`]: the two parts played on the one process, whose string and
/// echo they then share.
#[test]
#[should_panic(expected = "differ at sample")]
fn a_copy_that_shared_its_memory_would_be_heard() {
    let a = "process a(note, trig) {\n feedback y = karplus(note, 0.99, trig) + (y |> delay(173ms)) * 0.6\n out = y * 0.2\n}\n";
    same(
        &format!("{a}process b = a\n\"c3 ~ ~ ~\" -> a -> out\n\"~ ~ c5 ~\" -> b -> out"),
        &format!("{a}\"c3 ~ c5 ~\" -> a -> out"),
    );
}

/// The sum is taken in the order the processes stand in, so its last bit may
/// differ; moving anything but a process moves no bit.
#[test]
fn the_score_is_a_set() {
    let score = ["\"<Am7 Dm7>\" |> voicing -> a", "\"1 ~ 1 1\" -> b", "900Hz + sine(2Hz) * 400Hz -> fx.cut", "a * 0.5 -> fx",
        "b -> fx", "c * \"1 0\" -> out", "a |> pan(0.3) -> out", "b * \"<0 1>\" -> out", "fx -> out"];
    let forward = format!("{BAND}{}", score.join("\n"));
    let backward: Vec<&str> = score.iter().rev().copied().collect();
    same(&forward, &format!("{BAND}{}", backward.join("\n")));
    same(&forward, &format!("{}\n{BAND}", backward.join("\n")));

    let processes: Vec<&str> = BAND.trim().split("\nprocess ").collect();
    let turned: String = processes.iter().rev().map(|p| format!("process {}\n", p.trim_start_matches("process "))).collect();
    let (one, other) = (render(&forward), render(&format!("{turned}{}", score.join("\n"))));
    let energy = |v: &mut dyn Iterator<Item = f32>| v.map(|v| f64::from(v) * f64::from(v)).sum::<f64>();
    let off = energy(&mut one.iter().zip(&other).map(|(a, b)| a - b));
    let all = energy(&mut one.iter().copied());
    assert!(all > 1.0 && all / off > 1e14, "{off} apart, of {all}: less than 140 dB down");
}

#[test]
fn a_chain_is_its_links() {
    let play = format!("{BAND}\"c3 e3\" -> a\n");
    same(&format!("{play}a -> fx -> out"), &format!("{play}a -> fx\nfx -> out"));
    // What a send carries is on the first link.
    same(&format!("{play}a * 0.5 * \"1 0 1 1\" -> fx -> out"), &format!("{play}a * 0.5 * \"1 0 1 1\" -> fx\nfx -> out"));
}

#[test]
fn sends_add() {
    let both = "process both { out = sine(330Hz) * 0.25 + saw(110Hz) * 0.2 }\n";
    let each = "process one { out = sine(330Hz) * 0.25 }\nprocess two { out = saw(110Hz) * 0.2 }\n";
    let wide = "process fx(in: (audio, audio)) { out = in |> lpf(900Hz, 0.7) }\nfx -> out\n";
    let narrow = wide.replace("(audio, audio)", "audio");
    for fx in [wide, &narrow] {
        same(&format!("{each}{fx}one -> fx\ntwo -> fx"), &format!("{both}{fx}both -> fx"));
    }
}

/// A pan, a gain or both on a send is the same at the end of the body, into
/// `out` and into a port, for a mono sound.
#[test]
fn a_pan_is_a_pan() {
    let v = |end: &str| format!("process v {{ x = noise(7) * 0.4 + saw(110Hz) * 0.3\n out = {end} }}\n");
    let thru = "process thru(in: (audio, audio)) { out = in }\n";
    for at in ["0", "0.3", "-0.45", "1", "-1"] {
        let body = format!("{}v -> out", v(&format!("x |> pan({at})")));
        same(&format!("{}v |> pan({at}) -> out", v("x")), &body);
        same(&format!("{thru}{}v |> pan({at}) -> thru -> out", v("x")), &body);
    }
    let body = format!("{}v -> out", v("x * 0.3"));
    same(&format!("{}v * 0.3 -> out", v("x")), &body);
    same(&format!("{}process one(in: audio) {{ out = in }}\nv * 0.3 -> one -> out", v("x")), &body);
    let body = format!("{}v -> out", v("x * 0.3 |> pan(0.2)"));
    same(&format!("{}v * 0.3 |> pan(0.2) -> out", v("x")), &body);
    same(&format!("{thru}{}v * 0.3 |> pan(0.2) -> thru -> out", v("x")), &body);
}

#[test]
fn a_line_stands_for_a_hand() {
    let v = |start: &str| format!("process v {{ k = param.lin(0, 1) {start}\n out = saw(110Hz) * k }}\nv -> out\n");
    same(&format!("{}0.3 -> v.k", v("0.9")), &v("0.3"));
}

/// What a send carries into a port is what it carries on a bus of its own, and the
/// order of the gain and the mask does not matter.
#[test]
fn a_send_carries_as_much_into_a_port_as_a_bus() {
    let play = format!("{BAND}\"<Am7 Dm7>\" |> voicing -> a\n\"1 ~ 1 1\" -> b\n");
    let wide = "process two(in: (audio, audio)) { out = in }\n";
    let bus = "process bus(in: audio) { out = in }\n";
    let stereo = "process bus(in: (audio, audio)) { out = in }\n";
    for mask in ["\"1 0 1 0.5\"", "\"<1 0>\"", "\"0 ~ [1 0 1] 1?\"", "(\"1 0 1\" |> fast(3) |> off(1/16, rev))"] {
        // A mono sound of three voices, into one lane and into two.
        same(&format!("{play}a * {mask} -> fx -> out"), &format!("{play}{bus}a -> bus\nbus * {mask} -> fx -> out"));
        same(&format!("{play}{wide}c * {mask} -> two -> out"), &format!("{play}{wide}c * {mask} -> out"));
        // Of a sound of several voices the last bit differs while the mask is between two
        // steps: into `out` each voice is scaled, into a port their sum is.
        let (port, out) = (render(&format!("{play}{wide}a * {mask} -> two -> out")), render(&format!("{play}{wide}a * {mask} -> out")));
        let off = port.iter().zip(&out).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(port.len() == out.len() && off <= 2.0 * f32::EPSILON, "{mask}: {off}");
        // A stereo one.
        same(&format!("{play}b * {mask} -> fx -> out"), &format!("{play}{stereo}b -> bus\nbus * {mask} -> fx -> out"));
        same(&format!("{play}{wide}b * {mask} -> two -> out"), &format!("{play}b * {mask} -> out"));
        // All three at once, either way round.
        for sound in ["b", "c"] {
            let sent = format!("{play}{sound} * 0.3 * {mask} |> pan(-0.4) -> out");
            same(&sent, &format!("{play}{sound} * {mask} * 0.3 |> pan(-0.4) -> out"));
            same(&sent, &format!("{play}{wide}{sound} * 0.3 * {mask} |> pan(-0.4) -> two -> out"));
        }
    }
    // Each send has its own, and each place.
    same(
        &format!("{play}a * \"1 0\" -> fx\na * 0.5 * \"0 1\" -> out\nc * \"0 1 1\" -> fx\nfx -> out"),
        &format!("{play}{bus}process bus2(in: audio) {{ out = in }}\na -> bus\nc -> bus2\nbus * \"1 0\" -> fx\n\
                  bus2 * \"0 1 1\" -> fx\na * 0.5 * \"0 1\" -> out\nfx -> out"),
    );
}

/// The host's input takes a gain and a mask as a process does.
#[test]
fn live_takes_a_gain_and_a_mask() {
    let play = |src: &str| {
        let module = fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("{}\n{src}", fugue_compiler::render_diagnostics(src, &e)));
        let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("builds");
        let (mut out, live) = (vec![0.0; 96_000], (0..96_000).map(|i| (i % 97) as f32 / 97.0 - 0.5).collect::<Vec<_>>());
        out.chunks_mut(300).zip(live.chunks(300)).for_each(|(out, live)| engine.step_block_live(live, out));
        assert!(out.iter().any(|v| v.abs() > 0.1), "silent");
        out
    };
    let wire = "process wire(in: audio) { out = in }\n";
    for carried in ["* 0.5", "* \"1 0 1 1\"", "* 0.5 * \"1 ~ 0.3 1\"", "* \"1 ~ 0.3 1\" * 0.5"] {
        assert_eq!(play(&format!("{wire}live {carried} -> wire -> out")), play(&format!("{wire}live -> wire\nwire {carried} -> out")), "{carried}");
    }
}
