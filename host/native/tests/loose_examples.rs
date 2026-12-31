//! Example smoke test: every `.fugue` under `examples/` must (a) compile to a
//! `Module`, (b) render, and (c) produce finite, non-silent audio.
//!
//! It goes through `render_fugue_file`, the path `fugue-play --render`
//! uses, so arrangements get their transport and pattern routes. Files land
//! here by existing, with no per-file wiring.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use fugue_eval::Engine;
use fugue_eval::arrangement::build_arrangement_from_module;
use fugue_host::play::{load_module, render_fugue_file};
use fugue_module::module::{RouteSource, RouteTarget, ScheduleNode};

const SR: u32 = 48_000;
/// One full cycle at 120 bpm, the tempo most pattern examples run at.
const RENDER_SECS: f64 = 2.0;

/// Absolute non-silence floor on Σ|y| across the render. A patch that is
/// accidentally silent (an unstruck voice, a route that never landed) sums
/// to exactly 0; every example sums to more than 500 (measured by this test,
/// 2 s at 48 kHz). A fixed constant, so it cannot drift between machines.
const SILENCE_FLOOR: f64 = 0.5;
fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

/// Every `.fugue` under `examples/`, recursively. Keyed repo-relative for
/// readable failures.
fn collect_loose_examples() -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().and_then(|s| s.to_str()) == Some("fugue") {
                out.push(path);
            }
        }
    }
    let base = examples_dir();
    let mut paths = Vec::new();
    walk(&base, &mut paths);

    let mut out: Vec<(String, PathBuf)> = paths
        .into_iter()
        .map(|p| {
            let rel = p.strip_prefix(&base).unwrap_or(&p).to_string_lossy().to_string();
            (rel, p)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Render one example through the blessed offline path.
fn render_offline(path: &Path) -> Result<Vec<f32>, String> {
    let tmp = tempfile::Builder::new()
        .suffix(".wav")
        .tempfile()
        .map_err(|e| format!("tempfile: {e}"))?;
    render_fugue_file(path, Duration::from_secs_f64(RENDER_SECS), tmp.path(), None, &[])
        .map_err(|e| format!("render: {e}"))?;

    let mut reader = hound::WavReader::open(tmp.path()).map_err(|e| format!("wav open: {e}"))?;
    reader
        .samples::<f32>()
        .collect::<Result<_, _>>()
        .map_err(|e| format!("wav read: {e}"))
}

/// Render a patch that takes the live input (`live -> …`) the way the worklet
/// drives it: 128-frame blocks of a fixed probe (220 Hz under a 3 Hz
/// syllable-rate AM, 0.5 peak) through `step_block_live`. `None` for a patch
/// that does not.
#[allow(clippy::disallowed_methods, reason = "a test stimulus, not the audio path")]
fn render_live(path: &Path) -> Result<Option<Vec<f32>>, String> {
    const BLOCK: usize = 128;
    let module = load_module(path).map_err(|e| format!("compile: {e}"))?;
    let mut engine =
        build_arrangement_from_module(&module, SR as f32).map_err(|e| format!("build: {e}"))?;
    if !engine.manifest().live {
        return Ok(None);
    }

    let blocks = (RENDER_SECS * SR as f64) as usize / BLOCK;
    let mut live = [0.0_f32; BLOCK];
    let mut out = vec![0.0_f32; BLOCK * engine.output_arity().max(1)];
    let mut samples = Vec::with_capacity(blocks * out.len());
    for b in 0..blocks {
        for (f, s) in live.iter_mut().enumerate() {
            let t = (b * BLOCK + f) as f32 / SR as f32;
            let am = 0.5 + 0.5 * (std::f32::consts::TAU * 3.0 * t).sin();
            *s = 0.5 * (std::f32::consts::TAU * 220.0 * t).sin() * am;
        }
        engine.step_block_live(&live, &mut out);
        samples.extend_from_slice(&out);
    }
    Ok(Some(samples))
}

/// Render one example and return Σ|y| over the render, or a short reason it
/// never got that far.
fn render_energy(path: &Path) -> Result<f64, String> {
    let samples = match render_live(path)? {
        Some(samples) => samples,
        None => render_offline(path)?,
    };
    if let Some(bad) = samples.iter().find(|y| !y.is_finite()) {
        return Err(format!("produced {bad}"));
    }
    Ok(samples.iter().map(|y| y.abs() as f64).sum())
}

/// Render the whole set across the available cores, returning one line per
/// failure. Rendering them one after another is slow in a debug build, so
/// hand the files out to a pool. The queue is a
/// `Mutex<VecDeque>` rather than a shared counter because per-file cost spans
/// two orders of magnitude (a one-pole filter vs a six-voice poly pad plus
/// reverb): deal work on demand instead of pre-chunking it.
fn render_all(examples: &[(String, PathBuf)]) -> Vec<String> {
    let queue: Mutex<VecDeque<&(String, PathBuf)>> = Mutex::new(examples.iter().collect());
    let failures: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(examples.len().max(1));

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                // Guard drops at the end of the statement — the render below
                // must not hold the queue.
                let Some((rel, path)) = queue.lock().expect("queue lock").pop_front() else {
                    break;
                };
                let failure = match render_energy(path) {
                    Err(reason) => Some(format!("{rel}: {reason}")),
                    Ok(energy) if energy < SILENCE_FLOOR => {
                        Some(format!("{rel}: near-silence (Σ|y| = {energy:.4})"))
                    }
                    Ok(_) => None,
                };
                if let Some(failure) = failure {
                    failures.lock().expect("failures lock").push(failure);
                }
            });
        }
    });

    let mut out = failures.into_inner().expect("failures lock");
    out.sort();
    out
}

#[test]
fn every_loose_example_renders_and_makes_sound() {
    let examples = collect_loose_examples();
    assert!(
        !examples.is_empty(),
        "no examples found under {}",
        examples_dir().display(),
    );

    let failures = render_all(&examples);
    if !failures.is_empty() {
        panic!(
            "{} of {} loose examples failed:\n  {}",
            failures.len(),
            examples.len(),
            failures.join("\n  "),
        );
    }
}

/// A knob leaves out what a signal gives it outside its range and stays where it was
/// (docs/SPEC.md §6), so a wave that goes past the end of one is not the shape in the
/// file. Each signal on a knob is stepped for 100 s, 8,000 times a second: the slowest wave
/// here, of 0.01 Hz, goes round once.
#[test]
fn no_signal_leaves_the_range_of_its_knob() {
    let (mut wrong, mut seen) = (Vec::new(), 0);
    for (rel, path) in &collect_loose_examples() {
        let module = load_module(path).unwrap_or_else(|e| panic!("{rel}: {e}"));
        let Some(schedule) = &module.schedule else { continue };
        for binding in &schedule.bindings {
            let ScheduleNode::Route { source: RouteSource::Signal { signal }, target: RouteTarget::Param { param, .. } } = &binding.node
            else {
                continue;
            };
            let Some((lo, hi)) = module.signal.params.params.iter().find(|p| p.name == *param).and_then(|p| p.range) else { continue };
            let patch = &schedule.signals.iter().find(|s| s.id == signal.0).expect("a route's signal").patch;
            let mut values = vec![0.0_f32; 800_000];
            Engine::build(patch, 8_000.0).expect("builds").step_block(&[], &mut values, 800_000);
            let (least, most) = values.iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            if least < lo as f32 || most > hi as f32 {
                wrong.push(format!("{rel}: `{param}` runs from {lo} to {hi}, and is sent {least} to {most}"));
            }
            seen += 1;
        }
    }
    assert!(seen > 20, "{seen} signals found");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
