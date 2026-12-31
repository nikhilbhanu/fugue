//! Matrix-primitive FDN vs fdn8 stage — perf A/B.
//!
//! Three patches, same input, same block size — measures the cost of
//! the matrix primitive's scalarized lowering against a hand-tuned
//! Rust FDN stage:
//!
//!   • **fdn8_stage** — single call to the `fdn8(audio, room_size,
//!     damp_cf, fb)` stage. Inlined Hadamard rows in Rust, per-line
//!     one-pole damper, Lagrange-2 fractional reads. The "fastest
//!     plausible" 8-line FDN.
//!
//!   • **matrix_fdn_lean** — 8-line `feedback { }` with plain `delay_fb`
//!     and Hadamard mixing via `sum((y0..y7) * H8[k])`. No
//!     modulation: the same loop as `fdn8_stage` without the damper, expressed via
//!     the matrix primitive. Measures the "abstraction overhead" of
//!     scalarized matrix mixing + per-node eval.
//!
//!   • **matrix_fdn_spacestation** — what `examples/effects/spacestation.fugue`
//!     actually uses: `delay_mod` per line + biquad LP per line
//!     + Hadamard mixing. Shows how much the extra DSP per line adds
//!     on top of the matrix-primitive baseline.
//!
//! Run: `cargo bench -p fugue-eval --bench matrix_fdn`
//!
//! Each result reports ns/sample. The cost ratio
//! `matrix_fdn_lean / fdn8_stage` is the "matrix primitive overhead",
//! read low because the lean loop has no damper
//! — close to 1.0 means the abstraction is essentially free; large
//! ratios mean per-node eval dominates and we'd want to specialise.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use fugue_compiler::compile;
use fugue_eval::Engine;

const SR: f32 = 48_000.0;
const BLOCK_FRAMES: usize = 128;

fn bench_patch(c: &mut Criterion, label: &str, src: &str) {
    let patch = compile(src)
        .inspect_err(|errs| {
            for e in errs {
                eprintln!("compile error: {}", e.message);
            }
        })
        .expect("compile");
    let mut eng = Engine::build(&patch.ir, SR).expect("build");
    let in_arity = eng.input_arity().max(1);
    let mut input = vec![0.0_f32; BLOCK_FRAMES * in_arity];
    // Light non-zero excitation so the FDN actually does work and the
    // optimiser doesn't fold the audio path to zero.
    for (i, s) in input.iter_mut().enumerate() {
        *s = if i % 1024 == 0 { 0.5 } else { 0.0 };
    }
    let mut out = vec![0.0_f32; BLOCK_FRAMES];

    let mut group = c.benchmark_group("matrix_fdn");
    group.throughput(Throughput::Elements(BLOCK_FRAMES as u64));
    group.bench_function(label, |b| {
        b.iter(|| {
            eng.step_block(black_box(&input), &mut out, BLOCK_FRAMES);
            black_box(&out);
        });
    });
    group.finish();
}

fn bench_fdn8_stage(c: &mut Criterion) {
    let src = r#"
process main(in: audio) {
    room = param.lin(0.1, 2.0) 0.5
    damp = param.lin(200Hz, 8kHz) 1kHz
    fbk  = param.lin(0.0, 0.95) 0.85
    out = fdn8(in, room, damp, fbk)
}
live -> main -> out
"#;
    bench_patch(c, "fdn8_stage", src);
}

fn bench_matrix_fdn_lean(c: &mut Criterion) {
    // 8-line letrec FDN with Hadamard mixing via H8[k], plain delay_fb,
    // no modulation. The same loop as fdn8_stage without the damper,
    // expressed via the matrix primitive.
    let src = r#"
H8 = hadamard(8)
process main(in: audio) {
  fbk = param.lin(0.0, 0.95) 0.85
  feedback {
    y0 = delay_fb(in + sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[0]) * fbk, 31ms, 0.0)
    y1 = delay_fb(in + sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[1]) * fbk, 35ms, 0.0)
    y2 = delay_fb(in + sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[2]) * fbk, 38ms, 0.0)
    y3 = delay_fb(in + sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[3]) * fbk, 42ms, 0.0)
    y4 = delay_fb(in + sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[4]) * fbk, 45ms, 0.0)
    y5 = delay_fb(in + sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[5]) * fbk, 49ms, 0.0)
    y6 = delay_fb(in + sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[6]) * fbk, 52ms, 0.0)
    y7 = delay_fb(in + sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[7]) * fbk, 56ms, 0.0)
  }
  out = y0 + y1 + y2 + y3 + y4 + y5 + y6 + y7
}
live -> main -> out
"#;
    bench_patch(c, "matrix_fdn_lean", src);
}

fn bench_matrix_fdn_spacestation(c: &mut Criterion) {
    // Spacestation-style: per-line delay_mod (sine LFO Doppler)
    // + per-line biquad lpf for damping. The extras over the lean
    // version are the LFO + fractional read per line and the SVF/biquad
    // per line.
    let src = r#"
H8 = hadamard(8)
process main(in: audio) {
  fbk  = param.lin(0.0, 0.95) 0.85
  damp = param.lin(400Hz, 8kHz) 2.4kHz
  base = param.lin(10ms, 100ms) 32ms
  shim = param.lin(0ms, 12ms) 4ms
  feedback {
    y0 = delay_mod(in + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[0]), damp, 0.7) * fbk,
                         base,        shim, 0.71Hz)
    y1 = delay_mod(in + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[1]), damp, 0.7) * fbk,
                         base * 1.07, shim, 1.13Hz)
    y2 = delay_mod(in + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[2]), damp, 0.7) * fbk,
                         base * 1.16, shim, 1.79Hz)
    y3 = delay_mod(in + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[3]), damp, 0.7) * fbk,
                         base * 1.24, shim, 2.31Hz)
    y4 = delay_mod(in + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[4]), damp, 0.7) * fbk,
                         base * 1.32, shim, 3.17Hz)
    y5 = delay_mod(in + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[5]), damp, 0.7) * fbk,
                         base * 1.43, shim, 4.27Hz)
    y6 = delay_mod(in + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[6]), damp, 0.7) * fbk,
                         base * 1.53, shim, 5.71Hz)
    y7 = delay_mod(in + lpf(sum((y0,y1,y2,y3,y4,y5,y6,y7) * H8[7]), damp, 0.7) * fbk,
                         base * 1.65, shim, 7.13Hz)
  }
  out = y0 + y1 + y2 + y3 + y4 + y5 + y6 + y7
}
live -> main -> out
"#;
    bench_patch(c, "matrix_fdn_spacestation", src);
}

criterion_group!(
    matrix_fdn_benches,
    bench_fdn8_stage,
    bench_matrix_fdn_lean,
    bench_matrix_fdn_spacestation,
);
criterion_main!(matrix_fdn_benches);
