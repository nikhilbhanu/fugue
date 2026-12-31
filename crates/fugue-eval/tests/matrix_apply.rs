//! End-to-end tests for the compile-time matrix primitive.
//!
//! Each test compiles two fugue patches: one that uses `M = hadamard(N)` +
//! `sum((x0, …, x_{N-1}) * M[k])`, and another that hand-writes the same
//! sum-of-products with explicit `±1/√N` coefficients. Running both through
//! `Engine` against an impulse must produce bit-identical output, sample
//! for sample. If they diverge, the lowerer's matrix-row expansion is wrong
//! — most likely a coefficient ordering or sign flip.
//!
//! The N=4 case is exhaustive (all 4 rows). N=8
//! is spot-checked on row 0, against its known coefficients.

use fugue_compiler::compile;
use fugue_eval::Engine;

const SR: f32 = 48_000.0;

fn run(src: &str, n_samples: usize) -> Vec<f32> {
    let patch = compile(src)
        .inspect_err(|errs| {
            for e in errs {
                eprintln!("compile error: {}", e.message);
            }
        })
        .expect("compile fugue source");
    let mut engine = Engine::build(&patch.ir, SR).expect("build engine");
    // A unit impulse; the patches delay it by 0..N samples into the N
    // matrix columns, so each output sample reads one coefficient.
    let mut impulse = vec![0.0; n_samples];
    impulse[0] = 1.0;
    let mut out = vec![0.0; n_samples];
    engine.step_block(&impulse, &mut out, n_samples);
    out
}

fn assert_bit_equal(a: &[f32], b: &[f32], label: &str) {
    assert_eq!(a.len(), b.len(), "{label}: length mismatch");
    for (i, (x, y)) in a.iter().zip(b.iter()).enumerate() {
        assert!(
            x.to_bits() == y.to_bits(),
            "{label}: divergence at sample {i}: matrix={x} hand={y} (diff={})",
            x - y
        );
    }
}

/// H4/2 entries: row k, column j sign pattern.
const H4_SIGNS: [[f32; 4]; 4] = [
    [1.0, 1.0, 1.0, 1.0],
    [1.0, -1.0, 1.0, -1.0],
    [1.0, 1.0, -1.0, -1.0],
    [1.0, -1.0, -1.0, 1.0],
];

fn hand_h4(row: usize) -> String {
    // Build `0.5 * (±x0 ±x1 ±x2 ±x3)` with signs from H4_SIGNS[row].
    // Args x0..x3 are constructed from the same input via delays so each
    // is a distinct signal: x0 = in, x1 = @1(in), x2 = @2(in), x3 = @3(in).
    // Every row starts with +1, so the first term is bare.
    let signs = H4_SIGNS[row];
    let mut expr = String::from("0.5 * (in");
    for (j, s) in signs.iter().enumerate().skip(1) {
        let sign = if *s > 0.0 { "+" } else { "-" };
        expr.push_str(&format!(" {sign} @{j}(in)"));
    }
    expr.push(')');
    format!("process main(in: audio) {{ out = {expr} }}\nlive -> main -> out")
}

fn matrix_h4(row: usize) -> String {
    format!(
        "M = hadamard(4)\n\
         process main(in: audio) {{ out = sum((in, @1(in), @2(in), @3(in)) * M[{row}]) }}\n\
         live -> main -> out"
    )
}

#[test]
fn every_h4_row_matches_its_hand_expansion() {
    for (row, signs) in H4_SIGNS.iter().enumerate() {
        let mat = run(&matrix_h4(row), 64);
        assert_bit_equal(&mat, &run(&hand_h4(row), 64), &format!("H4 row {row}"));
        // Sample `j` reads column `j`, so the row itself comes out.
        assert_eq!(mat[..4], signs.map(|s| 0.5 * s), "H4 row {row}");
    }
}

#[test]
fn h8_row_0_is_pure_sum() {
    // H8/√8 row 0 is all +1/√8 → sum of all 8 inputs / √8.
    let src = "M = hadamard(8)\n\
               process main(in: audio) { out = sum((in, @1(in), @2(in), @3(in), @4(in), @5(in), @6(in), @7(in)) * M[0]) }\n\
               live -> main -> out";
    let out = run(src, 32);
    // First sample: only x0 = 1.0 contributes (others are delayed/zero) → 1/√8.
    let expected = 1.0 / 8f32.sqrt();
    assert!(
        (out[0] - expected).abs() < 1e-6,
        "row 0 sample 0 = {} expected {expected}",
        out[0]
    );
    // Column j is the impulse delayed by j samples, so sample j reads only
    // column j: each of samples 0..7 is 1/√8.
    for (i, &v) in out.iter().enumerate().take(8) {
        assert!(
            (v - expected).abs() < 1e-6,
            "row 0 sample {i} = {v} expected {expected}",
        );
    }
    // After sample 7, all delayed copies have fired → 0.
    for (i, &v) in out.iter().enumerate().take(32).skip(8) {
        assert!(v.abs() < 1e-6, "sample {i} should be 0, got {v}");
    }
}

#[test]
fn invalid_hadamard_n_is_rejected() {
    // hadamard(3) is not a power of 2 → check should reject.
    let src = "M = hadamard(3)\nprocess main(in: audio) { out = sum((in, @1(in), @2(in)) * M[0]) }\nlive -> main -> out";
    let result = compile(src);
    assert!(
        result.is_err(),
        "compile should have rejected non-power-of-2 hadamard"
    );
    let errs = result.unwrap_err();
    assert!(
        errs.iter().any(|e| e.message.contains("hadamard")
            || e.message.contains("power")),
        "expected hadamard-power-of-2 diagnostic, got: {:?}",
        errs.iter().map(|e| &e.message).collect::<Vec<_>>()
    );
}

#[test]
fn out_of_bounds_row_is_rejected() {
    let src = "M = hadamard(4)\nprocess main(in: audio) { out = sum((in, @1(in), @2(in), @3(in)) * M[7]) }\nlive -> main -> out";
    let result = compile(src);
    assert!(result.is_err(), "row 7 of a 4-row matrix should error");
    let errs = result.unwrap_err();
    assert!(
        errs.iter().any(|e| e.message.contains("a whole number from 0 to 3")),
        "expected row-out-of-bounds diagnostic, got: {:?}",
        errs.iter().map(|e| &e.message).collect::<Vec<_>>()
    );
}

#[test]
fn args_arity_mismatch_is_rejected() {
    // M is 4×4 but we supply 3 args.
    let src = "M = hadamard(4)\nprocess main(in: audio) { out = sum((in, @1(in), @2(in)) * M[0]) }\nlive -> main -> out";
    let result = compile(src);
    assert!(result.is_err(), "arity mismatch should error");
    let errs = result.unwrap_err();
    assert!(
        errs.iter().any(|e| e.message.contains("3-wide × 4-wide")),
        "expected arity diagnostic, got: {:?}",
        errs.iter().map(|e| &e.message).collect::<Vec<_>>()
    );
}
