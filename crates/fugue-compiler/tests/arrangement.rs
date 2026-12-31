//! Arrangement-level lowering tests (route surface).
//!
//! Covers `tempo = N bpm`, named `process X(trig) { … }` voice definitions,
//! and `"pattern" -> voice` routes. Each test asserts the structural shape of
//! the `fugue_module::Module` produced by `compile_to_module` — voices land in
//! `exports.processes`, routes in `module.schedule`, the transport in
//! `module.transport`.

use fugue_module::Module;
use fugue_module::module::{PatternExpr, RouteSource, RouteTarget, ScheduleNode};

fn compile_ok(src: &str) -> Module {
    match fugue_compiler::compile_to_module(src) {
        Ok(m) => m,
        Err(diags) => {
            for d in &diags {
                eprintln!("{}: {}", d.span.start, d.message);
            }
            panic!("compile_to_module failed on:\n{src}");
        }
    }
}

/// Voice (exported process) names, in arrangement order.
fn voice_names(m: &Module) -> Vec<String> {
    m.exports.processes.iter().map(|p| p.name.clone()).collect()
}

#[test]
fn single_process_module_becomes_single_voice_arrangement() {
    let src = r#"
        process main {
            freq = param.lin(20Hz, 5kHz) 440Hz
            out  = saw_naive(freq)
        }
    "#;
    let m = compile_ok(src);
    assert_eq!(voice_names(&m), vec!["main"]);
    assert!(m.schedule.is_none(), "no drives ⇒ no schedule");
    assert_eq!(m.transport.expect("transport").bpm, 120.0); // default
}

#[test]
fn transport_decl_sets_bpm() {
    let src = r#"
        tempo = 92bpm
        process main { out = saw_naive(440Hz) }
        main -> out
    "#;
    let m = compile_ok(src);
    assert_eq!(m.transport.expect("transport").bpm, 92.0);
}

#[test]
fn voice_decl_produces_independent_voice() {
    let src = r#"
        process kick(trig) {
            freq = param.lin(20Hz, 200Hz) 55Hz
            out  = saw_naive(freq)
        }
        kick -> out
    "#;
    let m = compile_ok(src);
    assert_eq!(voice_names(&m), vec!["kick"]);
    // The voice carries the (namespaced) declared param plus the
    // synthesized `trig` gate param.
    let names: Vec<_> = m.signal.params.params.iter().map(|p| p.name.clone()).collect();
    assert!(names.contains(&"kick.freq".to_string()), "got: {names:?}");
}

#[test]
fn multiple_voices_parse_independently() {
    let src = r#"
        process kick(trig) { out = saw_naive(55Hz) }
        process bass(trig) { out = saw_naive(110Hz) }
        "1 ~ ~ 1" -> kick
        "~ 1 ~ 1" -> bass
        kick -> out
        bass -> out
    "#;
    let m = compile_ok(src);
    assert_eq!(voice_names(&m), vec!["kick", "bass"]);
}

#[test]
fn binding_records_pattern_source() {
    let src = r#"
        process kick(trig) { out = saw_naive(55Hz) }
        "1 ~ ~ 1" -> kick
    "#;
    let m = compile_ok(src);
    let sched = m.schedule.as_ref().expect("schedule populated");
    assert_eq!(sched.bindings.len(), 1);
    assert!(matches!(&sched.bindings[0].identity.target, RouteTarget::Voice { name, .. } if name == "kick"));
    // The `trig` arg synthesizes the canonical `<voice>.trig` impulse port.
    assert!(m.signal.params.params.iter().any(|p| p.name == "kick.trig"));
    // The mini-notation source rides on the lifted PatternDef.
    let PatternExpr::Mini { source, .. } = &m.patterns[0].expr else {
        panic!("expected a Mini pattern");
    };
    assert_eq!(source, "1 ~ ~ 1");
}

#[test]
fn duplicate_voice_name_errors() {
    // Two `process kick(...)` defs would double-register the voice and its
    // synthesized gate param; surface the conflict at lower-time.
    let src = r#"
        process kick(trig) { out = saw_naive(55Hz) }
        process kick(trig) { out = saw_naive(60Hz) }
    "#;
    let said = messages(&compile_err(src));
    assert!(said.contains("process `kick` is defined twice"), "{said}");
}

#[test]
fn a_process_may_call_the_builtin_of_its_own_name() {
    // Inside `process karplus`, `karplus(…)` is the stdlib stage, not the process.
    let src = r#"
        process karplus(trig) {
            out = karplus(220Hz, 0.9, trig)
        }
        karplus -> out
    "#;
    let m = compile_ok(src);
    assert_eq!(voice_names(&m), vec!["karplus"]);
}

// ── Routes (docs/DESIGN.md §1) ─────────────────────────────────────────────

#[test]
fn route_drives_a_voice() {
    // `"pat" -> voice -> out` is the drive `pat -> kick` plus an explicit master
    // send `kick -> out`. The drive carries a lifted Mini pattern + synthesized
    // gate into the voice's trig port.
    let src = r#"
        process kick(trig) { out = saw_naive(55Hz) }
        "1 ~ ~ 1" -> kick -> out
    "#;
    let m = compile_ok(src);
    let sched = m.schedule.as_ref().expect("route populates the schedule");
    // One drive (Voice target) + one explicit Out send.
    assert!(
        sched
            .bindings
            .iter()
            .any(|b| matches!(&b.identity.target, RouteTarget::Voice { name, .. } if name == "kick")),
        "a drive binding targeting kick"
    );
    assert!(
        sched
            .bindings
            .iter()
            .any(|b| matches!(&b.identity.target, RouteTarget::Out)),
        "the `-> out` chain segment lifts an explicit master send"
    );
    assert!(m.signal.params.params.iter().any(|p| p.name == "kick.trig"));
    let PatternExpr::Mini { source, .. } = &m.patterns[0].expr else {
        panic!("expected a Mini pattern");
    };
    assert_eq!(source, "1 ~ ~ 1");
}

#[test]
fn a_voice_is_sent_to_out() {
    // `voice -> out` lifts a `Process -> Out` binding at unity gain
    // (docs/DESIGN.md §3.5).
    let src = r#"
        process drone() { out = saw_naive(110Hz) }
        drone -> out
    "#;
    let m = compile_ok(src);
    assert_eq!(voice_names(&m), vec!["drone"]);
    let sched = m.schedule.as_ref().expect("`-> out` populates the schedule");
    assert!(
        sched
            .bindings
            .iter()
            .any(|b| matches!(&b.identity.target, RouteTarget::Out)),
        "bare `voice -> out` lifts a Process -> Out send"
    );
}

#[test]
fn route_to_unknown_voice_errors() {
    let src = r#"
        process kick(trig) { out = saw_naive(55Hz) }
        "1 ~ ~ 1" -> bass -> out
    "#;
    let said = messages(&compile_err(src));
    assert!(said.contains("no process named `bass`"), "{said}");
}

#[test]
fn pipe_combinator_lowers_to_structured_pattern() {
    // `"1 ~ 1 ~" |> every(4, rev)` ⇒ Every { transform: Rev{Mini}, child: Mini }.
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 ~ 1 ~" |> every(4, rev) -> blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Every { period, transform, child } = &m.patterns[0].expr else {
        panic!("expected Every, got {:?}", m.patterns[0].expr);
    };
    assert_eq!(*period, 4);
    assert!(matches!(**transform, PatternExpr::Rev { .. }), "transform is rev");
    assert!(matches!(**child, PatternExpr::Mini { .. }), "child is the base quote");
}

#[test]
fn pipe_chain_nests_combinators() {
    // `|> fast(2) |> degrade` left-associates: Degrade{Fast{Mini}}.
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 ~" |> fast(2) |> degrade -> blip
        blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Degrade { prob, child } = &m.patterns[0].expr else {
        panic!("outer is degrade");
    };
    assert_eq!(*prob, 0.5, "bare degrade is degrade_by(0.5)");
    assert!(matches!(**child, PatternExpr::Fast { .. }), "inner is fast(2)");
}

#[test]
fn octave_lowers_to_constant_value_lift() {
    // `"a4" |> octave(1)` ⇒ Lift2{Mul, Mini, Pure(Real 2.0)} — the value lift
    // the note S&H carries to pitch (×2^k).
    let src = r#"
        process lead(note, trig) { out = saw_naive(note) }
        "a4" |> octave(1) -> lead
        lead -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Lift2 { op, lhs, rhs } = &m.patterns[0].expr else {
        panic!("expected Lift2, got {:?}", m.patterns[0].expr);
    };
    assert!(matches!(op, fugue_module::module::LiftOp::Mul), "octave multiplies");
    assert!(matches!(**lhs, PatternExpr::Mini { .. }), "lhs is the base quote");
    assert!(
        matches!(**rhs, PatternExpr::Pure {
            atom: fugue_module::module::PatternAtom::Real { value } } if (value - 2.0).abs() < 1e-9),
        "rhs is the 2^1 factor"
    );
}

#[test]
fn voicing_lowers_to_a_voicing_node() {
    // `chords |> voicing` ⇒ Voicing{Mini} — the chord quote stays a Mini the
    // runtime parses as Pattern<Chord>.
    let src = r#"
        process pad(note, trig) voices 5 { out = saw_naive(note) }
        "<Bbm9 Fm9>" |> voicing -> pad
        pad -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Voicing { child } = &m.patterns[0].expr else {
        panic!("expected Voicing, got {:?}", m.patterns[0].expr);
    };
    assert!(matches!(**child, PatternExpr::Mini { .. }), "child is the chord quote");
}

#[test]
fn n_const_lowers_to_chord_tone_with_a_pure_index() {
    // `chords |> n(0)` ⇒ ChordTone{ index: Pure(Int 0), child: Mini } — the root.
    let src = r#"
        process bass(note, trig) { out = saw_naive(note) }
        "<Bbm9 Fm9>" |> n(0) -> bass
        bass -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::ChordTone { index, child } = &m.patterns[0].expr else {
        panic!("expected ChordTone, got {:?}", m.patterns[0].expr);
    };
    assert!(
        matches!(**index, PatternExpr::Pure {
            atom: fugue_module::module::PatternAtom::Int { value: 0 } }),
        "n(0) is a constant root index"
    );
    assert!(matches!(**child, PatternExpr::Mini { .. }));
}

#[test]
fn n_pattern_lowers_to_chord_tone_with_a_mini_index() {
    // `chords |> n("0 2 4")` ⇒ ChordTone{ index: Mini, child: Mini } — the
    // index quote carries the rhythm.
    let src = r#"
        process lead(note, trig) { out = saw_naive(note) }
        "Bbm9" |> n("0 2 4") -> lead
        lead -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::ChordTone { index, .. } = &m.patterns[0].expr else {
        panic!("expected ChordTone, got {:?}", m.patterns[0].expr);
    };
    assert!(matches!(**index, PatternExpr::Mini { .. }), "n(\"…\") index is a quote");
}

#[test]
fn palindrome_lowers_to_cat_of_rev() {
    // palindrome = slowcat [p, rev p] — Cat{[Mini, Rev{Mini}]}, no new node.
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 2 3" |> palindrome -> blip
        blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Cat { children } = &m.patterns[0].expr else {
        panic!("palindrome is a slowcat");
    };
    assert_eq!(children.len(), 2);
    assert!(matches!(children[0], PatternExpr::Mini { .. }));
    assert!(matches!(children[1], PatternExpr::Rev { .. }));
}

#[test]
fn off_lowers_to_stack_of_shifted_overlay() {
    // off(1/8, rev) = stack [p, rev (late 1/8 p)].
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 ~" |> off(1/8, rev) -> blip
        blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Stack { children } = &m.patterns[0].expr else {
        panic!("off is a stack");
    };
    assert_eq!(children.len(), 2);
    assert!(matches!(children[0], PatternExpr::Mini { .. }), "base passes through");
    // overlay = rev(shift) — rev wrapping a Shift.
    let PatternExpr::Rev { child } = &children[1] else { panic!("overlay is rev") };
    assert!(matches!(**child, PatternExpr::Shift { .. }), "rev wraps the shifted copy");
}

#[test]
fn iter_lowers_to_slowcat_of_shifts() {
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 2 3 4" |> iter(4) -> blip
        blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Cat { children } = &m.patterns[0].expr else {
        panic!("iter is a slowcat");
    };
    assert_eq!(children.len(), 4);
    assert!(children.iter().all(|c| matches!(c, PatternExpr::Shift { .. })));
}

#[test]
fn unsupported_combinator_errors() {
    // Tidal's `sometimes` is not in the language, so it must error at the host
    // expression, not silently drop.
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 ~ 1 ~" |> sometimes(rev) -> blip
    "#;
    let said = messages(&compile_err(src));
    assert!(said.contains("`sometimes` is not a transform of a pattern"), "{said}");
}

#[test]
fn chunk_lowers_to_a_chunk_node() {
    // `"1 2 3 4" |> chunk(4, rev)` ⇒ Chunk { n: 4, transform: Rev{Mini}, child:
    // Mini } — the transform applied to a copy of the base, like every.
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 2 3 4" |> chunk(4, rev) -> blip
        blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Chunk { n, transform, child } = &m.patterns[0].expr else {
        panic!("expected Chunk, got {:?}", m.patterns[0].expr);
    };
    assert_eq!(*n, 4);
    assert!(matches!(**transform, PatternExpr::Rev { .. }), "transform is rev");
    assert!(matches!(**child, PatternExpr::Mini { .. }), "child is the base quote");
}

#[test]
fn swing_by_lowers_with_an_exact_ratio() {
    // `"1 1 1 1" |> swing_by(1/3, 8)` ⇒ SwingBy { x: 1/3, n: 8, child: Mini } —
    // the off-beat delay is a rational, not a discretised float.
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 1 1 1" |> swing_by(1/3, 8) -> blip
        blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::SwingBy { x, n, child } = &m.patterns[0].expr else {
        panic!("expected SwingBy, got {:?}", m.patterns[0].expr);
    };
    assert_eq!((x.num, x.den), (1, 3), "off-beat delay is exactly 1/3");
    assert_eq!(*n, 8);
    assert!(matches!(**child, PatternExpr::Mini { .. }));
}

#[test]
fn swing_is_swing_by_one_third() {
    // `swing(n)` is Tidal's shorthand: swing_by(1/3, n).
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 1 1 1" |> swing(8) -> blip
        blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::SwingBy { x, n, .. } = &m.patterns[0].expr else {
        panic!("expected SwingBy, got {:?}", m.patterns[0].expr);
    };
    assert_eq!((x.num, x.den), (1, 3), "swing defaults to a 1/3 feel");
    assert_eq!(*n, 8);
}

#[test]
fn degradeby_lowers_to_degrade_with_prob() {
    // `degrade_by(p)` carries the explicit drop probability; `degrade` is p=0.5.
    let src = r#"
        process blip(trig) { out = saw_naive(330Hz) }
        "1 1 1 1" |> degrade_by(0.3) -> blip
        blip -> out
    "#;
    let m = compile_ok(src);
    let PatternExpr::Degrade { prob, .. } = &m.patterns[0].expr else {
        panic!("degrade_by lowers to Degrade");
    };
    assert_eq!(*prob, 0.3);
}

#[test]
fn value_pattern_modulates_a_param() {
    // `"200 600" -> bass.cut` lowers to a Modulate binding tying the value
    // pattern to the param `bass.cut` (docs/DESIGN.md §3.2).
    let src = r#"
        process bass(trig) {
            cut = param.log(60Hz, 700Hz) 200Hz
            out = saw_naive(cut)
        }
        "200 600" -> bass.cut
        bass -> out
    "#;
    let m = compile_ok(src);
    let sched = m.schedule.as_ref().expect("modulation populates the schedule");
    let modn = sched
        .bindings
        .iter()
        .find_map(|b| match &b.node {
            ScheduleNode::Route {
                source: RouteSource::Pattern { pattern },
                target: RouteTarget::Param { name, param, .. },
            } => Some((name.clone(), param.clone(), *pattern)),
            _ => None,
        })
        .expect("a Param-target Route binding");
    assert_eq!(modn.0, "bass"); // owning instance
    assert_eq!(modn.1, "bass.cut"); // the knob's address
    // Its pattern resolves to the lifted value pattern.
    let pd = &m.patterns[modn.2.0.0 as usize];
    assert!(matches!(pd.expr, PatternExpr::Mini { .. }));
}

#[test]
fn modulation_to_undeclared_param_errors() {
    // `bass.cut` with no `cut` param must error at the target.
    let src = r#"
        process bass(trig) { out = saw_naive(110Hz) }
        "200 800" -> bass.cut
    "#;
    let said = messages(&compile_err(src));
    assert!(said.contains("process `bass` has no param `cut`"), "{said}");
}

// ── Event-wire arbitration (docs/DESIGN.md §13 P5 / Decision 3) ─────────
//
// A voice's note span and its trig-onset list each have exactly one source, and
// `-> v.trig` is a mono-only concept. These are build-time spanned errors so the
// runtime never resolves a silent winner.

/// Diagnostics from a build that must fail.
fn compile_err(src: &str) -> Vec<fugue_compiler::Diagnostic> {
    match fugue_compiler::compile_to_module(src) {
        Ok(_) => panic!("expected a compile error on:\n{src}"),
        Err(diags) => diags,
    }
}

fn messages(diags: &[fugue_compiler::Diagnostic]) -> String {
    diags.iter().map(|d| d.message.clone()).collect::<Vec<_>>().join(" | ")
}

#[test]
fn bare_drive_and_note_route_on_same_voice_errors() {
    // Both create note spans; a voice takes one. The span points at the second
    // (conflicting) binding — the `.note` route.
    let src = "process lead(note, trig) { out = saw_naive(note) }\n\
               \"c e g\" -> lead\n\
               \"e g b\" -> lead.note\n";
    let diags = compile_err(src);
    let d = diags
        .iter()
        .find(|d| d.message.contains("already has a note source"))
        .expect("a note-source collision diagnostic");
    // Span carries the offending route (playground renders line:col + caret).
    assert!(src[d.span.clone()].contains("note"), "span slice: {:?}", &src[d.span.clone()]);
}

#[test]
fn two_note_routes_on_same_voice_error() {
    // Two `.note` routes both supply the note span.
    let src = r#"
        process lead(note, trig) { out = saw_naive(note) }
        "c e g" -> lead.note
        "e g b" -> lead.note
    "#;
    assert!(
        messages(&compile_err(src)).contains("already has a note source"),
        "two `.note` routes must collide"
    );
}

#[test]
fn two_bare_drives_on_same_voice_error() {
    // A second bare drive is refused as already driven.
    let src = r#"
        process lead(note, trig) { out = saw_naive(note) }
        "c e g" -> lead
        "e g b" -> lead
    "#;
    assert!(
        messages(&compile_err(src)).contains("already driven"),
        "a second bare drive must error"
    );
}

#[test]
fn two_trig_routes_on_same_voice_error() {
    // A voice has at most one trig-onset list.
    let src = r#"
        process lead(note, trig) { out = saw_naive(note) }
        "c e g" -> lead
        "1 0 1 1" -> lead.trig
        "1 1 0 1" -> lead.trig
    "#;
    assert!(
        messages(&compile_err(src)).contains("already has a trig source"),
        "a second `.trig` route must error"
    );
}

#[test]
fn trig_route_on_poly_voice_errors() {
    // Slide / re-strike is a one-engine concept — a `.trig` route needs a mono
    // voice, keyed on the DECLARED `voices N`, not the allocator.
    let src = r#"
        process pad(note, trig) voices 4 { out = saw_naive(note) }
        "1 0 1 1" -> pad.trig
    "#;
    assert!(
        messages(&compile_err(src)).contains("`pad` holds 4 voices, and each of its notes strikes by itself"),
        "a `.trig` route on `voices N` (N > 1) must error"
    );
}

#[test]
fn drive_plus_trig_route_on_mono_voice_compiles() {
    // The designed mid-span re-strike: a bare drive supplies the note spans, a
    // `.trig` route supplies its own onset list. Mono ⇒ allowed.
    let src = r#"
        process bass(note, trig) { out = saw_naive(note) }
        "c e g" -> bass
        "1 0 1 1" -> bass.trig
        bass -> out
    "#;
    let m = compile_ok(src);
    assert_eq!(voice_names(&m), vec!["bass"]);
}

/// Marked unheard: what reaches `out` by no road of sends. A send of nothing (`* 0`, a shut
/// mask) is a road; turning the knob of a process that is heard is not.
#[test]
fn what_reaches_out_by_no_road_is_marked_unheard() {
    let processes = "process a { out = saw(110Hz) }\nprocess b(in: audio, by: audio) { k = param.lin(0, 1) 0.5\n out = in * by * k }\n\
        process c(in: audio) { out = in }\n";
    let unheard = |score: &str| -> Vec<String> {
        let m = compile_ok(&format!("{processes}{score}"));
        m.exports.processes.into_iter().filter(|p| p.unheard).map(|p| p.name).collect()
    };
    for (score, want) in [
        ("", vec!["a", "b", "c"]),
        ("a -> out", vec!["b", "c"]),
        ("a * 0 -> out", vec!["b", "c"]),
        ("a * \"0\" -> out", vec!["b", "c"]),
        // Through others, by any port, whichever line is first.
        ("a -> c\na -> b.by\nc -> b.in\nb -> out", vec![]),
        ("b -> out\nc -> b.in\na -> b.by\na -> c", vec![]),
        // A road that ends in the air, beside one that does not.
        ("a -> b.in\na -> b.by\nb -> c\na -> out", vec!["b", "c"]),
        ("live -> c -> out", vec!["a", "b"]),
        ("live -> c", vec!["a", "b", "c"]),
        // A signal on a knob is no send, into either kind.
        ("sine(1Hz) * 0.1 + 0.5 -> b.k\na -> out", vec!["b", "c"]),
    ] {
        assert_eq!(unheard(score), want, "{score}");
    }
}

/// A score line that starts with `-`, `(` or `[` is a statement of its own, and
/// does not run on from the line above (`k -1`, `k(…)`). Any other operator goes on.
#[test]
fn a_statement_ends_at_a_line_that_starts_with_a_value() {
    let v = "process k(trig) { az = param.lin(-2, 2) 0\n out = karplus(220Hz, 0.9, trig) * az }\n";
    let routes = |score: &str| {
        let m = compile_ok(&format!("{v}{score}"));
        m.schedule.expect("a schedule").bindings.len()
    };
    for score in [
        "\"1 ~\" -> k\n-1 -> k.az",
        "\"1 ~\" -> k // a\n/* b */ -sine(1Hz) -> k.az",
        "\"1 ~\" -> k\n(sine(1Hz) + 1) * 0.5 -> k.az",
        "\"1 ~\" -> k; -1 -> k.az",
        "\"1 ~\" -> k\nlfo = sine(1Hz)\n-lfo -> k.az",
    ] {
        assert_eq!(routes(score), 2, "{score}");
    }
    assert_eq!(routes("0.5\n+ sine(1Hz) *\n-0.5\n-> k.az"), 1);
    assert_eq!(routes("\"0 1\"\n|> fast(2)\n-> k.az"), 1);
    assert_eq!(routes("(0.5\n- sine(1Hz)) -> k.az"), 1);

    for score in ["0.5\n- sine(1Hz) -> k.az", "lfo = 0.5\n- sine(1Hz)"] {
        let errs = compile_err(&format!("{v}{score}"));
        assert!(errs[0].message.contains("a line that starts with `-`, `(` or `[` is a statement of its own"), "{}", errs[0].message);
    }
}
