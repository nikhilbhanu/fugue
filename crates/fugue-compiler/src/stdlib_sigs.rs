//! Built-in stdlib function signatures, exposed to the type checker.
//!
//! Each entry records argument names and types, and the result type.
//!
//! Audio wires are typed `Real` (`Quantity(DIMLESS)`); the sample-streamed
//! nature is implicit in execution, not the type.

use alloc::string::{String, ToString};
use crate::ir::{StageSig, Ty};
use crate::units::Monomial;
use alloc::collections::BTreeMap;

/// Whether the stage makes a stereo pair of a mono input (docs/DESIGN.md §14
/// Checking); every other stage carries its input width through. The checker's
/// width inference and the lowerer's stereo expansion both ask here.
pub(crate) fn makes_stereo(name: &str) -> bool {
    matches!(name, "pan" | "binaural")
}

/// The argument (its place and its name) that is the gain once round a loop
/// inside the stage: at 1 the loop gives back all it holds. The lowerer refuses
/// such a number; all of these stages but `karplus` hold a knob or a signal
/// below 1 as it plays.
/// `allpass_1` is not here: its output has the power of its input at any gain.
/// `karplus` is: at 1 only its averaging takes anything from the string, and next
/// to nothing from a low partial.
pub fn loop_gain_arg(name: &str) -> Option<(usize, &'static str)> {
    match name {
        "delay_fb" => Some((2, "fb")),
        "fdn8" | "flanger" => Some((3, "fb")),
        "karplus" => Some((1, "decay")),
        _ => None,
    }
}

pub use fugue_stdlib::stages::held_time;

/// How many of a call's first arguments carry its result's unit: `min(bar, 1s)`
/// is a time and `bar |> smooth(80ms)` too.
pub fn unit_args(name: &str) -> usize {
    match name {
        "smooth" => 1,
        "min" | "max" => 2,
        _ => 0,
    }
}

/// Whether `name`, before a `(`, is something that ships with fugue.
pub(crate) fn ships(name: &str) -> bool {
    let form = matches!(name, "fan" | "sum" | "par" | "mix" | "hadamard" | "householder" | "sr" | "live" | "bar");
    let transform = || fugue_pattern::mininotation::TRANSFORMS.iter().any(|t| t.split('(').next() == Some(name));
    form || transform() || crate::library::FUNCTION_NAMES.contains(&name) || registry().contains_key(name)
}

/// Whether `name` is called on a signal: a stage, or a form that brings lanes together
/// or apart.
pub(crate) fn is_stage(name: &str) -> bool {
    matches!(name, "fan" | "sum" | "mix") || registry().contains_key(name)
}

/// Whether argument `i` of the stage `name` is a seed.
pub(crate) fn is_seed(name: &str, i: usize) -> bool {
    use fugue_stdlib::registry::{PortKind, lookup};
    let mut ports = lookup(name).into_iter().flat_map(|meta| meta.ports).filter(|p| p.is_written());
    matches!(ports.nth(i), Some(PortKind::ConstSeedU32))
}

/// Whether argument `i` of the stage `name` is a time that is one number for as long as
/// the tempo is: a constant, `bar`, or arithmetic on the two.
pub(crate) fn is_fixed_time(name: &str, i: usize) -> bool {
    (name, i) == ("scan", 2)
}

/// Whether what the stage `name` gives at a sample is made of more than its
/// arguments at that sample.
pub(crate) fn has_memory(name: &str) -> bool {
    !is_plain(name) && (name == "binaural" || fugue_stdlib::registry::lookup(name).is_some())
}

/// Whether the stage `name` gives a number for the numbers it is given, and no more.
pub(crate) fn is_plain(name: &str) -> bool {
    let op = matches!(name, "abs" | "floor" | "sqrt" | "ln" | "tan" | "pow" | "min" | "max");
    op || matches!(name, "sin" | "cos" | "exp" | "tanh")
}

/// What the [plain](is_plain) stage `name` gives for `args`, by the engine's own sums.
pub(crate) fn plain(name: &str, args: &[f32]) -> Option<f32> {
    use fugue_kernel::math;
    Some(match (name, args) {
        ("abs", [x]) => x.abs(),
        ("floor", [x]) => math::floor(*x),
        ("sqrt", [x]) => math::sqrt(*x),
        ("ln", [x]) => math::ln(*x),
        ("tan", [x]) => math::tan(*x),
        ("pow", [a, b]) => math::pow(*a, *b),
        ("min", [a, b]) => if b < a || a.is_nan() { *b } else { *a },
        ("max", [a, b]) => if a < b || a.is_nan() { *b } else { *a },
        _ => {
            let meta = fugue_stdlib::registry::lookup(name).filter(|meta| meta.arity as usize == args.len())?;
            let sr = fugue_module::SAMPLE_RATE as f32;
            (meta.build)(sr, 0, 0)?.step(args, sr)
        }
    })
}

/// Compressed insertion helper. Used by [`registry`] so each row is one
/// readable line instead of an eight-line struct literal.
fn sig(
    m: &mut BTreeMap<String, StageSig>,
    name: &str,
    args: &[(&'static str, Ty)],
    result: Ty,
) {
    m.insert(
        name.to_string(),
        StageSig { args: args.to_vec(), result },
    );
}

/// Build the table of stages.
pub fn registry() -> BTreeMap<String, StageSig> {
    let mut m = BTreeMap::new();
    let r = Ty::REAL;
    let f = Ty::FREQ;
    let t = Ty::TIME;
    // `g` for a stage that follows a held level, `tr` for one that fires on a
    // rising edge and ignores how long the wire stays high.
    let g = Ty::Gate;
    let tr = Ty::Trig;

    // ── core ─────────────────────────────────────────────────────────────
    sig(&mut m, "saw_naive",    &[("freq", f)], r);
    sig(&mut m, "lpf",          &[("in", r), ("fc", f), ("q", r)], r);
    sig(&mut m, "hpf",          &[("in", r), ("fc", f), ("q", r)], r);
    sig(&mut m, "bpf",          &[("in", r), ("fc", f), ("q", r)], r);
    sig(&mut m, "phasor",       &[("freq", f)], r);
    sig(&mut m, "sin",          &[("x", r)], r);
    sig(&mut m, "cos",          &[("x", r)], r);
    sig(&mut m, "exp",          &[("x", r)], r);
    // IR-primitive math: lowered inline to
    // `Op::{Abs,Floor,Sqrt,Ln,Tan,Pow,Min,Max}` — no stdlib stage row.
    for name in ["abs", "floor", "sqrt", "ln", "tan"] {
        sig(&mut m, name, &[("x", r)], r);
    }
    sig(&mut m, "pow",          &[("x", r), ("y", r)], r);
    sig(&mut m, "min",          &[("a", r), ("b", r)], r);
    sig(&mut m, "max",          &[("a", r), ("b", r)], r);
    sig(&mut m, "env_follow",   &[("in", r), ("time", t)], r);
    sig(&mut m, "pulse",        &[("freq", f), ("width", r)], r);
    sig(&mut m, "tri",          &[("freq", f)], r);
    sig(&mut m, "tremolo",      &[("in", r), ("rate", f), ("depth", r)], r);
    sig(&mut m, "smooth",       &[("in", r), ("time", t)], r);
    sig(&mut m, "tanh",         &[("in", r), ("drive", r)], r);
    sig(&mut m, "ar",           &[("attack", t), ("release", t), ("gate", g)], r);

    // ── noise + one-pole ─────────────────────────────────────────────────
    // A noise seed is typed Real so a plain literal fits; the checker
    // requires a whole literal there, since the engine reads it once, at build.
    sig(&mut m, "noise",        &[("seed", r)], r);
    sig(&mut m, "onepole_lp",   &[("in", r), ("pole", r)], r);

    // ── variable-rate delays + reverb ────────────────────────────────────
    sig(&mut m, "delay_fb",     &[("in", r), ("time", t), ("fb", r)], r);
    sig(&mut m, "delay_thiran", &[("in", r), ("time", t)], r);
    sig(&mut m, "delay_mod",    &[("in", r), ("time", t), ("depth", t), ("rate", f)], r);

    // 1<<21-sample record/replay loop.
    sig(&mut m, "tape",         &[("in", r), ("rec", r), ("len", t), ("pos", t), ("speed", r), ("trig", tr)], r);

    // The last `len`, read `pos` behind a record head that can be stopped.
    sig(&mut m, "scan",         &[("in", r), ("rec", r), ("len", t), ("pos", t)], r);

    // `allpass_fc` — `k = tan(π·fc/SR)`, as Faust's.
    sig(&mut m, "allpass_fc",   &[("in", r), ("fc", f)], r);

    // 8-line FDN; `room` scales its delays.
    sig(&mut m, "fdn8",         &[("in", r), ("room", r), ("damp", f), ("fb", r)], r);

    // First-order Schroeder allpass.
    sig(&mut m, "allpass_1",    &[("in", r), ("time", t), ("gain", r)], r);

    // ── filters, oscillators + dynamics ──────────────────────────────────
    sig(&mut m, "ladder",       &[("in", r), ("fc", f), ("q", r)], r);

    // PolyBLEP family.
    sig(&mut m, "saw",          &[("freq", f)], r);
    sig(&mut m, "square",       &[("freq", f)], r);

    // ADSR — gate-edge state machine.
    // The two event wires: attack on gate-rise OR trig-edge, release while the
    // gate is low.
    sig(&mut m, "adsr",         &[("attack", t), ("decay", t), ("sustain", r), ("release", t), ("gate", g), ("trig", tr)], r);

    sig(&mut m, "dc_block",     &[("in", r)], r);
    sig(&mut m, "noise_pink",   &[("seed", r)], r);

    // The gain of a hard-knee peak compressor; threshold typed in dB, ratio
    // dimensionless.
    sig(&mut m, "comp_gain",    &[("key", r), ("thresh", Ty::Quantity(Monomial::DB)), ("ratio", r), ("attack", t), ("release", t)], r);

    // `sine` matches Faust's `(+ : ma.decimal) ~ _` exactly.
    sig(&mut m, "sine",         &[("freq", f)], r);

    // `delay` — Lagrange-2 fractional delay.
    sig(&mut m, "delay",        &[("in", r), ("time", t)], r);

    // Asymmetric tanh.
    sig(&mut m, "tape_sat",     &[("in", r), ("drive", r), ("bias", r)], r);

    // Karplus-Strong plucked string.
    sig(&mut m, "karplus",      &[("freq", f), ("decay", r), ("trig", tr)], r);

    // RBJ peaking parametric EQ.
    sig(&mut m, "peak",         &[("in", r), ("fc", f), ("gain", Ty::Quantity(Monomial::DB)), ("q", r)], r);

    // Short modulated delay for pitch wobble.
    sig(&mut m, "vibrato",      &[("in", r), ("rate", f), ("depth", r)], r);

    // Dry + modulated wet, summed.
    sig(&mut m, "chorus",       &[("in", r), ("rate", f), ("depth", r)], r);

    // Modulated delay + feedback.
    sig(&mut m, "flanger",      &[("in", r), ("rate", f), ("depth", r), ("fb", r)], r);

    // Cascaded AllpassFc sweep.
    sig(&mut m, "phaser",       &[("in", r), ("rate", f), ("depth", r), ("stages", r)], r);

    // One ear of the analytic spherical-head model (Woodworth ITD + Brown-Duda
    // 1P1Z shadow). The `binaural` macro instantiates two; rarely written
    // directly.
    sig(&mut m, "binaural_ear", &[("in", r), ("az", r), ("el", r), ("side", r)], r);

    // ── stereo stages (mono → stereo) ────────────────────────────────────
    // These are checked as REAL-result like any stage, at width 2
    // ([`makes_stereo`]); the lowerer expands each to a *pair* of mono
    // nodes (a width-2 bank), usable wherever a stereo bank is.
    //
    // Equal-power pan; `pos` in [-1, 1].
    sig(&mut m, "pan",          &[("in", r), ("pos", r)], r);
    // Analytic spherical-head spatialiser; az/el in [-1, 1]. Expands to two
    // `binaural_ear`s (left/right).
    sig(&mut m, "binaural",     &[("in", r), ("az", r), ("el", r)], r);

    m
}
