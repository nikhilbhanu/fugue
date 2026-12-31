//! RT-safety primitives for fugue's audio thread.
//!
//! 1. [`FtzGuard`] — RAII flush-to-zero / denormals-are-zero. Set on entry
//!    to an audio callback, restored on Drop.
//!
//! 2. [`ScopedSanitizeRealtime`], from `rtsan-standalone` — the runtime
//!    sanitizer that traps `malloc`, locks, syscalls, file I/O and
//!    panic-unwind inside an audio callback. Active when the crate is built
//!    with `RTSAN_ENABLE=1`; otherwise a no-op.
//!
//! [`rt_audio_callback`] wraps a cpal-style callback closure in both. It is
//! a function rather than rtsan's `#[nonblocking]` attribute because that
//! attribute applies only to an `fn`, never to a closure.
//!
//! ```text
//! use fugue_host::rt_effect::rt_audio_callback;
//!
//! let stream = device.build_output_stream(
//!     config,
//!     rt_audio_callback(move |data: &mut [f32], _info| engine.step_block(data)),
//!     |err| eprintln!("{err}"),
//!     None,
//! )?;
//! ```

pub use rtsan_standalone::ScopedSanitizeRealtime;

// ── FtzGuard ────────────────────────────────────────────────────────────
//
// Both arches set the relevant denormal-flushing bits on entry and restore
// the previous value on Drop. On other targets the guard is a zero-sized
// no-op.

/// RAII guard that enables flush-to-zero / denormals-are-zero on the FPU
/// for the lifetime of the guard, restoring the previous control-register
/// value on Drop.
///
/// Filter and reverb tails decaying toward silence pass through subnormal
/// numbers (below 2^-126, about -759 dBFS), which some CPUs, notably x86,
/// compute far more slowly than normal ones. The guard flushes them to
/// zero in hardware, so a tail costs the same as any other signal. The
/// change in level is below anything a 32-bit float output can carry.
#[cfg(target_arch = "aarch64")]
pub struct FtzGuard {
    prev_fpcr: u64,
}

#[cfg(target_arch = "aarch64")]
impl FtzGuard {
    /// Set the FPCR FZ bit (bit 24); aarch64 flushes denormals on both
    /// input and output with a single bit. Stash the previous value.
    #[inline(always)]
    pub fn new() -> Self {
        // SAFETY: touches no memory; only the FZ bit changes, and `drop` puts it back.
        // A deliberate trade-off: Rust lets code assume the default floating-point mode,
        // so what runs until then is outside its promises. Without it, a decaying tail
        // falls into subnormals, which some CPUs compute far more slowly: a late block.
        unsafe {
            let mut fpcr: u64;
            core::arch::asm!("mrs {0}, fpcr", out(reg) fpcr, options(nomem, nostack, preserves_flags));
            let prev_fpcr = fpcr;
            fpcr |= 1u64 << 24;
            core::arch::asm!("msr fpcr, {0}", in(reg) fpcr, options(nomem, nostack, preserves_flags));
            Self { prev_fpcr }
        }
    }
}

#[cfg(target_arch = "aarch64")]
impl Drop for FtzGuard {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: touches no memory; the value is the one `new` read.
        unsafe {
            core::arch::asm!("msr fpcr, {0}", in(reg) self.prev_fpcr, options(nomem, nostack, preserves_flags));
        }
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub struct FtzGuard {
    prev_mxcsr: u32,
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl FtzGuard {
    /// Set MXCSR bits FTZ (bit 15, 0x8000) and DAZ (bit 6, 0x0040). Stash
    /// the previous value. Reads/writes the whole register — individual
    /// `_MM_SET_*_MODE` intrinsics are deprecated.
    #[inline(always)]
    pub fn new() -> Self {
        // SAFETY: `prev` and `next` are valid; only the two flush bits change, and `drop` puts
        // them back. A deliberate trade-off: Rust lets code assume the default floating-point
        // mode (see `_mm_setcsr`), so what runs until then is outside its promises. Without
        // it, a decaying tail falls into subnormals, far slower on x86: a late block.
        unsafe {
            let mut prev: u32 = 0;
            core::arch::asm!(
                "stmxcsr [{0}]",
                in(reg) &mut prev,
                options(nostack, preserves_flags),
            );
            let next = prev | 0x8000 | 0x0040; // FTZ | DAZ
            core::arch::asm!(
                "ldmxcsr [{0}]",
                in(reg) &next,
                options(nostack, preserves_flags),
            );
            Self { prev_mxcsr: prev }
        }
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
impl Drop for FtzGuard {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: `prev_mxcsr` is valid to read, and is the value `new` read.
        unsafe {
            core::arch::asm!(
                "ldmxcsr [{0}]",
                in(reg) &self.prev_mxcsr,
                options(nostack, preserves_flags),
            );
        }
    }
}

// Other targets: FtzGuard is a no-op marker so the rest of the crate
// compiles unchanged.
#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "x86",
    target_arch = "x86_64"
)))]
pub struct FtzGuard;

#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "x86",
    target_arch = "x86_64"
)))]
impl FtzGuard {
    #[inline(always)]
    pub fn new() -> Self {
        Self
    }
}

impl Default for FtzGuard {
    #[inline(always)]
    fn default() -> Self {
        Self::new()
    }
}

// ── rt_audio_callback adapter ───────────────────────────────────────────
//
// Shaped against cpal's data-callback signature
// `FnMut(&mut [T], &OutputCallbackInfo) + Send + 'static`. The inner
// reference types are written explicitly (not as bare generic args) so
// the lifetimes are bound higher-rankedly, matching cpal's HRTB
// requirement.

/// Wrap a cpal-style audio-callback closure with [`FtzGuard`] and
/// [`ScopedSanitizeRealtime`].
///
/// Returns a `move` closure that, on every invocation, sets FTZ/DAZ on
/// the FPU, enters rtsan's realtime context, runs the wrapped body, then
/// restores both on exit. `#[inline(always)]` keeps the adapter from
/// adding a call-frame to the audio hot path.
///
/// The signature is shaped for cpal: `T` is the audio sample type (e.g.
/// `f32`), `I` is the info type cpal passes alongside (e.g.
/// `cpal::OutputCallbackInfo`). Writing `&mut [T]` and `&I` directly
/// gives the closure HRTB lifetimes — `cpal::Device::build_output_stream`
/// requires `for<'a, 'b> FnMut(&'a mut [T], &'b OutputCallbackInfo)`.
#[inline(always)]
pub fn rt_audio_callback<T, I, F>(mut f: F) -> impl FnMut(&mut [T], &I) + Send + 'static
where
    F: FnMut(&mut [T], &I) + Send + 'static,
    T: 'static,
    I: 'static,
{
    move |a, b| {
        let _ftz = FtzGuard::new();
        let _rt = ScopedSanitizeRealtime::default();
        f(a, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half the smallest normal f32: a subnormal, unless the FPU flushes it.
    fn half_min_normal() -> f32 {
        std::hint::black_box(f32::MIN_POSITIVE) / std::hint::black_box(2.0)
    }

    /// The guard flushes subnormal results to zero while it lives, and the
    /// FPU computes them again once it is dropped.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86", target_arch = "x86_64"))]
    #[test]
    fn ftz_guard_flushes_subnormals_and_restores() {
        assert!(half_min_normal() > 0.0, "subnormals are computed without the guard");
        {
            let _g = FtzGuard::new();
            assert_eq!(half_min_normal(), 0.0, "flushed under the guard");
        }
        assert!(half_min_normal() > 0.0, "restored on drop");
    }

    /// Nested guards each restore the state they found: the inner one's
    /// drop leaves the outer one flushing.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86", target_arch = "x86_64"))]
    #[test]
    fn ftz_guard_nests() {
        {
            let _outer = FtzGuard::default();
            {
                let _inner = FtzGuard::new();
                assert_eq!(half_min_normal(), 0.0);
            }
            assert_eq!(half_min_normal(), 0.0, "the outer guard still holds");
        }
        assert!(half_min_normal() > 0.0);
    }

    #[test]
    fn rt_audio_callback_runs_body() {
        // The adapter must produce a callable closure with the right
        // 2-arg shape and run the wrapped body. We don't drive it through
        // cpal here — just ensure the closure type-checks and executes,
        // mutating its first argument.
        let mut buf = [0.0_f32; 8];
        {
            let mut cb = rt_audio_callback(|data: &mut [f32], _info: &()| {
                for x in data.iter_mut() {
                    *x = 0.5;
                }
            });
            cb(&mut buf, &());
        }
        assert!(buf.iter().all(|&x| x == 0.5));
    }

    #[test]
    fn rt_audio_callback_threads_fnmut_state() {
        // FnMut closures with `move`-captured state must still work
        // through the adapter — the audio thread typically owns its
        // engine and mutates it per-callback. The play.rs
        // call sites share state across thread boundaries via atomics,
        // which is what we model here (a Mutex would trip rtsan in a
        // real callback and so has no business in this crate's tests).
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};
        // Ordering rationale: one thread writes then reads; nothing to order.
        let total = Arc::new(AtomicU32::new(0));
        let total_inside = total.clone();
        {
            let mut cb = rt_audio_callback(move |data: &mut [f32], _info: &()| {
                total_inside.fetch_add(data.len() as u32, Ordering::Relaxed);
            });
            let mut buf = [0.0_f32; 3];
            cb(&mut buf, &());
            let mut buf2 = [0.0_f32; 4];
            cb(&mut buf2, &());
        }
        assert_eq!(total.load(Ordering::Relaxed), 7);
    }
}
