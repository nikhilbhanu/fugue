//! Cross-crate parity test: `fugue_stdlib::registry::STAGES` must match
//! `fugue_compiler::stdlib_sigs::registry()` on stage names and arities.
//!
//! A stage is declared in two places: the runtime registry (`STAGES`, from
//! `declare_stages!` in `fugue-stdlib`) and the compiler's signature table
//! (`stdlib_sigs::registry()`, which the checker reads). Declaring it in one
//! and not the other compiles fine and fails later:
//!
//! - in `STAGES` but not in `stdlib_sigs`: the checker rejects every call to
//!   it as an unknown function;
//! - in `stdlib_sigs` but not in `STAGES`: the lowerer emits an
//!   `Op::Stage { name }` that `fugue-eval`'s `build_stage` refuses when the
//!   engine is built;
//! - an arity mismatch: arguments wired to the wrong ports.
//!
//! Together with `fugue-stdlib`'s `tests/stage_extremes.rs`, which builds
//! every registry name, the drift paths are caught at test time.

use fugue_compiler::stdlib_sigs;
use fugue_stdlib::registry::STAGES;

/// Every name in `fugue_stdlib::registry::STAGES` has a matching
/// `stdlib_sigs::registry()` entry with the same *visible* arity.
///
/// "Visible" arity means: count `ports` whose `PortKind` is reachable from
/// surface code. `PortKind::SampleClock` and `Residue` are auto-attached by lowering and
/// not user-visible; `PortKind::ConstSeedU32` is consumed at build time and
/// not stepped through at runtime, but it *is* visible to the type checker
/// (which routes it through the surface signature). So the visible arity
/// counts what `PortKind::is_written` says.
#[test]
fn every_registry_stage_has_a_matching_signature() {
    let sigs = stdlib_sigs::registry();
    for meta in STAGES {
        let visible_arity = meta
            .ports
            .iter()
            .filter(|p| p.is_written())
            .count();
        let sig = sigs.get(meta.name).unwrap_or_else(|| {
            panic!(
                "registry has stage `{}` but stdlib_sigs::registry() does \
                 not — adding the stage to the registry without a signature \
                 means the type checker rejects every call to it.",
                meta.name
            )
        });
        assert_eq!(
            sig.args.len(),
            visible_arity,
            "stage `{}`: registry declares {} written ports, but stdlib_sigs::registry() declares {} args. \
             The lowerer would silently pad or drop arguments.",
            meta.name,
            visible_arity,
            sig.args.len()
        );
    }
}

/// Every name in `stdlib_sigs::registry()` has a matching `STAGES` entry.
///
/// Reverse direction: a signature without a registry row means fugue
/// lowers an `Op::Stage { name }` that `fugue-eval`'s `build_stage`
/// rejects at engine construction. The error is loud, not silent, but it
/// fires at runtime rather than build time. This test catches it at build
/// time.
#[test]
fn every_signature_has_a_matching_registry_stage() {
    let sigs = stdlib_sigs::registry();
    let registry_names: std::collections::HashSet<&str> =
        STAGES.iter().map(|m| m.name).collect();
    // Mono → stereo stages (`pan`, `binaural`) are macro-expanded by the
    // lowerer into a pair of primitive nodes — they never become an
    // `Op::Stage`, so they intentionally have no runtime STAGES row. They are
    // registered in stdlib_sigs only so the type checker accepts the call.
    // The IR-primitive math calls likewise lower inline (`lower_prim_call`).
    const MACRO_STEREO_STAGES: &[&str] =
        &["pan", "binaural", "abs", "floor", "sqrt", "ln", "tan", "pow", "min", "max"];
    for name in sigs.keys() {
        if MACRO_STEREO_STAGES.contains(&name.as_str()) {
            continue;
        }
        assert!(
            registry_names.contains(name.as_str()),
            "stdlib_sigs::registry() declares stage `{}` but the runtime \
             registry STAGES does not — fugue would lower the call and \
             fugue-eval would fail at engine construction.",
            name
        );
    }
}

/// Every argument has a name, and no two arguments of a stage share one: the
/// arity errors and the cheat sheet print these.
#[test]
fn every_argument_has_its_own_name() {
    for (stage, sig) in stdlib_sigs::registry() {
        let names: std::collections::HashSet<&str> = sig.args.iter().map(|(n, _)| *n).collect();
        assert!(!names.contains(""), "`{stage}` has an unnamed argument");
        assert_eq!(names.len(), sig.args.len(), "`{stage}` names two arguments alike");
    }
}

/// The loop gain the lowerer reads by its place is the argument of that name.
#[test]
fn a_loop_gain_is_where_its_signature_says() {
    let sigs = stdlib_sigs::registry();
    let loops: Vec<_> = sigs.iter().filter_map(|(n, s)| Some((s, stdlib_sigs::loop_gain_arg(n)?))).collect();
    assert_eq!(loops.len(), 4);
    for (sig, (i, arg)) in loops {
        assert_eq!(sig.args[i].0, arg);
    }
}

/// Units follow the names (`:Hz`, `:s`, `:dB`); a bare number or an event has none.
#[test]
fn a_call_renders_with_units() {
    let sigs = stdlib_sigs::registry();
    assert_eq!(sigs["lpf"].call("lpf", true), "|> lpf(fc:Hz, q)");
    assert_eq!(sigs["ar"].call("ar", false), "ar(attack:s, release:s, gate)");
    assert_eq!(
        sigs["comp_gain"].call("comp_gain", false),
        "comp_gain(key, thresh:dB, ratio, attack:s, release:s)"
    );
}
