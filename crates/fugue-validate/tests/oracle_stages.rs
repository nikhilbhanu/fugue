//! Faust oracle, one stage at a time, against the Faust standard library.
//!
//! Each case calls one stdlib stage from a `.fugue` patch and compares it with
//! a hand-written Faust `process` built from the library function that
//! computes the same thing (`fi.svf.hp`, `os.polyblep_saw`,
//! `si.onePoleSwitching`, …). The reference is written here, not emitted by
//! `to_faust`, so a stage cannot pass by sharing a mistake with the emitter.
//! Where a stage is a fixed composition (the modulation effects), the Faust
//! side writes the composition out from library parts.
//!
//! Stimuli: a linear time-invariant stage gets an impulse and the 120 dB
//! tier; anything else gets half a second of full-scale white noise (or a
//! gate train, for `ar`) and the 100 dB tier. `smooth` is linear and gets the
//! noise at 120 dB. Generators run from silence.
//! A stage held to a lower figure names the `docs/DIVERGENCES.md` row
//! ("Faust: oracle precision") that measured it.

use fugue_validate::signals;

mod common;
use common::{GENERAL_DB, LTI_DB};

/// A linear stage whose reference is the same transfer function built a
/// different way: fugue's f32 rounding sets the floor (DIVERGENCES.md,
/// "Same transfer function, another realization").
const REALIZATION_DB: f32 = GENERAL_DB;
/// A modulated delay on white noise: the f32 read position sets the floor
/// (DIVERGENCES.md, "Modulated delay read position on broadband input").
const MOD_DELAY_NOISE_DB: f32 = 90.0;

const SR: u32 = 48_000;

enum Stim {
    /// Unit impulse, 4096 samples: the full impulse response of an LTI stage.
    Impulse,
    /// Half a second of full-scale white noise.
    Noise,
    /// Half a second of silence, for a stage with no audio input.
    Silence,
    /// A 0/1 gate whose on and off spans vary from 1 ms to 120 ms.
    Gates,
}

fn input(stim: &Stim) -> Vec<f32> {
    match stim {
        Stim::Impulse => signals::impulse(4096),
        Stim::Noise => signals::white_noise(24_000, 3),
        Stim::Silence => vec![0.0; 24_000],
        Stim::Gates => {
            const SPANS_MS: [usize; 8] = [120, 40, 1, 80, 3, 30, 60, 7];
            let mut g = Vec::with_capacity(24_000);
            let mut on = true;
            for ms in SPANS_MS.iter().cycle() {
                for _ in 0..ms * 48 {
                    g.push(if on { 1.0 } else { 0.0 });
                }
                on = !on;
                if g.len() >= 24_000 {
                    break;
                }
            }
            g.truncate(24_000);
            g
        }
    }
}

/// Render `fugue_src` and the Faust `process` body `faust`, compare at `tier`.
fn case(label: &str, fugue_src: &str, faust: &str, stim: Stim, tier: f32) {
    let input = input(&stim);
    let lowered = fugue_compiler::compile(fugue_src).expect("fugue compile");
    let fugue_out = common::render(&lowered, SR, &input);
    // `faust2sndfile` writes float output only when it reads an input file,
    // so a generator takes the input and drops it.
    let body = match stim {
        Stim::Silence => format!("_, ({faust}) : !, _"),
        _ => faust.to_string(),
    };
    let faust_src = format!("import(\"stdfaust.lib\");\nprocess = {body};\n");
    let Some(faust_out) = common::faust(label, &faust_src, SR, &input) else { return };
    common::assert_snr(label, &fugue_out, &faust_out, tier, &faust_src);
}

// ─── filters ────────────────────────────────────────────────────────────────

#[test]
fn hpf_matches_fi_svf_hp() {
    case("hpf", "process main(in: audio) { out = hpf(in, 1000Hz, 0.707) }\nlive -> main -> out", "fi.svf.hp(1000, 0.707)", Stim::Impulse, LTI_DB);
}

#[test]
fn bpf_matches_fi_svf_bp() {
    case("bpf", "process main(in: audio) { out = bpf(in, 1000Hz, 2.0) }\nlive -> main -> out", "fi.svf.bp(1000, 2.0)", Stim::Impulse, LTI_DB);
}

#[test]
fn peak_matches_fi_svf_bell() {
    // RBJ peaking EQ and the Simper SVF bell share one transfer function.
    case("peak", "process main(in: audio) { out = peak(in, 1000Hz, 6dB, 1.5) }\nlive -> main -> out", "fi.svf.bell(1000, 1.5, 6)", Stim::Impulse, REALIZATION_DB);
}

#[test]
fn ladder_matches_ve_lowpass_ladder4() {
    // `q` runs 0..1 onto the ladder's feedback k = 4·q.
    case("ladder", "process main(in: audio) { out = ladder(in, 1000Hz, 0.5) }\nlive -> main -> out", "ve.lowpassLadder4(2.0, 1000)", Stim::Impulse, REALIZATION_DB);
}

#[test]
fn dc_block_matches_zero_then_pole() {
    // The pole R = 1 − 2π·20/SR is the stage's; the structure is Faust's
    // `fi.dcblocker` (a zero at DC, then a pole).
    case("dc_block", "process main(in: audio) { out = dc_block(in) }\nlive -> main -> out", "fi.zero(1) : fi.pole(1 - 2 * ma.PI * 20 / ma.SR)", Stim::Impulse, LTI_DB);
}

// ─── oscillators ────────────────────────────────────────────────────────────

#[test]
fn phasor_matches_a_wrapped_accumulator() {
    // `ma.decimal ~ +(f/SR)`: the ramp's first sample is one increment, as in
    // `sine`. Faust's current `os.lf_sawpos` (and fugue's `saw_naive`) start
    // at 0 instead (DIVERGENCES.md, "`phasor` starts one increment in").
    //
    // In double precision, as Faust's single rounds every sum and loses time
    // (DIVERGENCES.md, "`phasor` keeps time").
    let input = input(&Stim::Silence);
    let lowered = fugue_compiler::compile("process main { out = phasor(220Hz) }\nmain -> out").expect("fugue compile");
    let fugue_out = common::render(&lowered, SR, &input);
    let faust_src = "import(\"stdfaust.lib\");\nprocess = _, (ma.decimal ~ +(220 / ma.SR)) : !, _;\n";
    let Some(faust_out) = common::faust_double("phasor", faust_src, SR, &input) else { return };
    common::assert_snr("phasor", &fugue_out, &faust_out, GENERAL_DB, faust_src);
}

#[test]
fn saw_matches_os_polyblep_saw() {
    case("saw", "process main { out = saw(1234Hz) }\nmain -> out", "os.polyblep_saw(1234)", Stim::Silence, GENERAL_DB);
}

#[test]
fn square_matches_os_polyblep_square() {
    // fugue's square starts high, Faust's low (DIVERGENCES.md, "`square`
    // starts high").
    case("square", "process main { out = square(1234Hz) }\nmain -> out", "0 - os.polyblep_square(1234)", Stim::Silence, GENERAL_DB);
}

/// `os.triangle` is a BLEP square through a leaky integrator (DIVERGENCES.md,
/// "`tri` keeps its level"), so the reference is the mathematics written out: the
/// triangle of the phase, and the polyBLAMP residual `(1 − |t|)³ / 6` at each
/// corner, `t` in samples, times the change of slope there, `±8·inc` a sample.
///
/// In double precision, with the phase worked out from the sample's number and
/// never summed. The rates are `48000·n / 16384`, at which the stage's 32-bit
/// sum rounds nothing: 8.8 Hz (below where `tri` carries what a sum drops),
/// 1233 and 9976 Hz. A rate at which it does round is the next test.
#[test]
fn tri_matches_a_polyblamp_triangle() {
    let input = input(&Stim::Silence);
    for (hz, n) in [("8.7890625", 3), ("1233.3984375", 421), ("9975.5859375", 3405)] {
        let label = format!("tri {hz} Hz");
        let lowered = fugue_compiler::compile(&format!("process main {{ out = tri({hz}Hz) }}\nmain -> out")).expect("fugue compile");
        let fugue_out = common::render(&lowered, SR, &input);
        let faust_src = format!(
            "import(\"stdfaust.lib\");\n\
             inc = {n}.0 / 16384.0;\n\
             p = ma.frac(0.25 + (ba.time + 0.5) * inc);\n\
             blamp(d) = (8.0 * inc) * u * u * u / 6.0 with {{ u = max(0.0, 1.0 - d / inc); }};\n\
             process = _, (1.0 - 4.0 * abs(p - 0.5) + blamp(min(p, 1.0 - p)) - blamp(abs(p - 0.5))) : !, _;\n"
        );
        let Some(faust_out) = common::faust_double("tri", &faust_src, SR, &input) else { return };
        common::assert_snr(&label, &fugue_out, &faust_out, GENERAL_DB, &faust_src);
    }
}

/// The same at 1234 Hz, in single precision with the phase summed as `os.phasor`
/// sums it: the rounding is on both sides, as it is for `saw`.
#[test]
fn tri_matches_a_polyblamp_triangle_on_a_summed_phase() {
    case(
        "tri 1234 Hz",
        "process main { out = tri(1234Hz) }\nmain -> out",
        "1.0 - 4.0 * abs(p - 0.5) + blamp(min(p, 1.0 - p)) - blamp(abs(p - 0.5)) \
         with { \
           inc = 1234.0 / ma.SR; \
           p = ma.decimal(phase + 0.5 * inc); \
           phase = (+(select2(ba.time == 0, inc, 0.25)) : ma.decimal) ~ _; \
           blamp(d) = (4.0 / 3.0) * inc * u * u * u with { u = max(0.0, 1.0 - d / inc); }; \
         }",
        Stim::Silence,
        GENERAL_DB,
    );
}

// ─── math and shaping ───────────────────────────────────────────────────────

#[test]
fn sin_matches_sin() {
    case("sin", "process main(in: audio) { out = sin(in * 4.0) }\nlive -> main -> out", "*(4.0) : sin", Stim::Noise, GENERAL_DB);
}

#[test]
fn cos_matches_cos() {
    case("cos", "process main(in: audio) { out = cos(in * 4.0) }\nlive -> main -> out", "*(4.0) : cos", Stim::Noise, GENERAL_DB);
}

#[test]
fn exp_matches_exp() {
    case("exp", "process main(in: audio) { out = exp(in * 3.0) }\nlive -> main -> out", "*(3.0) : exp", Stim::Noise, GENERAL_DB);
}

#[test]
fn clamp_matches_min_max() {
    case("clamp", "process main(in: audio) { out = clamp(in * 2.0, -0.5, 0.8) }\nlive -> main -> out", "*(2.0) : min(0.8) : max(-0.5)", Stim::Noise, GENERAL_DB);
}

#[test]
fn mix_matches_si_interpolate() {
    case("lerp", "process main(in: audio) { out = lerp(in, in * in, 0.3) }\nlive -> main -> out", "_ <: _, (_ <: *) : si.interpolate(0.3)", Stim::Noise, GENERAL_DB);
}

#[test]
fn tape_sat_matches_biased_tanh() {
    case("tape_sat", "process main(in: audio) { out = tape_sat(in, 2.0, 0.3) }\nlive -> main -> out", "*(2.0) : +(0.3) : ma.tanh : -(ma.tanh(0.3))", Stim::Noise, GENERAL_DB);
}

#[test]
fn bit_crush_matches_round_to_levels() {
    // 8 bits: 2^7 − 1 = 127 levels a side, rounded half away from zero.
    case("bit_crush", "process main(in: audio) { out = bit_crush(in, 8.0) }\nlive -> main -> out", "*(127.0) : round : /(127.0)", Stim::Noise, GENERAL_DB);
}

// ─── envelopes and smoothing ────────────────────────────────────────────────
//
// fugue's times are time-to-99%: the one-pole τ is `time / ln(100)`.

#[test]
fn smooth_matches_si_smooth() {
    case("smooth", "process main(in: audio) { out = smooth(in, 10ms) }\nlive -> main -> out", "si.smooth(ba.tau2pole(0.01 / log(100)))", Stim::Noise, LTI_DB);
}

#[test]
fn env_follow_matches_an_amp_follower_ar() {
    case("env_follow", "process main(in: audio) { out = env_follow(in, 10ms) }\nlive -> main -> out", "an.amp_follower_ar(0.01 / log(100), 0.01 / log(100))", Stim::Noise, GENERAL_DB);
}

#[test]
fn ar_matches_si_one_pole_switching() {
    case("ar", "process main(in: audio) { out = ar(5ms, 50ms, in) }\nlive -> main -> out", "si.onePoleSwitching(0.005 / log(100), 0.05 / log(100))", Stim::Gates, GENERAL_DB);
}

// ─── modulation effects ─────────────────────────────────────────────────────
//
// Each LFO at a rate that holds is `sin(2π·rate·n/SR)` on the sample counter
// (`ba.time`), and each modulated delay is `de.fdelay2`, the same Lagrange-2 read
// `delay_mod` uses. All six stages have one LFO, so one case moves its rate.

#[test]
fn delay_mod_on_noise_matches_fdelay2_on_an_lfo() {
    // `oracle_delay_mod.rs` drives an impulse, which reads the moving tap at
    // a handful of instants; white noise reads it at every sample.
    case(
        "delay_mod on noise",
        "process main(in: audio) { out = delay_mod(in, 5ms, 2.5ms, 5Hz) }\nlive -> main -> out",
        "de.fdelay2(65536, ma.SR * (0.005 + 0.0025 * sin(2 * ma.PI * (5 / ma.SR) * ba.time)))",
        Stim::Noise,
        MOD_DELAY_NOISE_DB,
    );
}

#[test]
fn tremolo_matches_its_formula() {
    case(
        "tremolo",
        "process main(in: audio) { out = tremolo(in, 5Hz, 0.6) }\nlive -> main -> out",
        "_ * ((1 - 0.6) + 0.6 * (0.5 * sin(2 * ma.PI * (5 / ma.SR) * ba.time) + 0.5))",
        Stim::Noise,
        GENERAL_DB,
    );
}

#[test]
fn an_lfo_whose_rate_turns_matches_a_summed_phase() {
    // The gate turns the rate between 5 and 8 Hz. Whole numbers of cycles over
    // SR sum without rounding, so the reference has the exact phase.
    case(
        "tremolo, its rate turned",
        "process main(in: audio) { out = tremolo(1.0, 5Hz + 3Hz * in, 0.6) }\nlive -> main -> out",
        "int : *(3) : +(5) : *(ba.time > 0) : (+ : %(48000)) ~ _ \
         : \\(n).((1 - 0.6) + 0.6 * (0.5 * sin(2 * ma.PI * n / ma.SR) + 0.5))",
        Stim::Gates,
        GENERAL_DB,
    );
}

#[test]
fn vibrato_matches_fdelay2_on_an_lfo() {
    // 5 ms base, swept ±5 ms · depth.
    case(
        "vibrato",
        "process main(in: audio) { out = vibrato(in, 5Hz, 0.5) }\nlive -> main -> out",
        "de.fdelay2(2048, ma.SR * (0.005 + 0.0025 * sin(2 * ma.PI * (5 / ma.SR) * ba.time)))",
        Stim::Noise,
        MOD_DELAY_NOISE_DB,
    );
}

#[test]
fn chorus_matches_dry_plus_fdelay2() {
    // 10 ms base, swept ±10 ms · depth, mixed 50/50 with the dry signal.
    case(
        "chorus",
        "process main(in: audio) { out = chorus(in, 0.5Hz, 0.5) }\nlive -> main -> out",
        "_ <: _, de.fdelay2(4096, ma.SR * (0.01 + 0.005 * sin(2 * ma.PI * (0.5 / ma.SR) * ba.time))) : + : *(0.5)",
        Stim::Noise,
        MOD_DELAY_NOISE_DB,
    );
}

#[test]
fn flanger_matches_fdelay2_in_a_feedback_loop() {
    // 2 ms base, swept ±2 ms · depth; the delayed signal feeds back at `fb`
    // one sample later, mixed 50/50 with the dry signal.
    case(
        "flanger",
        "process main(in: audio) { out = flanger(in, 0.3Hz, 0.7, 0.6) }\nlive -> main -> out",
        "_ <: _, ((+ : de.fdelay2(1024, ma.SR * (0.002 + 0.0014 * sin(2 * ma.PI * (0.3 / ma.SR) * ba.time)))) ~ *(0.6)) : + : *(0.5)",
        Stim::Noise,
        GENERAL_DB,
    );
}

#[test]
fn phaser_matches_a_cascade_of_fi_tf1_allpasses() {
    // fc = 800 Hz · 2^(depth · lfo); each section is the first-order allpass
    // y = k·x + x' − k·y' with k = (tan(π·fc/SR) − 1)/(tan(π·fc/SR) + 1).
    case(
        "phaser",
        "process main(in: audio) { out = phaser(in, 0.5Hz, 0.7, 4.0) }\nlive -> main -> out",
        "_ <: _, (ap : ap : ap : ap) : + : *(0.5) \
         with { \
           fc = 800 * pow(2, 0.7 * sin(2 * ma.PI * (0.5 / ma.SR) * ba.time)); \
           t = tan(ma.PI * fc / ma.SR); \
           k = (t - 1) / (t + 1); \
           ap = fi.tf1(k, 1, k); \
         }",
        Stim::Noise,
        GENERAL_DB,
    );
}
