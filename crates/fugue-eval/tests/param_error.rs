//! The error variants of [`fugue_module::ParamError`] surface from
//! `Engine::set_param` and friends on the matching malformed input: an
//! unknown name, an index past the params, a value out of range, a bool that
//! is not 0 or 1. `Ok(())` only on a valid update.

use fugue_compiler::compile;
use fugue_eval::Engine;
use fugue_module::ParamError;

const SR: f32 = 48_000.0;

#[test]
fn unknown_name_returns_unknown_name_error() {
    let src = r#"process main {
    freq = param.lin(20Hz, 20000Hz) 440Hz
    out = freq
}
main -> out"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let r = eng.set_param("not_a_param", 1.0);
    assert!(matches!(r, Err(ParamError::UnknownName(ref n)) if n == "not_a_param"));
}

#[test]
fn out_of_bounds_idx_returns_idx_error() {
    let src = r#"process main {
    freq = param.lin(20Hz, 20000Hz) 440Hz
    out = freq
}
main -> out"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let r = eng.set_param_by_idx(999, 1.0);
    assert!(matches!(
        r,
        Err(ParamError::OutOfBoundsIdx { idx: 999, len: 1 })
    ));
}

#[test]
fn out_of_range_returns_out_of_range_error() {
    // Real-typed param with explicit range — surface syntax is
    // `name = param.lin(min, max) default`.
    let src = r#"process main {
    amp = param.lin(0.0, 1.0) 0.5
    out = amp
}
main -> out"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let r = eng.set_param("main.amp", 2.5);
    assert!(matches!(
        r,
        Err(ParamError::OutOfRange { value, min, max })
            if value == 2.5 && min == 0.0 && max == 1.0
    ));
}

#[test]
fn bool_param_rejects_non_quantised_value() {
    let src = r#"process main(trig) {
    out = trig
}
main -> out"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let r = eng.set_param("main.trig", 0.5);
    assert!(matches!(
        r,
        Err(ParamError::Quantised { value, kind })
            if value == 0.5 && kind == "bool"
    ));
}

#[test]
fn happy_path_returns_ok() {
    let src = r#"process main {
    freq = param.lin(20Hz, 20000Hz) 440Hz
    out = freq
}
main -> out"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    assert!(eng.set_param("main.freq", 220.0).is_ok());
}

#[test]
fn bool_param_accepts_zero_and_one() {
    let src = r#"process main(trig) {
    out = trig
}
main -> out"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    assert!(eng.set_param("main.trig", 0.0).is_ok());
    assert!(eng.set_param("main.trig", 1.0).is_ok());
}

#[test]
fn param_index_resolution_is_stable() {
    let src = r#"process main {
    a = param.lin(0.0, 1.0) 0.1
    b = param.lin(0.0, 1.0) 0.2
    c = param.lin(0.0, 1.0) 0.3
    out = a + b + c
}
main -> out"#;
    let patch = compile(src).unwrap();
    let eng = Engine::build(&patch.ir, SR).unwrap();
    let a_idx = eng.param_index("main.a").unwrap();
    let b_idx = eng.param_index("main.b").unwrap();
    let c_idx = eng.param_index("main.c").unwrap();
    assert_ne!(a_idx, b_idx);
    assert_ne!(b_idx, c_idx);
    assert_eq!(eng.param_index("nonexistent"), None);
}
