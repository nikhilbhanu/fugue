//! What a library without `std` has to bring, and gets from the host: memory, and a way out
//! of a panic (`support/guard.c`).

use core::alloc::{GlobalAlloc, Layout};
use core::ffi::{c_int, c_void};
use core::panic::PanicInfo;

use crate::text::Text;

unsafe extern "C" {
    fn fugue_host_alloc(bytes: usize, align: usize) -> *mut c_void;
    fn fugue_host_free(block: *mut c_void, bytes: usize, align: usize);
    fn fugue_guard(run: unsafe extern "C" fn(*mut c_void), with: *mut c_void) -> c_int;
    fn fugue_escape();
}

struct HostMemory;

#[global_allocator]
static HOST: HostMemory = HostMemory;

// SAFETY: `fugue.h` asks of the host what `GlobalAlloc` asks of an allocator.
unsafe impl GlobalAlloc for HostMemory {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the host's own function; nothing here is aligned to more than the 16 that `fugue.h` promises.
        unsafe { fugue_host_alloc(layout.size(), layout.align()) }.cast()
    }
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: the caller's word that the block came from `alloc` with this layout.
        unsafe { fugue_host_free(block.cast(), layout.size(), layout.align()) }
    }
}

/// What the last panic said.
static SAID: Text = Text::new();

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    match info.location() {
        Some(at) => SAID.write(format_args!("{} ({}:{})", info.message(), at.file(), at.line())),
        None => SAID.write(format_args!("{}", info.message())),
    }
    // SAFETY: jumps to the innermost guard, whose frame is still there: all that can panic
    // runs in `guarded`. The frames between are forgotten, which leaks what they own. Rust
    // does not promise that a jump over such frames works: this relies on it, and
    // `tests/abi.c` makes the jump.
    unsafe { fugue_escape() };
    loop {
        core::hint::spin_loop();
    }
}

/// Run `f`. If it panics, what it said is in `why`.
pub fn guarded<T, F: FnOnce() -> T>(why: &Text, f: F) -> Option<T> {
    unsafe extern "C" fn run<T, F: FnOnce() -> T>(with: *mut c_void) {
        // SAFETY: `with` is the pair below, which outlives the call.
        let (f, result) = unsafe { &mut *with.cast::<(Option<F>, Option<T>)>() };
        *result = f.take().map(|f| f());
    }
    let mut pair = (Some(f), None);
    // SAFETY: `run` is made for this pair, and nothing else has it.
    if unsafe { fugue_guard(run::<T, F>, (&raw mut pair).cast()) } != 0 {
        why.write(format_args!("{SAID}"));
        return None;
    }
    pair.1
}
