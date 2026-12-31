//! End-to-end Faust oracle test: a fugue `@N` patch matches the equivalent
//! Faust patch at ≥120 dB SNR for an impulse input.
//!
//! This is the smallest patch that exercises every link in the oracle
//! chain — fugue_validate::to_faust translates an `Op::Delay`; the harness writes
//! the source, compiles via `faust2sndfile`, runs the binary, and reads
//! back the output WAV. SNR comparison happens in Rust.

use fugue_validate::signals;

mod common;

#[test]
fn at_4_delay_matches_faust_oracle() {
    common::check_emitted(
        "@4 delay",
        "process main(in: audio) { out = @4(in) }\nlive -> main -> out",
        48_000,
        &signals::impulse(1024),
        common::LTI_DB,
    );
}

// ─── delay vs Faust de.fdelay2 ──────────────────────────────────────
//
// Tests Lagrange-2 fractional delay against Faust's reference implementation
// of the same algorithm at two times that land between taps (5.3 ms and
// 12.7 ms at 48 kHz): the same polynomial weights over the same buffer
// reads, held to the 120 dB LTI tier.

#[test]
fn delay_fractional_5_3ms_matches_faust_oracle() {
    common::check_emitted(
        "delay 5.3ms",
        "process main(in: audio) { out = delay(in, 5.3ms) }\nlive -> main -> out",
        48_000,
        &signals::impulse(4096),
        common::LTI_DB,
    );
}

#[test]
fn delay_fractional_12_7ms_matches_faust_oracle() {
    common::check_emitted(
        "delay 12.7ms",
        "process main(in: audio) { out = delay(in, 12.7ms) }\nlive -> main -> out",
        48_000,
        &signals::impulse(4096),
        common::LTI_DB,
    );
}

// ─── scan vs a Faust rwtable ────────────────────────────────────────
//
// The reference is a table of 2^14 written at a head that counts the samples
// recorded, and read at three taps weighted as delays.lib writes `de.fdelay2`.
// While the head stands, the write goes to a slot of its own that nothing reads.

/// `scan`, recording where `rec` is above 0.5, `len` long and read `pos` samples back.
fn scan_in_faust(rec: &str, len: u32, pos: &str) -> String {
    format!(
        "import(\"stdfaust.lib\");
N = 16384;
count = (+(1) ~ _) : float;
rec = {rec};
pos = {pos};
on = rec > 0.5;
wrote = (+(on)) ~ _;
back = pos - {len}.0 * floor(pos / {len}.0);
half = 0.5;
dmo = max(0.0, back - half);
whole = int(floor(dmo));
part = half + ma.frac(dmo);
tap(i, x) = rwtable(N + 1, 0.0, select2(on, N, wrote & (N - 1)), x, (wrote - whole - i) & (N - 1));
process(x) = tap(0, x) * (part - 1) * (part - 2) / 2 + tap(1, x) * part * (2 - part) + tap(2, x) * part * (part - 1) / 2;
"
    )
}

/// The samples where `scan` plays the table as it is, for the comparison to go by: where
/// `rec` is `on`, reading `pos` samples back. It crossfades for 168 samples where `rec`
/// starts or stops and where `pos` wraps, and what it records from a start is
/// blended for as long; and with the head standing, a `pos` under half a sample is read
/// where it is, not at half a sample as `de.fdelay2` has it. The table does none of
/// this. Nor does it blend across the head: while `scan` records, a `pos` that falls (by
/// 0.0125 to 4 samples a sample) is blended within as far as it falls in 240 samples,
/// 480 at most, and the wrap that ends such a fall is not faded.
/// (`fugue-stdlib/tests/scan_fade.rs` tests the fades and the blend.)
fn unfaded(n: usize, len: f64, on: impl Fn(usize) -> bool, pos: impl Fn(usize) -> f64) -> Vec<bool> {
    const FADE: usize = 168;
    let (mut wrote, mut blended) = (0, 0..0);
    let mut since = FADE + 2;
    let plain = |i| {
        let (turn, back) = ((pos(i) / len).floor(), pos(i).rem_euclid(len));
        let fall = if i > 0 { pos(i - 1) - pos(i) } else { 0.0 };
        let near_head = on(i) && (0.0125..=4.0).contains(&fall) && back < (fall * 240.0).min(480.0).min(len * 0.5);
        // A sample more on each side, for a place on the boundary that rounds the other way.
        let wraps = i + 1 < n && (pos(i + 1) / len).floor() != turn && !near_head;
        if i > 0 && on(i) != on(i - 1) || wraps {
            since = 0;
        }
        if i > 0 && on(i) && !on(i - 1) {
            blended = wrote..wrote + FADE;
        }
        wrote += usize::from(on(i));
        since += 1;
        let newest = wrote as f64 - 1.0 - (back - 0.5).max(0.0).floor();
        let reads_blend = (0..3).any(|tap| blended.contains(&(newest as usize).saturating_sub(tap)));
        since > FADE + 2 && !reads_blend && !near_head && (on(i) || back >= 0.5)
    };
    (0..n).map(plain).collect()
}

fn scan_case(label: &str, body: &str, faust: &str, input: &[f32], tier: f32, plain: Option<Vec<bool>>) {
    let src = format!("process main(in: audio) {{\n feedback n = n + 1\n {body}\n}}\nlive -> main -> out");
    let fugue_out = common::render(&fugue_compiler::compile(&src).expect("fugue compile"), 48_000, input);
    let Some(faust_out) = common::faust(label, faust, 48_000, input) else { return };
    let Some(plain) = plain else {
        common::assert_snr(label, &fugue_out, &faust_out, tier, faust);
        return;
    };
    let kept = |out: &[f32]| out.iter().zip(&plain).filter(|(_, plain)| **plain).map(|(v, _)| *v).collect::<Vec<_>>();
    eprintln!("{label}: {} of {} samples compared", kept(&fugue_out).len(), input.len());
    // Nearly all of it is compared, or the test would say nothing.
    assert!(kept(&fugue_out).len() * 10 > input.len() * 9, "{label}: {} of {}", kept(&fugue_out).len(), input.len());
    common::assert_snr(label, &kept(&fugue_out), &kept(&faust_out), tier, faust);
}

/// Running and still it is linear and time-invariant, at the times `delay` is held to.
#[test]
fn a_running_scan_matches_a_faust_table() {
    for ms in ["5.3", "12.7"] {
        let faust = scan_in_faust("1.0", 4800, &format!("{ms} * 0.001 * ma.SR"));
        scan_case(&format!("scan {ms}ms"), &format!("out = in |> scan(1, 100ms, {ms}ms)"), &faust, &signals::impulse(4096), common::LTI_DB, None);
    }
}

/// Recording, then stopped, then recording again, on white noise: read at a place that
/// stands, and at one that moves, from below 0 to three times round; but for the
/// crossfades ([`unfaded`]).
///
/// Both sides work the moving place out by the same sums, in seconds and then in samples
/// (`max` keeps Faust from cancelling the two). Rounded another way it is up to 0.001 of a
/// sample off 14,000 back, which on white noise alone puts the two 71 dB apart.
#[test]
fn a_stopped_scan_matches_a_faust_table() {
    let noise = signals::white_noise(24_000, 3);
    // `pos` as each side writes it, and in samples by the count of them.
    type Case = (&'static str, &'static str, &'static str, fn(f64) -> f64);
    let cases: [Case; 3] = [
        ("still", "31.7ms", "31.7 * 0.001 * ma.SR", |_| 1521.6),
        ("rising", "(n * 0.73 - 3000) * 0.00002083333 * 1s", "max(-9.0, (count * 0.73 - 3000) * 0.00002083333) * ma.SR", |n| n * 0.73 - 3000.0),
        ("falling", "(9000 - n * 0.41) * 0.00002083333 * 1s", "max(-9.0, (9000 - count * 0.41) * 0.00002083333) * ma.SR", |n| 9000.0 - n * 0.41),
    ];
    for (label, pos, pos_faust, samples) in cases {
        let faust = scan_in_faust("(count < 9000) + (count > 16000)", 4800, pos_faust);
        // `n` and `count` are 1 on the first sample.
        let plain = unfaded(noise.len(), 4800.0, |i| !(8999..=15999).contains(&i), |i| samples(i as f64 + 1.0));
        let body = format!("out = in |> scan((n < 9000) + (n > 16000), 100ms, {pos})");
        scan_case(&format!("scan, stopped, {label}"), &body, &faust, &noise, common::GENERAL_DB, Some(plain));
    }
}
