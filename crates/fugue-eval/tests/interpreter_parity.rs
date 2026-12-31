//! Interpreter behaviour tests: small patches compiled with `fugue_compiler::compile`
//! and run on `fugue_eval::Engine`, asserted against closed forms or the
//! expected shape of the output (silence, decay, bounded, finite). The Faust
//! oracle (fugue-validate) covers the audio-truth side independently.

use fugue_kernel::math;
use fugue_compiler::compile;
use fugue_eval::Engine;

const SR: f32 = 48_000.0;
const TOL: f32 = 1e-6;

/// Compile `src` and build an engine at [`SR`].
fn engine(src: &str) -> Engine {
    Engine::build(&compile(src).unwrap().ir, SR).unwrap()
}

/// Step a zero-input engine once and return its first output.
fn step0(eng: &mut Engine) -> f32 {
    let mut o = [0.0; 1];
    eng.step(&[], &mut o);
    o[0]
}

/// Step a one-input engine once and return its first output.
fn step1(eng: &mut Engine, x: f32) -> f32 {
    let mut o = [0.0; 1];
    eng.step(&[x], &mut o);
    o[0]
}

// ─────────────────────────────────────────────────────────────────────────────
// Const + arithmetic
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn const_only() {
    let src = "process main { out = 0.5 }\nmain -> out";
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    assert_eq!(eng.input_arity(), 0);
    assert_eq!(eng.output_arity(), 1);
    let mut out = [0.0f32; 1];
    for _ in 0..16 {
        eng.step(&[], &mut out);
        assert!((out[0] - 0.5).abs() < TOL, "expected 0.5, got {}", out[0]);
    }
}

#[test]
fn arithmetic() {
    // 2 + 3 * 4 = 14 (multiplication binds tighter than addition)
    let src = "process main { out = 2.0 + 3.0 * 4.0 }\nmain -> out";
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let mut out = [0.0; 1];
    eng.step(&[], &mut out);
    assert!((out[0] - 14.0).abs() < TOL, "got {}", out[0]);
}

#[test]
fn unary_minus() {
    let src = "process main { out = -0.25 }\nmain -> out";
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let mut out = [0.0; 1];
    eng.step(&[], &mut out);
    assert!((out[0] - (-0.25)).abs() < TOL, "got {}", out[0]);
}

#[test]
fn unary_minus_negates_input() {
    let mut g = engine("process main(in: audio) { out = -in }\nlive -> main -> out");
    let y = step1(&mut g, 0.3);
    assert!((y - (-0.3_f32)).abs() < 1e-7);
}

/// `min`/`max` select an operand: an infinite operand is an ordinary value,
/// a NaN operand yields the other (IEEE minNum/maxNum, Rust's `f32::min`/
/// `max`), and a tie returns the first operand as Faust's `std::min`/`max` do.
#[test]
fn min_max_select_an_operand() {
    assert_eq!(step0(&mut engine("process main { out = min(1.0, 1.0 / 0.0) }\nmain -> out")), 1.0);
    assert_eq!(step0(&mut engine("process main { out = max(-1.0, -1.0 / 0.0) }\nmain -> out")), -1.0);
    assert_eq!(step0(&mut engine("process main { out = max(1.0, 1.0 / 0.0) }\nmain -> out")), f32::INFINITY);
    for src in ["min(in, 2.0)", "min(2.0, in)", "max(in, 2.0)", "max(2.0, in)"] {
        let y = step1(&mut engine(&format!("process main(in: audio) {{ out = {src} }}\nlive -> main -> out")), f32::NAN);
        assert_eq!(y, 2.0, "{src}");
    }
    assert!(step1(&mut engine("process main(in: audio) { out = max(in, in) }\nlive -> main -> out"), f32::NAN).is_nan());
    for (src, x) in [("max(in, 0.0)", -0.0_f32), ("min(in, 0.0)", -0.0), ("max(in, -1.0 * 0.0)", 0.0)] {
        let y = step1(&mut engine(&format!("process main(in: audio) {{ out = {src} }}\nlive -> main -> out")), x);
        assert_eq!(y.to_bits(), x.to_bits(), "{src} at {x:?}: a tie keeps the first operand");
    }
}

/// `floor` rounds toward −∞: negatives go down, exact integers and values
/// past 2^24 (already integers in f32) are unchanged, and ±0 keep their sign.
#[test]
fn floor_rounds_toward_negative_infinity() {
    let mut g = engine("process main(in: audio) { out = floor(in) }\nlive -> main -> out");
    for (x, want) in [
        (2.7_f32, 2.0_f32), (-2.3, -3.0), (-0.5, -1.0), (0.999_999, 0.0),
        (3.0, 3.0), (-4.0, -4.0), (16_777_217.0, 16_777_217.0), (-1.0e30, -1.0e30),
        (0.0, 0.0), (-0.0, -0.0), (f32::INFINITY, f32::INFINITY),
    ] {
        let y = step1(&mut g, x);
        assert_eq!(y.to_bits(), want.to_bits(), "floor({x:?}) = {y:?}");
    }
}

/// The `floor` demo, `fixtures/crush.fugue`: every output is on the 1/8 grid,
/// it changes only once every `floor(48 kHz / 8 kHz)` = 6 samples, and the
/// held value is the tone at the sample it was taken, rounded to that grid.
#[test]
fn the_crush_fixture_holds_six_samples_on_an_eighth_grid() {
    let src = include_str!("fixtures/crush.fugue");
    let m = fugue_compiler::compile_to_module(src).expect("compile");
    let mut eng = fugue_eval::arrangement::build_arrangement_from_module(&m, SR).expect("build");
    let mut y = vec![0.0_f32; 4_800 * eng.output_arity()];
    eng.step_block(&mut y);
    let y: Vec<f32> = y.chunks(eng.output_arity()).map(|f| f[0]).collect();
    for (i, &v) in y.iter().enumerate() {
        assert_eq!((v * 8.0).fract(), 0.0, "off the grid at {i}: {v}");
        if (i + 1) % 6 != 5 && i + 1 < y.len() {
            assert_eq!(y[i + 1], v, "changed inside a hold at {}", i + 1);
        }
        let taken = i as f32 - ((i + 1) % 6) as f32;
        let tone = 0.8 * math::sin(core::f32::consts::TAU * 220.0 * taken / SR);
        assert!((v - (tone * 8.0 + 0.5).floor() / 8.0).abs() <= 0.125, "{i}: {v} vs {tone}");
    }
    let levels: std::collections::BTreeSet<i32> = y.iter().map(|v| (v * 8.0) as i32).collect();
    assert_eq!(levels.len(), 13, "−6/8 … 6/8: {levels:?}");
}

// ─────────────────────────────────────────────────────────────────────────────
// Param refs
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn param_default_is_emitted() {
    let src = r#"
process main {
    amp = param.lin(0.0, 1.0) 0.42
    out = amp
}
main -> out
"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let mut out = [0.0; 1];
    eng.step(&[], &mut out);
    assert!((out[0] - 0.42).abs() < TOL, "got {}", out[0]);
}

#[test]
fn set_param_updates_unsmoothed_immediately() {
    let src = r#"
process main {
    amp = param.lin(0.0, 1.0) 0.0
    out = amp
}
main -> out
"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    eng.set_param("main.amp", 0.9).unwrap();
    let mut out = [0.0; 1];
    eng.step(&[], &mut out);
    assert!((out[0] - 0.9).abs() < TOL, "got {}", out[0]);
}

// ─────────────────────────────────────────────────────────────────────────────
// Smoothing: `|> smooth(T)` follows a step as 1 − 100^(−t/T), 99% of the way after T.
// ─────────────────────────────────────────────────────────────────────────────

const SMOOTH_SRC: &str = r#"
process main {
    level = param.lin(0.0, 1.0) 0.0 |> smooth(10ms)
    out = level
}
main -> out
"#;

#[test]
fn smoothed_param_is_exponential() {
    // 10ms at 48kHz ⇒ coef = exp(-ln 100/480) ≈ 0.99045.
    // After 1 sample: ≈ 0.0095; half way after 1.5ms (72 samples); 99% after 10ms.
    let mut g = engine(SMOOTH_SRC);
    g.set_param("main.level", 1.0).unwrap();

    let y1 = step0(&mut g);
    assert!(
        y1 > 0.0 && y1 < 0.05,
        "after 1 sample of 10ms, expected small step toward 1.0; got {y1}"
    );

    let mut at = |n: usize| (0..n).map(|_| step0(&mut g)).last().unwrap();
    let (half, arrived) = (at(71), at(408));
    assert!((half - (1.0 - math::exp(-72.0 / 480.0 * math::ln(100.0_f32)))).abs() < 1e-4, "after 72 samples: {half}");
    assert!((arrived - 0.99).abs() < 1e-4, "after its 10ms: {arrived}");
}

#[test]
fn smoothed_param_eliminates_step_discontinuity() {
    // A sudden param change must not produce a discontinuous output: the
    // per-sample delta stays far below the target jump.
    let mut g = engine(SMOOTH_SRC);
    g.set_param("main.level", 0.0).unwrap();
    for _ in 0..1000 {
        step0(&mut g);
    }
    g.set_param("main.level", 1.0).unwrap();

    let mut prev = 0.0_f32;
    let mut max_delta = 0.0_f32;
    for _ in 0..1000 {
        let y = step0(&mut g);
        max_delta = max_delta.max((y - prev).abs());
        prev = y;
    }
    // Of 10ms at 48kHz the first sample moves most: 1 − coef ≈ ln 100/480 ≈ 0.0095.
    assert!(
        max_delta < 0.01,
        "smoothed step should not produce instantaneous jumps; max_delta={max_delta}"
    );
}

#[test]
fn multiple_smoothed_params_are_independent() {
    let mut g = engine(
        r#"
process main {
    a = param.lin(0.0, 1.0) 0.0 |> smooth(5ms)
    b = param.lin(0.0, 1.0) 0.0 |> smooth(20ms)
    out = a + b
}
main -> out
"#,
    );
    // Step a only. After its 5ms (240 samples), a is 99% there and b is still 0.
    g.set_param("main.a", 1.0).unwrap();
    for _ in 0..240 {
        step0(&mut g);
    }
    let y = step0(&mut g);
    assert!(
        (y - 0.99).abs() < 0.001,
        "after its 5ms, output ≈ 99% of a; got {y}"
    );
}

#[test]
fn a_knob_and_a_wire_glide_alike() {
    let src = "process main {\n knob = param.lin(0, 1) 0.2 |> smooth(20ms)\n bare = param.lin(0, 1) 0.2\n \
               out = (knob, bare |> smooth(20ms))\n}\nmain -> out";
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let mut out = [0.0; 2];
    // The knob stands at its start; the wire comes to it from 0.
    for _ in 0..48_000 {
        eng.step(&[], &mut out);
    }
    for to in [0.9_f32, 0.1] {
        eng.set_param("main.knob", to).unwrap();
        eng.set_param("main.bare", to).unwrap();
        for n in 0..4_000 {
            eng.step(&[], &mut out);
            // Either may settle a few roundings short of where it stands.
            assert!((out[0] - out[1]).abs() < 1e-5, "to {to}, sample {n}: {out:?}");
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// `@N` fixed delay
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn fixed_delay_lags_input_by_n_samples() {
    let src = "process main(in: audio) { out = @4(in) }\nlive -> main -> out";
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let mut out = [0.0; 1];

    // Push: 1, 0, 0, 0, 0, 0, 0 — output should be 0,0,0,0,1,0,0
    let inputs = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let expected = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    for (i, &x) in inputs.iter().enumerate() {
        eng.step(&[x], &mut out);
        assert!(
            (out[0] - expected[i]).abs() < TOL,
            "step {i}: in={x}, expected {}, got {}",
            expected[i],
            out[0],
        );
    }
}

#[test]
fn at_delay_composes_with_arithmetic() {
    // y[n] = x[n] + x[n-1].
    let mut g = engine("process main(in: audio) { out = in + @1(in) }\nlive -> main -> out");
    let outs: Vec<f32> = [1.0_f32, 2.0, 3.0, 4.0].iter().map(|&x| step1(&mut g, x)).collect();
    assert_eq!(outs, vec![1.0, 3.0, 5.0, 7.0]);
}

// ─────────────────────────────────────────────────────────────────────────────
// `fb` feedback via Mem
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn fb_one_pole_decays_to_dc_offset() {
    // y[n] = 0.5 + 0.9 · y[n-1]; converges to DC = 0.5 / (1 - 0.9) = 5.0.
    let src = r#"process main {
    feedback y = 0.5 + y * 0.9
    out = y
}
main -> out"#;
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    let mut out = [0.0; 1];
    for _ in 0..1024 {
        eng.step(&[], &mut out);
    }
    assert!(
        (out[0] - 5.0).abs() < 1e-3,
        "expected ~5.0 after settle, got {}",
        out[0],
    );
}

#[test]
fn fb_with_delay_is_ks_shaped() {
    // feedback y = x + @4(y): the Mem cut adds 1 sample of feedback delay and
    // @4 adds 4 more, so the impulse at step 0 reappears at step 5.
    let mut g = engine("process main(in: audio) { feedback y = in + @4(y)\n    out = y }\nlive -> main -> out");
    let y0 = step1(&mut g, 1.0);
    assert!((y0 - 1.0).abs() < 1e-6, "y[0]={y0}");
    for n in 1..=4 {
        let y = step1(&mut g, 0.0);
        assert!(y.abs() < 1e-6, "y[{n}]={y}, expected 0");
    }
    let y5 = step1(&mut g, 0.0);
    assert!((y5 - 1.0).abs() < 1e-6, "y[5]={y5}, expected 1.0");
}

// ─────────────────────────────────────────────────────────────────────────────
// Top-level `,` produces multiple outputs
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn top_level_par_emits_two_outputs() {
    let src = "process main(in: audio) { out = (in * 2.0, in * 3.0) }\nlive -> main -> out";
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, SR).unwrap();
    assert_eq!(eng.input_arity(), 1);
    assert_eq!(eng.output_arity(), 2);
    let mut out = [0.0; 2];
    eng.step(&[0.5], &mut out);
    assert!((out[0] - 1.0).abs() < TOL, "left: {}", out[0]);
    assert!((out[1] - 1.5).abs() < TOL, "right: {}", out[1]);
}

#[test]
fn par_threads_separate_branches() {
    let mut p = engine(
        r#"
process main(in: audio) {
    gain_l = param.lin(0.0, 2.0) 1.0
    gain_r = param.lin(0.0, 2.0) 0.5
    out = (in * gain_l, in * gain_r)
}
live -> main -> out
"#,
    );
    let mut o = [0.0; 2];
    p.step(&[1.0], &mut o);
    assert_eq!(o, [1.0, 0.5]);

    p.set_param("main.gain_l", 0.25).unwrap();
    p.set_param("main.gain_r", 0.75).unwrap();
    p.step(&[1.0], &mut o);
    assert_eq!(o, [0.25, 0.75]);
}

#[test]
fn par_of_let_bindings() {
    let mut p = engine(
        r#"
process main(in: audio) {
    doubled = in * 2.0
    out = (doubled, in)
}
live -> main -> out
"#,
    );
    let mut o = [0.0; 2];
    p.step(&[0.5], &mut o);
    assert_eq!(o, [1.0, 0.5]);
}

// ─────────────────────────────────────────────────────────────────────────────
// Noise
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn noise_seed_is_honoured() {
    let mut a = engine("process main { out = noise(7) }\nmain -> out");
    let mut b = engine("process main { out = noise(7) }\nmain -> out");
    let mut c = engine("process main { out = noise(8) }\nmain -> out");
    let mut differs = 0;
    for _ in 0..256 {
        let x = step0(&mut a);
        assert_eq!(x, step0(&mut b), "the same seed gives the same stream");
        differs += usize::from(x != step0(&mut c));
    }
    assert!(differs > 250, "another seed gives another stream ({differs} of 256 differ)");
}

// ─────────────────────────────────────────────────────────────────────────────
// A filter's `fc` and `q` are held to its range before the SVF body.
// ─────────────────────────────────────────────────────────────────────────────

const FILTER_RANGE_SRC: &str = r#"
process main(in: audio) {
    fc = param.lin(20Hz, 30000Hz) 1000Hz
    q  = param.lin(0.0, 8.0) 0.7
    out = in |> lpf(fc, q)
}
live -> main -> out
"#;

#[test]
fn fc_and_q_out_of_range_give_finite_output() {
    // fc = 30 kHz is above Nyquist at 48 kHz and q = 0 would NaN the kernel;
    // the witness clamps both, so an impulse response stays finite.
    let mut p = engine(FILTER_RANGE_SRC);
    p.set_param("main.fc", 30_000.0).unwrap();
    p.set_param("main.q", 0.0).unwrap();
    let mut peak = 0.0_f32;
    for n in 0..2048 {
        let y = step1(&mut p, if n == 0 { 1.0 } else { 0.0 });
        assert!(y.is_finite(), "non-finite at step {n}: {y}");
        peak = peak.max(y.abs());
    }
    assert!(peak < 100.0, "output should stay bounded near boundary: peak={peak}");
}

#[test]
fn fc_and_q_in_range_pass_unchanged() {
    // In-range values pass through the saturating clamp unchanged: DC passes
    // a 1 kHz lowpass at near-unity gain.
    let mut p = engine(FILTER_RANGE_SRC);
    p.set_param("main.fc", 1_000.0).unwrap();
    p.set_param("main.q", 0.707).unwrap();
    let mut y = 0.0_f32;
    for _ in 0..4096 {
        y = step1(&mut p, 1.0);
    }
    assert!((y - 1.0).abs() < 0.01, "in-range LP DC gain ≈ 1, got {y}");
}

// ─────────────────────────────────────────────────────────────────────────────
// Subtractive synth: saw → lpf → tanh → ar, driven through the `gate` param.
// ─────────────────────────────────────────────────────────────────────────────

const SYNTH_SRC: &str = r#"
process main(gate) {
    freq    = param.lin(20Hz, 5000Hz) 220Hz |> smooth(5ms)
    fc      = param.lin(20Hz, 20000Hz) 800Hz |> smooth(10ms)
    q       = param.lin(0.5, 10.0) 1.0
    drive   = param.lin(0.5, 5.0) 2.0
    attack  = param.lin(1ms, 1s) 5ms
    release = param.lin(10ms, 4s) 200ms
    source = saw_naive(freq)
    filt   = source |> lpf(fc, q)
    shape  = filt   |> tanh(drive)
    amp    = ar(attack, release, gate)
    out = shape * amp
}
main -> out
"#;

#[test]
fn synth_is_silent_before_gate_open() {
    let mut g = engine(SYNTH_SRC);
    let mut peak = 0.0_f32;
    for _ in 0..512 {
        peak = peak.max(step0(&mut g).abs());
    }
    assert!(peak < 1e-6, "synth should be silent before gate, got peak={peak}");
}

#[test]
fn synth_decays_after_gate_close() {
    let mut g = engine(SYNTH_SRC);
    g.set_param("main.gate", 1.0).unwrap();
    for _ in 0..5000 {
        step0(&mut g);
    }
    let mut sustain_peak = 0.0_f32;
    for _ in 0..2400 {
        sustain_peak = sustain_peak.max(step0(&mut g).abs());
    }

    g.set_param("main.gate", 0.0).unwrap();
    // Skip ten release times → envelope ≈ 0.
    for _ in 0..(48_000 * 2) {
        step0(&mut g);
    }
    let mut tail_peak = 0.0_f32;
    for _ in 0..2400 {
        tail_peak = tail_peak.max(step0(&mut g).abs());
    }
    assert!(
        tail_peak < sustain_peak * 0.05,
        "after release, output should decay; sustain={sustain_peak}, tail={tail_peak}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// IR-primitive math (`abs sqrt ln tan pow min max`), comparisons, and `sr`.
// ─────────────────────────────────────────────────────────────────────────────

const PRIM_SRC: &str = r#"
process main(in: audio) {
    m = abs(in) + sqrt(abs(in)) + ln(1.0 + abs(in)) + tan(in * 0.5) + pow(abs(in), 1.5)
    k = (in > 0.1) + (in < -0.1) - (in >= 0.5) + (in <= 0.0) + min(in, 0.3) + max(in, -0.3)
    out = m + k + 720Hz / sr
}
live -> main -> out
"#;

/// Drive `src` (one audio input) at `sr` with a ramp over [-1, 1].
fn run_ramp(src: &str, sr: f32, n: usize) -> Vec<f32> {
    let patch = compile(src).unwrap();
    let mut eng = Engine::build(&patch.ir, sr).unwrap();
    (0..n)
        .map(|i| {
            let mut o = [0.0; 1];
            eng.step(&[2.0 * i as f32 / (n - 1) as f32 - 1.0], &mut o);
            o[0]
        })
        .collect()
}

#[test]
fn prim_math_matches_closed_form() {
    let n = 2001;
    let eng = run_ramp(PRIM_SRC, SR, n);
    for (i, &e) in eng.iter().enumerate() {
        let x = 2.0 * i as f32 / (n - 1) as f32 - 1.0;
        let b = |c: bool| f32::from(c);
        let want = x.abs() + x.abs().sqrt() + math::ln(1.0 + x.abs()) + math::tan(x * 0.5)
            + math::pow(x.abs(), 1.5)
            + b(x > 0.1) + b(x < -0.1) - b(x >= 0.5) + b(x <= 0.0)
            + x.min(0.3) + x.max(-0.3) + 720.0 / SR;
        assert!((e - want).abs() < 1e-5, "x={x}: engine {e} vs closed form {want}");
    }
}

#[test]
fn abs_and_gt_match_their_clamp_spellings() {
    let n = 4001;
    let abs = run_ramp("process main(in: audio) { out = abs(in) }\nlive -> main -> out", SR, n);
    let abs_clamp = run_ramp("process main(in: audio) { out = 2.0 * clamp(in, 0.0, 1000000.0) - in }\nlive -> main -> out", SR, n);
    assert_eq!(abs, abs_clamp, "abs(x) must equal the clamp spelling bit-for-bit");

    let gt = run_ramp("process main(in: audio) { out = in > 0.25 }\nlive -> main -> out", SR, n);
    let step = run_ramp("process main(in: audio) { out = clamp((in - 0.25) * 100000.0, 0.0, 1.0) }\nlive -> main -> out", SR, n);
    for (i, (g, s)) in gt.iter().zip(&step).enumerate() {
        let x = 2.0 * i as f32 / (n - 1) as f32 - 1.0;
        if (x - 0.25).abs() > 1e-4 {
            assert_eq!(g, s, "x={x}: `>` vs clamp step");
        }
    }
}

/// A one-pole lowpass whose pole is computed from `sr` has its corner where it
/// says: a sine at `fc` sits at ≈ −3 dB.
#[test]
fn a_pole_worked_out_from_sr_puts_the_corner_where_it_says() {
    let src = r#"
process main {
    c = exp(-6.2832 * 720Hz / sr)
    feedback y = (1.0 - c) * sine(720Hz) + c * y
    out = y
}
main -> out
"#;
    let mut eng = Engine::build(&compile(src).unwrap().ir, SR).unwrap();
    let mut peak = 0.0_f32;
    for i in 0..(SR as usize) {
        let mut o = [0.0; 1];
        eng.step(&[], &mut o);
        if i > SR as usize / 2 {
            peak = peak.max(o[0].abs());
        }
    }
    let gain = 20.0 * math::log10(peak);
    assert!((gain + 3.0).abs() < 0.3, "gain at fc should be ≈ −3 dB, got {gain}");
}
