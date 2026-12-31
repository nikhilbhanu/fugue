//! See `Cargo.toml`. The emulator writes a compiled patch into memory, calls
//! the functions below by address and reads `STATS`. What is `unsafe` here rests on it: it makes
//! one call at a time, with pointers from an earlier call or into memory that it has mapped.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::boxed::Box;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{addr_of, addr_of_mut, null_mut};
use fugue_eval::arrangement::{ArrangementEngine, Host, build_arrangement};
use fugue_module::Module;

// So that cargo links again when it changes.
const _: &[u8] = include_bytes!("../link.x");

/// The first free piece that is long enough gives its end, and neighbours are joined, as in
/// `host/bare-metal/support/heap.c`. Beside each block, whose size goes up to the next [`UNIT`], it
/// takes another for the upkeep that most allocators have and that one has not.
struct FirstFit;

const UNIT: usize = 16;

#[repr(C)]
struct Piece {
    size: usize,
    next: *mut Piece,
}

/// Bytes with the upkeep, but for `asked`, which is what the engine wrote.
#[repr(C)]
struct Stats {
    first: *mut Piece,
    live: usize,
    peak: usize,
    allocs: usize,
    asked: usize,
}

#[unsafe(no_mangle)]
static mut STATS: Stats = Stats { first: null_mut(), live: 0, peak: 0, allocs: 0, asked: 0 };

fn whole(l: Layout) -> usize {
    l.size().next_multiple_of(UNIT) + UNIT
}

/// Put `size` bytes at `at` among the free pieces.
unsafe fn give(at: *mut u8, size: usize) {
    unsafe {
        let (mut before, mut after) = (null_mut::<Piece>(), (*addr_of!(STATS)).first);
        while !after.is_null() && after.cast::<u8>() < at {
            (before, after) = (after, (*after).next);
        }
        let mut piece = at.cast::<Piece>();
        piece.write(Piece { size, next: after });
        if before.is_null() {
            (*addr_of_mut!(STATS)).first = piece;
        } else if before.cast::<u8>().add((*before).size) == at {
            (*before).size += size;
            piece = before;
        } else {
            (*before).next = piece;
        }
        if !after.is_null() && piece.cast::<u8>().add((*piece).size) == after.cast::<u8>() {
            (*piece).size += (*after).size;
            (*piece).next = (*after).next;
        }
    }
}

// SAFETY: one thread, no interrupts, and nothing in the engine is aligned to more than a unit.
unsafe impl GlobalAlloc for FirstFit {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.align() > UNIT || l.size() > isize::MAX as usize - 2 * UNIT {
            return null_mut();
        }
        let size = whole(l);
        unsafe {
            let s = &mut *addr_of_mut!(STATS);
            let mut link = addr_of_mut!(s.first);
            while !(*link).is_null() && (**link).size < size {
                link = addr_of_mut!((**link).next);
            }
            let piece = *link;
            if piece.is_null() {
                return null_mut();
            }
            (*piece).size -= size;
            let left = (*piece).size;
            if left == 0 {
                *link = (*piece).next;
            }
            s.live += size;
            s.peak = s.peak.max(s.live);
            s.allocs += 1;
            s.asked += l.size();
            piece.cast::<u8>().add(left)
        }
    }
    unsafe fn dealloc(&self, at: *mut u8, l: Layout) {
        unsafe {
            give(at, whole(l));
            (*addr_of_mut!(STATS)).live -= whole(l);
            (*addr_of_mut!(STATS)).asked -= l.size();
        }
    }
}

#[global_allocator]
static HEAP: FirstFit = FirstFit;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    trap()
}

/// The emulator stops here.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn trap() -> ! {
    loop {
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fw_heap(at: usize, len: usize) {
    unsafe { give(at as *mut u8, len / UNIT * UNIT) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fw_module(at: *const u8, len: usize) -> *mut Module {
    Module::from_bytes(unsafe { core::slice::from_raw_parts(at, len) }).map_or(null_mut(), |m| Box::into_raw(Box::new(m)))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fw_build(module: *const Module, block: usize) -> *mut ArrangementEngine {
    let host = Host { block, ..Host::default() };
    build_arrangement(unsafe { &*module }, host).map_or(null_mut(), |e| Box::into_raw(Box::new(e)))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fw_arity(engine: *const ArrangementEngine) -> usize {
    unsafe { (*engine).output_arity() }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fw_block(engine: *mut ArrangementEngine, live: *const f32, frames: usize, out: *mut f32, len: usize) {
    unsafe {
        let live = core::slice::from_raw_parts(live, frames);
        (*engine).step_block_live(live, core::slice::from_raw_parts_mut(out, len))
    }
}

#[cfg(feature = "hot-swap")]
#[unsafe(no_mangle)]
unsafe extern "C" fn fw_swap(new: *mut ArrangementEngine, old: *mut ArrangementEngine) {
    unsafe {
        let plan = (*new).plan_migration(&*old);
        (*new).apply_migration(&mut *old, &plan);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn _start() -> usize {
    addr_of!(STATS) as usize
}
