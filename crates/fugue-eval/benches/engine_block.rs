//! Engine block-step benchmarks. Measures full-render throughput
//! through `Engine::step_block` for both single-engine patches and
//! arrangement-engine patches (multi-voice).
//!
//! Run with `cargo bench -p fugue-eval --bench engine_block`. The
//! per-bench `Throughput::Elements(BLOCK_FRAMES)` lets criterion
//! report ns/sample directly.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use fugue_compiler::{compile, compile_to_module};
use fugue_eval::Engine;
use fugue_eval::arrangement::build_arrangement_from_module;
use fugue_eval::limiter::Limiter;

const SR: f32 = 48_000.0;
const BLOCK_FRAMES: usize = 128;

/// Single-engine block-step bench: a saw at 440 Hz into a lowpass, with
/// a plain and a smoothed param.
fn bench_single_engine(c: &mut Criterion) {
    let src = r#"process main {
    freq = param.lin(20Hz, 20000Hz) 440Hz
    fc   = param.lin(20Hz, 20000Hz) 1kHz |> smooth(10ms)
    q    = param.lin(0.1, 10.0) 0.707
    out = lpf(saw_naive(freq), fc, q)
}
main -> out"#;
    let patch = compile(src).expect("compile");
    let mut eng = Engine::build(&patch.ir, SR).expect("build");
    let mut out = vec![0.0_f32; BLOCK_FRAMES];

    let mut group = c.benchmark_group("engine_block");
    group.throughput(Throughput::Elements(BLOCK_FRAMES as u64));
    group.bench_function("single_engine_saw_lowpass", |b| {
        b.iter(|| {
            eng.step_block(black_box(&[]), &mut out, BLOCK_FRAMES);
            black_box(&out);
        });
    });
    group.finish();
}

/// Slipstream-arrangement bench. Loads a real multi-voice arrangement
/// and measures one 128-frame block. This is the same path
/// `fugue-play --render` takes, minus the WAV writer.
fn bench_slipstream_arrangement(c: &mut Criterion) {
    let src = std::fs::read_to_string("../../examples/songs/slipstream.fugue")
        .expect("read slipstream.fugue");
    let module = compile_to_module(&src).expect("compile_to_module");
    let mut eng = build_arrangement_from_module(&module, SR).expect("build_arrangement_from_module");
    let arity = eng.output_arity().max(1);
    let mut out = vec![0.0_f32; BLOCK_FRAMES * arity];

    let mut group = c.benchmark_group("engine_block");
    group.throughput(Throughput::Elements(BLOCK_FRAMES as u64));
    group.bench_function("slipstream_block", |b| {
        b.iter(|| {
            eng.step_block(black_box(&mut out));
            black_box(&out);
        });
    });
    group.finish();
}

/// Undertow-arrangement bench — the carrier track. A dense
/// downtempo-jazz graph: 8-voice poly e-piano through a phaser, two
/// ladder-filtered voices, four bpf drum voices, an fdn8 room, a
/// delay_fb echo, and three slow LFOs sweeping two filters + FM depth.
/// It exercises the filter-coefficient and envelope hot paths heavily.
fn bench_undertow_arrangement(c: &mut Criterion) {
    let src = std::fs::read_to_string("../../examples/songs/undertow.fugue")
        .expect("read undertow.fugue");
    let module = compile_to_module(&src).expect("compile_to_module");
    let mut eng = build_arrangement_from_module(&module, SR).expect("build_arrangement_from_module");
    let arity = eng.output_arity().max(1);
    let mut out = vec![0.0_f32; BLOCK_FRAMES * arity];

    let mut group = c.benchmark_group("engine_block");
    group.throughput(Throughput::Elements(BLOCK_FRAMES as u64));
    group.bench_function("undertow_block", |b| {
        b.iter(|| {
            eng.step_block(black_box(&mut out));
            black_box(&out);
        });
    });
    group.finish();
}

/// The limiter that the player and the page run last: a block of two channels that it turns down.
fn bench_limiter(c: &mut Criterion) {
    let song: Vec<f32> = (0..BLOCK_FRAMES * 2).map(|i| ((i * 7919) % 401) as f32 / 100.0 - 2.0).collect();
    let mut limiter = Limiter::new(SR, 2);
    let mut out = song.clone();

    let mut group = c.benchmark_group("engine_block");
    group.throughput(Throughput::Elements(BLOCK_FRAMES as u64));
    group.bench_function("limiter_block", |b| {
        b.iter(|| {
            out.copy_from_slice(black_box(&song));
            out.as_chunks_mut::<2>().0.iter_mut().for_each(|frame| limiter.step(frame));
            black_box(&out);
        });
    });
    group.finish();
}

criterion_group!(
    engine_block,
    bench_single_engine,
    bench_slipstream_arrangement,
    bench_undertow_arrangement,
    bench_limiter,
);
criterion_main!(engine_block);
