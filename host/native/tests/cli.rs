//! `fugue-play` as a user runs it: every flag in `--help`, the exit codes 0
//! to 3 (4 needs an audio device; 5 and 6 are in `tests/fits.rs`), and the
//! one-line message each failure prints. Spawns the built binary;
//! nothing here opens an audio device (playback-only flags are checked up to
//! the point the device would open).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fugue_play(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fugue-play")).args(args).output().expect("spawn fugue-play")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn code(o: &Output) -> i32 {
    o.status.code().expect("exited, not signalled")
}

fn repo(rel: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel).to_string_lossy().into_owned()
}

struct Dir(tempfile::TempDir);

impl Dir {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("temp dir"))
    }
    fn file(&self, name: &str, contents: &str) -> String {
        let p = self.0.path().join(name);
        std::fs::write(&p, contents).expect("write");
        p.to_string_lossy().into_owned()
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
}

const SINE: &str = "process main() { out = sine(1kHz) * 0.5 }\nmain -> out\n";

/// `--help` exits 0 and lists every flag the parser takes; `--version` names
/// the binary.
#[test]
fn help_lists_every_flag() {
    let o = fugue_play(&["--help"]);
    assert_eq!(code(&o), 0);
    let help = String::from_utf8_lossy(&o.stdout);
    for flag in [
        "--check", "--compile", "--fits", "--fmt", "--library", "--render", "--duration", "--input ", "--input-file", "--input-channel", "--events",
        "--load", "--buffer", "--device", "--midi ", "--midi-to", "--midi-list", "--control", "--record", "--tap-input", "--json", "--version", "--help",
    ] {
        assert!(help.contains(flag), "--help does not mention {flag}");
    }
    let o = fugue_play(&["--version"]);
    assert_eq!(code(&o), 0);
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("fugue-play "));
}

/// Every bad flag or flag value is a usage error (exit 2) with one line
/// naming it, before any file is read or device opened: values out of range
/// (`--duration -1`, `nan`, `1e30`), unknown flags, playback flags on a
/// render, and flags that only make sense together.
#[test]
fn bad_flags_are_usage_errors() {
    let dir = Dir::new();
    let p = dir.file("sine.fugue", SINE);
    let cases: &[(&[&str], &str)] = &[
        (&["--frobnicate"], "unknown flag: --frobnicate"),
        (&["-x"], "unknown flag: -x"),
        (&["--seed", "3"], "unknown flag: --seed"),
        (&["--render", "o.wav", "--duration", "-1s"], "--duration: `-1s` is not a time above zero"),
        (&["--render", "o.wav", "--duration", "nan"], "--duration: `nan` is not a time above zero"),
        (&["--render", "o.wav", "--duration", "1e30"], "--duration: `1e30` is not a time above zero"),
        (&["--render", "o.wav", "--duration", "0"], "--duration: `0` is not a time above zero"),
        (&["--render", "o.wav", "--duration", "five"], "--duration: `five` is not a time"),
        (&["--render", "o.wav", "--duration", "1s", "--sr", "44100"], "unknown flag: --sr"),
        (&["--render", "o.wav"], "--render requires --duration"),
        (&["--render"], "--render requires <path>"),
        (&["--render", "o.wav", "--duration", "1s", "--load"], "--load is for playback, not --render"),
        (&["--render", "o.wav", "--duration", "1s", "--record", "r.wav"], "--record is for playback, not --render"),
        (&["--render", "o.wav", "--duration", "1s", "--input"], "--input is for playback, not --render"),
        (&["--render", "o.wav", "--input-file", "d.wav", "--input-voice", "x"], "unknown flag: --input-voice"),
        (&["--check", "--render", "o.wav"], "--check takes no --render"),
        (&["--check", "--control"], "--check takes no --control"),
        (&["--input-file", "dry.wav"], "--input-file needs --render"),
        (&["--events", "keys.txt"], "--events needs --render"),
        (&["--check", "--events", "keys.txt"], "--check takes no --events"),
        (&["--input", "--input-channel", "0"], "--input-channel counts from 1"),
        (&["--input-channel", "2"], "--input-channel needs --input or --input-file"),
        (&["--tap-input", "/tmp/pipe"], "--tap-input needs --input"),
        (&["--buffer", "8"], "--buffer needs at least 16 frames"),
        (&["--device"], "--device requires <name>"),
        (&["--render", "o.wav", "--duration", "1s", "--midi"], "--midi is for playback, not --render"),
        (&["--check", "--midi", "1"], "--check takes no --midi"),
        (&["--midi-to", "main"], "--midi-to needs --midi"),
        (&["--midi", "a port", "another"], "unexpected positional arg: another"),
    ];
    for (args, want) in cases {
        let mut argv = vec![p.as_str()];
        argv.extend_from_slice(args);
        let o = fugue_play(&argv);
        let err = stderr(&o);
        assert_eq!(code(&o), 2, "{args:?}: {err}");
        let first = err.lines().next().unwrap_or("");
        assert!(first.starts_with("fugue-play: ") && first.contains(want), "{args:?}: {err}");
        assert!(!err.contains("panicked"), "{args:?}: {err}");
    }
    let o = fugue_play(&[]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).contains("missing <path-to-.fugue-file>"));
}

/// A piece that sends nothing to `out` is a good piece that nobody hears: `--check`
/// says so as a render does, and still exits 0.
#[test]
fn a_piece_nobody_hears_is_noted() {
    let dir = Dir::new();
    let (quiet, heard) = (dir.file("quiet.fugue", "process hum { out = sine(1kHz) }\n"), dir.file("sine.fugue", SINE));
    let out = dir.path("o.wav");
    let note = "note: nothing is sent to `out`, so nothing is heard: `hum -> out` sends a process there";
    for args in [vec![quiet.as_str(), "--check"], vec![quiet.as_str(), "--render", out.to_str().unwrap(), "--duration", "10ms"]] {
        let o = fugue_play(&args);
        assert_eq!((code(&o), stderr(&o).matches(note).count()), (0, 1), "{args:?}: {}", stderr(&o));
    }
    assert!(!stderr(&fugue_play(&[&heard, "--check"])).contains("note:"));
}

/// `--events` plays each line on its sample, which the end of a block of the render's 128 does
/// not move, and says which line it cannot read, or that no process of the patch takes a key.
#[test]
fn events_play_on_their_samples() {
    let dir = Dir::new();
    let gate = dir.file("gate.fugue", "process v(note, gate, trig, vel) { out = gate * vel }\nv -> out\n");
    let render = |patch: &str, events: &str| {
        let (events, out) = (dir.file("keys.txt", events), dir.path("o.wav"));
        let o = fugue_play(&[patch, "--render", out.to_str().unwrap(), "--duration", "10ms", "--events", &events]);
        let heard = hound::WavReader::open(&out).map(|mut r| r.samples::<f32>().map(Result::unwrap).collect::<Vec<_>>());
        (o, heard.unwrap_or_default())
    };
    let (o, heard) = render(&gate, "# a key, and running status\n127 90 3C 7F\n\n300 3c 00  # up\n");
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let down: Vec<usize> = (0..heard.len()).filter(|&i| heard[i] == 1.0).collect();
    assert_eq!((down.first(), down.last(), down.len()), (Some(&127), Some(&299), 173));

    for (patch, events, want) in [
        (&gate, "5 90 3C 7F\n4 80 3C 00", "keys.txt:2: earlier than the line before it"),
        (&gate, "soon 90", "keys.txt:1: `soon` is not a sample"),
        (&gate, "0 90 3C 7", "keys.txt:1: `7` is not a byte"),
        (&gate, "0 90 3C +7", "keys.txt:1: `+7` is not a byte"),
        (&dir.file("sine.fugue", SINE), "0 90 3C 7F", "no process of this patch has a `gate` or a `trig`"),
    ] {
        let (o, _) = render(patch, events);
        assert_eq!(code(&o), 1, "{events}");
        assert!(stderr(&o).contains("fugue-play: --events: ") && stderr(&o).contains(want), "{}", stderr(&o));
    }
}

/// `--events` has the table of `--midi`: the keys play the first process that takes `note`, not the
/// first of the file, and channel 10 strikes the drums. With no such process, keys play nothing, and it says so.
#[test]
fn events_go_where_a_device_would_send_them() {
    let dir = Dir::new();
    let events = dir.file("keys.txt", "100 90 3C 7F\n200 80 3C 00\n300 99 24 7F\n350 89 24 00\n");
    let kick = "process kick(trig) { out = trig * 0.5 }\nkick -> out\n";
    let both = format!("{kick}process lead(note, gate) {{ out = gate * 0.25 }}\nlead -> out\n");
    for (name, src, lead, noted) in [("both.fugue", both.as_str(), 0.25, false), ("kick.fugue", kick, 0.0, true)] {
        let (patch, out) = (dir.file(name, src), dir.path("o.wav"));
        let o = fugue_play(&[&patch, "--render", out.to_str().unwrap(), "--duration", "10ms", "--events", &events]);
        assert_eq!(code(&o), 0, "{name}: {}", stderr(&o));
        assert_eq!(stderr(&o).contains("note: --events: no process takes `note`"), noted, "{name}: {}", stderr(&o));
        let heard: Vec<f32> = hound::WavReader::open(&out).unwrap().samples::<f32>().map(Result::unwrap).collect();
        assert_eq!(heard.len(), 480, "{name}");
        for (n, x) in heard.into_iter().enumerate() {
            let want = if n == 300 { 0.5 } else if (100..200).contains(&n) { lead } else { 0.0 };
            assert_eq!(x, want, "{name}, sample {n}");
        }
    }
}

/// A patch that does not compile exits 3 with the caret diagnostic, its
/// first line naming the file and the error once; a pattern atom that is
/// not a note (an engine build failure) does too, in every mode.
#[test]
fn a_rejected_patch_exits_3_with_its_place() {
    let dir = Dir::new();
    let bad = dir.file("bad.fugue", "process main() { out = foo(1) }\n");
    let out = dir.path("o.wav");
    for args in [vec![bad.as_str(), "--check"], vec![bad.as_str(), "--render", out.to_str().unwrap(), "--duration", "1s"]] {
        let o = fugue_play(&args);
        let err = stderr(&o);
        assert_eq!(code(&o), 3, "{err}");
        let first = err.lines().next().unwrap();
        assert_eq!(first, format!("fugue-play: {bad}: error: unknown function `foo` (the stages are listed in docs/CHEATSHEET.md)"));
        assert!(err.contains("line 1, col 24") && err.contains("^^^"), "{err}");
        assert!(!out.exists(), "nothing rendered");
    }
    let atom = dir.file(
        "atom.fugue",
        "tempo = 120bpm\nprocess k(note, gate) { out = sine(note) * ar(1ms, 50ms, gate) }\n\"zz9 c4\" -> k\n",
    );
    for args in [vec![atom.as_str(), "--check"], vec![atom.as_str(), "--render", out.to_str().unwrap(), "--duration", "1s"]] {
        let o = fugue_play(&args);
        let err = stderr(&o);
        assert_eq!(code(&o), 3, "{args:?}: {err}");
        assert!(err.contains("`zz9` is not a number or note name") && err.contains("line 3, col 2"), "{err}");
    }
    let o = fugue_play(&[atom.as_str(), "--check", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("one JSON object");
    assert_eq!((v["ok"].as_bool(), v["diagnostics"][0]["line"].as_u64(), v["diagnostics"][0]["col"].as_u64()), (Some(false), Some(3), Some(2)));
}

#[test]
fn fmt_rewrites_a_file_and_check_only_names_it() {
    let dir = Dir::new();
    let (tidy, messy, broken) = (dir.file("tidy.fugue", SINE), dir.file("messy.fugue", "process main(){out=sine(1kHz)*0.5}\nmain -> out"), dir.file("broken.fugue", "process main( {"));
    let o = fugue_play(&["--fmt", "--check", &tidy, &messy]);
    assert_eq!((code(&o), stderr(&o)), (1, format!("fugue-play: {messy}: not formatted; `fugue-play --fmt {messy}` formats it\n")));
    assert_eq!(std::fs::read_to_string(&messy).unwrap(), "process main(){out=sine(1kHz)*0.5}\nmain -> out", "--check writes nothing");
    let o = fugue_play(&["--fmt", &broken, &messy]);
    assert_eq!(code(&o), 3);
    assert!(stderr(&o).contains("--> line 1"), "{}", stderr(&o));
    assert_eq!(std::fs::read_to_string(&broken).unwrap(), "process main( {", "left as it was");
    assert_eq!(std::fs::read_to_string(&messy).unwrap(), SINE);
    assert_eq!(code(&fugue_play(&["--fmt", "--check", &tidy, &messy])), 0);
    for args in [&["--fmt"][..], &["--fmt", "--chekc", &tidy], &["--fmt", "--check"]] {
        assert_eq!(code(&fugue_play(args)), 2);
    }
}

/// Files that cannot be read or written exit 1 with one line naming the
/// file: a missing patch, a missing `--input-file`, a render into a
/// directory that does not exist.
#[test]
fn io_failures_exit_1_naming_the_file() {
    let dir = Dir::new();
    let p = dir.file("sine.fugue", SINE);
    let missing = dir.path("missing.fugue");
    let o = fugue_play(&[missing.to_str().unwrap(), "--check"]);
    assert_eq!(code(&o), 1);
    assert_eq!(stderr(&o).lines().count(), 1);
    assert!(stderr(&o).starts_with(&format!("fugue-play: cannot read {}: ", missing.display())), "{}", stderr(&o));

    let o = fugue_play(&[&p, "--render", "/nonexistent/o.wav", "--duration", "0.1s"]);
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).lines().last().unwrap().starts_with("fugue-play: wav: "), "{}", stderr(&o));

    let o = fugue_play(&[&p, "--render", dir.path("o.wav").to_str().unwrap(), "--input-file", "/nonexistent/dry.wav"]);
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).starts_with("fugue-play: --input-file: /nonexistent/dry.wav: "), "{}", stderr(&o));
}

/// A render that outputs NaN finishes the file, says where the first one
/// is, and exits 1; `--json` reports it with the file it wrote.
#[test]
fn a_render_with_nan_finishes_the_file_and_exits_1() {
    let dir = Dir::new();
    let p = dir.file("nan.fugue", "process main() { out = sqrt(sine(1kHz)) }\nmain -> out\n");
    let out = dir.path("o.wav");
    let o = fugue_play(&[&p, "--render", out.to_str().unwrap(), "--duration", "0.01s", "--json"]);
    let err = stderr(&o);
    assert_eq!(code(&o), 1, "{err}");
    let y: Vec<f32> = hound::WavReader::open(&out).unwrap().into_samples().map(Result::unwrap).collect();
    assert_eq!(y.len(), 480, "the whole render is in the file");
    let first = y.iter().position(|s| !s.is_finite()).expect("a NaN in the file");
    let count = y.iter().filter(|s| !s.is_finite()).count();
    let want = format!(
        "fugue-play: the patch output {count} non-finite sample(s) (NaN or inf), the first at {:.6} s (frame {first}, channel 1)",
        first as f64 / 48_000.0
    );
    assert!(err.lines().any(|l| l.starts_with(&want)), "{err}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("one JSON object");
    assert_eq!(v["ok"], false);
    assert_eq!(v["render"].as_str(), out.to_str());
}

/// A good render exits 0, and `--json` describes it.
#[test]
fn a_render_succeeds_with_json() {
    let dir = Dir::new();
    let p = dir.file("sine.fugue", SINE);
    let out = dir.path("o.wav");
    let o = fugue_play(&[&p, "--render", out.to_str().unwrap(), "--duration", "250ms", "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("one JSON object");
    assert_eq!((v["ok"].as_bool(), v["sample_rate"].as_u64(), v["seconds"].as_f64()), (Some(true), Some(48_000), Some(0.25)));
    let wav = hound::WavReader::open(&out).unwrap();
    assert_eq!((wav.spec().sample_rate, wav.len()), (48_000, 12_000));
}

/// A process is heard once a line sends it: with none the file renders, silent,
/// and is told so.
#[test]
fn a_patch_that_sends_nothing_to_out_is_silent_and_says_so() {
    let dir = Dir::new();
    let out = dir.path("o.wav");
    let render = |src: &str| {
        let p = dir.file("p.fugue", src);
        let o = fugue_play(&[&p, "--render", out.to_str().unwrap(), "--duration", "100ms"]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        let loudest = hound::WavReader::open(&out).unwrap().into_samples::<f32>().map(|s| s.unwrap().abs()).fold(0.0, f32::max);
        (loudest, stderr(&o).contains("nothing is sent to `out`"))
    };
    let tone = "process bus(in: audio) { out = in }\nprocess tone { out = sine(220Hz) }\n";
    assert_eq!(render(tone), (0.0, true));
    assert_eq!(render(&format!("{tone}tone -> bus")), (0.0, true));
    let (loudest, said) = render(&format!("{tone}tone -> out"));
    assert!(loudest > 0.9 && !said, "{loudest} {said}");
}

/// Render `src` with a 1 kHz tone on its `live` and without any input; true
/// when the input changed the output.
#[allow(clippy::disallowed_methods, reason = "a test stimulus, not the audio path")]
fn input_is_heard(dir: &Dir, src: &str) -> bool {
    let patch = dir.file("patch.fugue", src);
    let tone = dir.path("tone.wav");
    let spec = hound::WavSpec { channels: 1, sample_rate: 48_000, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
    let mut w = hound::WavWriter::create(&tone, spec).unwrap();
    for n in 0..24_000 {
        w.write_sample(0.5 * (std::f32::consts::TAU * 1000.0 * n as f32 / 48_000.0).sin()).unwrap();
    }
    w.finalize().unwrap();
    let (wet, dry) = (dir.path("wet.wav"), dir.path("dry.wav"));
    let o = fugue_play(&[&patch, "--render", wet.to_str().unwrap(), "--input-file", tone.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let o = fugue_play(&[&patch, "--render", dry.to_str().unwrap(), "--duration", "0.5s"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    std::fs::read(wet).unwrap() != std::fs::read(dry).unwrap()
}

/// `live` in `examples/guitar/play-along.fugue` goes to the guitar rig: with the rig's sends
/// rerouted into a process that multiplies by zero the input is no longer
/// heard, and with a line that sends it to the room it is again.
#[test]
fn the_live_input_goes_where_its_line_says() {
    let dir = Dir::new();
    let song = std::fs::read_to_string(repo("examples/guitar/play-along.fugue")).unwrap();
    let without = |src: &str, line: &str| {
        let kept: Vec<_> = src.lines().filter(|l| !l.split_whitespace().eq(line.split(' '))).collect();
        assert!(kept.len() < src.lines().count(), "play-along.fugue has `{line}`");
        kept.join("\n")
    };
    assert!(input_is_heard(&dir, &song));
    let no_rig = without(&without(&song, "guitar -> room -> out"), "live -> guitar -> out") + "\nlive -> guitar -> mute\nprocess mute(in: audio) { out = in * 0.0 }\n";
    assert!(!input_is_heard(&dir, &no_rig), "only the rig takes it");
    assert!(input_is_heard(&dir, &format!("{no_rig}live -> room -> out\n")));
}

/// `--library` names every item and prints one's source.
#[test]
fn the_library_is_listed_and_shown() {
    let out = |o: &Output| String::from_utf8_lossy(&o.stdout).into_owned();
    let list = out(&fugue_play(&["--library"]));
    assert!(list.contains("drums.kick(trig, vel)\n") && list.contains("rig.texas_blues(in: audio)\n"), "{list}");
    assert!(list.contains("decay      30ms to 5s, 566ms\n"), "{list}");
    assert!(out(&fugue_play(&["--library", "drums.kick"])).contains("process kick(trig, vel) {"));
    let o = fugue_play(&["--library", "kick"]);
    assert_eq!((code(&o), stderr(&o).contains("did you mean `drums.kick`?")), (2, true), "{}", stderr(&o));
}

/// `--compile` writes a file that checks and renders as its source does; one
/// that is cut short, or of another format, is refused in a line.
#[test]
fn a_compiled_patch_goes_where_its_source_does() {
    let dir = Dir::new();
    let source = dir.file("sine.fugue", SINE);
    let path = |name: &str| dir.path(name).to_string_lossy().into_owned();
    let compiled = path("sine.fgm");
    let o = fugue_play(&[&source, "--compile", &compiled, "--json"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let bytes = std::fs::read(&compiled).unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains(&format!("\"bytes\":{}", bytes.len())));

    let params = |file: &str| {
        let o = fugue_play(&[file, "--check", "--json"]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()["params"].clone()
    };
    assert_eq!(params(&source), params(&compiled));
    let render = |from: &str, to: &str| {
        let o = fugue_play(&[from, "--render", &path(to), "--duration", "100ms"]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        std::fs::read(dir.path(to)).unwrap()
    };
    assert_eq!(render(&source, "a.wav"), render(&compiled, "b.wav"));

    let refused = |bytes: &[u8]| {
        std::fs::write(&compiled, bytes).unwrap();
        let o = fugue_play(&[&compiled, "--check"]);
        assert_eq!(code(&o), 3);
        stderr(&o)
    };
    assert!(refused(&bytes[..40]).contains("this compiled patch is damaged at byte "));
    let mut newer = bytes.clone();
    newer[6] += 1;
    assert!(refused(&newer).contains("compile it again from its source"));
    let o = fugue_play(&[&source, "--compile", &compiled, "--render", "c.wav"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).contains("--compile takes no --render"));
}
