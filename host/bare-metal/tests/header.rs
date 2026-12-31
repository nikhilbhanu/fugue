//! `include/fugue.h` against the Rust it describes: a C file is written from the types of
//! the functions here, which the C compiler holds the header's declarations to.

use std::ffi::{c_char, c_void};
use std::mem::{offset_of, size_of};
use std::path::Path;
use std::process::Command;

use fugue_c::*;

/// What C calls a type.
trait InC {
    const NAME: &'static str;
}
macro_rules! in_c {
    ($($t:ty = $name:literal),* $(,)?) => { $(impl InC for $t { const NAME: &'static str = $name; })* };
}
in_c! {
    () = "void", Code = "int32_t", usize = "size_t", u8 = "uint8_t", u32 = "uint32_t", i32 = "int32_t", f32 = "float",
    *const u8 = "const uint8_t *", *const f32 = "const float *", *mut f32 = "float *", *const c_void = "const void *", *mut c_char = "char *",
    *mut Engine = "fugue_engine *", *const Engine = "const fugue_engine *", *mut *mut Engine = "fugue_engine **",
    *mut KnobInfo = "fugue_knob_info *",
}

/// A function's type as C has it: what it returns, and what it takes.
trait Signature {
    fn in_c(&self) -> (&'static str, Vec<&'static str>);
}
macro_rules! signature {
    ($($a:ident)*) => {
        impl<R: InC, $($a: InC),*> Signature for unsafe extern "C" fn($($a),*) -> R {
            fn in_c(&self) -> (&'static str, Vec<&'static str>) { (R::NAME, vec![$($a::NAME),*]) }
        }
    };
}
signature!(A);
signature!(A B);
signature!(A B C);
signature!(A B C D);
signature!(A B C D E);

macro_rules! functions {
    ($($name:ident($($a:tt)*)),* $(,)?) => {
        vec![$((stringify!($name), ($name as unsafe extern "C" fn($($a)*) -> _).in_c())),*]
    };
}

/// The C file. It compiles only where the header agrees.
fn agrees() -> String {
    let functions = functions![
        fugue_new(_, _, _), fugue_load(_, _, _, _, _), fugue_free(_), fugue_process(_, _, _, _, _), fugue_knob_count(_),
        fugue_knob(_, _, _), fugue_set_knob(_, _, _), fugue_turn_knob(_, _, _, _), fugue_note_on(_, _), fugue_note_off(_, _),
        fugue_all_notes_off(_), fugue_gate(_, _), fugue_midi(_, _, _, _), fugue_midi_knob(_, _, _), fugue_failure(_, _, _),
    ];
    let mut c = String::from("#include \"fugue.h\"\n");
    for (name, (gives, takes)) in &functions {
        c += &format!("{gives} (*const is_{name})({}) = {name};\n", takes.join(", "));
    }
    let mut same = |what: String, value: usize| c += &format!("_Static_assert(({what}) == {value}, \"{what}\");\n");
    same("sizeof(fugue_knob_info)".into(), size_of::<KnobInfo>());
    macro_rules! fields {
        ($($f:ident)*) => { $(same(format!("offsetof(fugue_knob_info, {})", stringify!($f)), offset_of!(KnobInfo, $f));)* };
    }
    fields!(name unit lo hi start curve driven);
    let codes = [
        ("OK", Code::Ok), ("BAD_CALL", Code::BadCall), ("BAD_RATE", Code::BadRate), ("BAD_PATCH", Code::BadPatch), ("NO_MEMORY", Code::NoMemory),
        ("NOT_LOADED", Code::NotLoaded), ("DRIVEN", Code::Driven), ("NO_KEYS", Code::NoKeys), ("FAILED", Code::Failed),
    ];
    codes.iter().for_each(|(name, code)| same(format!("FUGUE_{name}"), *code as usize));
    same("FUGUE_SAMPLE_RATE".into(), fugue_module::SAMPLE_RATE as usize);

    // And as many are declared as are above.
    let header = include_str!("../include/fugue.h");
    let ours = header.split("Only for a library built without").next().unwrap();
    let declared = ours.lines().filter(|l| l.contains('(') && ["fugue_result ", "size_t ", "void "].iter().any(|t| l.starts_with(t)));
    assert_eq!(declared.count(), functions.len());
    c
}

fn compiles(c: &str) -> Option<bool> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("header.c");
    std::fs::write(&file, c).unwrap();
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("include");
    let cc = Command::new("cc").args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-fsyntax-only", "-I"]).arg(include).arg(file).output();
    let Ok(out) = cc else {
        println!("SKIPPED: no C compiler (`cc`): the header has not been checked");
        return None;
    };
    println!("{}", String::from_utf8_lossy(&out.stderr));
    Some(out.status.success())
}

#[test]
fn the_header_is_what_the_library_has() {
    let c = agrees();
    let Some(ok) = compiles(&c) else { return };
    assert!(ok, "{c}");
    // One argument, one offset and one code off by a little are each seen.
    for (was, is) in [("float *)", "double *)"), ("lo)) == 56", "lo)) == 60"), ("FUGUE_DRIVEN) == 6", "FUGUE_DRIVEN) == 7")] {
        let wrong = c.replacen(was, is, 1);
        assert_ne!(wrong, c, "{was}");
        assert_eq!(compiles(&wrong), Some(false), "{was}");
    }
}
