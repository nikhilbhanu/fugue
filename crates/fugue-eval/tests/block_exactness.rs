//! **K-BlockExactness.** The host's buffer size must never be observable in the
//! output. A voice's audio is a pure function of `(source, sample index)`.
//!
//! This is the strong form of determinism. Two renders at the *same*
//! block size, as K-Golden's hashes are, agree and still do not show a scheduler
//! that samples state at block boundaries. Every scheduler write must land on the
//! sample it belongs to, not at the start of whatever buffer the host happened to
//! hand us.
//!
//! If a control rate is wanted, it must be **named** — a fixed sample divisor
//! (docs/PERFORMANCE.md N3) — never inherited from the host.
//!
//! Two phases per example:
//!
//! 1. **Sample truth.** Ground truth is per-sample stepping (`block = 1`), where
//!    a block-rate write and a sample-rate write coincide by definition. Checked
//!    over the opening 0.25 s (block-1 prologues are the expensive axis).
//! 2. **Wrap coverage.** ≥ 1.25 cycles (capped at 5 s — slower cycles get
//!    partial coverage, noted here, not hidden), cross-checking block sizes
//!    against a 128-frame reference. The set includes **509 (prime)** so cycle
//!    wraps and onsets land at every intra-block offset — a boundary-sampling
//!    bug cannot hide by aligning with a power-of-2 grid. This is what catches
//!    the S&H carry/entry handoff at the cycle boundary and `<a b>` alternation
//!    flips, which phase 1 never reaches.

use fugue_eval::arrangement::{Host, build_arrangement, build_arrangement_from_module};
use std::path::{Path, PathBuf};

/// 0.25 s at 48 kHz: the start of every example.
const SAMPLE_TRUTH_FRAMES: usize = 12_000;
/// Wrap-phase span: 1.25 cycles, floored to phase 1's span, capped at 5 s.
const WRAP_FACTOR: f64 = 1.25;
const WRAP_CAP_FRAMES: usize = 240_000;

/// What a patch does with live input is heard too.
fn render(m: &fugue_module::Module, block: usize, frames: usize) -> Vec<f32> {
    let mut eng = build_arrangement_from_module(m, 48_000.0).expect("build");
    let oa = eng.output_arity().max(1);
    let mut buf = vec![0.0_f32; frames * oa];
    let (mut off, step) = (0, block * oa);
    while off < buf.len() {
        let end = (off + step).min(buf.len());
        let live: Vec<f32> = (off / oa..end / oa).map(|i| (i % 97) as f32 / 97.0 - 0.5).collect();
        eng.step_block_live(&live, &mut buf[off..end]);
        off = end;
    }
    buf
}

/// The first sample at which two renders of the same span differ.
fn differ(a: &[f32], b: &[f32]) -> Option<usize> {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).position(|(x, y)| x.to_bits() != y.to_bits())
}

fn examples() -> Vec<PathBuf> {
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().and_then(|s| s.to_str()) == Some("fugue") {
                out.push(p);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut v = Vec::new();
    walk(&root, &mut v);
    // The fixtures here too: a linked bus compressor, and a crusher made with `floor`.
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"), &mut v);
    v.sort();
    // A floor against walking an empty folder, not a count to keep up.
    assert!(v.len() > 30, "{} examples found", v.len());
    v
}

#[test]
fn every_example_renders_independent_of_block_size() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut bad: Vec<(String, usize)> = Vec::new();
    for path in examples() {
        let src = std::fs::read_to_string(&path).expect("read");
        let name = path.strip_prefix(&root).unwrap_or(&path).display().to_string();
        let m = fugue_compiler::compile_to_module(&src).expect("compile");
        let render = |block, frames| {
            let v = render(&m, block, frames);
            assert!(v.iter().all(|x| x.is_finite()), "{name}: non-finite sample at block {block}");
            v
        };

        // Phase 1: per-sample ground truth over the opening span.
        let truth = render(1, SAMPLE_TRUTH_FRAMES);
        let early = [64, 128, 512].into_iter().find_map(|b| differ(&render(b, SAMPLE_TRUTH_FRAMES), &truth));

        // Phase 2: cross the cycle wrap. Reference block = the worklet quantum.
        let spc = build_arrangement_from_module(&m, 48_000.0)
            .expect("build")
            .samples_per_cycle();
        let span = ((spc * WRAP_FACTOR).ceil() as usize)
            .clamp(SAMPLE_TRUTH_FRAMES, WRAP_CAP_FRAMES);
        let reference = render(128, span);
        assert!(reference.iter().any(|x| x.abs() > 0.01), "{name}: silent");
        let late = || [64, 509, 512].into_iter().find_map(|b| differ(&render(b, span), &reference));

        if let Some(first) = early.or_else(late) {
            bad.push((name, first));
        }
    }
    assert!(
        bad.is_empty(),
        "{} example(s) depend on the host's buffer size:\n{}",
        bad.len(),
        bad.iter()
            .map(|(n, first)| format!("  from sample {first}  {n}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// The showcase songs rendered with a block size that changes on every call —
/// empty blocks, single frames, an odd 127, the 128 quantum, 4096, and 9000
/// (past the block the engine is built for) — must equal the
/// render at a steady 128, sample for sample. Two engines from the same
/// source give the same bytes.
#[test]
fn the_showcase_songs_ignore_a_changing_block_size() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let sizes = [0usize, 1, 127, 128, 4096, 0, 9000, 3, 1, 2048, 513];
    for song in ["songs/undertow", "songs/stillwater", "songs/slipstream", "songs/batteries", "songs/funk-break"] {
        let src = std::fs::read_to_string(root.join(format!("{song}.fugue"))).expect("read");
        let m = fugue_compiler::compile_to_module(&src).expect("compile");
        let frames = 48_000;
        let steady = render(&m, 128, frames);
        assert_eq!(steady, render(&m, 128, frames), "{song}: two engines differ");

        let mut eng = build_arrangement_from_module(&m, 48_000.0).expect("build");
        let oa = eng.output_arity().max(1);
        let mut buf = vec![0.0_f32; frames * oa];
        let (mut off, mut k) = (0, 0);
        while off < buf.len() {
            let end = (off + sizes[k % sizes.len()] * oa).min(buf.len());
            eng.step_block(&mut buf[off..end]);
            off = end;
            k += 1;
        }
        let first = steady.iter().zip(&buf).position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(first, None, "{song}: a changing block size moved sample {first:?}");
        assert!(steady.iter().any(|x| x.abs() > 0.01), "{song}: silent");
    }
}

/// An engine built for a short block plays a longer one, with the same bits: a
/// send, a signal route, a mask on each kind of send and the live input all read
/// buffers of the block it was built for.
#[test]
fn a_block_longer_than_the_one_built_for_plays_the_same() {
    let src = "tempo = 240bpm\n\
        process pluck(note, gate, trig) { cut = param.log(100Hz, 8kHz) 900Hz\n out = saw(note) * ar(1ms, 90ms, gate) |> lpf(cut, 0.7) }\n\
        process room(in: audio) { out = in |> delay_fb(31ms, 0.5) }\n\
        \"c3 e3 g3 b3\" -> pluck\n\
        900Hz + sine(3Hz) * 700Hz -> pluck.cut\n\
        pluck * \"1 0 1 1\" -> out\n\
        pluck * 0.7 * \"0 1 [1 0]\" -> room\nlive * \"[1 0]*3\" -> room\nroom |> pan(0.2) -> out";
    let m = fugue_compiler::compile_to_module(src).expect("compile");
    let frames = 30_000;
    let live: Vec<f32> = (0..frames).map(|i| (i % 97) as f32 / 97.0 - 0.5).collect();
    let render = |built: usize, asked: usize| {
        let mut eng = build_arrangement(&m, Host { block: built, ..Host::default() }).expect("build");
        let mut out = vec![0.0_f32; frames * eng.output_arity()];
        let wide = asked * eng.output_arity();
        for (x, y) in live.chunks(asked).zip(out.chunks_mut(wide)) {
            eng.step_block_live(x, y);
        }
        out.iter().map(|y| y.to_bits()).collect::<Vec<_>>()
    };
    let truth = render(1024, 1);
    assert!(truth.iter().any(|&y| f32::from_bits(y).abs() > 0.05), "silent");
    for (built, asked) in [(0, 128), (1, 100), (48, 48), (48, 49), (48, 9_000), (128, 30_000), (512, 512)] {
        let first = truth.iter().zip(render(built, asked)).position(|(a, b)| *a != b);
        assert_eq!(first, None, "built for {built}, asked for {asked}");
    }
}

/// After a tempo edit `bar` glides, and a delay whose time falls as `bar` rises is short on
/// the way: on a loop it has to be read a sample at a time for that long, whatever the block.
#[cfg(feature = "hot-swap")]
#[test]
fn a_delay_that_shrinks_with_the_bar_is_the_same_in_every_block_after_a_tempo_edit() {
    const FRAMES: usize = 3_000;
    let mut n = 0x9E37_79B9_u32;
    let live: Vec<f32> = (0..2 * FRAMES).map(|_| {
        n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        n as i32 as f32 / i32::MAX as f32 * 0.5
    }).collect();
    let build = |tempo: u32, time: &str| {
        let src = format!("tempo = {tempo}bpm\nprocess p(in: audio) {{\n t = {time}\n feedback y = in + delay(y, t) * 0.7\n out = y\n}}\nlive -> p -> out\n");
        let m = fugue_compiler::compile_to_module(&src).expect("compile");
        build_arrangement_from_module(&m, 48_000.0).expect("build")
    };
    for time in ["2ms - bar / 1000", "3ms - min(bar / 2000, 2.9ms)", "bar / 100"] {
        for (from, to) in [(60, 1000), (20, 60), (20, 120)] {
            let render = |block: usize| {
                let (mut old, mut new) = (build(from, time), build(to, time));
                let wide = old.output_arity();
                let mut out = vec![0.0_f32; 2 * FRAMES * wide];
                let (before, after) = out.split_at_mut(FRAMES * wide);
                for (x, y) in live[..FRAMES].chunks(block).zip(before.chunks_mut(block * wide)) {
                    old.step_block_live(x, y);
                }
                new.restore_transport(old.transport_snapshot());
                let plan = new.plan_migration(&old);
                new.apply_migration(&mut old, &plan);
                for (x, y) in live[FRAMES..].chunks(block).zip(after.chunks_mut(block * wide)) {
                    new.step_block_live(x, y);
                }
                out.iter().map(|y| y.to_bits()).collect::<Vec<_>>()
            };
            let truth = render(1);
            assert!(truth[FRAMES..].iter().any(|&y| f32::from_bits(y).abs() > 0.05), "{time}: silent");
            for block in [7, 32, 33, 128, 480] {
                let first = truth.iter().zip(render(block)).position(|(a, b)| *a != b);
                assert_eq!(first, None, "{time}, {from} to {to} bpm, blocks of {block}");
            }
        }
    }
}

/// At a tempo where a step of the engine's cycle grid is many samples long, a mask that is
/// open passes the sound as it is, and one that shuts does so on one sample whatever the block.
#[test]
fn a_mask_is_exact_at_any_tempo() {
    const FRAMES: usize = 6_000;
    let mut n = 0x9E37_79B9_u32;
    let live: Vec<f32> = (0..FRAMES).map(|_| {
        n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        n as i32 as f32 / i32::MAX as f32 * 0.5
    }).collect();
    let render = |tempo: f64, sends: &str, block: usize| {
        let src = format!("tempo = {tempo}bpm\nprocess thru(in: audio) {{ out = in }}\n{sends}\n");
        let m = fugue_compiler::compile_to_module(&src).expect("compile");
        let mut eng = build_arrangement_from_module(&m, 48_000.0).expect("build");
        let wide = eng.output_arity();
        let mut out = vec![0.0_f32; FRAMES * wide];
        for (x, y) in live.chunks(block).zip(out.chunks_mut(block * wide)) {
            eng.step_block_live(x, y);
        }
        (out.iter().map(|y| y.to_bits()).collect::<Vec<_>>(), wide)
    };
    for tempo in [120.0, 1.0, 0.68, 0.1, 0.001, 0.000001] {
        let (open, _) = render(tempo, "live -> thru\nthru -> out", 128);
        assert!(open.iter().any(|&y| f32::from_bits(y).abs() > 0.1), "silent");
        for sends in ["live * \"1\" -> thru\nthru -> out", "live -> thru\nthru * \"1\" -> out"] {
            for block in [1, 7, 128, 480] {
                let first = open.iter().zip(render(tempo, sends, block).0).position(|(a, b)| *a != b);
                assert_eq!(first, None, "{tempo} bpm, blocks of {block}: {sends}");
            }
        }
    }
    // 2,812.5 samples open, then as many shut; a step of the grid is 6.9.
    let sends = "live -> thru\nthru * (\"[1 0]*256\" |> fast(80)) -> out";
    let ((open, wide), (truth, _)) = (render(0.1, "live -> thru\nthru -> out", 128), render(0.1, sends, 1));
    assert_eq!(truth[..2_700 * wide], open[..2_700 * wide]);
    assert!(truth[2_820 * wide..5_500 * wide].iter().all(|&y| f32::from_bits(y) == 0.0), "it does not shut");
    for block in [7, 128, 480] {
        let first = truth.iter().zip(render(0.1, sends, block).0).position(|(a, b)| *a != b);
        assert_eq!(first, None, "blocks of {block}");
    }
}

/// A block longer than a cycle is cut into passes of one at most, which is what the
/// room for a pattern's steps is counted from: 32 steps a cycle here, 133 in the block.
#[test]
fn a_block_longer_than_a_cycle_keeps_every_step() {
    let src = "tempo = 1000bpm\nprocess pluck(note, gate) voices 2 { out = saw(note) * ar(1ms, 9ms, gate) }\n\"[c3 e3 g3 b3]*8\" -> pluck -> out";
    let m = fugue_compiler::compile_to_module(src).expect("compile");
    let render = |built: usize| {
        let mut eng = build_arrangement(&m, Host { block: built, ..Host::default() }).expect("build");
        let mut out = vec![0.0_f32; 96_000 * eng.output_arity()];
        out.chunks_mut(48_000).for_each(|out| eng.step_block(out));
        out.iter().map(|y| y.to_bits()).collect::<Vec<_>>()
    };
    let truth = render(128);
    // The end of the first block sounds, so a step dropped there shows.
    assert!(truth[46_000..48_000].iter().any(|&y| f32::from_bits(y).abs() > 0.05), "silent");
    let first = truth.iter().zip(render(48_000)).position(|(a, b)| *a != b);
    assert_eq!(first, None);
}
