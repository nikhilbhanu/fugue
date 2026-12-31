//! `Stage::run` microbenches, one per registered stdlib stage: the time to
//! compute one run of `RUN` samples, as the interpreter does.
//!
//! Run locally with `cargo bench -p fugue-stdlib`. No gate reads the numbers.
//!
//! Each bench constructs the stage via [`fugue_stdlib::registry::build_stage`]
//! (the same constructor the interpreter dispatches to), fills a lane
//! per port of the stage's declared arity, and times a single `Stage::run`
//! call with `black_box` shielding to defeat dead-code
//! elimination. The stage instance is reused across iterations so the bench
//! reflects warm-cache steady state, which is the audio-thread's reality.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use fugue_stdlib::registry::{PortKind, STAGES, build_stage};
use fugue_stdlib::stage::{Lane, RUN};

const SR: f32 = 48_000.0;

/// Construct a `ports: Vec<f32>` matching a stage's declared arity, with
/// a fixed probe value per port; SampleClock ports get sample 0.
fn ports_for(meta: &fugue_stdlib::registry::StageMeta) -> Vec<f32> {
    meta.ports
        .iter()
        .enumerate()
        .map(|(idx, kind)| match kind {
            PortKind::Identity => match idx {
                0 => 0.5_f32,
                1 => 1_000.0_f32, // fc-like fallback
                2 => 0.707_f32,   // q-like fallback
                _ => 0.5_f32,
            },
            PortKind::TimeToSamples => 0.01_f32, // 10 ms delay-ish
            PortKind::ConstSeedU32 => 0.0_f32,   // baked into ctor
            PortKind::SampleClock => 0.0_f32,    // auto-filled at lowering
            PortKind::Residue => 0.0_f32,        // the same
        })
        .collect()
}

fn bench_all_stages(c: &mut Criterion) {
    for meta in STAGES.iter() {
        // Stages whose first port is `ConstSeedU32` need a seed at
        // construction (noise, noise_pink); the registry exposes
        // this asymmetry via the first port kind.
        let needs_seed = matches!(meta.ports.first(), Some(PortKind::ConstSeedU32));
        let seed = if needs_seed { Some(42) } else { None };

        let mut stage = build_stage(meta.name, SR, seed).expect(meta.name);
        let lanes: Vec<Lane> = ports_for(meta).into_iter().map(|v| [v; RUN]).collect();
        let sources: Vec<usize> = (0..lanes.len()).collect();
        let mut out = [0.0; RUN];

        c.bench_function(meta.name, |b| {
            b.iter(|| {
                stage.run(black_box(&lanes), &sources, 0, &mut out, black_box(SR));
                black_box(out)
            });
        });
    }
}

criterion_group!(stage_steps, bench_all_stages);
criterion_main!(stage_steps);
