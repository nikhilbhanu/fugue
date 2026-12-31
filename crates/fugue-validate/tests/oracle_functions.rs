//! Faust oracle for the functions that ship as fugue text
//! (`crates/fugue-compiler/library/functions.txt`). `clamp`, `lerp` and `bit_crush` are
//! in `oracle_stages.rs`, `comb_ff` in `oracle_delay_family.rs`.
//!
//! The references are written by hand. Each case also renders wrong twins, the
//! same function with one convention changed, and fails unless every twin falls
//! under the tier: a stimulus that cannot tell them apart proves nothing.

use fugue_validate::{signals, snr};

mod common;
use common::{GENERAL_DB, LTI_DB};

const SR: u32 = 48_000;

/// Every sixteenth from -1 to 1 with the float on either side of it.
fn on_and_beside_the_edges() -> Vec<f32> {
    edges_in_noise(|x| vec![x.next_down(), x, x.next_up()])
}

/// `at` each sixteenth from -1 to 1 and then -0, between two quarter seconds of white
/// noise. Eight times that stands on every half and whole number from -8 to 8.
fn edges_in_noise(at: fn(f32) -> Vec<f32>) -> Vec<f32> {
    let mut v = signals::white_noise(12_000, 3);
    v.extend((-16..=16).flat_map(|k| at(k as f32 / 16.0)));
    v.push(-0.0);
    v.extend(signals::white_noise(12_000, 5));
    v
}

fn render(body: &str, input: &[f32]) -> Vec<f32> {
    let src = format!("process main(in: audio) {{\n{body}\n}}\nlive -> main -> out");
    common::render(&fugue_compiler::compile(&src).unwrap_or_else(|e| panic!("{e:?}\n{src}")), SR, input)
}

/// `body` against the Faust `process` `faust` at `tier`, and each twin under it.
fn case(label: &str, body: &str, twins: &[&str], faust: &str, input: &[f32], tier: f32) {
    let ours = render(body, input);
    let faust_src = format!("import(\"stdfaust.lib\");\nprocess = {faust};\n");
    let Some(reference) = common::faust(label, &faust_src, SR, input) else { return };
    common::assert_snr(label, &ours, &reference, tier, &faust_src);
    for twin in twins {
        let db = snr::snr_db(&reference, &render(twin, input));
        eprintln!("{label}: wrong twin {db:.1} dB: {twin}");
        assert!(db < tier, "{label}: the stimulus does not tell this apart from the function ({db:.1} dB):\n{twin}");
    }
}

#[test]
fn mod_matches_ma_modulo() {
    // Both inputs move; `b` is 0.5 to 2.5, then the same below 0, then still, so
    // that `a` stands on its multiples and on the float above each. Not on the float
    // below: there `ma.modulo` rounds up to `b` and gives 0 (DIVERGENCES.md, "Remainders,
    // halves and strikes"), and `where_faust_differs_fugue_does_this` has fugue's side.
    let input = edges_in_noise(|x| vec![x, x.next_up()]);
    let truncated = |b: &str| format!("a = in * 8\n b = {b}\n q = a / b\n out = a - b * sign(q) * floor(abs(q))");
    for (label, b, faust_b) in [
        ("mod", "@200(in) + 1.5", "@(200) + 1.5"),
        ("mod, b below 0", "-(@200(in) + 1.5)", "@(200) : +(1.5) : *(-1)"),
        ("mod, b = 1.5", "1.5", "!, 1.5"),
    ] {
        case(
            label,
            &format!("out = mod(in * 8, {b})"),
            &[&truncated(b)],
            &format!("_ <: *(8), ({faust_b}) : ma.modulo"),
            &input,
            GENERAL_DB,
        );
    }
}

#[test]
fn fract_matches_ma_frac() {
    case("fract", "out = fract(in * 8)", &["x = in * 8\n out = x - sign(x) * floor(abs(x))"], "*(8) : ma.frac", &on_and_beside_the_edges(), GENERAL_DB);
}

#[test]
fn round_matches_round() {
    // The second twin is Faust's `rint`, which takes a half to the even side.
    let to_even = "a = in * 8\n r = round(a)\n out = r - sign(a) * (abs(a - floor(a)) == 0.5) * (mod(r, 2) == 1)";
    case("round", "out = round(in * 8)", &["out = floor(in * 8 + 0.5)", to_even], "*(8) : round", &on_and_beside_the_edges(), GENERAL_DB);
}

#[test]
fn ceil_matches_ceil() {
    case("ceil", "out = ceil(in * 8)", &["out = floor(in * 8) + 1"], "*(8) : ceil", &on_and_beside_the_edges(), GENERAL_DB);
}

#[test]
fn sign_matches_ma_signum() {
    case("sign", "out = sign(in)", &["out = (in >= 0) - (in < 0)"], "ma.signum", &on_and_beside_the_edges(), GENERAL_DB);
}

#[test]
fn latch_matches_ba_latch() {
    // `t` is the input 200 samples late, so nothing strikes at first and `x` is
    // noise while `t` goes over its edges. After them `t` rises to 0.5 and stays,
    // rises past it and stays, and comes back to 0.5 before it rises again.
    let mut input = on_and_beside_the_edges();
    let half = 0.5f32;
    let steps = [0.0, half, half, half, half.next_up(), 1.0, 1.0, 1.0, half, half, 1.0, 1.0, half.next_down(), half, 0.0];
    input.splice(6_000..6_000 + steps.len(), steps);
    let held = |strike: &str| format!("t = @200(in)\n feedback held = (held, in)[{strike}]\n out = held");
    case(
        "latch",
        "out = latch(in, @200(in))",
        &[&held("t > 0.5"), &held("(t >= 0.5) * (@1(t) < 0.5)"), &held("(t > 0) * (@1(t) <= 0)")],
        "_ <: (@(200) > 0.5), _ : ba.latch",
        &input,
        GENERAL_DB,
    );
}

/// Never outside `[0, b)`, nor `(b, 0]` below 0, whatever the division rounds to: what
/// `a - b * floor(a / b)` puts outside is 0, and the rest is that to the bit. Each
/// sample is divided by the next, in every sign: tenths and thirds, where a quotient
/// comes out whole though its remainder is not, the floats beside whole multiples,
/// sizes far apart, and noise.
#[test]
fn mod_stays_between_nothing_and_b() {
    let mut pairs = vec![(1.0e9, 0.3), (-1.0e-9, 1.5), (-1.0e-45, 1.0e30)];
    for b in [0.1f32, 0.2, 0.3, 1.0 / 3.0, 0.7, 1.5, 12.0] {
        for k in 0..40 {
            let a = b * k as f32;
            pairs.extend([(k as f32 / 10.0, b), (a.next_down(), b), (a, b), (a.next_up(), b)]);
        }
    }
    let noise = signals::white_noise(24_000, 9);
    pairs.extend(noise.chunks(2).map(|p| (p[0] * 8.0, p[1])));
    let input: Vec<f32> = pairs.iter().flat_map(|&(a, b)| [a, b, -a, b, -b, a]).collect();
    let ours = render("out = mod(@1(in), in)", &input);
    for (w, r) in input.windows(2).zip(&ours[1..]) {
        let (a, b) = (w[0], w[1]);
        let left = a - b * (a / b).floor();
        let inside = if b > 0.0 { (0.0..b).contains(&left) } else { left <= 0.0 && left > b };
        assert_eq!(*r, if inside { left } else { 0.0 }, "mod({a:?}, {b:?}), {left:e} by the plain formula");
    }
}

/// DIVERGENCES.md, "Remainders, halves and strikes", with no Faust in it.
#[test]
fn where_faust_differs_fugue_does_this() {
    // `%` keeps the sign of `a`: -1 and -0.5 for the first two.
    assert_eq!(render("out = mod(in, 12)", &[-1.0, -12.5, -24.0, 13.0]), [11.0, 11.5, 0.0, 1.0]);
    // The float under a multiple of `b` is itself; `ma.modulo` gives 0.
    assert_eq!(render("out = mod(in, 1.5)", &[-1e-9, 1.5f32.next_down()]), [0.0, 1.5f32.next_down()]);
    // `rint` gives 0, 2, 2 and the same below 0.
    assert_eq!(render("out = round(in)", &[0.5, 1.5, 2.5, -0.5, -1.5, -2.5]), [1.0, 2.0, 3.0, -1.0, -2.0, -3.0]);
    // `x` counts samples from 1. `ba.latch(t)` strikes past 0: 0, 2, 2, 2, 2, 2, 7.
    assert_eq!(render("feedback n = n + 1\n out = latch(n, in)", &[0.0, 0.3, 0.5, 0.6, 0.2, 0.0, 0.9]), [0.0, 0.0, 0.0, 4.0, 4.0, 4.0, 7.0]);
}

// ─── the oversampling pair ──────────────────────────────────────────────────
//
// Each is one symmetric low-pass at eight times the rate, dealt out to eight
// lanes. The library writes the lanes; here is half of each filter, from its
// middle outwards, and the lanes are dealt from that and run by `fi.fir`. An
// impulse goes through the lanes one after another, so each coefficient of the
// library stands alone in the output.

const UP: [&str; 21] = [
    "0.801377", "0.784853", "0.736955", "0.661722", "0.567601", "0.461367", "0.349597", "0.242703", "0.146843", "0.066991", "0.0052",
    "-0.037784", "-0.062403", "-0.073264", "-0.069633", "-0.060153", "-0.047531", "-0.034394", "-0.022119", "-0.01204", "-0.005198",
];
const DOWN: [&str; 21] = [
    "0.092262", "0.090707", "0.086127", "0.078949", "0.070796", "0.058534", "0.046038", "0.033887", "0.022711", "0.01289", "0.004729",
    "-0.001754", "-0.008246", "-0.008649", "-0.008441", "-0.007591", "-0.006363", "-0.004926", "-0.003469", "-0.00206", "0.0",
];

/// Eight `fi.fir` lanes, each `taps` long and that many samples after the one
/// before; `from_middle(lane, tap)` is how far a tap is from the filter's middle.
fn lanes(half: &[&str], taps: i32, from_middle: fn(i32, i32) -> i32) -> String {
    let lane = |k| {
        let c: Vec<_> = (0..taps).map(|m| *half.get(from_middle(k, m).unsigned_abs() as usize).unwrap_or(&"0.0")).collect();
        format!("(@({}) : fi.fir(({})))", taps * k, c.join(", "))
    };
    format!("_ <: {} :> _", (0..8).map(lane).collect::<Vec<_>>().join(", "))
}

#[test]
fn up_matches_eight_firs() {
    case(
        "up",
        "xs = up(in)\n out = sum(par(k, 8, @(6 * k)(xs[k])))",
        &["xs = up(in)\n out = sum(par(k, 8, @(6 * k)(xs[7 - k])))"],
        &lanes(&UP, 6, |k, m| 8 * m - k - 20),
        &signals::impulse(4096),
        LTI_DB,
    );
}

#[test]
fn down_matches_eight_firs() {
    case(
        "down",
        "out = down(par(k, 8, @(5 * k)(in)))",
        &["xs = par(k, 8, @(5 * k)(in))\n out = down(par(k, 8, xs[7 - k]))"],
        &lanes(&DOWN, 5, |k, m| 8 * m + k - 20),
        &signals::impulse(4096),
        LTI_DB,
    );
}

// ─── the pedals' three parts ─────────────────────────────────────────────────

#[test]
fn rc_low_and_rc_high_match_first_order_butterworths() {
    // One twin has the corner's pole and no zero at half the sample rate; the other is an octave out.
    // At 100 Hz `rc_low` is a small sum of two large numbers and keeps 114 dB against double precision,
    // under the 120 of an LTI stage: there it is held to the general tier
    // (DIVERGENCES.md, "`rc_low` at a low corner").
    for fc in ["100", "720", "4000"] {
        let onepole = format!("p = exp(-6.2831853 * {fc}Hz / sr)\n low = in |> onepole_lp(p)");
        for (call, twin, faust) in [("rc_low(in, FC)", "low", "lowpass"), ("rc_high(in, FC)", "in - low", "highpass")] {
            let tier = if fc == "100" && faust == "lowpass" { GENERAL_DB } else { LTI_DB };
            case(
                &format!("{call} at {fc} Hz"),
                &format!("out = {}", call.replace("FC", &format!("{fc}Hz"))),
                &[&format!("{onepole}\n out = {twin}"), &format!("out = {}", call.replace("FC", &format!("{fc}Hz * 2")))],
                &format!("fi.{faust}(1, {fc})"),
                &signals::impulse(4096),
                tier,
            );
        }
    }
}

/// A clipper that takes, between each of eight points a sample and the next, the mean of its curve: in
/// Faust that is a difference of the antiderivative `F` over the step, in double precision, and the
/// curve `f` itself where the step is small. `twins` are told apart from it.
fn assert_mean_of_curve(label: &str, body: &str, scale: f32, curve: &str, twins: &[&str]) {
    let up = |k: i32| {
        let c: Vec<_> = (0..6).map(|m: i32| *UP.get((8 * m - k - 20).unsigned_abs() as usize).unwrap_or(&"0.0")).collect();
        format!("fi.fir(({}))", c.join(", "))
    };
    let down = |k: i32| {
        let c: Vec<_> = (0..5).map(|m: i32| *DOWN.get((8 * m + k - 20).unsigned_abs() as usize).unwrap_or(&"0.0")).collect();
        format!("fi.fir(({}))", c.join(", "))
    };
    // Lane 0 is the newest point, so the one before lane k is lane k + 1, and before lane 7 the last lane 0.
    let lane = |k: i32| {
        let before = if k < 7 { up(k + 1) } else { format!("({} : mem)", up(0)) };
        format!("(_ <: {}, {before} : mean : {})", up(k), down(k))
    };
    let process = format!(
        "/({scale:?}) <: {} :> *({scale:?}) with {{ {curve} \
         mean(a, b) = select2(abs(a - b) > 0.0001, f(0.5 * (a + b)), (F(a) - F(b)) / (a - b + (a == b))); }}",
        (0..8).map(lane).collect::<Vec<_>>().join(", ")
    );
    let input: Vec<f32> = signals::white_noise(24_000, 7).iter().map(|x| x * 4.0).collect();
    let faust_src = format!("import(\"stdfaust.lib\");\nprocess = {process};\n");
    let Some(reference) = common::faust_double(label, &faust_src, SR, &input) else { return };
    common::assert_snr(label, &render(body, &input), &reference, GENERAL_DB, &faust_src);
    for twin in twins {
        let db = snr::snr_db(&reference, &render(twin, &input));
        eprintln!("{label}: wrong twin {db:.1} dB: {twin}");
        assert!(db < GENERAL_DB, "{label}: the stimulus does not tell this apart from the function ({db:.1} dB):\n{twin}");
    }
}

#[test]
fn diodes_match_the_curve_averaged_through_its_antiderivative() {
    // `u / sqrt(1 + u^2)` is the slope of `sqrt(1 + u^2)`. The twins: no mean, which aliases; and a
    // `tanh`, which has another knee.
    assert_mean_of_curve(
        "diodes",
        "out = in |> diodes(0.4)",
        0.4,
        "F(u) = sqrt(1 + u * u); f(u) = u / F(u);",
        &["u = up(in) / 0.4\n out = down(u / sqrt(1 + u * u)) * 0.4", "out = (in |> up |> tanh(2.5) |> down) * 0.4"],
    );
}

#[test]
fn rails_match_a_clamp_averaged_through_its_antiderivative() {
    // Half a square between the rails, a straight line past them. The twins: no mean; and rails that
    // are level.
    assert_mean_of_curve(
        "rails",
        "out = in |> rails(-0.3, 0.5)",
        1.0,
        "f(u) = max(-0.3, min(0.5, u)); F(u) = f(u) * u - f(u) * f(u) / 2;",
        &["out = in |> up |> clamp(-0.3, 0.5) |> down", "out = in |> rails(-0.4, 0.4)"],
    );
}
