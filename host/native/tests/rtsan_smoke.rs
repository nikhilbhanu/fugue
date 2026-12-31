//! The rtsan smoke harness: the K-RT gate (`scripts/k-gates/K-RT.sh`).
//!
//! Loads every example and library item, plus the inline patches below, and drives the arrangement engine from inside
//! [`fugue_host::rt_effect::rt_audio_callback`], the same wrapper the cpal
//! callback uses in [`fugue_host::play`]. Built with `RTSAN_ENABLE=1`, any
//! alloc, lock, syscall, file I/O or panic-unwind inside that wrapper aborts
//! the process (`SIGABRT`, exit 134). Without it the wrapper is a no-op and
//! this only checks that the examples run.
//!
//! [`an_allocation_in_the_callback_is_caught`] is the proof that it can: it
//! fails when `RTSAN_ENABLE` is set and an allocation in the wrapper goes by.
//!
//! It runs both ways: `RTSAN_ENABLE=1 cargo test --release -p fugue-host --test rtsan_smoke`
//! is the gate, and the plain `cargo test` keeps the test itself green.
//!
//! On macOS `rtsan-standalone-sys` ships the runtime as a prebuilt
//! `libclang_rt.rtsan_osx_dynamic.dylib` in its build directory without an
//! rpath; `K-RT.sh` points `DYLD_LIBRARY_PATH` at it (found with `find target -name
//! libclang_rt.rtsan_osx_dynamic.dylib`). On Linux it links statically.
//!
//! rtsan only watches code inside the wrapper: an engine stepped directly
//! in a plain test is not checked, so every path below is driven through it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use fugue_eval::arrangement::build_arrangement_from_module;
use fugue_host::play::load_module;
use fugue_host::rt_effect::rt_audio_callback;
use fugue_host::swap::{Build, Swap, commit_swap};

/// Set in the child process [`an_allocation_in_the_callback_is_caught`] starts.
const CHILD: &str = "FUGUE_RTSAN_CHILD";

/// The gate can fail: a child process allocates once inside
/// `rt_audio_callback`, and the sanitizer must stop it and name the call. If
/// the runtime were no longer linked in, or the wrapper no longer entered its
/// realtime context, every other test here would still pass.
///
/// `RTSAN_ENABLE` is read as the test runs, not as it was built: whoever asks
/// for the sanitizer and does not get it is told so. Without it the child must
/// end well, so that a death with it is the sanitizer's doing.
#[test]
fn an_allocation_in_the_callback_is_caught() {
    if std::env::var_os(CHILD).is_some() {
        let mut callback = rt_audio_callback(|out: &mut [f32], _info: &()| {
            let block = std::hint::black_box(vec![0.5_f32; out.len()]);
            out.copy_from_slice(&block);
        });
        let mut buf = [0.0_f32; 128];
        callback(&mut buf, &());
        assert_eq!(buf, [0.5; 128], "the callback ran");
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().expect("this test's path"))
        .args(["--exact", "an_allocation_in_the_callback_is_caught", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .expect("the child starts");
    let said = String::from_utf8_lossy(&child.stderr);
    if std::env::var_os("RTSAN_ENABLE").is_some() {
        assert!(
            !child.status.success() && said.contains("RealtimeSanitizer") && said.contains("`malloc`"),
            "RTSAN_ENABLE is set and an allocation in the callback was not caught ({}): nothing in this \
             file is being checked\n{said}",
            child.status,
        );
    } else {
        assert!(child.status.success(), "without the sanitizer nothing stops the child: {}\n{said}", child.status);
        // Straight to the stream, past the test harness's capture.
        let _ = writeln!(std::io::stderr(), "SKIPPED rtsan: RTSAN_ENABLE is not set, so allocations in the callback go by");
    }
}

fn examples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

/// Every example outside `songs/`, and every library item, played by its own score.
fn collect_patches() -> Vec<PathBuf> {
    let mut dirs = vec![examples_dir(), Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/fugue-compiler/library")];
    let mut out = Vec::new();
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).expect("readable directory").map(|e| e.expect("readable entry").path()) {
            if path.is_dir() {
                if !path.ends_with("songs") {
                    dirs.push(path);
                }
            } else if path.extension().is_some_and(|x| x == "fugue") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// Smoke gate: every example and library item produces N samples under rtsan
/// without tripping, on the arrangement engine the player runs, with the
/// live input fed wherever the patch takes it. The
/// `rt_audio_callback` wrapper makes each `step_block_live` call equivalent
/// to one cpal callback; rtsan instrumentation surfaces any per-block
/// alloc/lock/syscall as `SIGABRT` exit 134.
#[test]
fn every_example_and_library_item_steps_under_rtsan_clean() {
    let files = collect_patches();
    assert!(!files.is_empty(), "no patches found");

    let mut failures: Vec<String> = Vec::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();

        let module = match load_module(path) {
            Ok(m) => m,
            Err(e) => {
                failures.push(format!("{name}: load failed: {e}"));
                continue;
            }
        };
        let mut engine = match build_arrangement_from_module(&module, 48_000.0) {
            Ok(e) => e,
            Err(e) => {
                failures.push(format!("{name}: engine build failed: {e}"));
                continue;
            }
        };

        // ~0.3 s per file: long enough to surface any per-block alloc,
        // short enough to stay under a minute across the files.
        const BLOCK: usize = 128;
        const N_BLOCKS: usize = 113;
        let out_arity = engine.output_arity().max(1);
        let live = [0.01_f32; BLOCK];
        let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
            engine.step_block_live(&live, out);
        });

        let mut buf = vec![0.0_f32; BLOCK * out_arity];
        for _ in 0..N_BLOCKS {
            callback(&mut buf, &());
        }
    }

    if !failures.is_empty() {
        panic!(
            "{} of {} patches failed under rtsan smoke:\n  {}",
            failures.len(),
            files.len(),
            failures.join("\n  "),
        );
    }
}

/// Smoke gate for the multi-voice `ArrangementEngine` path. Loads each
/// song under `examples/songs/`, which [`collect_patches`] leaves out,
/// and drives `step_block` from inside `rt_audio_callback`.
///
/// Each song runs until a cycle after its last route has played its first
/// step, so every pattern has been through a cycle line: an allocation there
/// is one a short run never reaches ([`chord_off_pad_spiller_steps_under_rtsan_clean`]).
/// On the way the first process is soloed for a while, as the page does it.
#[test]
fn every_arrangement_example_steps_under_rtsan_clean() {
    let songs = examples_dir().join("songs");
    let read = std::fs::read_dir(&songs).expect("songs dir exists");
    let mut files: Vec<PathBuf> = read
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("fugue"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no arrangement examples found in songs/");

    let mut failures: Vec<String> = Vec::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();

        let module = match load_module(path) {
            Ok(m) => m,
            Err(e) => {
                failures.push(format!("{name}: module load failed: {e}"));
                continue;
            }
        };
        let mut engine = match build_arrangement_from_module(&module, 48_000.0) {
            Ok(e) => e,
            Err(e) => {
                failures.push(format!("{name}: arrangement build failed: {e}"));
                continue;
            }
        };

        const BLOCK: usize = 128;
        let cycle = engine.manifest().samples_per_cycle.ceil() as u64;
        let routes = engine.manifest().routes.iter().enumerate();
        let first_steps: Vec<Option<u64>> =
            routes.map(|(i, _)| engine.events(i, 0, 64 * cycle).first().map(|e| e.onset)).collect();
        assert!(!first_steps.is_empty() && !first_steps.contains(&None), "{name}: a route plays nothing in 64 cycles");
        let n_blocks = (first_steps.into_iter().flatten().max().unwrap_or(0) + cycle).div_ceil(BLOCK as u64);
        let out_arity = engine.output_arity().max(1);

        let mut callback = rt_audio_callback(move |out: &mut [f32], n: &u64| {
            match *n {
                16 => engine.set_voice_solo(0, true),
                32 => engine.set_voice_solo(0, false),
                _ => {}
            }
            engine.step_block(out);
            engine.tap();
        });

        let mut buf = vec![0.0_f32; BLOCK * out_arity];
        let mut peak = 0.0_f32;
        for n in 0..n_blocks {
            callback(&mut buf, &n);
            peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
        }
        if peak == 0.0 {
            failures.push(format!("{name}: silent for {n_blocks} blocks"));
        }
    }

    if !failures.is_empty() {
        panic!(
            "{} of {} arrangement examples failed under rtsan smoke:\n  {}",
            failures.len(),
            files.len(),
            failures.join("\n  "),
        );
    }
}

/// Smoke gate for the value-pattern → param modulation drive (§3.2).
/// The arrangement smoke above only covers `value_mods` transitively if a
/// song happens to use `"… -> voice.param"`; this binds one
/// modulation explicitly and steps `step_block` (whose top-of-block
/// `value_mods` loop queries the value pattern + sample-and-holds into the
/// param) from inside `rt_audio_callback`. A heap spill, lock, or panic on
/// that path trips rtsan here, durably.
#[test]
fn value_mod_path_steps_under_rtsan_clean() {
    let src = r#"
        tempo = 120bpm
        process bass(trig) {
            cut = param.log(50Hz, 5000Hz) 100Hz
            out = saw_naive(cut)
        }
        "200 800" -> bass.cut
        bass -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    const N_BLOCKS: usize = 30;
    let out_arity = engine.output_arity().max(1);

    let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
        engine.step_block(out);
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    for _ in 0..N_BLOCKS {
        callback(&mut buf, &());
    }
}

/// Smoke gate for the stereo / binaural DSP paths. This drives `pan`
/// and `binaural` from inside `rt_audio_callback`: a binaural voice (per-ear
/// `DelayFractional` ring + 1P1Z shadow with per-sample `acos`/`sin`/`cos`
/// coefficient math) and a body-level `pan` (stereo monomorphized to paired
/// mono nodes). A heap spill, lock, or panic on any of these trips rtsan here.
#[test]
fn stereo_dsp_paths_step_under_rtsan_clean() {
    let src = r#"
        tempo = 120bpm
        process spat(note, gate) {
            sig  = saw(note) * ar(2ms, 100ms, gate)
            out  = sig |> binaural(sine(0.2Hz), 0)
        }
        process wide(gate) {
            out = saw_naive(90Hz) * ar(1ms, 40ms, gate) |> pan(0.4)
        }
        "a3 c4 e4 c4" -> spat
        "1 ~ 1 ~"     -> wide
        spat -> out
        wide -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    const N_BLOCKS: usize = 60;
    let out_arity = engine.output_arity().max(1);

    let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
        engine.step_block(out);
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    for _ in 0..N_BLOCKS {
        callback(&mut buf, &());
    }
}

/// Smoke gate for the polyphony path (docs/DESIGN.md §3.4): the
/// per-block allocator, the slot-outer step loop, and the silence-detector
/// free. This drives a `voices 4`
/// process fed a 3-note chord (allocation + steal-free churn) from inside
/// `rt_audio_callback`; a heap spill, lock, or panic on the poly path trips
/// rtsan here, durably. N_BLOCKS covers a full note + release so the free path
/// runs too.
#[test]
fn poly_path_steps_under_rtsan_clean() {
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 4 {
            out = saw_naive(note) * ar(2ms, 30ms, gate)
        }
        "Cmaj ~ ~ ~" |> voicing -> pad
        pad -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    const N_BLOCKS: usize = 200;
    let out_arity = engine.output_arity().max(1);

    let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
        engine.step_block(out);
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    for _ in 0..N_BLOCKS {
        callback(&mut buf, &());
    }
}

/// Smoke gate for the three-wire trig path: the strike of a mono voice, the
/// strike of a pooled one, and a **slide** voice with three patterns into it
/// (`.note`, `.trig`, and the `.accent` value lane), each queried every block.
#[test]
fn trig_wire_and_slide_step_under_rtsan_clean() {
    let src = r#"
        tempo = 124bpm
        process drum = drums.kick { freq = 50Hz; decay = 150ms; drive = 2.2; level = 0.32 }
        process lead(note, gate, trig) voices 3 {
            out = saw_naive(note) * adsr(2ms, 40ms, 0.4, 120ms, gate, trig) * 0.2
        }
        process bass = synth.acid_bass
        "1 1 ~ 1" -> drum
        "c3 e3 g3 e3" -> lead
        "c2 c2 eb2 c2" -> bass.note
        "1  1  ~   1" -> bass.trig
        "0.9 0 0 0.6" -> bass.accent
        drum -> out
        lead -> out
        bass -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    const N_BLOCKS: usize = 400;
    let out_arity = engine.output_arity().max(1);

    let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
        engine.step_block(out);
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    for _ in 0..N_BLOCKS {
        callback(&mut buf, &());
    }
}

/// Smoke gate for the **live-MIDI** trig path.
///
/// `arm` / `note_on` / `note_off` run on the audio thread — in the playground both
/// `port.onmessage` and `process()` execute in the single-threaded
/// `AudioWorkletGlobalScope`, so a key is pressed between render
/// quanta, never during one. Mirror that here by driving them from *inside* the
/// `rt_audio_callback` region, so rtsan's realtime guard is live when the top-K
/// reconcile (docs/DESIGN.md §13) allocates / releases pool slots. Without
/// this the `armed_active` branch is only ever reached by plain unit tests, which
/// run unmonitored.
///
/// Covers mono override, MIDI-only, and the poly reconcile (allocate + release).
#[test]
fn live_midi_trig_steps_under_rtsan_clean() {
    let src = r#"
        tempo = 120bpm
        process drum = drums.kick { freq = 50Hz; decay = 150ms; drive = 2.2; level = 0.32 }
        process pad(note, gate, trig) voices 3 {
            out = saw_naive(note) * adsr(2ms, 40ms, 0.4, 120ms, gate, trig) * 0.2
        }
        "1 ~ 1 ~" -> drum
        "c3 ~ e3 ~" -> pad
        drum -> out
        pad -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    let out_arity = engine.output_arity().max(1);

    // Guard against a vacuous pass: if either voice stopped being armable the
    // scripted gesture below would be a no-op and never enter `armed_active`.
    assert!(engine.is_armable(0), "a trig-only drum voice must be armable");
    assert!(engine.is_armable(1), "a note/gate/trig poly voice must be armable");

    let mut callback = rt_audio_callback(move |out: &mut [f32], info: &usize| {
        // One scripted keyboard gesture per block, interleaved with rendering
        // exactly as the worklet's message pump interleaves with `process()`.
        match *info {
            0 => engine.arm(Some(0), false),  // arm the trig-only drum voice
            1 => engine.note_on(60),          // key-down ⇒ one {v}_trig impulse
            3 => engine.note_on(60),          // repeat ⇒ re-articulate
            5 => engine.note_off(60),
            6 => engine.arm(Some(1), true),   // MIDI-only on the poly voice
            7 => engine.note_on(64),
            8 => engine.note_on(67),          // chord ⇒ poly allocate
            10 => engine.note_off(64),        // ⇒ poly release + reconcile
            12 => engine.all_notes_off(),
            14 => engine.arm(None, false),    // disarm ⇒ pattern resumes
            _ => {}
        }
        engine.step_block(out);
        engine.tap();
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    for n in 0..64 {
        callback(&mut buf, &n);
    }
}

/// MIDI on the audio thread, from the bytes to the sound: `Midi::feed` into `schedule`, in every
/// callback, with events all over the block, more waiting than there is room for, a pedal that lets
/// go of every key at once, and a hot swap that carries it all. Two processes are played by more keys
/// than are held; the wheel's range is set and the controllers reset; another table is taken up, and
/// the same one for the new engine. Shown to fail with the queue made for one event and left to grow.
#[test]
fn midi_is_played_under_rtsan_clean() {
    use fugue_midi::{Keys, Map, Midi};
    let build = |lead: &str| {
        let src = format!(
            "process lead(note, gate, trig, vel) voices {lead} {{ cut = param.log(100Hz, 8kHz) 1kHz |> smooth(20ms)
                out = (saw(note) |> lpf(cut, 0.7)) * adsr(1ms, 40ms, 0.6, 90ms, gate, trig) * vel }}
            process drum = drums.kick
            \"c3 e3\" -> lead\n\"1 1\" -> drum\nlead -> out\ndrum -> out"
        );
        build_arrangement_from_module(&fugue_compiler::compile_to_module(&src).expect("compile"), 48_000.0).expect("build")
    };
    let mut engine = build("6");
    let mut next = build("3");
    next.restore_transport(engine.transport_snapshot());
    let plan = next.plan_migration(&engine);
    let mut midi = Midi::new(Map::simple(Some(0), [0], [1]));
    let mut both = Map::simple(Some(0), [0], [1]);
    both.keys[1] = Some(Keys { channel: None, first: 0, last: 127, process: 1 });
    // Events that were not on their sample, and blocks that sounded. `Relaxed` below, since one
    // thread counts and reads, and each number stands alone.
    static EARLY: AtomicUsize = AtomicUsize::new(0);
    static HEARD: AtomicUsize = AtomicUsize::new(0);

    let mut callback = rt_audio_callback(move |out: &mut [f32], n: &usize| {
        let mut feed = |at: u64, bytes: &[u8]| midi.feed(at, bytes, |event| {
            EARLY.fetch_add(usize::from(!engine.schedule(0, event)), Ordering::Relaxed); // a count
        });
        feed(1, &[0xB0, 64, if n % 16 < 12 { 127 } else { 0 }]);
        for i in 0..40 {
            let key = 30 + (n * 7 + i) as u8 % 80;
            feed(i as u64 * 3, &[0x90, key, 1 + i as u8, 0xE0, 0, i as u8 * 3, 0xB0, 0, i as u8 * 3]);
            feed(i as u64 * 9, &[0x80, key, 0]);
            // Pads, and controllers that are touched for the first time.
            feed(i as u64 * 3, &[0x99, 30 + i as u8, 90, 0x89, 30 + i as u8, 0, 0xB0 | (n % 16) as u8, *n as u8 * 2, 1 + i as u8]);
        }
        if n % 16 == 15 {
            feed(77, &[0xB0, 120, 0]);
        }
        if n % 16 == 7 {
            feed(80, &[0xB0, 101, 0, 100, 0, 6, 12, 38, 50, 121, 0]);
        }
        let mut play = |event| {
            engine.schedule(0, event);
        };
        if *n == 20 {
            midi.set_map(5, both.clone(), &mut play);
        }
        if *n == 30 {
            next.apply_migration(&mut engine, &plan);
            core::mem::swap(&mut next, &mut engine);
            midi.rebuilt(0, both.clone(), |event| {
                engine.schedule(0, event);
            });
        }
        engine.step_block(out);
        engine.tap();
        HEARD.fetch_add(usize::from(out.iter().any(|x| x.abs() > 0.1)), Ordering::Relaxed); // a count
    });
    let mut buf = vec![0.0_f32; 128];
    for n in 0..64 {
        callback(&mut buf, &n);
    }
    assert!(EARLY.load(Ordering::Relaxed) > 0, "there was room for all"); // the callback is over
    assert!(HEARD.load(Ordering::Relaxed) > 40, "silent"); // and here
}

/// A swap to an engine that was itself sent more events than either holds, as the page sends what
/// a hand plays to both. Shown to fail with what the old one has added to what the new one has.
#[test]
fn a_successor_that_was_sent_events_takes_over_under_rtsan_clean() {
    use fugue_midi::{Event, Timed};
    let src = "process v(note, gate, trig) voices 4 { out = sine(note) * adsr(1ms, 10ms, 1, 20ms, gate, trig) }\nv -> out";
    let build = || build_arrangement_from_module(&fugue_compiler::compile_to_module(src).expect("compile"), 48_000.0).expect("build");
    let (mut old, mut new) = (build(), build());
    let plan = new.plan_migration(&old);
    let mut callback = rt_audio_callback(move |out: &mut [f32], n: &usize| {
        let engines: &mut [_] = if *n == 0 { &mut [&mut old, &mut new] } else { &mut [&mut new] };
        for engine in engines {
            for i in 0..200 {
                let key = (i % 120) as u8;
                engine.schedule(0, Timed { at: 500 + i, event: Event::KeyDown { process: 0, channel: 0, key, strength: 1.0 } });
                engine.schedule(0, Timed { at: 900 + i, event: Event::KeyUp { process: 0, channel: 0, key } });
            }
        }
        if *n == 0 {
            new.apply_migration(&mut old, &plan);
        }
        new.step_block(out);
    });
    let mut buf = [0.0_f32; 128];
    (0..32).for_each(|n| callback(&mut buf, &n));
}

/// Smoke gate for the **top-K live reconcile** on a MONO voice (docs/DESIGN.md §13,
/// Decision 1). A mono synth is a pool of one slot, so a live key-press
/// allocates its slot, a second press *demotes* the first (release + steal on the
/// sole slot), and releasing the second is a *return* to the first (a held key
/// promoted when the slot frees — allocated with its strike cleared). The reconcile
/// runs on the audio thread; a Vec growth, lock, or panic on the allocate / release
/// / re-onset path trips rtsan here. Driven from inside `rt_audio_callback`, one
/// scripted gesture per block, the vacuous-pass guard included.
#[test]
fn mono_reconcile_demote_and_return_steps_under_rtsan_clean() {
    let src = r#"
        tempo = 120bpm
        process bass(note, gate, trig) {
            out = saw_naive(note) * adsr(2ms, 60ms, 0.5, 200ms, gate, trig) * 0.3
        }
        "c2 ~ e2 ~" -> bass
        bass -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    let out_arity = engine.output_arity().max(1);
    // Guard against a vacuous pass: an un-armable voice would skip the reconcile.
    assert!(engine.is_armable(0), "a mono note/gate/trig voice must be armable");

    let mut callback = rt_audio_callback(move |out: &mut [f32], info: &usize| {
        match *info {
            0 => engine.arm(Some(0), false), // override the mono voice
            1 => engine.note_on(60),         // press: allocate the sole slot
            3 => engine.note_on(64),         // second press: demote 60, steal the slot
            6 => engine.note_off(64),        // release: RETURN to 60 (held all along)
            9 => engine.note_off(60),        // release the last key
            11 => engine.arm(None, false),   // disarm ⇒ pattern resumes
            _ => {}
        }
        engine.step_block(out);
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    for n in 0..24 {
        callback(&mut buf, &n);
    }
}

/// Smoke gate for the inter-voice routing + sidechain path (docs/DESIGN.md
/// §3.5, §17): the routing
/// branch of `step_block` — per-block input gather from upstream captures,
/// capture write-back, the topo-ordered step — and the `env_follow` sidechain
/// read. The capture buffers + input scratch are
/// pre-sized at build (`Host::block`); a per-block heap spill, lock, or
/// panic on this path trips rtsan here, durably.
#[test]
fn routing_path_steps_under_rtsan_clean() {
    let src = r#"
        tempo = 120bpm
        process kick = drums.kick { freq = 55Hz; decay = 90ms; drive = 2; level = 0.32 }
        process bass(note, gate, duck: audio) {
            out = (saw_naive(note) |> ladder(400Hz, 0.4)) * ar(4ms, 200ms, gate)
                * (1.0 - 0.8 * env_follow(duck, 14ms))
        }
        process space(in: audio) { out = in |> fdn8(1.9, 3kHz, 0.7) }
        "1 ~ 1 ~"                  -> kick
        "0 ~ 3 ~" |> scale("C:minor") -> bass
        kick  -> bass.duck
        bass  -> space
        kick  -> out
        bass  -> out
        space -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    const N_BLOCKS: usize = 200;
    let out_arity = engine.output_arity().max(1);

    let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
        engine.step_block(out);
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    for _ in 0..N_BLOCKS {
        callback(&mut buf, &());
    }
}

/// Smoke gate for a pattern with more events a block than an `EventBuf` holds
/// inline (docs/DESIGN.md §13, `fugue_pattern::EVENT_INLINE_CAP`): a chord pad with a short reverse echo,
/// `"<Cm11>" |> voicing |> off(1/64, rev)`. `voicing` fans the chord to 6 tones,
/// `off` lowers to a `Stack` that doubles them, and a whole-cycle chord's
/// continuation fragments appear in *every* block — 18 events per block, past the
/// 16-event inline cap, so the build must reserve the voice's `q_events` for them
/// (N4). A buffer that is too short only grows on a render that crosses a cycle
/// boundary, so this drives well past one.
#[test]
fn chord_off_pad_spiller_steps_under_rtsan_clean() {
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 12 {
            out = saw_naive(note) * ar(2ms, 200ms, gate) * 0.1
        }
        "<Cm11>" |> voicing |> off(1/64, rev) -> pad
        pad -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    let out_arity = engine.output_arity().max(1);
    // One cycle = 96000 samples = 750 blocks @ 120 bpm / 48 kHz; run ~2.2 cycles
    // so the render crosses a cycle boundary generously.
    const N_BLOCKS: usize = 1650;

    let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
        engine.step_block(out);
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    let mut peak = 0.0_f32;
    for _ in 0..N_BLOCKS {
        callback(&mut buf, &());
        peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
    }
    // Guard against a vacuous pass: a build that dropped the route would
    // render silence and never query.
    assert!(peak > 0.0, "the pad must sound");
}

/// Smoke gate for the hot-swap DSP-state migration path (docs/DESIGN.md "Hot-swap
/// DSP state migration"). `ArrangementEngine::apply_migration` runs at swap-
/// commit *on the audio thread*; it
/// must move matched node state, carry the poly pool, and re-latch held pitches
/// with no heap alloc / lock / drop. The diff (`plan_migration`) is built
/// off-thread here — only the alloc-free `apply_migration` is driven inside
/// `rt_audio_callback`. A `mem::swap` that regresses to a clone/realloc, or a
/// pool carry that grows a Vec, trips rtsan here. A held chord is warmed first
/// so the carry moves real (busy) slot state, not empty slots. The second edit makes
/// nine buffers longer, which is the one carry that copies samples.
#[test]
fn migration_apply_steps_under_rtsan_clean() {
    let src = r#"
        tempo = 120bpm
        process pad(note, gate) voices 4 {
            out = saw_naive(note) * ar(2ms, 30ms, gate)
        }
        "Cmaj ~ ~ ~" |> voicing -> pad
        pad -> out
    "#;
    let edited = r#"
        // comment edit — structural (every node identity preserved)
        tempo = 120bpm
        process pad(note, gate) voices 4 {
            out = saw_naive(note) * ar(2ms, 30ms, gate)
        }
        "Cmaj ~ ~ ~" |> voicing -> pad
        pad -> out
    "#;
    let worst = include_str!("../../../tests/sessions/worst-swap.fugue");
    let longer = worst.replace("0.6s)", "1.3s)").replace("21s)", "43s)");
    for (src, edited) in [(src, edited), (worst, longer.as_str())] {
        let build = |src: &str| {
            let module = fugue_compiler::compile_to_module(src).expect("compile");
            build_arrangement_from_module(&module, 48_000.0).expect("build")
        };
        let (mut old, mut new) = (build(src), build(edited));

        const BLOCK: usize = 128;
        let out_arity = old.output_arity().max(1);
        let mut buf = vec![0.0_f32; BLOCK * out_arity];

        // Warm the donor so the chord is sounding (slots busy) before the swap.
        for _ in 0..40 {
            old.step_block(&mut buf);
        }

        // Plan OFF the audio thread (this allocates — HashMaps inside the diff).
        let plan = new.plan_migration(&old);
        assert!(plan.structural, "an edit that adds and removes no node must diff as structural");

        // Apply + step the successor INSIDE the rt callback: this is the audio-thread
        // commit. `apply_migration` must not allocate / lock / drop.
        let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
            new.apply_migration(&mut old, &plan);
            new.step_block(out);
        });
        callback(&mut buf, &());
    }
}

/// Smoke gate for the **live audio input** path: `step_block_live` stages the
/// host's mono block and `gather_inputs` sums it into every port a `live` line
/// feeds. Its only other callers are plain tests, which run unmonitored, so the
/// copy into the staging buffer and the sum are driven here from inside
/// `rt_audio_callback`, with an input and without.
#[test]
fn live_audio_input_steps_under_rtsan_clean() {
    let src = "process vox(in: audio, key: audio) { out = (in + key) |> lpf(2kHz, 0.7) }\nlive -> vox\nlive -> vox.key\nvox -> out";
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    let out_arity = engine.output_arity().max(1);

    let live: Vec<f32> = (0..BLOCK).map(|i| (i as f32 / 64.0) - 1.0).collect();
    let mut callback = rt_audio_callback(move |out: &mut [f32], info: &usize| {
        engine.step_block_live(if *info < 32 { &live } else { &[] }, out);
    });

    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    let mut peak = 0.0_f32;
    for n in 0..64 {
        callback(&mut buf, &n);
        if n < 32 {
            peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
        }
    }
    assert!(peak > 0.01, "the live feed must reach the output (peak {peak})");
}

/// Smoke gate for **`scan`**: eight grains over 2 s each, recording
/// and then stopped, at places that jump.
#[test]
fn a_cloud_of_scans_steps_under_rtsan_clean() {
    let src = "grain(x, rec, i) {\n p = phasor(4Hz + i * 0.7Hz)\n from = latch(noise(i + 1), @1(p) > p) * 0.4s\n out = scan(x, rec, 2s, from + (1 - p) * 20ms) * p\n}\n\
        process cloud(in: audio) {\n feedback n = n + 1\n out = sum(par(i, 8, in |> grain(n < 8000, i)))\n}\nlive -> cloud -> out";
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 128;
    let out_arity = engine.output_arity().max(1);
    let live: Vec<f32> = (0..BLOCK).map(|i| (i as f32 / 64.0) - 1.0).collect();
    let mut callback = rt_audio_callback(move |out: &mut [f32], _: &()| engine.step_block_live(&live, out));
    let mut buf = vec![0.0_f32; BLOCK * out_arity];
    let mut peak = 0.0_f32;
    for n in 0..200 {
        callback(&mut buf, &());
        if n > 100 {
            peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
        }
    }
    assert!(peak > 0.05, "the stopped heads must still be heard (peak {peak})");
}

/// Smoke gate for **what a send carries**: a gain, a mask and a pan on every send of a
/// piece, into `out`, into ports of one lane and of two, and on the host's input. Each
/// mask is queried on the audio thread, into lists that the build reserved; the last is
/// dense enough to spill out of a query's own record.
#[test]
fn a_mask_on_every_send_steps_under_rtsan_clean() {
    let src = r#"
        tempo = 240bpm
        process keys(note, gate) voices 3 { out = saw(note) * ar(2ms, 90ms, gate) * 0.2 }
        process wide(gate) { out = (noise(3), saw(70Hz)) * ar(1ms, 60ms, gate) * 0.2 }
        process fx(in: audio, key: audio) { out = in * (1 - 0.5 * env_follow(key, 20ms)) }
        process bus(in: (audio, audio)) { out = in |> lpf(4kHz, 0.7) }
        "<Am7 Dm7>" |> voicing |> fast(2) -> keys
        "1*4" -> wide
        keys * 0.5 * "1 0 1 1" -> fx
        wide * ("1 0" |> fast(4) |> off(1/16, rev)) -> fx.key
        live * 0.5 * "<1 0>*8" -> fx
        keys * "0 1 1" * 0.7 |> pan(-0.4) -> bus
        wide * 0.8 * "1? 1" |> pan(0) -> bus
        fx * ("[1 0.5]*256" |> fast(16)) |> pan(0.3) -> bus
        keys * "[0 1]*8" |> pan(0.6) -> out
        bus * ("[1 0.7]*256" |> fast(32)) -> out
    "#;
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");

    const BLOCK: usize = 512;
    let live: Vec<f32> = (0..BLOCK).map(|i| (i as f32 / 256.0) - 1.0).collect();
    let mut callback = rt_audio_callback(move |out: &mut [f32], _: &()| engine.step_block_live(&live, out));
    let mut buf = vec![0.0_f32; BLOCK * 2];
    let mut peak = 0.0_f32;
    for _ in 0..400 {
        callback(&mut buf, &());
        peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
    }
    assert!(peak > 0.05, "the sends must reach the output (peak {peak})");
}

/// Smoke gate for a **two-wide input port** (docs/DESIGN.md §17): routed
/// sources of both widths summed into the two lanes, the live feed copied to
/// both, and a hot-swap that widens a port committed on the audio thread. The
/// port table and the wider gather scratch are sized at build; a lane that
/// grew a buffer in `gather_inputs`, or a migration that allocated for the
/// unmatched lanes, trips rtsan here.
#[test]
fn stereo_input_port_steps_under_rtsan_clean() {
    let voices = r#"
        tempo = 120bpm
        process keys(note, gate, trig) voices 3 {
            out = saw_naive(note) * adsr(2ms, 40ms, 0.4, 120ms, gate, trig) * 0.2 |> pan(-0.6)
        }
        process drum = drums.kick { freq = 50Hz; decay = 150ms; drive = 2.2; level = 0.32 }
        "Cmaj ~ Fmaj ~" |> voicing -> keys
        "1 ~ 1 1" -> drum
        keys -> bus
        drum -> bus
        live -> bus
        bus -> out
    "#;
    let narrow = format!("{voices}\nprocess bus(in: audio) {{ out = in |> lpf(4kHz, 0.7) }}");
    let wide = format!(
        "{voices}\nprocess bus(in: (audio, audio)) -> (audio, audio) {{
            x = max(abs(in[0]), abs(in[1]))
            out = (in |> lpf(4kHz, 0.7)) * (1.0 - 0.5 * env_follow(x, 20ms))
        }}"
    );
    let build = |src: &str| {
        let module = fugue_compiler::compile_to_module(src).expect("compile");
        build_arrangement_from_module(&module, 48_000.0).expect("build")
    };
    let mut old = build(&narrow);
    let mut new = build(&wide);

    const BLOCK: usize = 128;
    assert_eq!(new.output_arity(), 2);
    assert!(new.manifest().live, "the wide port must take the live feed");

    // Plan off the audio thread; the width edit is a hard cut (docs/DESIGN.md §17).
    let mut buf = vec![0.0_f32; BLOCK * 2];
    for _ in 0..40 {
        old.step_block(&mut buf);
    }
    let plan = new.plan_migration(&old);
    assert!(plan.structural, "a port width edit is a hard cut");

    let live: Vec<f32> = (0..BLOCK).map(|i| (i as f32 / 64.0) - 1.0).collect();
    let mut callback = rt_audio_callback(move |out: &mut [f32], info: &usize| {
        match *info {
            0..8 => old.step_block_live(&live, out),
            8 => {
                new.apply_migration(&mut old, &plan);
                new.step_block_live(&live, out);
            }
            _ => new.step_block_live(&live, out),
        }
        new.tap();
    });
    let (mut peak_l, mut peak_r) = (0.0_f32, 0.0_f32);
    for n in 0..200 {
        callback(&mut buf, &n);
        if n > 8 {
            for frame in buf.chunks(2) {
                peak_l = peak_l.max(frame[0].abs());
                peak_r = peak_r.max(frame[1].abs());
            }
        }
    }
    assert!(peak_l > 0.01 && peak_r > 0.01, "both sides must sound (L {peak_l}, R {peak_r})");
    assert!(peak_l != peak_r, "the panned voice keeps the sides apart");
}

/// Smoke gate for the native player's callback: hot-swaps committed by
/// [`commit_swap`] (a retune, then a port-width edit that hard-cuts into a
/// wider engine), a `set` line's name lookup, its write and its refusal, and the live input
/// staged through `step_block_live`, all from inside `rt_audio_callback` in
/// the order `play_fugue_file`'s callback runs them. The successors are
/// built and planned off the audio thread, as the file watcher does.
#[test]
fn native_hot_swap_control_and_input_step_under_rtsan_clean() {
    const BUILD: Build = Build { input: true, out_cap: 2 };
    let src = |port: &str, fc: &str| {
        format!("process main(in: {port}) {{\n    cut = param.log(100Hz, 8kHz) {fc}\n    q = param.lin(0.1, 2.0) 0.5\n    out = in |> lpf(cut, q)\n}}\nlive -> main\n\"0.7\" -> main.q\nmain -> out")
    };
    let build = |s: &str| BUILD.engine(&fugue_compiler::compile_to_module(s).expect("compile")).expect("build");
    let (a, b, c) = (src("audio", "2kHz"), src("audio", "3kHz"), src("(audio, audio)", "3kHz"));
    let mut active = build(&a);
    let (mut swaps, mut swap_reader) = rtrb::RingBuffer::<Swap>::new(4);
    let (mut drop_writer, mut drops) = rtrb::RingBuffer::<Swap>::new(4);
    for (from, to) in [(&a, &b), (&b, &c)] {
        let engine = build(to);
        let plan = engine.plan_migration(&build(from));
        assert!(plan.structural, "a retune and a width edit both hard-cut");
        assert!(swaps.push(Swap { engine, plan, map: None }).is_ok());
    }

    const BLOCK: usize = 128;
    let live: Vec<f32> = (0..BLOCK).map(|i| (i as f32 / 64.0) - 1.0).collect();
    let mut callback = rt_audio_callback(move |out: &mut [f32], info: &usize| {
        if info.is_multiple_of(8) {
            commit_swap(&mut active, &mut swap_reader, &mut drop_writer, None);
        }
        if active.param_specs().iter().any(|p| p.name == "main.cut") {
            let _ = active.set_param("main.cut", 1500.0);
            assert!(active.set_param("main.q", 0.9).is_err(), "the score drives it");
            let knobs = active.manifest().knobs.len();
            for value in [900.0, 0.5, f32::NAN] {
                (0..=knobs).for_each(|k| _ = active.set_knob(k, value));
            }
        }
        let no = active.output_arity();
        active.step_block_live(&live, &mut out[..BLOCK * no]);
    });

    let mut buf = vec![0.0_f32; BLOCK * 2];
    let mut peak = 0.0_f32;
    for n in 0..32 {
        callback(&mut buf, &n);
        peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
    }
    assert!(peak > 0.01, "the live feed must reach the output (peak {peak})");
    let mut swapped = 0;
    while drops.pop().is_ok() {
        swapped += 1;
    }
    assert_eq!(swapped, 2, "both swaps were committed");
}

/// The player's limiter on a patch 12 dB over its ceiling, inside
/// `rt_audio_callback` as the cpal callback runs it.
#[test]
fn limiter_steps_under_rtsan_clean() {
    use fugue_eval::limiter::{CEILING, Limiter};
    let module = fugue_compiler::compile_to_module("process x() { out = sine(220Hz) * 3.5 }\nx -> out").expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
    let mut scratch = vec![0.0_f32; 128];
    let mut limiter = Limiter::new(48_000.0, 2);
    let mut callback = rt_audio_callback(move |device: &mut [f32], _info: &()| {
        engine.step_block(&mut scratch);
        for (frame, x) in device.chunks_mut(2).zip(&scratch) {
            fugue_host::play::write_frame(frame, &[*x], 2);
            limiter.step(frame);
        }
    });
    let mut device = vec![0.0_f32; 256];
    let mut peak = 0.0_f32;
    for _ in 0..100 {
        callback(&mut device, &());
        peak = device.iter().fold(peak, |p, x| p.max(x.abs()));
    }
    assert!(peak <= CEILING && peak > 0.87, "{peak}");
}

/// The player's device guard (`write_frame`) on a patch that outputs NaN,
/// driven from inside `rt_audio_callback` the way the cpal callback runs it:
/// the device gets silence, the count is right, and rtsan sees no alloc,
/// lock or syscall on that path.
#[test]
fn non_finite_guard_steps_under_rtsan_clean() {
    let module = fugue_compiler::compile_to_module("process x() { out = sine(220Hz) * 0.0 / 0.0 }\nx -> out").expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
    const BLOCK: usize = 128;
    let no = engine.output_arity().max(1);
    let mut scratch = vec![0.0_f32; BLOCK * no];
    let mut bad = 0_u64;
    let mut callback = rt_audio_callback(move |device: &mut [f32], _info: &()| {
        engine.step_block(&mut scratch);
        for (f, frame) in device.chunks_mut(2).enumerate() {
            bad += fugue_host::play::write_frame(frame, &scratch[f * no..(f + 1) * no], 2);
        }
        assert_eq!(bad, (BLOCK * no) as u64, "every engine sample was NaN");
        bad = 0;
    });
    let mut device = vec![1.0_f32; BLOCK * 2];
    for _ in 0..4 {
        callback(&mut device, &());
        assert!(device.iter().all(|&s| s == 0.0), "the device got silence");
    }
}

/// The conversion into each integer device format the player opens (i16,
/// u16, i32), run inside `rt_audio_callback` the way `output_stream` runs
/// it after `write_frame`.
#[test]
fn device_format_conversion_steps_under_rtsan_clean() {
    use fugue_host::play::to_device_format;
    let module = fugue_compiler::compile_to_module("process x() { out = sine(220Hz) * 0.5 }\nx -> out").expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
    let (mut i16s, mut u16s, mut i32s) = (vec![0_i16; 128], vec![0_u16; 128], vec![0_i32; 128]);
    let mut callback = rt_audio_callback(move |f32s: &mut [f32], _info: &()| {
        engine.step_block(f32s);
        to_device_format(&mut i16s, f32s);
        to_device_format(&mut u16s, f32s);
        to_device_format(&mut i32s, f32s);
    });
    let mut buf = vec![0.0_f32; 128];
    for _ in 0..8 {
        callback(&mut buf, &());
    }
    assert!(buf.iter().any(|&x| x != 0.0), "the sine sounds");
}

/// Smoke gate for a crusher built on `floor`.
#[test]
fn the_floor_fixture_steps_under_rtsan_clean() {
    let src = include_str!("../../../crates/fugue-eval/tests/fixtures/crush.fugue");
    let module = fugue_compiler::compile_to_module(src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
    let mut buf = vec![0.0_f32; 128 * engine.output_arity().max(1)];
    let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
        engine.step_block(out);
    });
    for _ in 0..400 {
        callback(&mut buf, &());
        assert!(buf.iter().all(|x| x.is_finite()));
    }
    assert!(buf.iter().any(|&x| x != 0.0), "the fixture sounds");
}

/// The value maps and chord joins over a dense child: `scale` and `octave`
/// over five stacked reversed echoes (32 overlapping events a block), `n(…)`
/// and `voicing` over a seventeen-chord bar sped up 1024 times (more than 16
/// chords, and more than 16 index steps, in one 128-frame block). Each has more
/// events than are held inline, so the build must reserve room for them.
#[test]
fn dense_value_maps_and_chord_joins_step_under_rtsan_clean() {
    let echoes = "|> off(1/8, rev) |> off(1/16, rev) |> off(1/32, rev) |> off(1/64, rev) |> off(1/128, rev)";
    let chords = "Cm7 Fm7 Gm7 Cm7 Fm7 Gm7 Cm7 Fm7 Gm7 Cm7 Fm7 Gm7 Cm7 Fm7 Gm7 Cm7 Fm7";
    for route in [
        format!("\"0 2\" {echoes} |> scale(\"C:major\") -> pad"),
        format!("\"a3 c4\" {echoes} |> octave(1) -> pad"),
        format!("\"{chords}\" |> n(\"0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15\") |> fast(1024) -> pad"),
        format!("\"{chords}\" |> voicing |> fast(1024) -> pad"),
        "\"[a3,c4](3,8)\" |> off(1/8, rev) |> legato(7/3) -> pad".to_string(),
        // As many steps on one instant as a quote may hold, across a cycle line.
        format!("\"[{}c5]*3\" |> late(1/7) -> pad", "c4,".repeat(63)),
    ] {
        let src = format!(
            "tempo = 120bpm\nprocess pad(note, gate) voices 8 {{ out = saw(note) * ar(2ms, 50ms, gate) * 0.05 }}\n{route} -> out\n"
        );
        let module = fugue_compiler::compile_to_module(&src).expect("compile");
        let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
        let mut buf = vec![0.0_f32; 128 * engine.output_arity().max(1)];
        let mut callback = rt_audio_callback(move |out: &mut [f32], _info: &()| {
            engine.step_block(out);
        });
        // Past a cycle boundary (750 blocks at 120 bpm / 48 kHz), so every
        // layer of the echoes is sounding.
        for _ in 0..1000 {
            callback(&mut buf, &());
        }
    }
}

/// Three reversed echoes, reversed again: `rev` reads a cycle whole, so 20 steps
/// and more are held in a block that plays a few.
const LAYERS: &str = "|> off(1/8, rev) |> off(1/16, rev) |> off(1/32, rev) |> rev";

/// The build reserves for the layers of a pattern that lie over each other,
/// wherever it is read: as notes, as strikes, on a knob, and as the mask of a send
/// into a port and of one to the master. The host asks for more than the engine
/// is built for at once, over two and a half bars at 1000 bpm, and for less.
#[test]
fn layers_that_overlap_step_under_rtsan_clean() {
    for tempo in [120, 1000] {
        let src = format!(
            "tempo = {tempo}bpm
             process pad(note, gate) voices 8 {{ level = param.lin(0, 1) 0.5\n out = saw(note) * ar(2ms, 50ms, gate) * level * 0.2 }}
             process hit(trig) {{ out = karplus(220Hz, 0.9, trig) * 0.2 }}
             process bus(in: audio) {{ out = in |> lpf(4kHz, 0.7) }}
             \"a3 [c4,e4]\" {LAYERS} -> pad
             \"1\" {LAYERS} -> hit.trig
             \"0.5 1\" {LAYERS} -> pad.level
             pad * (\"1 0.5\" {LAYERS}) -> bus
             hit -> bus
             bus * (\"1\" {LAYERS}) -> out"
        );
        let module = fugue_compiler::compile_to_module(&src).expect("compile");
        let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
        let arity = engine.output_arity();
        let mut callback = rt_audio_callback(move |out: &mut [f32], _: &()| engine.step_block(out));
        let mut buf = vec![0.0_f32; 30_000 * arity];
        let mut peak = 0.0_f32;
        // Past the third cycle line at 120 bpm.
        for frames in std::iter::repeat_n(128, 2_300).chain([30_000, 1, 512, 30_000]) {
            let out = &mut buf[..frames * arity];
            callback(out, &());
            peak = out.iter().fold(peak, |m, x| m.max(x.abs()));
        }
        assert!(peak > 0.01, "the layers must sound at {tempo} bpm (peak {peak})");
    }
}

/// A masked `live` into a port of two lanes: both sides follow the mask.
#[test]
fn a_masked_live_into_two_lanes_steps_under_rtsan_clean() {
    let src = format!(
        "tempo = 480bpm\nprocess bus(in: (audio, audio)) {{ out = in }}\nlive * 0.5 * (\"1 0\" |> fast(4) {LAYERS}) -> bus\nbus -> out"
    );
    let module = fugue_compiler::compile_to_module(&src).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
    assert_eq!(engine.output_arity(), 2);
    let mut callback = rt_audio_callback(move |out: &mut [f32], _: &()| engine.step_block_live(&[1.0; 128], out));
    let mut buf = [0.0_f32; 256];
    let (mut low, mut high) = ([f32::MAX; 2], [0.0_f32; 2]);
    for _ in 0..800 {
        callback(&mut buf, &());
        for frame in buf.chunks(2) {
            for side in 0..2 {
                low[side] = low[side].min(frame[side]);
                high[side] = high[side].max(frame[side]);
            }
        }
    }
    for side in 0..2 {
        assert!(high[side] - low[side] > 0.2, "side {side} goes from {} to {}", low[side], high[side]);
    }
}

/// Two voices with masked sends into a bus that has one of its own.
fn masked_sends(mask: &str) -> String {
    format!(
        "tempo = 240bpm
         process keys(note, gate) voices 3 {{ out = saw(note) * ar(2ms, 90ms, gate) * 0.2 }}
         process hum() {{ out = saw(70Hz) * 0.2 }}
         process bus(in: audio) {{ out = in |> lpf(4kHz, 0.7) }}
         \"<Am7 Dm7>\" |> voicing |> fast(2) -> keys
         keys * ({mask}) -> bus
         hum * \"1 0 1 1\" -> bus
         bus * (\"1 0.5\" |> fast(2)) -> out"
    )
}

/// Mutes, solos and faders move on the audio thread while masked sends play. A
/// mute and a solo do what they say.
#[test]
fn mute_and_solo_under_masked_sends_step_under_rtsan_clean() {
    let module = fugue_compiler::compile_to_module(&masked_sends(&format!("\"1 0.5\" {LAYERS}"))).expect("compile");
    let mut engine = build_arrangement_from_module(&module, 48_000.0).expect("build");
    let mut callback = rt_audio_callback(move |out: &mut [f32], n: &usize| {
        let (voice, on) = (n / 2 % 3, n.is_multiple_of(2));
        // The last hundred blocks: the bus muted, and nothing soloed.
        let last = *n >= 700;
        for v in 0..3 {
            engine.set_voice_solo(v, !last && v == voice && on);
            engine.set_voice_mute(v, if last { v == 2 } else { v == (voice + 1) % 3 && !on });
        }
        engine.set_voice_gain(voice, 0.5 + 0.1 * (n % 5) as f32);
        engine.step_block(out);
    });
    let mut buf = [0.0_f32; 128];
    let (mut playing, mut muted) = (0.0_f32, 0.0_f32);
    for n in 0..800 {
        callback(&mut buf, &n);
        let peak = if n < 700 { &mut playing } else { &mut muted };
        *peak = buf.iter().fold(*peak, |m, x| m.max(x.abs()));
    }
    assert!(playing > 0.01, "the sends must reach the output (peak {playing})");
    assert_eq!(muted, 0.0, "the bus is muted");
}

/// A hot swap from one engine whose sends have masks to another with a wider one,
/// committed in the callback: the successor plays from buffers of its own.
#[test]
fn a_swap_between_masked_sends_steps_under_rtsan_clean() {
    let build = |src: &str| build_arrangement_from_module(&fugue_compiler::compile_to_module(src).expect("compile"), 48_000.0).expect("build");
    let (narrow, wide) = (masked_sends("\"1 0\""), masked_sends(&format!("\"1 0.5\" {LAYERS}")));
    let mut active = build(&narrow);
    let (mut swaps, mut swap_reader) = rtrb::RingBuffer::<Swap>::new(4);
    let (mut drop_writer, mut drops) = rtrb::RingBuffer::<Swap>::new(4);
    for (from, to) in [(&narrow, &wide), (&wide, &narrow), (&narrow, &wide)] {
        let engine = build(to);
        let plan = engine.plan_migration(&build(from));
        assert!(swaps.push(Swap { engine, plan, map: None }).is_ok());
    }
    let mut callback = rt_audio_callback(move |out: &mut [f32], n: &usize| {
        if n % 200 == 150 {
            commit_swap(&mut active, &mut swap_reader, &mut drop_writer, None);
        }
        active.step_block(out);
    });
    let mut buf = [0.0_f32; 128];
    let mut peaks = [0.0_f32; 4];
    for n in 0..800 {
        callback(&mut buf, &n);
        let peak = &mut peaks[(n + 50) / 200 % 4];
        *peak = buf.iter().fold(*peak, |m, x| m.max(x.abs()));
    }
    assert!(peaks.iter().all(|&p| p > 0.01), "it sounds before and after every swap: {peaks:?}");
    assert_eq!(std::iter::from_fn(|| drops.pop().ok()).count(), 3, "every swap was committed");
}

/// `--midi` as the player's callback runs it: the rings are emptied into the engine before each
/// pass, while another thread, the operating system's in the player, fills one faster than that and with every kind of
/// message, and a hot swap hands the keyboard to a successor. Messages are lost, and still no key hangs.
#[test]
fn midi_from_another_thread_steps_under_rtsan_clean() {
    use fugue_host::midi::{Choice, Counts, Keyboard, Port, now};
    use fugue_midi::{Control, Mode};
    use std::sync::Arc;
    use std::sync::atomic::AtomicU64;

    const BLOCK: usize = 128;
    const NS: u64 = BLOCK as u64 * 1_000_000_000 / 48_000;
    let src = |gain: &str| format!("process v(note, gate, trig, vel) voices 8 {{\n cut = param.log(100Hz, 8kHz) 2kHz |> smooth(20ms)\n out = (saw(note) |> lpf(cut, 0.7)) * ar(1ms, 5ms, gate) * vel * {gain}\n}}\n\"~\" -> v\nv -> out");
    let build = |s: &str| build_arrangement_from_module(&fugue_compiler::compile_to_module(s).expect("compile"), 48_000.0).expect("build");
    let mut active = build(&src("0.5"));
    let counts = Arc::new(Counts::default());
    let (mut port, ring) = Port::new(&counts);
    let (_quiet, silent) = Port::new(&counts);
    let mut choice = Choice::new(None);
    // Controller 1, which nothing sends: the swap tells it where its knob is.
    let with_encoder = |mut map: fugue_midi::Map| {
        map.controls[0] = Some(Control { channel: None, number: 1, knob: 0, from: 0.0, to: 1.0, mode: Mode::Offset });
        map
    };
    let mut keyboard = Keyboard::new(vec![ring, silent], with_encoder(choice.map(&active)), &mut active, Arc::clone(&counts));
    let (mut swaps, mut swap_reader) = rtrb::RingBuffer::<Swap>::new(4);
    let (mut drop_writer, mut drops) = rtrb::RingBuffer::<Swap>::new(4);
    let engine = build(&src("0.4"));
    let plan = engine.plan_migration(&active);
    let to = Some(with_encoder(choice.map(&engine)));
    assert!(swaps.push(Swap { engine, plan, map: to }).is_ok());

    // The time that both threads are told, since the test does not run at the pace of a sound card. Ordering
    // rationale: Relaxed. It only stamps messages; a stale one is a message a little older.
    let clock = Arc::new(AtomicU64::new(NS * 10));
    let stop = Arc::new(AtomicUsize::new(0));
    let (told, stopped) = (Arc::clone(&clock), Arc::clone(&stop));
    let sender = std::thread::spawn(move || {
        let mut n = 0_u32;
        // Ordering rationale: Relaxed, a lone flag.
        while stopped.load(Ordering::Relaxed) == 0 {
            let (t, key, x) = (told.load(Ordering::Relaxed), 40 + (n / 7 % 50) as u8, (n % 128) as u8);
            let message = match n % 7 {
                0 => [0x90, key, 100],
                1 => [0xB0, 0, x],
                2 => [0xE0, x, x],
                3 => [0xB0, 64, x],
                4 => [0x90 | (n % 16) as u8, key, 100],
                5 => [0xB0, 120 + x % 8, 0],
                _ => [0x80, key, 0],
            };
            // Some with a stamp of an hour ago or to come.
            let stamp = [t, t, 0, t + 3_600_000_000_000][(n / 7 % 4) as usize];
            port.take(stamp, t, &message);
            n += 1;
        }
        // What is last goes down and stays there, unless it was dropped or let go.
        let t = told.load(Ordering::Relaxed);
        (0..5000).for_each(|n| port.take(t, t, &[0x90, 40 + (n % 50) as u8, 100]));
    });

    let mut callback = rt_audio_callback(move |out: &mut [f32], at: &(usize, u64)| {
        if at.0 == 500 {
            commit_swap(&mut active, &mut swap_reader, &mut drop_writer, Some(&mut keyboard));
        }
        std::hint::black_box(now());
        keyboard.begin(BLOCK, at.1 + NS + 1_500_000, at.1);
        for part in out.chunks_mut(BLOCK / 2) {
            keyboard.play(&mut active, BLOCK / 2);
            active.step_block(part);
        }
    });
    let mut buf = [0.0_f32; BLOCK];
    let mut peak = 0.0_f32;
    for n in 0..2000 {
        if n == 1500 {
            stop.store(1, Ordering::Relaxed);
        }
        let t = NS * (10 + n as u64);
        clock.store(t, Ordering::Relaxed);
        callback(&mut buf, &(n, t));
        if n == 1500 {
            // Nothing takes from the ring now, so the last 5,000 cannot all have a place.
            while !sender.is_finished() {
                std::thread::yield_now();
            }
        }
        peak = buf.iter().fold(peak, |m, x| m.max(x.abs()));
    }
    let s = counts.summary();
    assert!(peak > 0.01, "the keys sound (peak {peak})");
    assert!(s.lost > 0 && s.messages > s.lost, "it was sent faster than it was taken: {s:?}");
    assert!(buf.iter().all(|x| x.abs() < 1e-6), "a key hangs: {s:?}");
    assert!(drops.pop().is_ok(), "the swap was committed");
}

/// A key that is down while a save puts another `note` process first, so that its own gets another number; odd stamps;
/// and the block's time as cpal gives it, with one reading that is out of reason.
#[test]
fn a_held_key_over_a_renumbering_save_steps_under_rtsan_clean() {
    use cpal::{OutputCallbackInfo, OutputStreamTimestamp, StreamInstant};
    use fugue_host::midi::{Choice, Counts, Keyboard, Port, heard, now};
    use std::sync::Arc;

    const BLOCK: usize = 128;
    const NS: u64 = BLOCK as u64 * 1_000_000_000 / 48_000;
    let v = "process v(note, gate) { out = gate }\nv -> out";
    let build = |s: &str| build_arrangement_from_module(&fugue_compiler::compile_to_module(s).expect("compile"), 48_000.0).expect("build");
    let mut active = build(v);
    let counts = Arc::new(Counts::default());
    let (mut port, ring) = Port::new(&counts);
    let mut choice = Choice::new(None);
    let mut keyboard = Keyboard::new(vec![ring], choice.map(&active), &mut active, Arc::clone(&counts));
    let (mut swaps, mut swap_reader) = rtrb::RingBuffer::<Swap>::new(1);
    let (mut drop_writer, _drops) = rtrb::RingBuffer::<Swap>::new(1);
    let engine = build(&format!("process first(note, gate) {{ out = gate * 0.25 }}\nfirst -> out\n{v}"));
    let plan = engine.plan_migration(&active);
    let map = Some(choice.map(&engine));
    assert!(swaps.push(Swap { engine, plan, map }).is_ok());

    let mut callback = rt_audio_callback(move |out: &mut [f32], (n, at, info): &(usize, u64, OutputCallbackInfo)| {
        if *n == 40 {
            commit_swap(&mut active, &mut swap_reader, &mut drop_writer, Some(&mut keyboard));
        }
        // Off macOS `heard` is `now`, which is not this test's clock.
        std::hint::black_box(now());
        let time = heard(info);
        keyboard.begin(BLOCK, if cfg!(target_os = "macos") { time } else { at + NS }, *at);
        keyboard.play(&mut active, BLOCK);
        active.step_block(out);
    });
    let mut buf = [0.0_f32; BLOCK];
    let mut ends = vec![];
    for n in 0..80 {
        let at = 5_000_000_000 + NS * n as u64;
        let instant = StreamInstant::from_nanos(if n == 3 { 0 } else { at + NS });
        match n {
            20 => port.take(at + 3_000_000_000, at, &[0x90, 60, 127]),
            60 => port.take(0, at, &[0x80, 60, 0]),
            _ => {}
        }
        callback(&mut buf, &(n, at, OutputCallbackInfo::new(OutputStreamTimestamp { callback: instant, playback: instant })));
        ends.push(buf[BLOCK - 1]);
    }
    assert_eq!([19, 39, 40, 59, 79].map(|n| ends[n]), [0.0, 1.0, 1.0, 1.0, 0.0]);
}

/// A save under a full table of encoders that moves their knobs, so that each is told its place: on a straight range, on a
/// logarithmic one, and on a range of one point, which a compiled patch may have and whose place is 0 / 0.
#[test]
fn encoders_are_told_their_places_at_a_save_under_rtsan_clean() {
    use fugue_host::midi::{Counts, Keyboard, Port};
    use fugue_midi::{Control, Map, Mode};
    use std::sync::Arc;

    const BLOCK: usize = 128;
    const NS: u64 = BLOCK as u64 * 1_000_000_000 / 48_000;
    let build = |a: &str, b: &str| {
        let src = format!("process v() {{\n a = param.lin(0, 1) {a}\n b = param.log(1, 100) {b}\n c = param.lin(0, 1) 1\n out = (a, b * c)\n}}\nv -> out");
        let mut module = fugue_compiler::compile_to_module(&src).expect("compile");
        let point = module.signal.params.params.iter_mut().find(|p| p.name == "v.c").expect("the knob");
        point.range = Some((1.0, 1.0));
        build_arrangement_from_module(&module, 48_000.0).expect("build")
    };
    let mut map = Map::default();
    // Controller 9 has a row for each knob, and 10, which nothing sends, the rest.
    for (i, (row, knob)) in map.controls.iter_mut().zip((0..3).cycle()).enumerate() {
        *row = Some(Control { channel: None, number: if i < 3 { 9 } else { 10 }, knob, from: 0.0, to: 1.0, mode: Mode::TwosComplement });
    }
    let (mut active, engine) = (build("0.5", "50"), build("0.25", "10"));
    let plan = engine.plan_migration(&active);
    let counts = Arc::new(Counts::default());
    let (mut port, ring) = Port::new(&counts);
    let mut keyboard = Keyboard::new(vec![ring], map.clone(), &mut active, Arc::clone(&counts));
    let (mut swaps, mut swap_reader) = rtrb::RingBuffer::<Swap>::new(1);
    let (mut drop_writer, mut drops) = rtrb::RingBuffer::<Swap>::new(1);
    assert!(swaps.push(Swap { engine, plan, map: Some(map) }).is_ok());

    let mut callback = rt_audio_callback(move |out: &mut [f32], (n, at): &(usize, u64)| {
        if *n == 10 {
            commit_swap(&mut active, &mut swap_reader, &mut drop_writer, Some(&mut keyboard));
        }
        keyboard.begin(BLOCK, at + NS, *at);
        keyboard.play(&mut active, BLOCK);
        active.step_block(out);
    });
    let mut buf = [0.0_f32; BLOCK * 2];
    for n in 0..40 {
        let at = 5_000_000_000 + NS * n as u64;
        if n == 11 {
            port.take(at, at, &[0xB0, 9, 1]);
        }
        callback(&mut buf, &(n, at));
    }
    assert!(drops.pop().is_ok(), "the swap was committed");
    // One step up from where the save put each.
    let step = 1.0 / 127.0;
    let want = [0.25 + step, 10.0 * fugue_kernel::math::pow(100.0, step)];
    let got = &buf[buf.len() - 2..];
    assert!(got.iter().zip(want).all(|(got, want)| (got - want).abs() < 1e-3 * want), "{got:?}, not {want:?}");
}
