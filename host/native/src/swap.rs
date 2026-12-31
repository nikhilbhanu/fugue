//! Hot-swap plumbing for the `play_fugue_file` audio path.
//!
//! 1. **`run_watcher`** — runs on a dedicated thread. Polls the `.fugue`
//!    file every 200 ms; on change, recompiles, builds the successor
//!    [`ArrangementEngine`], plans its DSP-state migration (docs/DESIGN.md
//!    "Hot-swap DSP state migration") and pushes a [`Swap`] onto the swap
//!    queue. Also drains the audio thread's defer-drop queue so old engines
//!    are released off the audio path.
//!
//! 2. **`commit_swap`** — runs on the audio thread. Pops a pending swap,
//!    carries the transport, applies the migration, replaces the active
//!    engine and pushes the old one onto the defer-drop queue. RT-safe:
//!    `apply_migration` only `mem::swap`s node state, and the rest is
//!    `mem::replace` and an `rtrb` pop and push: no allocation, no lock,
//!    no syscall.
//!
//! The planner needs the engine it succeeds, which lives on the audio
//! thread, so the watcher keeps a second build of the current source as its
//! stand-in: the same module builds the same voices, nodes and ports.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use fugue_eval::arrangement::{ArrangementEngine, Host, Migration, build_arrangement};
use fugue_module::SAMPLE_RATE;
use rtrb::{Consumer, Producer};

use crate::midi::{Choice, Keyboard};
use crate::play::{MAX_FRAMES, PlayError, load_source, locate, note_unheard};

/// An engine and its migration plan. Shipped to the audio thread as the
/// successor; shipped back, holding the outgoing engine, for the watcher
/// to drop (dropping either on the audio thread would call `free`).
pub struct Swap {
    pub engine: ArrangementEngine,
    pub plan: Migration,
    /// What a MIDI device plays in `engine`, by its numbers, if one is listened to.
    pub map: Option<fugue_midi::Map>,
}

/// What the watcher rebuilds against: whether there is a live input, the widest output the audio
/// thread's buffers take.
#[derive(Debug, Clone, Copy, Default)]
pub struct Build {
    pub input: bool,
    pub out_cap: usize,
}

impl Build {
    /// Build `module` for playback. With an input, a patch that has no `live`
    /// is an error.
    pub fn engine(&self, module: &fugue_module::Module) -> Result<ArrangementEngine, PlayError> {
        let host = Host { sample_rate: SAMPLE_RATE as f32, block: MAX_FRAMES, ..Host::default() };
        let engine = build_arrangement(module, host).map_err(PlayError::Engine)?;
        if self.input && !engine.manifest().live {
            return Err(PlayError::NoLive);
        }
        Ok(engine)
    }
}

/// Watcher poll interval: short enough that a save is heard at once, long
/// enough that the polling costs nothing.
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Run the file-watcher loop: the path being watched, its `file_stamp` from
/// before the playing source was read (`last_seen`), the stand-in for the
/// playing engine (`current`), which of its processes a MIDI device plays, the
/// swap queue writer, and the defer-drop
/// queue reader. Loops forever; a reload that fails is reported once, and
/// the last good patch keeps playing.
pub fn run_watcher(
    path: PathBuf,
    mut last_seen: Stamp,
    build: Build,
    mut current: ArrangementEngine,
    mut choice: Option<Choice>,
    mut swap_writer: Producer<Swap>,
    mut drop_reader: Consumer<Swap>,
) {
    loop {
        std::thread::sleep(POLL_INTERVAL);

        // Drain old engines + spent plans deferred from the audio thread.
        // Dropping them here is fine — we are not the audio thread, so
        // the destructors' `free` calls don't trip rtsan.
        while let Ok(defunct) = drop_reader.pop() {
            drop(defunct);
        }

        let stamp = file_stamp(&path);
        if stamp == last_seen {
            continue;
        }
        // The audio thread is behind: the save stays unseen, for the next poll.
        if swap_writer.is_full() {
            continue;
        }
        last_seen = stamp;

        let t0 = Instant::now();
        match build_successor(&path, build, &current) {
            Ok((mut swap, next)) => {
                note_unheard(&swap.engine);
                let mut chosen = choice.clone();
                swap.map = chosen.as_mut().map(|c| c.map(&swap.engine));
                if swap_writer.push(swap).is_ok() {
                    current = next;
                    match chosen.as_ref().map(|c| &c.said) {
                        said if said == choice.as_ref().map(|c| &c.said) => {}
                        Some(Ok(text)) => eprintln!("{text}"),
                        Some(Err(why)) => eprintln!("note: {why}"),
                        None => {}
                    }
                    choice = chosen;
                    eprintln!("[hot-swap] queued {} ({}ms)", path.display(), t0.elapsed().as_millis());
                }
            }
            Err(e) => eprintln!("[hot-swap] still playing the last version that loaded; {e}"),
        }
    }
}

/// Errors that can prevent a hot reload. The watcher logs and continues
/// — none of these are fatal to the audio session.
#[derive(Debug)]
pub enum ReloadError {
    /// The file could not be read, does not compile, does not build, or no
    /// longer takes the live input.
    Load(PlayError),
    TooWide { cap: usize, new: usize },
}

impl std::fmt::Display for ReloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReloadError::Load(e @ PlayError::Compile(_)) => write!(f, "the edit is rejected:\n{e}"),
            ReloadError::Load(e) => write!(f, "{e}"),
            ReloadError::TooWide { cap, new } => write!(
                f,
                "{new} output(s) is wider than the {cap} the player started with — restart it"
            ),
        }
    }
}

/// Build the successor of `current` from the source at `path`, plan its
/// migration, and build the watcher's next stand-in. Off the audio thread:
/// this allocates.
pub fn build_successor(
    path: &Path,
    build: Build,
    current: &ArrangementEngine,
) -> Result<(Swap, ArrangementEngine), ReloadError> {
    let (src, module) = load_source(path).map_err(ReloadError::Load)?;
    let located = |e| match e {
        PlayError::Engine(e) => ReloadError::Load(locate(&src, e)),
        e => ReloadError::Load(e),
    };
    let engine = build.engine(&module).map_err(located)?;
    let new = engine.output_arity();
    if new > build.out_cap {
        return Err(ReloadError::TooWide { cap: build.out_cap, new });
    }
    // A port-width edit (`audio` ↔ `(audio, audio)`) is a hard cut that
    // carries nothing into the re-widened voice (docs/DESIGN.md §17);
    // `plan_migration` leaves that voice out of the plan.
    let plan = engine.plan_migration(current);
    let next = build.engine(&module).map_err(located)?;
    Ok((Swap { engine, plan, map: None }, next))
}

/// What `file_stamp` gives.
pub type Stamp = Option<(SystemTime, u64)>;

/// What the watcher compares between polls: the modification time and the
/// length, so a save inside a coarse filesystem clock tick that changes the
/// file's size is still seen. `None` while the file is missing (an editor
/// that saves by rename can leave a moment without it).
pub(crate) fn file_stamp(path: &Path) -> Stamp {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Execute a pending hot-swap on the audio thread. Pops one [`Swap`] from
/// the swap queue; if a swap is pending, carries the transport and migrates
/// DSP state from `active` into the successor, replaces `active` with it,
/// and pushes the outgoing engine (with its spent plan) onto `drop_writer`
/// for the watcher thread to release. `keyboard` goes on in the successor, whose keys that are
/// down came with the migration.
///
/// Every swap is a hard cut (the native player has no crossfade). A knob keeps
/// what a `set` line gave it until the save edits its default.
///
/// RT-safe: `restore_transport` and `apply_migration` copy and `mem::swap`
/// only, and the queues are a single rtrb `push`/`pop` each. No
/// allocation, no lock, no syscall. The audio thread calls this at the
/// top of every callback.
///
/// Returns `true` if a swap occurred this call.
#[inline]
pub fn commit_swap(
    active: &mut ArrangementEngine,
    swap_reader: &mut Consumer<Swap>,
    drop_writer: &mut Producer<Swap>,
    keyboard: Option<&mut Keyboard>,
) -> bool {
    let Ok(Swap { mut engine, plan, map }) = swap_reader.pop() else {
        return false;
    };
    engine.restore_transport(active.transport_snapshot());
    engine.apply_migration(active, &plan);
    if let (Some(keyboard), Some(map)) = (keyboard, map) {
        keyboard.rebuilt(active, &mut engine, map);
    }
    let old = std::mem::replace(active, engine);
    // The drop queue is sized (64) to absorb a burst of rapid saves within
    // one 200ms watcher poll. If it is full anyway (watcher far behind), the
    // outgoing engine is leaked rather than freed here, on the audio thread.
    if let Err(rtrb::PushError::Full(defunct)) = drop_writer.push(Swap { engine: old, plan, map: None }) {
        std::mem::forget(defunct);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILD: Build = Build { input: true, out_cap: 2 };

    fn engine(src: &str) -> ArrangementEngine {
        BUILD.engine(&fugue_compiler::compile_to_module(src).unwrap()).unwrap()
    }

    fn swap_to(old: &str, new: &[u8], build: Build) -> Result<(Swap, ArrangementEngine), ReloadError> {
        let file = tempfile::Builder::new().suffix(".fugue").tempfile().unwrap();
        std::fs::write(file.path(), new).unwrap();
        build_successor(file.path(), build, &engine(old))
    }

    /// Widening or narrowing a port while the player runs is a hard cut
    /// (docs/DESIGN.md §17); a successor wider than the player's buffers is
    /// refused by name, and so is one with no input for a live `--input`.
    #[test]
    fn a_port_width_edit_is_a_hard_cut_on_the_live_reload() {
        let narrow = "process main(in: audio) { out = in |> lpf(2kHz, 0.7) }\nlive -> main\nmain -> out";
        let wide = "process main(in: (audio, audio)) { out = in |> lpf(2kHz, 0.7) }\nlive -> main\nmain -> out";
        for (from, to, arity) in [(narrow, wide, 2), (wide, narrow, 1)] {
            let (swap, _) = swap_to(from, to.as_bytes(), BUILD).map_err(|e| e.to_string()).expect("accepted");
            assert!(swap.plan.structural, "a width edit is a hard cut");
            assert_eq!(swap.engine.output_arity(), arity);
        }
        let err = swap_to(narrow, wide.as_bytes(), Build { out_cap: 1, ..BUILD }).err().expect("too wide");
        assert_eq!(err.to_string(), "2 output(s) is wider than the 1 the player started with — restart it");
        let err = swap_to(narrow, b"process main() { out = sine(220Hz) }\nmain -> out", BUILD).err().expect("no input");
        assert_eq!(err.to_string(), "this patch has no audio input: route it with `live -> <process>`");
    }

    /// An edit that does not load leaves the old patch playing and says why
    /// in one report: a syntax error with its caret, a pattern atom that is
    /// not a note at its place, a file that is not UTF-8, a file that is
    /// gone (an editor saving by rename), and one that no longer takes the
    /// live input.
    #[test]
    fn a_reload_that_fails_says_why() {
        let old = "process main(in: audio) { out = in }\nlive -> main\nmain -> out";
        let msg = |new: &[u8]| swap_to(old, new, BUILD).err().expect("refused").to_string();
        let syntax = msg(b"process main(in: audio) { out = in |> }");
        assert!(syntax.starts_with("the edit is rejected:\nerror: ") && syntax.contains("line 1, col"), "{syntax}");
        let atom = msg(b"tempo = 120bpm\nprocess main(in: audio, note, gate) { out = in * ar(1ms, 5ms, gate) }\n\"zz9\" -> main\nlive -> main");
        assert!(atom.contains("`zz9` is not a number or note name") && atom.contains("line 3, col 2"), "{atom}");
        let bytes = msg(b"process main(in: audio) { out = in } // \xff");
        assert!(bytes.starts_with("cannot read ") && bytes.contains("UTF-8"), "{bytes}");
        let gone = build_successor(Path::new("/nonexistent/x.fugue"), BUILD, &engine(old)).err().unwrap().to_string();
        assert!(gone.starts_with("cannot read /nonexistent/x.fugue: "), "{gone}");
        let unrouted = msg(b"process main(in: audio) { out = in }\nprocess s() { out = sine(1Hz) }\ns -> main\nmain -> out");
        assert_eq!(unrouted, "this patch has no audio input: route it with `live -> <process>`");
    }

    /// The watcher sees a save that keeps the modification time but changes
    /// the length, and sees the file go and come back.
    #[test]
    fn the_file_stamp_tracks_length_and_absence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.fugue");
        assert_eq!(file_stamp(&path), None);
        std::fs::write(&path, "a").unwrap();
        let one = file_stamp(&path).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(2).unwrap();
        f.set_modified(one.0).unwrap();
        assert_eq!(file_stamp(&path), Some((one.0, 2)));
    }

    /// A process whose output is `level`, so that a test can tell which save it has.
    fn level(level: &str) -> String {
        format!("process main() {{ out = {level} }}\nmain -> out")
    }

    /// The next swap that the watcher queues, by its [`level`]; `None` if there is none in 20 polls.
    fn heard(swaps: &mut Consumer<Swap>) -> Option<f32> {
        for _ in 0..200 {
            if let Ok(mut swap) = swaps.pop() {
                let mut out = [0.0];
                swap.engine.step_block(&mut out);
                return Some(out[0]);
            }
            std::thread::sleep(POLL_INTERVAL / 10);
        }
        None
    }

    /// A save that finds the queue full is queued once there is room.
    #[test]
    fn a_save_that_meets_a_full_queue_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.fugue");
        std::fs::write(&path, level("0.5")).unwrap();
        let build = Build { out_cap: 2, ..Build::default() };
        let current = build.engine(&load_source(&path).unwrap().1).unwrap();
        let (tx, mut swaps) = rtrb::RingBuffer::<Swap>::new(1);
        let (_drops, dropped) = rtrb::RingBuffer::<Swap>::new(1);
        let (watched, stamp) = (path.clone(), file_stamp(&path));
        std::thread::spawn(move || run_watcher(watched, stamp, build, current, None, tx, dropped));
        std::fs::write(&path, level("0.25")).unwrap();
        (0..200).take_while(|_| swaps.is_empty()).for_each(|_| std::thread::sleep(POLL_INTERVAL / 10));
        std::fs::write(&path, level("0.125")).unwrap();
        // Long enough for the watcher to have met it with the queue full.
        std::thread::sleep(POLL_INTERVAL * 5);
        assert_eq!(heard(&mut swaps), Some(0.25));
        assert_eq!(heard(&mut swaps), Some(0.125));
    }

    /// A save made after the player read the file and before the watcher runs is heard.
    #[test]
    fn a_save_before_the_watcher_starts_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.fugue");
        std::fs::write(&path, level("0.5")).unwrap();
        let stamp = file_stamp(&path);
        let build = Build { out_cap: 2, ..Build::default() };
        let current = build.engine(&load_source(&path).unwrap().1).unwrap();
        std::fs::write(&path, level("0.25")).unwrap();
        let (tx, mut swaps) = rtrb::RingBuffer::<Swap>::new(1);
        let (_drops, dropped) = rtrb::RingBuffer::<Swap>::new(1);
        std::thread::spawn(move || run_watcher(path, stamp, build, current, None, tx, dropped));
        assert_eq!(heard(&mut swaps), Some(0.25));
    }

    /// On the audio thread a width edit carries neither node state nor the
    /// voice's sample clock: the swapped-in engine renders as if just built.
    #[test]
    fn a_fresh_commit_carries_nothing() {
        let src = |port| format!("process main(in: {port}) {{ out = in * 0.0 + tremolo(sine(330Hz), 5Hz, 0.5) }}\nlive -> main\nmain -> out");
        let mut active = engine(&src("audio"));
        let mut out = [0.0_f32; 256];
        for _ in 0..8 {
            active.step_block(&mut out[..128]);
        }
        let (swap, _) =
            swap_to(&src("audio"), src("(audio, audio)").as_bytes(), BUILD).map_err(|e| e.to_string()).unwrap();
        let (mut sw, mut sr) = rtrb::RingBuffer::<Swap>::new(1);
        let (mut dw, _dr) = rtrb::RingBuffer::<Swap>::new(1);
        let _ = sw.push(swap);
        assert!(commit_swap(&mut active, &mut sr, &mut dw, None));
        let mut fresh = engine(&src("(audio, audio)"));
        let (mut a, mut b) = ([0.0_f32; 256], [0.0_f32; 256]);
        for _ in 0..4 {
            active.step_block(&mut a);
            fresh.step_block(&mut b);
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
    }

    /// A save goes on at the bar the music has reached, also one that puts
    /// another piece in the file: this one's only note is in the first of four
    /// cycles, so swapped in after one cycle it is silent until the fifth.
    /// (The page starts a replaced document at its beginning; a file says only
    /// what it holds, not how it came to.)
    #[test]
    fn another_piece_saved_over_the_file_goes_on_at_the_bar_reached() {
        let build = Build { out_cap: 2, ..Build::default() };
        let old = "tempo = 120bpm\nprocess a() { out = sine(220Hz) * 0.5 }\na -> out";
        let new = "tempo = 120bpm\nprocess p(note, gate, trig) { out = sine(note) * adsr(1ms, 9ms, 1, 9ms, gate, trig) * 0.5 }\n\"<a4 ~ ~ ~>\" -> p\np -> out";
        // The peak of one cycle of two seconds.
        let cycle = |engine: &mut ArrangementEngine| {
            let mut out = [0.0_f32; 128];
            (0..750).fold(0.0_f32, |peak, _| {
                engine.step_block(&mut out);
                out.iter().fold(peak, |p, x| p.max(x.abs()))
            })
        };
        let engine = |src| build.engine(&fugue_compiler::compile_to_module(src).unwrap()).unwrap();
        let mut active = engine(old);
        cycle(&mut active);
        let file = tempfile::Builder::new().suffix(".fugue").tempfile().unwrap();
        std::fs::write(file.path(), new).unwrap();
        let (swap, _) = build_successor(file.path(), build, &active).map_err(|e| e.to_string()).unwrap();
        let (mut sw, mut sr) = rtrb::RingBuffer::<Swap>::new(1);
        let (mut dw, _dr) = rtrb::RingBuffer::<Swap>::new(1);
        let _ = sw.push(swap);
        assert!(commit_swap(&mut active, &mut sr, &mut dw, None));
        assert!(cycle(&mut engine(new)) > 0.4, "from its beginning it is heard at once");
        for n in 2..=4 {
            assert_eq!(cycle(&mut active), 0.0, "cycle {n}");
        }
        assert!(cycle(&mut active) > 0.4, "and round to its note");
    }

    /// A `set` line holds across a save, until the save edits that knob's
    /// default: the page's rule (`tests/sessions/swap-knob.session`).
    #[test]
    fn a_set_knob_holds_across_a_save() {
        let src = |k: u32, gain: &str| format!("process main(in: audio) {{\n k = param.lin(0, 100) {k}\n out = in + k * {gain}\n}}\nlive -> main\nmain -> out");
        let old = src(25, "1.0");
        for (new, want) in [(src(25, "1.00"), 90.0), (src(60, "1.0"), 60.0)] {
            let mut active = engine(&old);
            active.set_param("main.k", 90.0).unwrap();
            let (swap, _) = swap_to(&old, new.as_bytes(), BUILD).map_err(|e| e.to_string()).unwrap();
            let (mut sw, mut sr) = rtrb::RingBuffer::<Swap>::new(1);
            let (mut dw, _dr) = rtrb::RingBuffer::<Swap>::new(1);
            let _ = sw.push(swap);
            assert!(commit_swap(&mut active, &mut sr, &mut dw, None));
            let mut out = [0.0_f32; 1];
            active.step_block(&mut out);
            assert_eq!(out[0], want);
        }
    }
}
