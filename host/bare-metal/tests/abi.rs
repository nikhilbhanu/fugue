//! The library from C: `abi.c` is built against the static library as a desktop has it, on
//! the system's heap, and as a board has it, with no `std` and `support/`'s guard and heap.
//! What it plays is held to `fugue-play --render`, bit for bit.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Struck by its score, and the same one struck from C: at 440 Hz, which a key and the name of
/// a note both give exactly.
const PLUCK: &str = "process pluck(note, gate, trig) voices 3 {
    env = adsr(2ms, 200ms, 0.3, 300ms, gate, trig)
    out = (saw(note) |> lpf(300Hz + env * 3kHz, 0.8)) * env
}
pluck -> out
";
const SCORE: &str = "\"a4 ~ ~ ~ ~ ~ ~ ~\" |> slow(8) -> pluck\n";

/// What `calls` in `abi.c` knows by heart: a knob of each kind, one the score drives, and a
/// process for keys between two that the score plays.
const CALLS: &str = "process tick(gate) { out = sine(100Hz) * ar(1ms, 1ms, gate) * 0.0 }
process lead(note, gate, trig) {
    level = param.lin(0.0, 1.0) 0.5
    cut = param.log(100Hz, 10kHz) 1kHz
    octave = param.step(0, 4) 1
    a_name_that_is_longer_than_there_is_room_for_in_c = param.lin(0s, 1s) 0.5s
    out = sine(note + cut * 0.0 + octave * 0.0Hz) * level * adsr(1ms, 5ms, 1.0, 5ms, gate, trig) * (1.0 + 0.0 * delay(0.0, a_name_that_is_longer_than_there_is_room_for_in_c))
}
process beat(gate) {
    amount = param.lin(0.0, 1.0) 0.5
    out = sine(100Hz) * amount * ar(1ms, 1ms, gate) * 0.0
}
\"1 1\" -> beat
\"1 1\" -> tick
\"0.2 0.8\" -> beat.amount
tick -> out
lead -> out
beat -> out
";

/// What `pieces` in `abi.c` loads: eight long buffers, and one that is longer.
const ROOM: &str = "process room(in: audio) { out = in |> fdn8(4.0, 3kHz, 0.4) }\nlive -> room\nroom -> out\n";
const ECHO: &str = "process echo(in: audio) { out = in |> delay(1s) }\nlive -> echo\necho -> out\n";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run(command: &mut Command) -> String {
    let out = command.output().unwrap_or_else(|e| panic!("{command:?}: {e}"));
    let said = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{command:?}\n{said}");
    said
}

/// Where `cargo` has put what this test runs.
fn target() -> PathBuf {
    std::env::current_exe().unwrap().ancestors().nth(3).unwrap().into()
}

fn build(args: &[&str]) {
    run(Command::new(env!("CARGO")).current_dir(root()).args(["build", "-q", "--target-dir"]).arg(target()).args(args));
}

/// The samples of a 32-bit float WAV, two a frame.
fn stereo(wav: &Path) -> Vec<u8> {
    let bytes = std::fs::read(wav).unwrap();
    let data = 8 + bytes.windows(4).position(|w| w == b"data").unwrap();
    let mono = bytes[22] == 1;
    bytes[data..].as_chunks::<4>().0.iter().flat_map(|x| std::iter::repeat_n(x, 1 + usize::from(mono))).flatten().copied().collect()
}

fn wav(samples: &[f32]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x03\0\x01\0");
    [48_000_u32, 192_000, 4 | 32 << 16].iter().for_each(|n| out.extend(n.to_le_bytes()));
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

#[test]
fn a_c_host_hears_what_fugue_play_renders() {
    if Command::new("cc").arg("--version").output().is_err() {
        println!("SKIPPED: no C compiler (`cc`): the library has not been called from C");
        return;
    }
    build(&["-p", "fugue-host", "--bin", "fugue-play"]);
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let play = || Command::new(target().join("debug").join(format!("fugue-play{}", std::env::consts::EXE_SUFFIX)));

    // The patches, compiled, and what they should sound like.
    let source = |path: &str| std::fs::read_to_string(root().join(path)).unwrap();
    let live: Vec<f32> = (0..96_000_u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5).map(|x| x * 0.3).collect();
    std::fs::write(at("live.wav"), wav(&live)).unwrap();
    std::fs::write(at("live"), live.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>()).unwrap();
    let patches = [
        ("undertow", source("examples/songs/undertow.fugue"), false),
        ("shoegaze", source("crates/fugue-compiler/library/rig/shoegaze.fugue"), true),
        ("scored", format!("{PLUCK}{SCORE}"), false),
        ("struck", PLUCK.into(), false),
        ("calls", CALLS.into(), false),
        ("room", ROOM.into(), true),
        ("echo", ECHO.into(), true),
    ];
    for (name, source, hears) in patches {
        let file = at(&format!("{name}.fugue"));
        std::fs::write(&file, source).unwrap();
        run(play().arg(&file).arg("--compile").arg(at(&format!("{name}.fgm"))));
        let mut render = play();
        render.arg(&file).arg("--render").arg(at("out.wav"));
        if hears { render.arg("--input-file").arg(at("live.wav")) } else { render.args(["--duration", "2s"]) };
        run(&mut render);
        std::fs::write(at(name), stereo(&at("out.wav"))).unwrap();
    }

    build(&["-p", "fugue-c"]);
    build(&["-p", "fugue-c", "--no-default-features", "--profile", "board"]);
    for (kind, library) in [("std", "debug"), ("board", "board")] {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cc = || {
            let mut cc = Command::new("cc");
            cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-I"]).arg(here.join("include"));
            cc
        };
        let abi = at(kind);
        let mut link = cc();
        link.arg(here.join("tests/abi.c"));
        if kind == "board" {
            run(cc().args(["-c", "-Dfugue_host_alloc=heap_alloc"]).arg(here.join("support/heap.c")).arg("-o").arg(at("heap.o")));
            link.arg("-DBARE").arg(here.join("support/guard.c")).arg(at("heap.o"));
        }
        link.arg(target().join(library).join("libfugue_c.a")).arg("-o").arg(&abi);
        run(link.args(["-lm", "-lpthread"]).args(if cfg!(target_os = "linux") { &["-ldl"][..] } else { &[] }));

        let abi = |args: &[&str]| println!("{kind}: {}: {}", args.join(" "), run(Command::new(&abi).current_dir(dir.path()).args(args)));
        abi(&["play", "undertow.fgm", "undertow"]);
        abi(&["play", "shoegaze.fgm", "shoegaze", "live"]);
        abi(&["play", "scored.fgm", "scored"]);
        abi(&["strike", "struck.fgm", "scored"]);
        abi(&["calls", "calls.fgm"]);
        abi(&["damage", "calls.fgm"]);
        abi(&["damage", "scored.fgm"]);
        if kind == "board" {
            abi(&["memory", "calls.fgm"]);
            abi(&["memory", "scored.fgm"]);
            abi(&["pieces", "room.fgm", "echo.fgm"]);
        }
    }
}
