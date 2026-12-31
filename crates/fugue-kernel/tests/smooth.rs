//! `SmoothedParam`: the one-pole smoother behind `param … |> smooth(t)`.

use fugue_kernel::smooth::SmoothedParam;

#[test]
fn it_is_99_percent_of_the_way_after_its_time() {
    let sr = 48_000.0;
    let mut p = SmoothedParam::new(0.0);
    p.prepare(0.010, sr);
    p.set_target(1.0);
    let mut y = 0.0;
    for _ in 0..480 {
        y = p.tick();
    }
    assert!((y - 0.99).abs() < 1e-4, "got {y}");
}

#[test]
fn zero_negative_or_nan_time_follows_instantly() {
    // On a wire a time may be computed; a negative one would put the coefficient
    // above 1 and the smoother would run off to infinity. NaN would poison it.
    for time in [0.0, -0.010, -1.0, f32::NAN, f32::NEG_INFINITY] {
        let mut p = SmoothedParam::new(0.5);
        p.prepare(time, 48_000.0);
        for i in 0..48_000 {
            p.set_target(if i % 1000 < 500 { 1.0 } else { 0.0 });
            let y = p.tick();
            assert!(y == 0.0 || y == 1.0, "time = {time}: sample {i} = {y}");
        }
    }
}
