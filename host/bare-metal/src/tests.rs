//! What only the inside can bring about: a block that panics, a load under way.

use super::*;
use core::ffi::CStr;
use core::ptr::null;

const TONE: &str = "process v(note, gate, trig) {\n level = param.lin(0.0, 1.0) 0.5\n out = sine(note) * level * adsr(1ms, 1ms, 1.0, 1ms, gate, trig)\n}\nv -> out\n";

fn loaded() -> *mut Engine {
    let mut engine = null_mut();
    let bytes = fugue_compiler::compile_to_module(TONE).unwrap().to_bytes();
    // SAFETY: all that is pointed to is here.
    unsafe {
        assert_eq!(fugue_new(48_000, 48, &mut engine), Code::Ok);
        assert_eq!(fugue_load(engine, bytes.as_ptr().cast(), bytes.len(), null_mut(), 0), Code::Ok);
    }
    engine
}

/// A block of what the engine plays, written over ones.
fn block(engine: *mut Engine) -> (Code, [f32; 48]) {
    let (mut left, mut right) = ([1.0; 48], [1.0; 48]);
    // SAFETY: a live engine and two blocks.
    let code = unsafe { fugue_process(engine, null(), left.as_mut_ptr(), right.as_mut_ptr(), 48) };
    assert_eq!(left, right);
    (code, left)
}

fn why(engine: *const Engine) -> (Code, String) {
    let mut said = [1 as c_char; 32];
    // SAFETY: a live engine, and room for 32, the 0 with them.
    unsafe {
        let code = fugue_failure(engine, said.as_mut_ptr(), said.len());
        (code, CStr::from_ptr(said.as_ptr()).to_str().unwrap().into())
    }
}

#[test]
fn a_block_that_panics_is_silence_until_the_next_load() {
    let engine = loaded();
    // SAFETY: a live engine, used by one thread.
    unsafe {
        assert_eq!(fugue_note_on(engine, 69), Code::Ok);
        let (code, heard) = block(engine);
        assert!(code == Code::Ok && heard.iter().any(|x| *x != 0.0));
        assert_eq!(why(engine), (Code::Ok, String::new()));

        (*engine).enter().unwrap().fail.store(true, Relaxed);
        for _ in 0..2 {
            assert_eq!(block(engine), (Code::Failed, [0.0; 48]));
            assert_eq!(why(engine), (Code::Failed, "told to fail".into()));
        }
        // The other calls go on, and a load is a new start.
        assert_eq!(fugue_set_knob(engine, 0, 1.0), Code::Ok);
        let bytes = fugue_compiler::compile_to_module(TONE).unwrap().to_bytes();
        assert_eq!(fugue_load(engine, bytes.as_ptr().cast(), bytes.len(), null_mut(), 0), Code::Ok);
        assert_eq!((block(engine).0, why(engine).0), (Code::Ok, Code::Ok));
        fugue_free(engine);
    }
}

#[test]
fn while_a_patch_is_loaded_there_is_silence_and_nobody_waits() {
    let engine = loaded();
    // SAFETY: a live engine, used by one thread.
    unsafe {
        (*engine).users.fetch_or(LOADING, AcqRel);
        assert_eq!(block(engine), (Code::NotLoaded, [0.0; 48]));
        assert_eq!((fugue_knob_count(engine), fugue_note_on(engine, 60)), (0, Code::NotLoaded));
        assert_eq!(fugue_load(engine, TONE.as_ptr().cast(), 1, null_mut(), 0), Code::NotLoaded);
        (*engine).users.fetch_and(!LOADING, AcqRel);
        assert_eq!((*engine).users.load(Acquire), 0, "everyone who came in went out");
        assert_eq!(block(engine).0, Code::Ok);
        fugue_free(engine);
    }
}

/// One thread plays and another turns, presses and asks, while this one loads.
#[test]
fn loading_while_the_others_play() {
    struct Shared(*mut Engine);
    // SAFETY: `fugue.h` lets these threads call what they call.
    unsafe impl Sync for Shared {}
    let engine = Shared(loaded());
    let engine = &engine;
    let bytes = fugue_compiler::compile_to_module(TONE).unwrap().to_bytes();
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Relaxed) {
                let (code, heard) = block(engine.0);
                assert!(code == Code::Ok || (code, heard) == (Code::NotLoaded, [0.0; 48]), "{code:?}");
            }
        });
        s.spawn(|| {
            for i in 0_u32.. {
                if done.load(Relaxed) {
                    break;
                }
                // SAFETY: a live engine.
                unsafe {
                    fugue_note_on(engine.0, i as u8 % 128);
                    fugue_turn_knob(engine.0, 0, (i % 9) as f32 / 8.0, null_mut());
                    fugue_gate(engine.0, (i % 2) as i32);
                }
            }
        });
        for i in 0..200 {
            // Every other one is refused.
            let bytes = &bytes[..bytes.len() - i % 2];
            // SAFETY: a live engine, and this thread is the one that loads.
            let code = unsafe { fugue_load(engine.0, bytes.as_ptr().cast(), bytes.len(), null_mut(), 0) };
            assert_eq!(code, if i % 2 == 0 { Code::Ok } else { Code::BadPatch });
        }
        done.store(true, Relaxed);
    });
    // SAFETY: the others are done.
    unsafe { fugue_free(engine.0) };
}

/// Whatever bytes a wire brings, at whatever time, and with a load among them. That a note and a
/// controller do what they should is `tests/abi.c`, from C.
#[test]
fn no_midi_bytes_do_harm() {
    let engine = loaded();
    let patch = fugue_compiler::compile_to_module(TONE).unwrap().to_bytes();
    let mut random = 1_u32;
    let mut next = || {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        random >> 16
    };
    let mut loud = 0;
    for turn in 0..4_000 {
        // Mostly statuses that do something here, with data that may be another status.
        let bytes: Vec<u8> = (0..next() % 24)
            .map(|i| if i % 3 == 0 { [0x90, 0x90, 0x80, 0xB0, 0xE0, 0xF0][next() as usize % 6] | (next() % 2) as u8 } else { (next() % 130) as u8 })
            .collect();
        let at = if turn % 7 == 0 { u32::MAX - next() } else { next() % 100 };
        // SAFETY: a live engine, and bytes that are as many as it says.
        unsafe {
            assert_eq!(fugue_midi(engine, at, bytes.as_ptr(), bytes.len()), Code::Ok);
            assert!(fugue_midi_knob(engine, next() as u8, (next() % 3) as usize) != Code::Failed);
            if turn % 1_000 == 999 {
                assert_eq!(fugue_load(engine, patch.as_ptr().cast(), patch.len(), null_mut(), 0), Code::Ok);
            }
        }
        let (code, out) = block(engine);
        assert_eq!(code, Code::Ok, "{:?}", why(engine));
        assert!(out.iter().all(|x| x.is_finite()));
        loud += usize::from(out.iter().any(|x| x.abs() > 0.1));
    }
    assert!(loud > 1_000, "{loud} blocks sounded");
    // SAFETY: its last use.
    unsafe { fugue_free(engine) };
}
