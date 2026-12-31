//! The engine behind a C interface. `include/fugue.h` says what each call does and who may
//! make it; this is how that is kept.
//!
//! An engine has two owners, one at a time: the call that loads a patch, and all the others.
//! The others count themselves in and out ([`Engine::enter`]), and a load waits for the count
//! to be nothing. What a hand does to a loaded patch goes to atomics that the audio
//! callback reads at the start of a block, so no call here takes a lock.
//!
//! Everything that could panic runs in `guarded`, so nothing unwinds into C: a load that
//! panics is refused, and a block that does is silence.

#![cfg_attr(not(feature = "std"), no_std)]
#![warn(clippy::undocumented_unsafe_blocks, clippy::std_instead_of_core, clippy::std_instead_of_alloc, clippy::alloc_instead_of_core)]
extern crate alloc;

#[cfg(not(feature = "std"))]
mod bare;
mod patch;
mod text;

use alloc::{boxed::Box, vec::Vec};
use core::cell::UnsafeCell;
use core::ffi::{c_char, c_void};
use core::ops::Deref;
use core::ptr::{null_mut, slice_from_raw_parts_mut};
use core::slice;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

#[cfg(not(feature = "std"))]
use bare::guarded;
use patch::Patch;
pub use patch::KnobInfo;
use text::Text;

/// Run `f`. If it panics, what it said is in `why`.
#[cfg(feature = "std")]
fn guarded<T>(why: &Text, f: impl FnOnce() -> T) -> Option<T> {
    use alloc::string::String;
    // A patch that a panic left half changed is not played again, only dropped.
    let done = std::panic::catch_unwind(core::panic::AssertUnwindSafe(f));
    done.map_err(|said| {
        let said = said.downcast_ref::<String>().map(|s| s.as_str()).or(said.downcast_ref::<&str>().copied());
        why.write(format_args!("{}", said.unwrap_or("the engine failed")));
    })
    .ok()
}

/// `fugue_result`.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Ok = 0,
    BadCall = 1,
    BadRate = 2,
    BadPatch = 3,
    NoMemory = 4,
    NotLoaded = 5,
    Driven = 6,
    NoKeys = 7,
    Failed = 8,
}

/// `fugue_engine`.
pub struct Engine {
    /// How many calls are using `patch`, and [`LOADING`] while one is replacing it.
    users: AtomicU32,
    patch: UnsafeCell<Option<Patch>>,
    block: usize,
    /// Whether a block has panicked since the last load, and what it said.
    failed: AtomicBool,
    why: Text,
}

const LOADING: u32 = 1 << 31;

/// The patch, which stays until this is dropped.
struct Inside<'a> {
    engine: &'a Engine,
    patch: &'a Patch,
}

impl Deref for Inside<'_> {
    type Target = Patch;
    fn deref(&self) -> &Patch {
        self.patch
    }
}

impl Drop for Inside<'_> {
    fn drop(&mut self) {
        self.engine.users.fetch_sub(1, Release);
    }
}

impl Engine {
    /// `None` while there is no patch to use. Never waits.
    fn enter(&self) -> Option<Inside<'_>> {
        let loading = self.users.fetch_add(1, Acquire) & LOADING != 0;
        // SAFETY: a load writes only between setting `LOADING` with no user counted and
        // clearing it, and this one is counted.
        let patch = if loading { None } else { unsafe { &*self.patch.get() }.as_ref() };
        if patch.is_none() {
            self.users.fetch_sub(1, Release);
        }
        Some(Inside { engine: self, patch: patch? })
    }

    fn load(&self, bytes: &[u8], why: &Text) -> Code {
        if self.users.fetch_or(LOADING, AcqRel) & LOADING != 0 {
            why.write(format_args!("another patch is being loaded"));
            return Code::NotLoaded;
        }
        while self.users.load(Acquire) != LOADING {
            core::hint::spin_loop();
        }
        // SAFETY: nobody was using it when `LOADING` was seen alone, and nobody starts to
        // until it is cleared.
        let patch = unsafe { &mut *self.patch.get() };
        self.failed.store(false, Relaxed); // Ordering rationale: published by `users` below.
        #[allow(clippy::result_large_err)] // As `Patch::build`.
        let built = guarded(why, || {
            // First, so that the two never need memory together.
            *patch = None;
            Patch::build(bytes, self.block).map(|new| *patch = Some(new))
        });
        self.users.fetch_and(!LOADING, Release);
        match built {
            Some(Ok(())) => Code::Ok,
            Some(Err((code, said))) => {
                why.write(format_args!("{said}"));
                code
            }
            None => Code::Failed,
        }
    }
}

/// `text` at `to`, cut to `bytes` with the 0.
///
/// # Safety
/// `to` is null or has room for `bytes`.
unsafe fn give(text: &Text, to: *mut c_char, bytes: usize) {
    if to.is_null() || bytes == 0 {
        return;
    }
    let mut n = 0;
    for b in text.bytes().take(bytes - 1) {
        // SAFETY: `n` is under `bytes - 1`.
        unsafe { to.add(n).write(b as c_char) };
        n += 1;
    }
    // SAFETY: `n` is at most `bytes - 1`.
    unsafe { to.add(n).write(0) };
}

/// What `call` returns for the patch in `engine`, if there is one.
///
/// # Safety
/// `engine` is null or came from [`fugue_new`] and has not been freed.
unsafe fn with(engine: *const Engine, call: impl FnOnce(&Patch) -> Code) -> Code {
    // SAFETY: the caller's word; an `Engine` is only ever shared.
    let Some(engine) = (unsafe { engine.as_ref() }) else { return Code::BadCall };
    engine.enter().map_or(Code::NotLoaded, |patch| call(&patch))
}

/// [`with`], for the audio callback: if `call` panics, the engine has failed.
///
/// # Safety
/// As [`with`].
unsafe fn in_callback(engine: *const Engine, call: impl FnOnce(&Patch) -> Code) -> Code {
    // SAFETY: the caller's word.
    let Some(engine) = (unsafe { engine.as_ref() }) else { return Code::BadCall };
    // Ordering rationale: only the callback sets it, and a load clears it before `users`.
    if engine.failed.load(Relaxed) {
        return Code::Failed;
    }
    let Some(patch) = engine.enter() else { return Code::NotLoaded };
    let done = guarded(&engine.why, || call(&patch));
    if done.is_none() {
        engine.failed.store(true, Release);
    }
    done.unwrap_or(Code::Failed)
}

/// # Safety
/// `engine` is null or can be written to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_new(sample_rate: u32, block: usize, engine: *mut *mut Engine) -> Code {
    if engine.is_null() {
        return Code::BadCall;
    }
    let mut one = Vec::new();
    let (code, new) = if sample_rate != fugue_module::SAMPLE_RATE {
        (Code::BadRate, null_mut())
    } else if block == 0 {
        (Code::BadCall, null_mut())
    // `Box::new` cannot be refused, and this can.
    } else if one.try_reserve_exact(1).is_err() {
        (Code::NoMemory, null_mut())
    } else {
        let (users, patch) = (AtomicU32::new(0), UnsafeCell::new(None));
        one.push(Engine { users, patch, block, failed: AtomicBool::new(false), why: Text::new() });
        (Code::Ok, Box::into_raw(one.into_boxed_slice()).cast())
    };
    // SAFETY: the caller's word.
    unsafe { engine.write(new) };
    code
}

/// # Safety
/// `engine` is null or came from [`fugue_new`], and no other call uses it now or later.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_free(engine: *mut Engine) {
    if !engine.is_null() {
        // SAFETY: `fugue_new` made it of a boxed slice of one, and this is its last use.
        let engine = unsafe { Box::from_raw(slice_from_raw_parts_mut(engine, 1)) };
        guarded(&Text::new(), || drop(engine));
    }
}

/// # Safety
/// `engine` is null or a live engine; `patch` has `patch_bytes` and `message` room for
/// `message_bytes`, or they are null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_load(
    engine: *mut Engine, patch: *const c_void, patch_bytes: usize, message: *mut c_char, message_bytes: usize,
) -> Code {
    let why = Text::new();
    // SAFETY: the caller's word.
    let code = match unsafe { engine.as_ref() } {
        Some(engine) if !patch.is_null() => {
            // SAFETY: the caller's word.
            engine.load(unsafe { slice::from_raw_parts(patch.cast(), patch_bytes) }, &why)
        }
        _ => {
            why.write(format_args!("no engine, or no patch"));
            Code::BadCall
        }
    };
    // SAFETY: the caller's word.
    unsafe { give(&why, message, message_bytes) };
    code
}

/// # Safety
/// `engine` is null or a live engine. `left`, `right`, and `live` if it is not null, are
/// `frames` long.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_process(engine: *mut Engine, live: *const f32, left: *mut f32, right: *mut f32, frames: usize) -> Code {
    if left.is_null() || right.is_null() {
        return Code::BadCall;
    }
    // SAFETY: the caller's word, for the buffers too.
    let code = unsafe { in_callback(engine, |patch| patch.process(live, left, right, frames)) };
    if code != Code::Ok {
        for side in [left, right] {
            // SAFETY: the caller's word.
            unsafe { side.write_bytes(0, frames) };
        }
    }
    code
}

/// # Safety
/// `engine` is null or a live engine; `bytes` has `count`, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_midi(engine: *mut Engine, at: u32, bytes: *const u8, count: usize) -> Code {
    if bytes.is_null() {
        return if count == 0 { Code::Ok } else { Code::BadCall };
    }
    // SAFETY: the caller's word.
    unsafe { in_callback(engine, |patch| patch.midi(at, slice::from_raw_parts(bytes, count))) }
}

/// # Safety
/// `engine` is null or a live engine.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_midi_knob(engine: *mut Engine, controller: u8, knob: usize) -> Code {
    // SAFETY: the caller's word.
    unsafe { in_callback(engine, |patch| patch.midi_knob(controller, Some(knob).filter(|&knob| knob != usize::MAX))) }
}

/// # Safety
/// `engine` is null or a live engine; `message` is null or has room for `message_bytes`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_failure(engine: *const Engine, message: *mut c_char, message_bytes: usize) -> Code {
    // SAFETY: the caller's word.
    let Some(engine) = (unsafe { engine.as_ref() }) else { return Code::BadCall };
    let failed = engine.failed.load(Acquire);
    let nothing = Text::new();
    // SAFETY: the caller's word.
    unsafe { give(if failed { &engine.why } else { &nothing }, message, message_bytes) };
    if failed { Code::Failed } else { Code::Ok }
}

/// # Safety
/// `engine` is null or a live engine.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_knob_count(engine: *const Engine) -> usize {
    // SAFETY: the caller's word.
    unsafe { engine.as_ref() }.and_then(Engine::enter).map_or(0, |patch| patch.knobs.len())
}

/// # Safety
/// `engine` is null or a live engine; `info` is null or can be written to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_knob(engine: *const Engine, knob: usize, info: *mut KnobInfo) -> Code {
    // SAFETY: the caller's word.
    unsafe {
        with(engine, |patch| match patch.knobs.get(knob) {
            Some(k) if !info.is_null() => {
                info.write(k.info);
                Code::Ok
            }
            _ => Code::BadCall,
        })
    }
}

/// # Safety
/// `engine` is null or a live engine.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_set_knob(engine: *mut Engine, knob: usize, value: f32) -> Code {
    // SAFETY: the caller's word.
    unsafe { with(engine, |patch| patch.set(knob, value).map_or_else(|code| code, |_| Code::Ok)) }
}

/// # Safety
/// `engine` is null or a live engine; `value` is null or can be written to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_turn_knob(engine: *mut Engine, knob: usize, position: f32, value: *mut f32) -> Code {
    // SAFETY: the caller's word.
    unsafe {
        with(engine, |patch| match patch.turn(knob, position) {
            Ok(set) => {
                if let Some(value) = value.as_mut() {
                    *value = set;
                }
                Code::Ok
            }
            Err(code) => code,
        })
    }
}

/// # Safety
/// `engine` is null or a live engine.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_note_on(engine: *mut Engine, key: u8) -> Code {
    // SAFETY: the caller's word.
    unsafe { with(engine, |patch| patch.key(key, true)) }
}

/// # Safety
/// `engine` is null or a live engine.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_note_off(engine: *mut Engine, key: u8) -> Code {
    // SAFETY: the caller's word.
    unsafe { with(engine, |patch| patch.key(key, false)) }
}

/// # Safety
/// `engine` is null or a live engine.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_all_notes_off(engine: *mut Engine) -> Code {
    // SAFETY: the caller's word.
    unsafe { with(engine, Patch::release) }
}

/// # Safety
/// `engine` is null or a live engine.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fugue_gate(engine: *mut Engine, high: i32) -> Code {
    // SAFETY: the caller's word.
    unsafe { with(engine, |patch| patch.gate(high != 0)) }
}

#[cfg(all(test, feature = "std"))]
mod tests;
