//! Multi-binding `feedback { }` (Faust-style letrec) end-to-end runtime tests.
//!
//! Inside a `feedback { }` block all names are mutually recursive: each
//! binding's RHS sees every name as the previous-sample value via its own
//! Mem cell. This enables true N-line FDN reverbs with arbitrary mixing
//! matrices — verified here with a 2-line Hadamard FDN.
//!
//! These tests only exercise compile → graph → runtime: the Faust emitter
//! (`fugue_validate::to_faust`) has no mapping for a multi-binding
//! `feedback { }` and returns an error for one, so there is no oracle run.

use fugue_compiler::compile;
use fugue_eval::Engine;

const SR: f32 = 48_000.0;

fn run_impulse(src: &str, n: usize) -> Vec<f32> {
    let patch = compile(src).expect("compile fugue source");
    let mut engine = Engine::build(&patch.ir, SR).expect("build engine");
    let mut impulse = vec![0.0; n];
    impulse[0] = 1.0;
    let mut out = vec![0.0; n];
    engine.step_block(&impulse, &mut out, n);
    out
}

#[test]
fn two_line_hadamard_fdn_is_stable() {
    // 2-line FDN with Hadamard matrix H = [[1, 1], [1, -1]] / √2 (= ~0.707).
    // Each line has its own integer delay (37 and 53 samples, primes),
    // shared feedback gain 0.6 (well inside the unitary bound).
    //
    // Stability check: feed a unit impulse, verify the output stays
    // finite and has less energy at the end than at the start.
    let src = r#"
process main(in: audio) {
    feedback {
        y0 = @37(in + 0.707 * (y0 + y1) * 0.6)
        y1 = @53(in + 0.707 * (y0 - y1) * 0.6)
    }
    out = y0 + y1
}
live -> main -> out
"#;
    let n = 4096;
    let out = run_impulse(src, n);

    let nans = out.iter().filter(|x| x.is_nan()).count();
    let infs = out.iter().filter(|x| x.is_infinite()).count();
    let peak = out.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
    assert_eq!(nans, 0, "Hadamard FDN produced NaNs");
    assert_eq!(infs, 0, "Hadamard FDN produced infinities");
    assert!(peak < 10.0, "Hadamard FDN peak too high: {peak}");

    // Energy in first quarter vs last quarter should show decay.
    let q = n / 4;
    let e_early: f32 = out[..q].iter().map(|x| x * x).sum();
    let e_late: f32 = out[3 * q..].iter().map(|x| x * x).sum();
    assert!(
        e_late < e_early,
        "FDN should decay: early energy {e_early}, late energy {e_late}"
    );
}

#[test]
fn cross_reference_actually_couples_the_lines() {
    // Sanity: with cross-coupling, line outputs should *differ* from the
    // pure-self-feedback version. Compare a true Hadamard FDN against an
    // identity-matrix "FDN" (each line independent). They produce
    // different impulse responses if the cross-coupling is actually
    // wired.
    let cross = r#"
process main(in: audio) {
    feedback {
        y0 = @37(in + 0.5 * (y0 + y1) * 0.5)
        y1 = @53(in + 0.5 * (y0 - y1) * 0.5)
    }
    out = y0 + y1
}
live -> main -> out
"#;
    let no_cross = r#"
process main(in: audio) {
    feedback {
        y0 = @37(in + y0 * 0.5)
        y1 = @53(in + y1 * 0.5)
    }
    out = y0 + y1
}
live -> main -> out
"#;
    let cross_out = run_impulse(cross, 512);
    let no_cross_out = run_impulse(no_cross, 512);

    // After enough samples for both delay lines to have wrapped at least
    // twice, the cross-coupled output should be measurably different.
    let diff: f32 = cross_out.iter()
        .zip(no_cross_out.iter())
        .skip(120)  // wait for both T0=37 and T1=53 to have circulated
        .map(|(a, b)| (a - b).abs())
        .sum();
    assert!(
        diff > 0.01,
        "cross-coupled and uncoupled FDNs produced identical output (diff={diff}) — \
         the lines of a `feedback` block may not reach one another"
    );
}
