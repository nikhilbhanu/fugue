//! A compiled patch (`fugue_module::wire`) against its source, and what the reader
//! makes of bytes that are not one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use fugue_eval::arrangement::{Host, build_arrangement};
use fugue_host::play::{load_module, render_fugue_file};
use fugue_module::Module;
use fugue_module::wire::{FORMAT, WireError};

fn patches() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    let mut dirs = vec![root.join("examples"), root.join("crates/fugue-compiler/library")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            if entry.is_dir() {
                dirs.push(entry);
            } else if entry.extension().is_some_and(|e| e == "fugue") {
                found.push(entry);
            }
        }
    }
    found.sort();
    found
}

#[test]
fn every_patch_renders_the_same_from_its_compiled_file() {
    let dir = tempfile::tempdir().unwrap();
    let (compiled, wav) = (dir.path().join("patch.fgm"), dir.path().join("out.wav"));
    let render = |from: &Path| {
        render_fugue_file(from, Duration::from_millis(1500), &wav, None, &[]).unwrap();
        std::fs::read(&wav).unwrap()
    };
    let patches = patches();
    assert!(patches.len() > 60);
    for source in patches {
        let module = load_module(&source).unwrap();
        std::fs::write(&compiled, module.to_bytes()).unwrap();
        assert_eq!(load_module(&compiled).unwrap(), module, "{}", source.display());
        assert!(render(&source) == render(&compiled), "{} sounds different", source.display());
    }
}

/// As deep as the parser lets a line nest.
#[test]
fn the_deepest_pattern_that_compiles_reads_back() {
    let src = format!("process v(gate) {{ out = noise(1) * ar(1ms, 10ms, gate) }}\n\"1\"{} -> v\nv -> out", " |> rev".repeat(254));
    let module = fugue_compiler::compile_to_module(&src).unwrap();
    assert_eq!(Module::from_bytes(&module.to_bytes()), Ok(module));
}

#[test]
fn what_is_not_a_compiled_patch_is_an_error() {
    assert_eq!(Module::from_bytes(b""), Err(WireError::NotAModule));
    assert_eq!(Module::from_bytes(b"process main() { out = 0 }\nmain -> out"), Err(WireError::NotAModule));

    let modules: Vec<Vec<u8>> = [
        "process v(note, gate, trig) voices 2 { cut = param.log(200Hz, 2kHz) 500Hz |> smooth(10ms)\n\
         out = @7(saw(note) |> lpf(cut, 0.7) |> delay(20ms)) }\n\
         process fx(in: (audio, audio)) { out = in * 0.5 }\n\
         \"<Am9 Fmaj7>\" |> voicing |> every(2, rev) -> v\nsine(0.5Hz) -> v.cut\nv -> fx -> out",
        "process v(note, trig) { out = tri(note) * adsr(1ms, 20ms, 0.5, 10ms, 0, trig) }\n\
         \"0 [2 4]*2 <5 7>?\" |> scale(\"C:minor\") |> chunk(4, rev) |> swing(4) -> v\n\
         v -> out",
    ]
    .iter()
    .map(|src| fugue_compiler::compile_to_module(src).unwrap_or_else(|e| panic!("{e:?}")).to_bytes())
    .collect();

    let mut newer = modules[0].clone();
    newer[6] = FORMAT + 1;
    assert_eq!(Module::from_bytes(&newer), Err(WireError::Format(FORMAT + 1)));
    for bytes in &modules {
        for end in 0..bytes.len() {
            assert!(Module::from_bytes(&bytes[..end]).is_err(), "cut at {end}");
        }
        assert!(Module::from_bytes(&[&bytes[..], &[0]].concat()).is_err(), "one byte too many");
    }

    // Damage: what still reads goes to the engine, which refuses it or plays it.
    let mut state = 0x5EED_u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) as usize % n
    };
    let (mut read, mut played) = (0, 0);
    for round in 0..40_000 {
        let mut bytes = modules[round % modules.len()].clone();
        for _ in 0..=below(3) {
            let at = 7 + below(bytes.len() - 7);
            bytes[at] = [below(256) as u8, 0, 1, 0x7F, 0xFF, bytes[at] ^ (1 << below(8))][below(6)];
        }
        let Ok(module) = Module::from_bytes(&bytes) else { continue };
        read += 1;
        let host = Host { memory: 1 << 22, ..Host::default() };
        let Ok(mut engine) = build_arrangement(&module, host) else { continue };
        played += 1;
        for _ in 0..4 {
            engine.step_block(&mut vec![0.0; 128 * engine.output_arity()]);
        }
    }
    assert!(read > 5_000 && played > 1_000, "{read} read, {played} played");
}
