//! A `feedback` loop with a delay of a run or more on every way round goes a whole
//! run at a time ([`super::order`]). Judged too long, a delay would read sound that is
//! not there yet, with no crash and no error. So all of these render a patch twice, as
//! the engine plays it and with every loop taken a sample at a time
//! ([`one_at_a_time`]), and ask for the same bits.
//!
//! In a debug build the engine also checks each read of a delay as it plays
//! (`debug_assert!` in `compute_node`): nothing is read that is not written yet.

use core::cell::Cell;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::*;
use arrangement::{ArrangementEngine, build_arrangement_from_module};

std::thread_local!(static LONG: Cell<usize> = const { Cell::new(RUN) });

/// How long a delay has to be to be read before it is written.
pub(super) fn long() -> usize {
    LONG.get()
}

/// Build in `f` as if no delay were long.
fn one_at_a_time<T>(f: impl FnOnce() -> T) -> T {
    LONG.set(usize::MAX);
    let made = f();
    LONG.set(RUN);
    made
}

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 8) as usize % n
    }
    fn signal(&mut self) -> f32 {
        self.next() as i32 as f32 / i32::MAX as f32
    }
}

fn noise(n: usize) -> Vec<f32> {
    let mut rng = Rng(0x9E37_79B9);
    (0..n).map(|_| rng.signal() * 0.5).collect()
}

/// The first sample at which two renders differ, NaN and the sign of zero included.
fn differ(a: &[f32], b: &[f32]) -> Option<usize> {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).position(|(a, b)| a.to_bits() != b.to_bits())
}

fn arrangement(src: &str, sr: f32) -> ArrangementEngine {
    let module = fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("{src}\n{e:?}"));
    build_arrangement_from_module(&module, sr).unwrap_or_else(|e| panic!("{src}\n{e}"))
}

/// How many parts of `p` go one sample at a time; loops that follow each other are one.
fn slow(src: &str) -> usize {
    let patch = fugue_compiler::compile(src).unwrap_or_else(|e| panic!("{src}\n{e:?}")).ir;
    let engine = Engine::build(&patch, 48_000.0).unwrap();
    engine.parts.iter().filter(|(_, mems)| !mems.is_empty()).count()
}

/// Render with every knob at its start for a third of the time, then at the bottom
/// of its range, then at the top; blocks of all sizes.
fn play(engine: &mut ArrangementEngine, frames: usize) -> Vec<f32> {
    let wide = engine.output_arity();
    let ranges: Vec<(String, f32, f32)> =
        engine.param_specs().iter().filter_map(|s| s.range.map(|(lo, hi)| (s.name.clone(), lo as f32, hi as f32))).collect();
    let live = noise(frames);
    let mut out = vec![0.0; frames * wide];
    let (mut at, sizes) = (0, [128, 1, 31, 48, 33, 512, 7, 32]);
    for k in 0.. {
        let n = sizes[k % sizes.len()].min(frames - at);
        if n == 0 {
            return out;
        }
        for (third, pick) in [(1, 0), (2, 1)] {
            if (at..at + n).contains(&(third * frames / 3)) {
                for (name, lo, hi) in &ranges {
                    let _ = engine.set_param(name, if pick == 0 { *lo } else { *hi });
                }
            }
        }
        engine.step_block_live(&live[at..at + n], &mut out[at * wide..(at + n) * wide]);
        at += n;
    }
    out
}

/// Both renders of `src`, which must be the same. Whether there is something to hear is
/// for the caller to check ([`heard`]).
fn agree(what: &str, src: &str, frames: usize) -> Vec<f32> {
    let got = play(&mut arrangement(src, 48_000.0), frames);
    let want = one_at_a_time(|| play(&mut arrangement(src, 48_000.0), frames));
    if let Some(at) = differ(&got, &want) {
        panic!("{what}: sample {at} is {} and one at a time {}\n{src}", got[at], want[at]);
    }
    got
}

fn heard(out: &[f32]) -> bool {
    out.iter().any(|x| x.abs() > 1e-4)
}

/// `rhs` for `y` in a loop, in a patch that can be played live.
fn looped(rhs: &str) -> String {
    format!("process p(in: audio) {{\n    feedback y = {rhs}\n    out = y\n}}\nlive -> p -> out\n")
}

/// Every example, library item and test fixture.
#[test]
fn every_patch_renders_as_it_does_one_sample_at_a_time() {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|x| x == "fugue") {
                out.push(path);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["examples", "crates/fugue-compiler/library", "crates/fugue-eval/tests/fixtures"] {
        walk(&root.join(dir), &mut files);
    }
    assert!(files.len() > 60, "{} patches", files.len());
    files.sort();
    let blocked: usize = std::thread::scope(|s| {
        let jobs: Vec<_> = (0..4).map(|k| s.spawn({ let files = &files; move || {
            let mut blocked = 0;
            for path in files.iter().skip(k).step_by(4) {
                let src = std::fs::read_to_string(path).unwrap();
                let sounds = |frames| heard(&agree(&path.display().to_string(), &src, frames));
                // A beat's one hit can fall in the third where `play` has its level at the bottom.
                assert!(sounds(48_000) || sounds(96_000), "{} is silent", path.display());
                let module = fugue_compiler::compile_to_module(&src).unwrap();
                let slow = || footprint::work(&module).unwrap().iter().flat_map(|w| &w.steps).filter(|s| s.on_loop).count();
                blocked += usize::from(slow() < one_at_a_time(slow));
            }
            blocked
        }})).collect();
        jobs.into_iter().map(|j| j.join().unwrap()).sum()
    });
    // Or both renders are the same one.
    assert!(blocked > 10, "{blocked} patches have a loop that goes a run at a time");
}

/// A loop goes a run at a time if its delay is that long, and not for a sample less: a
/// whole delay, one of a constant time, one that moves and one a knob can bring there.
#[test]
fn a_loop_goes_a_run_at_a_time_if_its_delay_is_that_long() {
    for n in [1, 2, 3, 16, 30, 31, 32, 33, 34, 64] {
        let src = looped(&format!("in + @{n}(y) * 0.7"));
        assert_eq!(slow(&src), usize::from(n < RUN), "@{n}");
        assert!(heard(&agree(&format!("@{n}"), &src, 3000)));
        for part in [-0.5, -0.001, 0.0, 0.001, 0.25, 0.499, 0.501, 0.75] {
            let d = f64::from(n as u32) + part;
            // A `delay` reads three taps, the first of them half a sample to a sample and a half short of its time.
            let short = |d: f64| usize::from((d - 0.5).floor() < RUN as f64);
            let time = format!("{d} / 48000 * 1s");
            // The knob's range has to be written as one number.
            let low = format!("{:.9}s", d / 48_000.0);
            for (how, t) in [
                ("constant", time.clone()),
                ("lfo", format!("{time} + 1ms + sine(130Hz) * 1ms")),
                ("knob", format!("param.lin({low}, 5ms) 2ms |> smooth(1ms)")),
            ] {
                let src = format!("process p(in: audio) {{\n    t = {t}\n    feedback y = in + delay(y, t) * 0.7\n    out = y\n}}\nlive -> p -> out\n");
                // Within a hair of the boundary it may be taken for shorter.
                assert!((short(d + 0.0005)..=short(d - 0.0005)).contains(&slow(&src)), "{how} {d}");
                assert!(heard(&agree(&format!("{how} {d}"), &src, 6000)));
            }
        }
    }
}

const BANK: &str = "H = hadamard(4)\nM = [[1, 1, 1, 1]]\n";

/// Loops of every shape the language can write, and how many parts of each go one sample at a time.
#[test]
fn every_shape_of_loop_renders_the_same() {
    let tank = "delay(in + lpf(y |> mix(H), 3kHz, 0.5) * 0.8, [3ms, 5ms, 7ms, 11ms])";
    for (what, body, singles) in [
        ("a second way round, with no delay", "feedback y = in + delay(y, 10ms) * 0.5 + y * 0.2\n out = y", 1),
        ("a second way round, shorter", "feedback y = in + delay(y, 10ms) * 0.5 + @7(y) * 0.2\n out = y", 1),
        ("two delays one after the other", "feedback y = in + @9(tanh(@20(y), 1.5)) * 0.6\n out = y", 1),
        ("two names", "feedback {\n a = @12(in + b * 0.5)\n b = @40(a - b * 0.3)\n }\n out = a + b", 0),
        ("two names, one with no delay", "feedback {\n a = in + b * 0.5\n b = @40(a - b * 0.3)\n }\n out = a + b", 0),
        ("two names, and a short way", "feedback {\n a = @12(in + b * 0.5)\n b = a * 0.9 - @5(b) * 0.3\n }\n out = a + b", 1),
        ("two loops of two lengths", "feedback a = in + @6(a) * 0.5\n feedback b = a + @11(b) * 0.5\n out = b", 1),
        ("a one-pole inside a long loop", "feedback {\n y = in + @50(l) * 0.8\n l = l + (y - l) * 0.2\n }\n out = y", 1),
        ("a one-pole inside a short loop", "feedback {\n y = in + @9(l) * 0.8\n l = l + (y - l) * 0.2\n }\n out = y", 1),
        ("a bank", "feedback {\n y = delay(in + lpf(y |> mix(H), 3kHz, 0.5) * 0.8, [3ms, 5ms, 7ms, 11ms])\n }\n out = y |> mix(M)", 0),
        ("a bank with one short lane", "feedback {\n y = delay(in + (y |> mix(H)) * 0.8, [3ms, 0.25ms, 7ms, 11ms])\n }\n out = y |> mix(M)", 1),
        ("a delay whose time is on the loop", "feedback y = in + delay(y, 2ms + clamp(y, -1, 1) * 1ms) * 0.5\n out = y", 1),
        ("a delay whose time is another's", "feedback {\n y = in + delay(z, 2ms) * 0.5\n z = in + delay(y, 1ms + @1(sine(3Hz)) * 0.1ms) * 0.5\n }\n out = y", 0),
        ("a time that grows with the bar", "feedback y = in + delay(y, bar / 100) * 0.5\n out = y", 0),
        // Long at this tempo, and none at all on the way here from a slow one.
        ("a time that shrinks as the bar grows", "feedback y = in + delay(y, 5ms - bar / 1000) * 0.5\n out = y", 1),
        ("a time that could be a NaN", "feedback y = in + delay(y, clamp(in * 1s, 1ms, 5ms)) * 0.5\n out = y", 1),
        ("a time nothing bounds", "feedback y = in + delay(y, 1ms + in * 1ms) * 0.5\n out = y", 1),
        ("a delay with its own way back", "feedback y = in + delay_fb(@40(y), 1ms, 0.5) * 0.3\n out = y", 0),
        ("only stages that are not cut", "feedback y = in + delay_fb(y, 10ms, 0.5) * 0.3\n out = y", 1),
        ("a tape", "feedback y = in + tape(y, 1, 10ms, 0ms, 1, 0) * 0.3\n out = y", 1),
        ("a flanger, a phaser and a reverb", "feedback y = in + (@64(y) |> flanger(0.5Hz, 0.5, 0.4) |> phaser(0.5Hz, 0.5, 2) |> fdn8(0.2, 4kHz, 0.5)) * 0.2\n out = y", 0),
        ("no loop at all", "a = @40(in) + delay(in, 3ms)\n out = a", 0),
        ("a last sample on no loop", "feedback {\n a = in * 0.5\n b = @33(a + b * 0.25)\n }\n out = a + b", 0),
    ] {
        let process = format!("{BANK}process p(in: audio) {{\n {body}\n}}\nlive -> p -> out\n");
        assert_eq!(slow(&process), singles, "{what}");
        assert!(heard(&agree(what, &process, 6000)), "{what} is silent");
    }
    // In a pool, where each voice has a loop of its own.
    let pool = format!("{BANK}process v(note, gate) voices 3 {{\n in = saw(note) * ar(1ms, 40ms, gate)\n feedback {{\n y = {tank}\n }}\n out = y |> mix(M)\n}}\n\"c3 e3 g3 b3 c4\" |> fast(4) -> v\nv -> out\n");
    assert!(heard(&agree("a pool", &pool, 48_000)));
}

/// A time that comes to whole samples is `@N` to the bit, at both ends of what a delay
/// holds; one a hundredth of a sample off is not, and sounds as it did.
#[test]
fn a_delay_by_whole_samples_is_a_plain_one() {
    for (time, n) in [("0.25ms", 12), ("2ms", 96), ("17ms", 816), ("128ms", 6144), ("158ms", 7584), ("1s", 48_000)] {
        let render = |delayed: &str| {
            let mut engine = arrangement(&looped(&format!("in + {delayed} * 0.7")), 48_000.0);
            let live = noise(3 * n + 6000);
            let mut out = vec![0.0; live.len() * engine.output_arity()];
            engine.step_block_live(&live, &mut out);
            out
        };
        let (written, plain) = (render(&format!("delay(y, {time})")), render(&format!("@{n}(y)")));
        assert_eq!(differ(&written, &plain), None, "{time}");
        assert_eq!(slow(&looped(&format!("in + delay(y, {time}) * 0.7"))), usize::from(n < RUN));
        // A quotient is worked out by the engine, so its delay is read between samples: off by
        // the last bit of `n` in `f32` at most, which mixes in that much of the next sample.
        let last_bit = 4.0 * n as f64 * f64::from(f32::EPSILON);
        let between = render(&format!("delay(y, {n} / 48000 * 1s)"));
        let (mut sound, mut off) = (0.0, 0.0);
        for (a, b) in plain.iter().zip(&between) {
            sound += f64::from(a * a);
            off += f64::from((a - b) * (a - b));
        }
        assert!(off <= sound * last_bit * last_bit, "{time}: 1 part in {:.0} of the power", sound / off);
        let near = render(&format!("delay(y, {:.9}s)", (n as f64 + 0.01) / 48_000.0));
        assert!(differ(&near, &plain).is_some(), "{n} samples and a hundredth");
    }
}

/// Small graphs at random: up to three names that hear each other through
/// delays, filters and arithmetic, at times around a run's length and with
/// knobs and oscillators on them.
#[test]
fn loops_at_random_render_the_same() {
    fn expr(rng: &mut Rng, names: &[&str], deep: usize) -> String {
        let name = |rng: &mut Rng| names[rng.below(names.len())].to_string();
        if deep == 0 {
            return if rng.below(3) == 0 { "in".into() } else { name(rng) };
        }
        let a = expr(rng, names, deep - 1);
        match rng.below(8) {
            0 => format!("@{}({a})", 1 + rng.below(64)),
            1 | 2 => format!("delay({a}, {} / 48000 * 1s)", 0.25 * (1 + rng.below(320)) as f64),
            3 => format!("delay({a}, k * {})", [0.5, 1.0, 2.0][rng.below(3)]),
            4 => format!("delay({a}, {}ms + sine({}Hz) * 0.2ms)", 0.2 + 0.1 * rng.below(9) as f64, 1 + rng.below(400)),
            5 => format!("lpf({a}, 2kHz, 0.7)"),
            6 => format!("({a} - {})", expr(rng, names, deep - 1)),
            _ => format!("({a} + {}) * 0.5", expr(rng, names, deep - 1)),
        }
    }
    let mut rng = Rng(12_648_430);
    let mut kinds = [0; 2];
    for _ in 0..600 {
        let names = &["a", "b", "c"][..1 + rng.below(3)];
        let mut body = String::from("    k = param.lin(0.1ms, 2ms) 1ms |> smooth(3ms)\n    feedback {\n");
        for name in names {
            let deep = 1 + rng.below(3);
            writeln!(body, "        {name} = in * 0.3 + tanh({}, 1) * 0.6", expr(&mut rng, names, deep)).unwrap();
        }
        let process = format!("process p(in: audio) {{\n{body}    }}\n    out = {}\n}}\nlive -> p -> out\n", names.join(" + "));
        let singles = slow(&process);
        kinds[0] += usize::from(singles > 0);
        kinds[1] += usize::from(singles < one_at_a_time(|| slow(&process)));
        assert!(heard(&agree("at random", &process, 2400)), "silent:\n{process}");
    }
    // Both kinds of loop came up, or half of this shows nothing.
    assert!(kinds.iter().all(|&n| n > 100), "{kinds:?}");
}

/// Edit `srcs` in one after the other, `frames` of each, and carry the sound over.
#[cfg(feature = "hot-swap")]
fn edited(srcs: &[&str], frames: usize) -> Vec<f32> {
    let live = noise(frames);
    let mut out = Vec::new();
    let mut now: Option<ArrangementEngine> = None;
    for (k, src) in srcs.iter().enumerate() {
        let mut next = arrangement(src, 48_000.0);
        if let Some(mut old) = now.take() {
            next.restore_transport(old.transport_snapshot());
            let plan = next.plan_migration(&old);
            next.apply_migration(&mut old, &plan);
        }
        // Sound goes in at first only, so that all that is heard later was carried.
        let silence = vec![0.0; frames];
        for x in if k == 0 { &live } else { &silence }.chunks(100) {
            let mut y = vec![0.0; x.len() * next.output_arity()];
            next.step_block_live(x, &mut y);
            out.extend(y);
        }
        now = Some(next);
    }
    out
}

#[cfg(feature = "hot-swap")]
#[test]
fn an_edit_between_runs_and_single_samples_keeps_the_sound() {
    let with = |rhs: &str| looped(&format!("in + {rhs} * 0.999"));
    // Whole runs, one sample at a time for a time that could be a NaN, and so on by turns.
    let srcs = [
        with("delay(y, 10ms)"),
        with("delay(y, 10ms + clamp(in, 0, 0) * 1ms)"),
        with("delay(y, 0.3ms)"),
        with("delay(y, 10.4ms)"),
        with("delay(y, 0.02ms)"),
        with("delay(y, 12ms)"),
    ];
    let singles: Vec<_> = srcs.iter().map(|s| slow(s)).collect();
    assert_eq!(singles, [0, 1, 1, 0, 1, 0]);
    let srcs: Vec<&str> = srcs.iter().map(String::as_str).collect();
    let got = edited(&srcs, 1500);
    assert_eq!(differ(&got, &one_at_a_time(|| edited(&srcs, 1500))), None);
    for (k, part) in got.chunks(1500).enumerate() {
        assert!(heard(part), "silent after edit {k}");
    }
}

/// What an edit carries over can lie where the new patch cannot reach: a knob a
/// pattern turns, gliding from the old one's place, and a bar from a faster tempo.
#[cfg(feature = "hot-swap")]
#[test]
fn what_an_edit_carries_over_is_never_shorter_than_the_loop_allows() {
    let knob = |low: &str| format!("process p(in: audio) {{\n t = param.lin({low}, 5ms) 4ms |> smooth(5ms)\n feedback y = in + delay(y, t) * 0.9\n out = y\n}}\n\"0.004\" -> p.t\nlive -> p -> out\n");
    let bar = |tempo: usize| format!("tempo = {tempo}bpm\nprocess p(in: audio) {{\n feedback y = in + delay(y, bar / 400) * 0.9\n out = y\n}}\nlive -> p -> out\n");
    for srcs in [[knob("0.1ms").replace("\"0.004\"", "\"0.0001\""), knob("2ms")], [bar(1000), bar(60)]] {
        let srcs = [&*srcs[0], &*srcs[1]];
        let got = edited(&srcs, 2000);
        assert_eq!(differ(&got, &one_at_a_time(|| edited(&srcs, 2000))), None, "{}", srcs[1]);
    }
}

/// A sum in `f32` is not the one in `f64`: a time meant to stop where a tap changes
/// can stop short of it.
#[test]
fn a_time_that_rounds_short_of_its_bound_is_allowed_for() {
    let mut short = 0;
    // The nearest tap of 32.5 samples is 32 back, which is a run.
    for far in [3, 40, 90] {
        let low = 32.5 / 48_000.0;
        let src = format!("process p(in: audio) {{\n k = param.lin({low:.12}s, 5ms) {low:.12}s\n t = (k + {far}s) - {far}s\n feedback y = in + delay(y, t) * 0.9\n out = (y, t / 1s)\n}}\nlive -> p -> out\n");
        let got = agree(&format!("{far} s and back"), &src, 6000);
        assert!(heard(&got.iter().step_by(2).copied().collect::<Vec<_>>()), "{far} s and back is silent");
        short += usize::from(got.chunks(2).any(|y| y[1] * 48_000.0 < 32.499));
    }
    assert!(short > 0, "none falls short, so this shows nothing");
}
