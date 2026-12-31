//! What a live edit costs, natively: `cargo run --release -p fugue-host
//! --example swap_cost [rounds] [file.fugue…]`. `tests/sessions/swap_cost.mjs`
//! is the same for the browser's engine; both print microseconds, as median and
//! most of the rounds, against a block of 128 frames: 2,667 µs.
//!
//! Three edits of each patch: `same` changes a comment, so every node's state is
//! moved and the new engine cuts in; `add` puts a process beside the others,
//! which the page crossfades, with both engines in one block; `grow` makes the
//! buffers of `tests/sessions/worst-swap.fugue` longer, the one case where
//! samples are copied. Only `apply` and the blocks are on the audio thread.

use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

use fugue_eval::arrangement::{ArrangementEngine, Host, build_arrangement};

const BLOCK: usize = 128;
const WORST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/sessions/worst-swap.fugue");

fn build(src: &str) -> ArrangementEngine {
    let module = fugue_compiler::compile_to_module(src).unwrap_or_else(|d| panic!("{}", fugue_compiler::render_diagnostics(src, &d)));
    build_arrangement(&module, Host { block: BLOCK, ..Host::default() }).unwrap_or_else(|e| panic!("{e}"))
}

fn timed<T>(into: &mut Vec<f64>, f: impl FnOnce() -> T) -> T {
    let from = Instant::now();
    let out = black_box(f());
    into.push(from.elapsed().as_secs_f64() * 1e6);
    out
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let rounds = args.next_if(|a| a.parse::<usize>().is_ok()).map_or(100, |a| a.parse().unwrap());
    let mut files: Vec<PathBuf> = args.map(PathBuf::from).collect();
    if files.is_empty() {
        files.push(WORST.into());
    }
    println!("{:<34} {:>5} {:>13} {:>13} {:>13} {:>13} {:>13} {:>13}", "median/most, µs", "edit", "build", "plan", "apply", "a block", "first after", "next nine");
    for file in &files {
        let src = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let mut edits = vec![("same", format!("// an edit\n{src}")), ("add", format!("{src}\nprocess swap_probe {{ out = sine(220Hz) * 0.001 }}\nswap_probe -> out\n"))];
        let longer = src.replace("0.6s)", "1.3s)").replace("21s)", "43s)");
        if file.ends_with("worst-swap.fugue") {
            edits.push(("grow", longer));
        }
        for (edit, to) in edits {
            let mut t: [Vec<f64>; 6] = Default::default();
            let [built, plan, apply, block, first, next] = &mut t;
            for round in 0..rounds {
                let mut old = build(&src);
                let mut out = vec![0.0_f32; BLOCK * old.output_arity().max(2)];
                for n in 0..200 {
                    let len = BLOCK * old.output_arity();
                    if n < 100 { old.step_block(&mut out[..len]) } else { timed(block, || old.step_block(&mut out[..len])) }
                }
                let mut new = timed(built, || build(&to));
                new.restore_transport(old.transport_snapshot());
                let migration = timed(plan, || new.plan_migration(&old));
                assert_eq!(migration.structural, edit != "add", "{}, {edit}, round {round}", file.display());
                let len = BLOCK * new.output_arity();
                old.step_block(&mut out[..BLOCK * old.output_arity()]);
                timed(apply, || new.apply_migration(&mut old, &migration));
                timed(first, || new.step_block(&mut out[..len]));
                for _ in 0..9 {
                    timed(next, || new.step_block(&mut out[..len]));
                }
            }
            let cells: Vec<String> = t.iter_mut().map(|t| {
                t.sort_by(f64::total_cmp);
                format!("{:>13}", format!("{:.1}/{:.0}", t[t.len() / 2], t[t.len() - 1]))
            }).collect();
            println!("{:<34} {edit:>5} {}", file.file_stem().unwrap().to_string_lossy(), cells.join(" "));
        }
    }
}
