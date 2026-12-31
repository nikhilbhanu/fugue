//! The times a stage keeps in a buffer: `fugue_compiler::stdlib_sigs::held_time` says how
//! long each holds, and the compiler refuses a written time past it. Here the
//! stages are held to the table: each delays by all of it, and a signal that
//! asks for more is held at the end of the buffer, not wrapped to a short delay.

use fugue_compiler::compile;
use fugue_compiler::stdlib_sigs::{held_time, registry};
use fugue_eval::Engine;
use fugue_module::SAMPLE_RATE;

/// The sample at which the loudest thing after the first comes out of `call`,
/// its knob `time` at `seconds`, when an impulse goes in at 0.
fn echo_at(call: &str, seconds: f64) -> usize {
    let patch = compile(&format!("process main(in: audio) {{ time = param.lin(0, 3) {seconds}\n out = {call} }}\nlive -> main -> out")).unwrap();
    let mut eng = Engine::build(&patch.ir, SAMPLE_RATE as f32).unwrap();
    let mut out = [0.0];
    let heard: Vec<f32> = (0..70_000)
        .map(|i| {
            eng.step(&[f32::from(u8::from(i == 0))], &mut out);
            assert!(out[0].is_finite(), "{call}");
            out[0].abs()
        })
        .collect();
    (1..heard.len()).max_by(|&a, &b| heard[a].total_cmp(&heard[b])).unwrap()
}

#[test]
fn a_stage_delays_by_all_its_buffer_is_said_to_hold() {
    let calls = [
        ("delay", "in |> delay(time * 1s)"),
        ("delay_fb", "in |> delay_fb(time * 1s, 0.5)"),
        ("allpass_1", "in |> allpass_1(time * 1s, 0.1)"),
        ("delay_thiran", "in |> delay_thiran(time * 1s)"),
        ("delay_mod", "in |> delay_mod(time * 1s, 0s, 1Hz)"),
    ];
    // `tape` and `scan` are the others: at their `len` they come round.
    let mut held: Vec<String> = registry().into_keys().filter(|n| held_time(n).is_some() && !["tape", "scan"].contains(&n.as_str())).collect();
    held.sort_unstable();
    let mut tried = calls.map(|(name, _)| name);
    tried.sort_unstable();
    assert_eq!(held, tried);
    for (name, call) in calls {
        let (_, _, samples) = held_time(name).unwrap();
        let at = |n: usize| echo_at(call, n as f64 / f64::from(SAMPLE_RATE));
        // `delay_fb` hands its loop on one sample late, at any time.
        let late = at(1000) - 1000;
        assert!(late <= 1, "{name}: {late}");
        assert_eq!(at(samples), samples + late, "{name}");
        // Twice as long stands at the end of the buffer.
        let past = at(2 * samples) - late;
        assert!((samples..=samples + 1).contains(&past), "{name}: {past}");
    }
}

/// `scan` reads all the `len` it is given, four seconds at most, and comes round there.
#[test]
fn a_scan_reads_all_it_is_said_to_hold() {
    let (_, _, samples) = held_time("scan").unwrap();
    assert_eq!(samples, 4 * SAMPLE_RATE as usize);
    for (len, back, heard) in [("4s", samples - 1, samples - 1), ("4s", samples + 100, 100), ("10ms", 479, 479), ("10ms", 500, 20)] {
        let patch = compile(&format!("process main(in: audio) {{ out = in |> scan(1, {len}, {back} / sr) }}\nlive -> main -> out")).unwrap();
        let mut eng = Engine::build(&patch.ir, SAMPLE_RATE as f32).unwrap();
        let mut out = [0.0];
        let first = (0..samples + 200).find(|&i| {
            eng.step(&[f32::from(u8::from(i == 0))], &mut out);
            out[0].abs() > 0.5
        });
        assert_eq!(first, Some(heard), "{len}, {back} back");
    }
}
