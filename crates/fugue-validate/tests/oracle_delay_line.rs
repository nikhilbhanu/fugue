//! Faust oracle: `delay(audio, time)` at whole-sample times from 1 ms to
//! 0.5 s. `oracle_delay.rs` covers the times that land between taps.

use fugue_validate::signals;

mod common;

fn run_one(delay_secs: f32) {
    let src = format!(
        "process main(in: audio) {{\n\
         \x20   t = param.lin(0s, 1s) {delay_secs}s\n\
         \x20   out = delay(in, t)\n\
         }}\n\
         live -> main -> out\n"
    );
    let label = format!("delay @ {delay_secs}s");
    common::check_emitted(&label, &src, 48_000, &signals::impulse(32_768), common::LTI_DB);
}

#[test]
fn delay_line_matches_faust_oracle_across_times() {
    for &t in &[0.001_f32, 0.01, 0.1, 0.5] {
        run_one(t);
    }
}
