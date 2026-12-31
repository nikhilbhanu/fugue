//! `fugue_eval::footprint` against the bytes the engine in fact asks for, at
//! the peak of its build, on every example and library item and on shapes that no
//! piece has.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::{Path, PathBuf};

use fugue_eval::BuildError;
use fugue_eval::arrangement::{Host, build_arrangement};
use fugue_eval::footprint::{Sizes, footprint};
use fugue_module::{Module, Op};

thread_local! {
    /// What this thread holds, and the most it has held.
    static HELD: Cell<(isize, isize)> = const { Cell::new((0, 0)) };
}

struct Counting;

fn count(bytes: isize) {
    let _ = HELD.try_with(|h| {
        let (live, peak) = h.get();
        h.set((live + bytes, peak.max(live + bytes)));
    });
}

// SAFETY: every call goes to `System` as it came; the count is beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The most `f` held over what was held before it.
fn peak<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = HELD.get().0;
    HELD.set((before, before));
    let out = f();
    (out, (HELD.get().1 - before) as usize)
}

fn patches() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    let mut dirs = vec![root.join("examples"), root.join("crates/fugue-compiler/library")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            if entry.is_dir() {
                dirs.push(entry);
            } else if entry.extension().is_some_and(|e| e == "fugue") {
                found.push(entry);
            }
        }
    }
    found.sort();
    found
}

fn needs(m: &Module, host: Host) -> usize {
    footprint(m, host, &Sizes::HERE).unwrap().iter().map(|c| c.bytes).sum()
}

/// Patches with many of one thing: where the count of one is a little out, these are a lot.
fn shapes() -> Vec<(String, String)> {
    let mut all = Vec::new();
    for n in [1, 3, 8, 32] {
        let each = |one: &dyn Fn(usize) -> String| (0..n).map(one).collect::<String>();
        let pool = |body: &str| format!("process v(note, gate, trig) voices {n} {{\n{body}\n}}\n\"c4 e4\" -> v\nv -> out");
        let quote = |notes: &str, then: &str| format!("process v(note, gate) {{ out = saw(note) * gate }}\n\"{}\" {then} -> v\nv -> out", notes.repeat(n));
        let shapes = [
            ("voices", pool("out = saw(note) * gate")),
            ("voices with knobs", pool("cut = param.log(100Hz, 5kHz) 1kHz |> smooth(10ms)\nout = (saw(note) |> lpf(cut, 0.7)) * adsr(5ms, 90ms, 0.4, 200ms, gate, trig)")),
            ("voices with loops", pool("feedback a = a * 0.5 + saw(note)\nfeedback b = b * 0.3 + a\nout = b * gate")),
            ("voices with a table", format!("wave = par(i, 4096, sin(6.2831853 * i / 4096))\n{}", pool("out = (wave[phasor(note) * 4096] + wave[phasor(note * 2) * 4096]) * gate"))),
            ("processes", each(&|i| format!("process v{i}(note, gate) {{ out = saw(note) * gate }}\n\"c4 e4\" -> v{i}\nv{i} -> out\n"))),
            ("driven knobs", each(&|i| format!("process v{i} {{ j = param.lin(0, 1) 0\n k = param.lin(0, 1) 0\n out = saw(50Hz) * j * k }}\n\"0 1\" -> v{i}.j\nsine(1Hz) * 0.5 + 0.5 -> v{i}.k\nv{i} -> out\n"))),
            ("masks into a bus", format!("process b(in: (audio, audio)) {{ out = in }}\nb -> out\n{}", each(&|i| format!("process v{i} {{ out = saw(50Hz) }}\nv{i} * \"<1 0 1>\" |> pan(0.2) -> b\n")))),
            ("steps", quote("c4 [e4 g4] <a4 b4>*2 ~ _ [c4,e4]? ", "|> every(4, rev)")),
            ("slots", quote("c4 ", &format!("|> chunk({n}, rev) |> swing(4)"))),
            ("chords", quote("<Am9 Dm7> ", "|> n(\"0 2 4\")")),
        ];
        all.extend(shapes.map(|(what, source)| (format!("{n} {what}"), source)));
    }
    all
}

#[test]
fn the_count_is_what_the_build_takes() {
    let mut wrong = Vec::new();
    let mut checked = 0;
    let pieces = patches().into_iter().map(|p| (p.display().to_string(), std::fs::read_to_string(&p).unwrap()));
    for (name, source) in pieces.chain(shapes()) {
        let m = fugue_compiler::compile_to_module(&source).unwrap();
        for block in [32, 128, 4096] {
            // Without the question whether there is room, which takes more to be safe.
            let host = Host { block, room: |_| true, ..Host::default() };
            let counted = needs(&m, host) as f64;
            let (engine, taken) = peak(|| build_arrangement(&m, host).unwrap());
            drop(engine);
            let taken = taken as f64;
            // Never under, and at most 10% or 12 KB over.
            if counted < taken || counted > (taken * 1.1).max(taken + 12e3) {
                wrong.push(format!("{name} at {block}: {counted} counted, {taken} taken"));
            }
            checked += 1;
        }
    }
    assert!(checked > 200, "{checked}");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_module_over_the_limit_is_refused_before_it_is_built() {
    let src = "process loop(in: audio) { out = in |> tape(1, 40s, 0s, 1, 0) }\n\
               process echo(in: audio) { out = in |> delay(300ms) }\nlive -> loop\nlive -> echo\n\
               loop -> out\n\
               echo -> out";
    let m = fugue_compiler::compile_to_module(src).unwrap();
    let needs = needs(&m, Host::default());
    assert!(build_arrangement(&m, Host { memory: needs, ..Host::default() }).is_ok());
    // Asking whether there is room takes it, for as long as the question.
    let (refused, taken) = peak(|| build_arrangement(&m, Host { memory: needs - 1, room: |_| true, ..Host::default() }));
    let Err(e @ BuildError::Memory { .. }) = refused else { panic!("not refused") };
    let said = e.to_string();
    assert!(said.contains("tape in `loop` (8388608 bytes)"), "{said}");
    assert!(taken < 20_000, "{taken} bytes taken to say no to {needs}");
}

#[test]
fn a_delay_no_memory_could_hold_is_an_error() {
    let mut m = fugue_compiler::compile_to_module("process main(in: audio) { out = @3(in) }\nlive -> main -> out").unwrap();
    for samples in [1 << 40, 1 << 61, u64::MAX] {
        for n in &mut m.signal.graph.nodes {
            if let Op::Delay { samples: s } = &mut n.op {
                *s = samples;
            }
        }
        assert!(matches!(build_arrangement(&m, Host::default()), Err(BuildError::Memory { .. })), "{samples}");
    }
}

/// A table is the module's: the engine keeps it and asks for nothing, however long it is and
/// however many voices read it (`fits` counts it with the patch). Picking takes nothing.
#[test]
fn a_table_is_the_modules_and_picking_takes_nothing() {
    let module = |entries: usize, voices: usize| fugue_compiler::compile_to_module(&format!(
        "wave = par(i, {entries}, sin(6.2831853 * i / {entries}))\n\
         process lead(note, gate) voices {voices} {{ w = (wave[phasor(note) * 4096], saw(note), wave[phasor(note * 2) * 4096])\n out = w[sine(3Hz) * 5] * gate }}\n\
         \"c4 e4\" -> lead\nlead -> out"
    )).unwrap();
    for voices in [1, 8] {
        let [short, long] = [16, 4096].map(|entries| {
            let m = module(entries, voices);
            (needs(&m, Host::default()), peak(|| build_arrangement(&m, Host { room: |_| true, ..Host::default() }).unwrap()).1)
        });
        assert_eq!(short, long);
    }
    let mut engine = build_arrangement(&module(4096, 8), Host::default()).unwrap();
    let mut out = vec![0.0; 128 * engine.output_arity()];
    engine.step_block(&mut out);
    let ((), taken) = peak(|| (0..400).for_each(|_| engine.step_block(&mut out)));
    assert_eq!(taken, 0);
    assert!(out.iter().any(|v| v.abs() > 1e-3));
}
