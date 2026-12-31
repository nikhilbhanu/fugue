//! A machine that runs out of memory while it reads a compiled patch or builds an
//! engine from it refuses the patch (docs/DESIGN.md §21). A Rust allocation that is
//! not asked for with `try_reserve` ends the program instead, and this test with it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use fugue_eval::BuildError;
use fugue_eval::arrangement::{Host, build_arrangement};
use fugue_eval::footprint::{Sizes, footprint, peak};
use fugue_module::Module;
use fugue_module::wire::WireError;

/// A heap of one thread's own, so that the tests do not count each other.
#[derive(Clone, Copy)]
struct Heap {
    /// How many bytes there are, how many are out, and the most that ever were.
    size: usize,
    used: usize,
    peak: usize,
    /// Refuse the allocation that comes after so many of [`LARGE`] bytes or more.
    refuse: Option<usize>,
}

const ENDLESS: Heap = Heap { size: usize::MAX, used: 0, peak: 0, refuse: None };
/// The build asks for as much as this in ways that may fail, once it has started.
const LARGE: usize = 4096;

thread_local! {
    static HEAP: Cell<Heap> = const { Cell::new(ENDLESS) };
    /// How many allocations are in [`TRACE`], if this thread is to put them there.
    static TRACED: Cell<Option<usize>> = const { Cell::new(None) };
}
/// What was out after each allocation.
static TRACE: [AtomicUsize; 1 << 14] = [const { AtomicUsize::new(0) }; 1 << 14];

/// What a block costs: 16 bytes for its own upkeep, and its size to the next 16.
fn cost(layout: Layout) -> usize {
    layout.size().next_multiple_of(16) + 16
}

struct Limited;

// SAFETY: every block comes from `System` and goes back to it.
unsafe impl GlobalAlloc for Limited {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut heap = HEAP.get();
        if heap.used + cost(layout) > heap.size {
            return null_mut();
        }
        if layout.size() >= LARGE && let Some(left) = &mut heap.refuse {
            if *left == 0 {
                HEAP.set(Heap { refuse: None, ..heap });
                return null_mut();
            }
            *left -= 1;
        }
        heap.used += cost(layout);
        heap.peak = heap.peak.max(heap.used);
        HEAP.set(heap);
        if let Some(n) = TRACED.get() {
            TRACE[n].store(heap.used, SeqCst);
            TRACED.set(Some(n + 1));
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // A block from before the heap was limited may come back to it.
        HEAP.set(Heap { used: HEAP.get().used.saturating_sub(cost(layout)), ..HEAP.get() });
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Limited = Limited;

/// `f` on a heap that starts empty, and the heap as it was left.
fn on<T>(heap: Heap, f: impl FnOnce() -> T) -> (T, Heap) {
    HEAP.set(heap);
    let out = f();
    (out, HEAP.replace(ENDLESS))
}

/// `f`, and what was out after each allocation it made, in a heap with no room for the
/// first thing `has_room` asks for.
fn noted(f: impl FnOnce()) -> Vec<usize> {
    TRACED.set(Some(0));
    on(Heap { size: 12 << 20, ..ENDLESS }, f);
    let n = TRACED.replace(None).unwrap();
    TRACE[..n].iter().map(|used| used.load(SeqCst)).collect()
}

/// The compiled bytes of each patch: the flagship, one that is mostly delays, one
/// with a buffer for every grain, and one that is small.
fn patches() -> Vec<(&'static str, Vec<u8>)> {
    let names = ["examples/songs/undertow", "crates/fugue-compiler/library/rig/shoegaze", "examples/effects/grains", "examples/effects/comb-filter"];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    names.map(|name| {
        let source = std::fs::read_to_string(root.join(name).with_extension("fugue")).unwrap();
        (name, fugue_compiler::compile_to_module(&source).unwrap().to_bytes())
    }).into()
}

const FRAMES: usize = 1024;

/// Read and build and play: the first samples, or that there was no room.
fn play(bytes: &[u8], host: Host) -> Option<[f32; 2 * FRAMES]> {
    let module = match Module::from_bytes(bytes) {
        Err(WireError::Memory) => return None,
        read => read.unwrap(),
    };
    let mut engine = match build_arrangement(&module, host) {
        Err(BuildError::Memory { .. }) => return None,
        built => built.unwrap(),
    };
    let mut out = [0.0; 2 * FRAMES];
    engine.step_block(&mut out[..FRAMES * engine.output_arity()]);
    Some(out)
}

/// For every allocation there is, a heap that ends one byte short of it.
#[test]
fn a_heap_that_ends_anywhere_is_a_refusal() {
    for (name, bytes) in patches() {
        let want = play(&bytes, Host::default()).unwrap();
        let mut ends = noted(|| _ = play(&bytes, Host::default()));
        ends.sort_unstable();
        ends.dedup();
        let peak = *ends.last().unwrap();
        let (mut refused, mut least) = (0, usize::MAX);
        for size in ends.iter().map(|end| end - 1).chain([peak]) {
            match on(Heap { size, ..ENDLESS }, || play(&bytes, Host::default())).0 {
                Some(got) => {
                    assert!(got == want, "{name} sounds different in {size} bytes");
                    least = least.min(size);
                }
                None => {
                    assert!(size < least, "{name}: {least} bytes are enough and {size} are not");
                    refused += 1;
                }
            }
        }
        println!("{name}: {} allocations, {refused} heaps refused, {least} bytes enough", ends.len());
        assert!(refused > 10 && least <= peak, "{name}: {refused} refused, {least} of {peak} enough");
    }
}

/// What the build asks for in advance covers what it then takes, an allocator's upkeep
/// and all, on every example and library item. With what is out as it asks, it is the most there
/// ever is, and `footprint::peak`, which `--fits` goes by, is that: never under by more
/// than a name, and at most 10% and 2 KB over.
#[test]
fn what_is_asked_for_is_enough() {
    // What was out when the build last asked, and how much it asked for.
    thread_local!(static ASKED: Cell<(usize, usize)> = const { Cell::new((0, usize::MAX)) });
    fn took() -> (usize, usize) {
        let (before, asked) = ASKED.get();
        (HEAP.get().peak - before, asked)
    }
    let room = |bytes: usize| {
        let (took, asked) = took();
        assert!(took <= asked, "{took} bytes taken to look at the module, {asked} asked for");
        let used = HEAP.get().used;
        ASKED.set((used, bytes));
        HEAP.set(Heap { peak: used, ..HEAP.get() });
        true
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (mut dirs, mut checked) = (vec![root.join("examples"), root.join("crates/fugue-compiler/library")], 0);
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "fugue") {
                let module = fugue_compiler::compile_to_module(&std::fs::read_to_string(&path).unwrap()).unwrap();
                ASKED.set((0, usize::MAX));
                let ((took, asked), _) = on(ENDLESS, || {
                    let engine = build_arrangement(&module, Host { room, ..Host::default() });
                    assert!(engine.is_ok());
                    took()
                });
                assert!(took <= asked, "{}: {took} bytes taken to build it, {asked} asked for", path.display());
                let (most, here) = (ASKED.get().0 + asked, Sizes::HERE);
                let said = peak(&module, &footprint(&module, Host::default(), &here).unwrap(), &here);
                // Beside the graphs, which are counted, there is a name for the refusal to say.
                assert!(said + 64 >= most && said as f64 <= most as f64 * 1.1 + 2e3, "{}: {said} counted at the peak, {most} there", path.display());
                checked += 1;
            }
        }
    }
    assert!(checked > 70, "{checked}");
}

/// There was room when the build asked, and then one large allocation fails all the
/// same: memory in pieces, or another thread. Each in turn.
#[test]
fn a_large_allocation_that_fails_later_is_a_refusal() {
    // The build asks twice: before it looks at the module, and before it builds.
    thread_local!(static ASKED: Cell<usize> = const { Cell::new(0) });
    thread_local!(static FAIL: Cell<Option<usize>> = const { Cell::new(None) });
    let room = |_: usize| {
        ASKED.set(ASKED.get() + 1);
        if ASKED.get() == 2 {
            HEAP.set(Heap { refuse: FAIL.get(), ..HEAP.get() });
        }
        true
    };
    for (name, bytes) in patches() {
        let mut large = 0;
        loop {
            ASKED.set(0);
            FAIL.set(Some(large));
            let (played, heap) = on(ENDLESS, || play(&bytes, Host { room, ..Host::default() }));
            assert_eq!(ASKED.get(), 2);
            if heap.refuse.is_some() {
                assert!(played.is_some());
                break;
            }
            assert!(played.is_none(), "{name} plays without its large allocation {large}");
            large += 1;
        }
        println!("{name}: each of {large} large allocations refused in turn");
        assert!(large > 0);
    }
}

/// The same for the reader, which asks for nothing in advance.
#[test]
fn a_patch_that_cannot_be_unpacked_is_a_refusal() {
    for (name, bytes) in patches() {
        let mut large = 0;
        while let (read, Heap { refuse: None, .. }) = on(Heap { refuse: Some(large), ..ENDLESS }, || Module::from_bytes(&bytes)) {
            assert_eq!(read, Err(WireError::Memory), "{name}: {large}");
            large += 1;
        }
        println!("{name}: each of {large} large allocations of the reader refused in turn");
    }
}
