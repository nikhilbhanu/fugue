//! An engine that goes leaves nothing behind: a song holds the same bytes on
//! every visit, whatever played before it. The size of wasm memory cannot say
//! so: it moves with the allocator's gaps, and a kilobyte leaked at each
//! switch does not show in it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use fugue_wasm::Engine;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

/// The system allocator, counting what this thread holds and how often it asked.
struct Counting;

fn count(bytes: isize) {
    let _ = LIVE.try_with(|live| live.set(live.get() + bytes));
    let _ = CALLS.try_with(|calls| calls.set(calls.get() + 1));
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

const SONGS: [&str; 6] = [
    include_str!("../../../examples/songs/undertow.fugue"),
    include_str!("../../../examples/songs/slipstream.fugue"),
    include_str!("../../../examples/songs/stillwater.fugue"),
    include_str!("../../../examples/songs/funk-break.fugue"),
    include_str!("../../../examples/songs/scratch-jam.fugue"),
    include_str!("../../../examples/songs/batteries.fugue"),
];

fn play(engine: &mut Engine) {
    for _ in 0..4 {
        engine.render(128, false);
    }
}

#[test]
fn a_song_holds_the_same_bytes_on_every_visit() {
    let mut playing = Engine::try_new(SONGS[5]).expect("builds");
    let mut held = [None; SONGS.len()];
    for visit in 0..60 {
        // Every song, in an order that puts each after different ones.
        let song = (visit * 5 + visit / 6) % SONGS.len();
        let mut next = Engine::try_new(SONGS[song]).expect("builds");
        play(&mut playing);
        playing = next;
        play(&mut playing);
        // Edits: one that keeps every node, one that adds a voice and takes it
        // out again, one that does not compile, and one never committed.
        let added = format!("{}\nprocess extra {{ out = sine(220Hz) * 0.01 }}\nextra -> out\n", SONGS[song]);
        for source in [SONGS[song], &added, SONGS[song]] {
            next = playing.try_build_successor(source).expect("builds");
            next.migrate_from(&mut playing);
            playing = next;
            play(&mut playing);
        }
        assert!(playing.try_build_successor("process main {").is_err());
        drop(playing.try_build_successor(&added).expect("builds"));
        let live = LIVE.get();
        let first = *held[song].get_or_insert(live);
        assert_eq!(live, first, "visit {visit}, song {song}: {live} bytes live, {first} on its first visit");
    }
    assert!(held.iter().all(Option::is_some));
}

/// In the page the block that swaps is a block to play, and so is the one that drops: the worklet
/// has no other thread. The swap leaves its plan and the buffers with the engine that goes, and
/// they are freed with the rest of it, a part a block. Shown to fail with the plan dropped by
/// `migrate_from`, and with the buffers dropped by `retire`.
#[test]
fn the_block_that_swaps_frees_nothing() {
    for edit in ["", "\nprocess extra { out = sine(220Hz) * 0.01 }\nextra -> out\n"] {
        let mut old = Engine::try_new(SONGS[0]).expect("builds");
        let mut next = old.try_build_successor(&format!("{}{edit}", SONGS[0])).expect("builds");
        play(&mut old);
        let before = CALLS.get();
        next.migrate_from(&mut old);
        let mut gone = old.retire();
        assert_eq!(CALLS.get(), before, "the heap was asked in the swap");
        while gone.drop_some() {}
    }
}
