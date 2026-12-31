//! `common::assert_snr` itself, on signals made by hand: what every oracle's
//! verdict goes through must be able to say no. Needs no Faust.

mod common;

fn ramp(n: usize) -> Vec<f32> {
    (1..=n).map(|i| i as f32 / n as f32).collect()
}

#[test]
fn the_same_signal_passes() {
    assert!(common::assert_snr("same", &ramp(1000), &ramp(1000), common::LTI_DB, "") >= common::LTI_DB);
}

/// A reference cut short would be scored on whatever is left of it.
#[test]
#[should_panic(expected = "1000 samples from fugue and 100 from Faust")]
fn a_short_reference_is_refused() {
    common::assert_snr("short reference", &ramp(1000), &ramp(1000)[..100], common::GENERAL_DB, "");
}

#[test]
#[should_panic(expected = "100 samples from fugue and 1000 from Faust")]
fn a_short_render_is_refused() {
    common::assert_snr("short render", &ramp(1000)[..100], &ramp(1000), common::GENERAL_DB, "");
}

#[test]
#[should_panic(expected = "is below 100 dB")]
fn a_gain_a_ten_thousandth_out_is_refused() {
    let out: Vec<f32> = ramp(1000).iter().map(|x| x * 1.0001).collect();
    common::assert_snr("gain", &out, &ramp(1000), common::GENERAL_DB, "");
}
