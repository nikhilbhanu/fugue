//! Type-checker tests (surface).
//!
//! Two categories: (1) the spec example must check clean; (2) dimensional
//! and arity mismatches must be rejected with a useful message.
//!
//! These exercise the checker through the frontend (`fugue_compiler::compile`):
//! on success the `LoweredPatch` carries the lowered IR (`.ir`); on failure
//! the `Vec<Diagnostic>` carries the checker's error text in `.message`.

use fugue_compiler::Diagnostic;
use fugue_compiler::lower::LoweredPatch;

/// Compile a source through the frontend. `Ok` is a
/// `LoweredPatch`; `Err` is the checker's diagnostics.
fn parse_and_check(src: &str) -> Result<LoweredPatch, Vec<Diagnostic>> {
    fugue_compiler::compile(src)
}

/// Declared-param count (params live in the lowered IR manifest).
fn param_count(p: &LoweredPatch) -> usize {
    p.ir.params.params.len()
}

/// Join all diagnostic messages into one string for substring assertions.
fn messages(errs: &[Diagnostic]) -> String {
    errs.iter()
        .map(|e| e.message.clone())
        .collect::<Vec<_>>()
        .join(" | ")
}

// ─── happy path: spec example checks clean ────────────────────────────────

#[test]
fn spec_example_checks_clean() {
    // Six declared params, and one for the `gate` port.
    let src = r#"
process main(gate) {
    freq    = param.lin(20Hz, 5kHz)  440Hz |> smooth(5ms)
    fc      = param.lin(20Hz, 20kHz) 2kHz  |> smooth(10ms)
    q       = param.lin(0.1, 10)     0.7
    drive   = param.lin(0.5, 5.0)    1.0
    attack  = param.lin(1ms, 1s)     10ms
    release = param.lin(10ms, 4s)    300ms

    source = saw_naive(freq)
    filt   = source |> lpf(fc, q)
    shape  = filt   |> tanh(drive)
    amp    = ar(attack, release, gate)
    out    = shape * amp
}
main -> out
"#;
    let p = parse_and_check(src).expect("spec example should type-check clean");
    assert_eq!(param_count(&p), 7);
}

// ─── dimensional rejection ────────────────────────────────────────────────

#[test]
fn pipeline_rejects_time_into_freq_slot() {
    // `lpf` wants (Audio, Freq, Real). Threading `attack: Time` into
    // the Freq slot is a unit error.
    let src = r#"
process main(in: audio) {
    attack = param.lin(1ms, 1s) 10ms
    q      = param.lin(0.1, 10) 0.7
    source = saw_naive(440Hz)
    out    = source |> lpf(attack, q)
}
live -> main -> out
"#;
    let errs = parse_and_check(src).expect_err("should reject Time in Freq slot");
    let combined = messages(&errs);
    assert!(
        combined.contains("Quantity<Hz>") && combined.contains("Quantity<s>"),
        "expected dimensional error mentioning Hz vs s, got: {combined}"
    );
}

#[test]
fn binary_add_of_freq_and_time_is_rejected() {
    let src = r#"
process main {
    fc     = param.lin(20Hz, 5kHz) 1kHz
    attack = param.lin(1ms, 1s)    10ms
    out    = saw_naive(fc + attack)
}
"#;
    let errs = parse_and_check(src).expect_err("Freq + Time must be a unit error");
    let combined = messages(&errs);
    assert!(
        combined.contains("Quantity<Hz>") && combined.contains("Quantity<s>"),
        "got: {combined}"
    );
}

// ─── unknown identifier / function ────────────────────────────────────────

#[test]
fn unknown_identifier_errors() {
    let src = "process main { out = saw_naive(unknown_param) }";
    let errs = parse_and_check(src).expect_err("unknown ident");
    assert!(messages(&errs).contains("unknown_param"));
}

#[test]
fn unknown_function_errors() {
    let src = "process main { out = bogus_filter(440Hz) }";
    let errs = parse_and_check(src).expect_err("unknown function");
    assert!(messages(&errs).contains("bogus_filter"));
}

// ─── arg count ────────────────────────────────────────────────────────────

#[test]
fn wrong_arg_count_errors() {
    // saw takes one Freq arg.
    let src = "process main { out = saw_naive(440Hz, 0.5) }";
    let errs = parse_and_check(src).expect_err("too many args");
    let combined = messages(&errs);
    assert!(combined.contains("`saw_naive` takes 1 argument here, got 2"), "got: {combined}");
}

// ─── @N(input) type-checking ──────────────────────────────────────────────

#[test]
fn feedback_let_scopes_in_line_order_and_keeps_its_unit() {
    // A `let` is visible to later lines and after the block, with its own
    // type (here Hz, so it can feed a frequency slot); a wire above it
    // cannot see it.
    let ok = "process main(in: audio) { feedback { let fc = 200Hz + 0Hz * 1.0\n s = (in + s * 0.5) |> lpf(fc, 0.7) }\n out = s |> lpf(fc, 0.7) }\nlive -> main -> out";
    assert!(parse_and_check(ok).is_ok(), "{}", parse_and_check(ok).err().map(|e| messages(&e)).unwrap_or_default());
    let early = "process main(in: audio) { feedback { s = in + s * g\n let g = 0.5 }\n out = s }\nlive -> main -> out";
    let errs = parse_and_check(early).expect_err("g is not yet in scope");
    assert!(messages(&errs).contains("unknown identifier `g`"), "{}", messages(&errs));
}

#[test]
fn at_delay_checks_clean() {
    // @n(audio) preserves the input's type. Here the audio input is Real,
    // so the result is Real and check passes silently.
    let p = parse_and_check("process main(in: audio) { out = @128(in) }\nlive -> main -> out").expect("should check");
    assert_eq!(param_count(&p), 0);
}

// ─── fb feedback type-checking ────────────────────────────────────────────

#[test]
fn fb_binds_wire_name_in_body() {
    // `feedback y = body` binds `y` as the feedback wire (Real) inside
    // `body`; the binding checks clean if `y` is the only free ident.
    let p = parse_and_check("process main {\n  feedback y = 0.5 + y * 0.9\n  out = y\n}\nmain -> out")
        .expect("should check");
    assert_eq!(param_count(&p), 0);
}

#[test]
fn bare_underscore_is_unbound() {
    // `_` is not a special feedback-wire symbol — the `feedback` binding
    // names its wire explicitly — so a bare `_` is an ordinary unbound ident.
    let errs = parse_and_check("process main { out = _ + 0.5 }")
        .expect_err("`_` is unbound here");
    let combined = messages(&errs);
    assert!(
        combined.contains("unknown identifier") && combined.contains("_"),
        "expected unknown-identifier on `_`, got: {combined}"
    );
}

// ─── banks: width inference (docs/DESIGN.md §14 Checking) ─────────────────────────
//
// These exercise the checker directly (`parse → plan → check`), bypassing the
// lowerer, and read the widths it infers.

use fugue_compiler::check::CheckOutput;

/// `parse → plan → check`, returning the width-annotated [`CheckOutput`].
fn check_widths(src: &str) -> CheckOutput {
    let file = fugue_compiler::parser::parse(src).expect("parse");
    let plan = fugue_compiler::plan::plan(&file).expect("plan");
    fugue_compiler::check::check(&plan).unwrap_or_else(|e| {
        let msgs = e.iter().map(|c| c.message.clone()).collect::<Vec<_>>().join(" | ");
        panic!("check should be clean, got: {msgs}");
    })
}

/// The inferred width of `voice.binding`.
fn width_of(out: &CheckOutput, voice: &str, binding: &str) -> usize {
    *out
        .widths
        .get(voice)
        .and_then(|m| m.get(binding))
        .unwrap_or_else(|| panic!("no width recorded for `{voice}.{binding}`"))
}

/// `parse → plan → check`, expecting check errors; returns them joined.
fn check_errors(src: &str) -> String {
    let file = fugue_compiler::parser::parse(src).expect("parse");
    let plan = fugue_compiler::plan::plan(&file).expect("plan");
    let errs: Vec<fugue_compiler::Diagnostic> = fugue_compiler::check::check(&plan).expect_err("expected check errors");
    errs.iter().map(|c| c.message.clone()).collect::<Vec<_>>().join(" | ")
}

#[test]
fn bank_construction_width_is_lane_count() {
    // `(l, m, r)` — three lanes travelling together (docs/DESIGN.md §14 Widths).
    let out = check_widths("process main(in: audio) { s = (in, in, in)\n out = in }\nlive -> main -> out");
    assert_eq!(width_of(&out, "main", "s"), 3);
}

#[test]
fn out_tuple_is_width_two() {
    // `out = (l, r)` falls out of bank construction as width 2 — stereo.
    let out = check_widths("process main(in: audio) { out = (in, in) }\nlive -> main -> out");
    assert_eq!(width_of(&out, "main", "out"), 2);
}

#[test]
fn scalar_broadcasts_into_a_vector_param() {
    // A width-1 `in` widens to 4 when a 4-wide vector param drives the path.
    let out = check_widths("process main(in: audio) { d = in |> delay([1ms,2ms,3ms,4ms])\n out = in }\nlive -> main -> out");
    assert_eq!(width_of(&out, "main", "d"), 4);
}

#[test]
fn zip_width_mismatch_is_an_error() {
    let msg = check_errors(
        "process main(in: audio) { bad = [1,2,3,4,5,6,7,8] * [1,2,3,4,5,6,7]\n out = in }\nlive -> main -> out",
    );
    assert!(
        msg.contains("width mismatch: 8-wide × 7-wide"),
        "got: {msg}"
    );
}

#[test]
fn non_homogeneous_unit_vector_literal_is_an_error() {
    // `[1ms, 2kHz]` mixes units — rejected (docs/DESIGN.md §14 Const data).
    let msg = check_errors("process main(in: audio) { d = in |> delay([1ms, 2kHz])\n out = in }\nlive -> main -> out");
    assert!(msg.contains("mixes units"), "got: {msg}");
}

#[test]
fn fan_widens_mono_to_n() {
    let out = check_widths("process main(in: audio) { s = in |> fan(8)\n out = in }\nlive -> main -> out");
    assert_eq!(width_of(&out, "main", "s"), 8);
}

#[test]
fn fan_on_a_bank_is_an_error() {
    let msg = check_errors(
        "process main(in: audio) { s = in |> fan(4)\n bad = s |> fan(2)\n out = in }\nlive -> main -> out",
    );
    assert!(msg.contains("widens a mono input"), "got: {msg}");
}

#[test]
fn fan_non_literal_n_is_an_error() {
    let msg = check_errors("process main(in: audio) { bad = in |> fan(in)\n out = in }\nlive -> main -> out");
    assert!(
        msg.contains("N must be a whole constant from 1 to 64"),
        "got: {msg}"
    );
}

#[test]
fn mix_maps_input_width_to_matrix_rows() {
    // `H8` is 8×8 → an 8-wide input mixes to 8 lanes.
    let out = check_widths(
        "H8 = hadamard(8)\nprocess main(in: audio) { s = in |> fan(8) |> mix(H8)\n out = in }\nlive -> main -> out",
    );
    assert_eq!(width_of(&out, "main", "s"), 8);
}

#[test]
fn mix_wrong_input_width_is_an_error() {
    let msg = check_errors(
        "H8 = hadamard(8)\nprocess main(in: audio) { bad = in |> fan(4) |> mix(H8)\n out = in }\nlive -> main -> out",
    );
    assert!(
        msg.contains("mix(H8) expects an 8-wide input, got 4-wide")
            && msg.contains("does not broadcast"),
        "got: {msg}"
    );
}

#[test]
fn mix_without_a_matrix_says_what_it_takes() {
    for call in ["mix(in, 0.5)", "mix(in, in, 0.5)", "mix(in)", "mix()", "in |> mix(H)"] {
        let msg = check_errors(&format!("process main(in: audio) {{ out = {call} }}\nlive -> main -> out"));
        assert!(msg.contains("`mix(M)` takes a list and a matrix"), "{call}: {msg}");
    }
}

#[test]
fn a_matrix_row_is_a_list_as_wide_as_the_matrix() {
    // `M[k]` stands where a list may: named, on either side, or widening one wire.
    let out = check_widths(
        "H8 = hadamard(8)\nprocess main(in: audio) { s = in |> fan(8)\n row = H8[0]\n d = sum(s * row)\n w = H8[7] * in\n out = d }\nlive -> main -> out",
    );
    assert_eq!(width_of(&out, "main", "row"), 8);
    assert_eq!(width_of(&out, "main", "d"), 1);
    assert_eq!(width_of(&out, "main", "w"), 8);
    let msg = check_errors("H8 = hadamard(8)\nprocess main(in: audio) { out = sum((in, in) * H8[0]) }\nlive -> main -> out");
    assert!(msg.contains("width mismatch: 2-wide × 8-wide"), "got: {msg}");
}

#[test]
fn bank_lane_extraction_is_width_one() {
    let out = check_widths("process main(in: audio) { s = in |> fan(4)\n l = s[2]\n out = in }\nlive -> main -> out");
    assert_eq!(width_of(&out, "main", "l"), 1);
}

#[test]
fn bank_lane_out_of_range_is_an_error() {
    let msg = check_errors("process main(in: audio) { s = in |> fan(4)\n bad = s[9]\n out = in }\nlive -> main -> out");
    assert!(msg.contains("a list of 4 is a whole number from 0 to 3"), "got: {msg}");
}

#[test]
fn feedback_bank_width_inferred_through_mix() {
    // The FDN shape: `y` is forced to width 8 by both `fan(8)|>delay([8])` and
    // `y |> mix(H8)` — the fixpoint resolves it (docs/DESIGN.md §14 Feedback banks).
    // Single-wire `feedback y = …`; a one-binding `feedback { }` block is the
    // same statement (the parser desugars it).
    let src = "\
H8 = hadamard(8)
process main(in: audio) {
    feedback y = delay(in |> fan(8), [7ms,3ms,12ms,5ms,14ms,2ms,10ms,6ms])
                   + (y |> mix(H8)) * 0.5
    out = in
}
live -> main -> out
";
    let out = check_widths(src);
    assert_eq!(width_of(&out, "main", "y"), 8);
}

#[test]
fn scalar_fdn_feedback_block_stays_width_one() {
    // The FDN written out line by line (`examples/effects/spacestation.fugue`): scalar
    // feedback wires cross-coupled through `sum((y0, …) * M[k])` are each one wide.
    let src = "\
H2 = hadamard(2)
process main(in: audio) {
    feedback {
        y0 = delay(in + sum((y0, y1) * H2[0]), 10ms)
        y1 = delay(in + sum((y0, y1) * H2[1]), 12ms)
    }
    out = in
}
live -> main -> out
";
    let out = check_widths(src);
    assert_eq!(width_of(&out, "main", "y0"), 1);
    assert_eq!(width_of(&out, "main", "y1"), 1);
}

#[test]
fn feedback_scalar_defaults_to_width_one() {
    let out = check_widths("process main(in: audio) { feedback y = 0.5 + y * 0.9\n out = y }\nlive -> main -> out");
    assert_eq!(width_of(&out, "main", "y"), 1);
}

#[test]
fn out_wider_than_two_is_an_error() {
    let msg = check_errors("process main(in: audio) { out = (in, in, in) }\nlive -> main -> out");
    assert!(
        msg.contains("hardware out is stereo"),
        "got: {msg}"
    );
}

#[test]
fn stereo_stage_checks_at_width_two() {
    // `pan` still checks (its output is width 2), directly at `out`.
    let out = check_widths("process main(in: audio) { out = in |> pan(0.3) }\nlive -> main -> out");
    assert_eq!(width_of(&out, "main", "out"), 2);
}

#[test]
fn pan_on_a_bank_is_an_error() {
    let msg = check_errors("process main(in: audio) { out = (in |> fan(2)) |> pan(0.3) }\nlive -> main -> out");
    assert!(msg.contains("`pan` places one mono sound, and this is 2 wide"), "got: {msg}");
}

#[test]
fn a_list_of_uneven_items_is_an_error() {
    // The items of a list are all as wide: a mono one is not spread, nor are
    // the lanes of the other poured out.
    let msg = check_errors(
        "process main(in: audio) { s = in |> fan(2)\n bad = (s, in)\n out = in }\nlive -> main -> out",
    );
    assert!(msg.contains("the first is 2 wide and this one 1"), "got: {msg}");
}

#[test]
fn north_star_reverb_checks_clean() {
    // The reverb of docs/DESIGN.md §14 must check clean. The doc's
    // single-binding `feedback { y = … }` block is written here as single-wire
    // `feedback y = …`; the two are equivalent (the parser desugars a
    // one-binding block to the single-wire form), so width inference is
    // identical. The block form lowers in `tests/lower.rs`.
    let src = r#"
H8 = hadamard(8)
W  = [[1,0,1,0,1,0,1,0],
      [0,1,0,1,0,1,0,1]]

process main(in: audio) {
    g    = 0.85
    damp = 5kHz

    s1 =  in |> fan(8) |> delay([7ms,3ms,12ms,5ms,14ms,2ms,10ms,6ms])  |> mix(H8)
    s2 = (s1 |> delay([23ms,13ms,29ms,17ms,11ms,26ms,15ms,21ms]))
             * [1,-1,1,1,-1,1,-1,1]                                     |> mix(H8)
    s3 = (s2 |> delay([42ms,55ms,29ms,49ms,33ms,59ms,38ms,51ms]))
             * [-1,1,1,-1,1,-1,1,1]                                     |> mix(H8)
    s4 = (s3 |> delay([78ms,61ms,104ms,88ms,69ms,96ms,58ms,110ms]))
             * [1,1,-1,1,-1,1,1,-1]                                     |> mix(H8)

    feedback y = delay(s4 + lpf(y |> mix(H8), damp, 0.5) * g,
                       [120ms,128ms,139ms,149ms,158ms,172ms,184ms,198ms])

    out = (y |> mix(W)) * 0.25
}
live -> main -> out
"#;
    let out = check_widths(src);
    assert_eq!(width_of(&out, "main", "s1"), 8);
    assert_eq!(width_of(&out, "main", "s4"), 8);
    assert_eq!(width_of(&out, "main", "y"), 8);
    assert_eq!(width_of(&out, "main", "out"), 2);
}

// ─── trig-typed stage args take body-computed Real signals ────────────────

#[test]
fn tape_trig_accepts_a_comparison_and_real_literals() {
    let ok = r#"
process main(in: audio) {
    gp = phasor(4Hz)
    out = in |> tape(1.0, 2s, 0.5s, -1.0, (gp < @1(gp)))
}
live -> main -> out
"#;
    parse_and_check(ok).unwrap_or_else(|e| panic!("tape should check: {}", messages(&e)));
    // `len` / `pos` are times: a bare Real there is still a unit error.
    let bad = "process main(in: audio) { out = in |> tape(1.0, 2.0, 0.5s, 1.0, 0.0) }\nlive -> main -> out";
    assert!(messages(&parse_and_check(bad).err().unwrap_or_default()).contains("expected"));
}

/// A name is bound once per body: `lower` lowers `out` after every other
/// binding while `check` reads in order, so a rebinding after `out` would
/// let the checked and the lowered `out` differ (here a declared stereo `out`
/// lowering to mono).
#[test]
fn a_name_bound_twice_in_one_body_is_refused() {
    let src = "process main() -> (audio, audio) {
    b = sine(110Hz) * 0.5
    a = (sine(220Hz), sine(330Hz)) * 0.25
    out = a
    a = b
}";
    let errs = fugue_compiler::compile_to_module(src).expect_err("a rebinding compiles");
    assert_eq!(errs.len(), 1, "{:?}", errs.iter().map(|e| &e.message).collect::<Vec<_>>());
    assert_eq!(errs[0].message, "`a` is bound twice in this body; a name is bound once, so give the second its own name");
    assert_eq!(&src[errs[0].span.clone()], "a = b");
    // Also through `feedback`, and for `out` itself.
    for (body, name) in [
        ("feedback a = a * 0.5 + 0.1\n    a = 0.2\n    out = a", "a"),
        ("out = 0.1\n    out = 0.2", "out"),
    ] {
        let src = format!("process main() {{\n    {body}\n}}\nmain -> out");
        let errs = fugue_compiler::compile_to_module(&src).expect_err(body);
        let msgs: Vec<_> = errs.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(msgs, [format!("`{name}` is bound twice in this body; a name is bound once, so give the second its own name")]);
    }
}
