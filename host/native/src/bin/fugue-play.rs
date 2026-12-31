//! `fugue-play` — load a `.fugue` file from disk and check it, play it
//! through cpal, or render it to a WAV file.
//!
//! Playback mode (default):
//! ```sh
//! fugue-play examples/songs/undertow.fugue
//! ```
//!
//! Render mode (what K-Golden hashes):
//! ```sh
//! fugue-play examples/synths/filtered-saw.fugue --render out.wav --duration 5s
//! ```
//! Two consecutive renders with the same flags produce byte-identical
//! WAVs. The engine is structurally deterministic and nothing reads the
//! wall clock, so the audio bits are repeatable.
//!
//! A render can take a WAV file on the patch's audio input, where live
//! playback would take `--input`; the length defaults to the file's:
//! ```sh
//! fugue-play tone.fugue --render out.wav --input-file dry.wav [--input-channel 2]
//! ```
//!
//! Check mode compiles the patch and builds its engine, with no audio:
//! ```sh
//! fugue-play examples/synths/filtered-saw.fugue --check --json
//! ```
//!
//! Compile mode writes the patch as the engine takes it, which plays, renders and
//! checks like its source, here or where there is no compiler:
//! ```sh
//! fugue-play examples/synths/filtered-saw.fugue --compile saw.fgm
//! ```
//!
//! Fit mode says whether a small machine could play the patch, and what costs
//! the most (`fugue_host::fits`):
//! ```sh
//! fugue-play examples/synths/filtered-saw.fugue --fits "core=m7, clock=600MHz, ram=1MB, program=2MB"
//! ```
//!
//! Format mode rewrites files in the canonical layout; with `--check` it only
//! names those that are not in it, and exits 1 if there is one:
//! ```sh
//! fugue-play --fmt examples/synths/filtered-saw.fugue examples/guitar/play-along.fugue
//! ```
//!
//! A keyboard or a box of knobs plays along (`docs/DESIGN.md` §24):
//! ```sh
//! fugue-play examples/synths/midi-controller.fugue --midi ["Launchkey Mini"]
//! ```
//!
//! Library mode lists the built-in instruments and effects, or prints one's
//! source:
//! ```sh
//! fugue-play --library drums.kick
//! ```
//!
//! Human-readable text goes to stderr. With `--json`, stdout carries data
//! only: one object, or JSON lines for playback.
//!
//! Exit codes: 0 success; 1 runtime failure (a file that cannot be read or
//! written, an audio device, a render that output NaN or inf); 2 usage
//! error; 3 the patch is rejected (it does not compile, or its engine
//! cannot be built); 4 playback dropped audio; 5 the patch does not fit the
//! machine of `--fits`; 6 the estimate is too close to its limits to say.


use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use fugue_eval::BuildError;
use fugue_eval::arrangement::{ArrangementEngine, build_arrangement_from_module};
use fugue_host::fits::{self, Machine};
use fugue_host::midi;
use fugue_host::play::{
    MidiFrom, PatchFile, PlayError, PlayOptions, RenderError, note_unheard, play_fugue_file, read_events, read_input_wav, render_fugue_file,
};
use fugue_module::{Module, SAMPLE_RATE};
use serde_json::json;

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_REJECTED: u8 = 3;
const EXIT_DROPPED: u8 = 4;
const EXIT_DOES_NOT_FIT: u8 = 5;
const EXIT_TOO_CLOSE: u8 = 6;

/// Set by SIGINT / SIGTERM so playback ends through its normal path and
/// can report what it dropped.
static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
fn install_stop_handler() {
    extern "C" fn on_signal(_: libc::c_int) {
        // Ordering rationale: a lone flag polled by the waiting thread;
        // nothing is ordered against it.
        if STOP.swap(true, Ordering::Relaxed) {
            // A second signal means the orderly path is stuck: leave now.
            // SAFETY: `_exit` is async-signal-safe.
            unsafe { libc::_exit(130) }
        }
    }
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only swaps an atomic and may call `_exit`, both
    // async-signal-safe, and it is installed before any stream exists.
    unsafe {
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
}

#[cfg(not(unix))]
fn install_stop_handler() {}

/// One line of data on stdout. A reader that has gone away is not an error
/// worth panicking over.
fn emit(value: serde_json::Value) {
    let _ = writeln!(std::io::stdout(), "{value}");
}

/// What to do with the patch.
#[derive(Debug)]
enum Mode {
    /// `--check`: compile and build the engine; no audio.
    Check,
    /// `--compile <path>`: write the compiled patch.
    Compile { to: PathBuf },
    /// `--fits <machine>`: weigh the patch against a small machine.
    Fits(Machine),
    /// `--render <path>`: write a WAV file.
    Render {
        to: PathBuf,
        /// `--input-file <wav>`: the patch's audio input.
        input_file: Option<PathBuf>,
        /// `--events <file>`: MIDI, played as from a keyboard.
        events: Option<PathBuf>,
    },
    /// The default: play through the audio device.
    Play(PlayOptions),
}

#[derive(Debug)]
struct Args {
    /// Source `.fugue` file, or a compiled patch (positional).
    path: PathBuf,
    mode: Mode,
    /// `--json` — machine-readable output on stdout.
    json: bool,
    /// `--duration <time>`: the render's length, or how long to play.
    duration: Option<Duration>,
    /// `--input-channel <n>`, counting from 1: capture or file channel.
    input_channel: usize,
}

enum Parsed {
    Run(Box<Args>),
    Help,
    Version { json: bool },
    MidiList { json: bool },
}

/// `30s`, `500ms`, `1.5s`, or a bare number of seconds; above zero.
fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (num, scale) = if let Some(num) = s.strip_suffix("ms") {
        (num, 1e-3)
    } else {
        (s.strip_suffix('s').unwrap_or(s), 1.0)
    };
    let secs = num.parse::<f64>().map(|n| n * scale).map_err(|_| format!("--duration: `{s}` is not a time (e.g. 5s, 1500ms)"))?;
    match Duration::try_from_secs_f64(secs) {
        Ok(d) if !d.is_zero() => Ok(d),
        _ => Err(format!("--duration: `{s}` is not a time above zero")),
    }
}

/// `--fits`: `key=value, …`, or the name of a file that has them a line each.
fn machine(arg: &str) -> Result<Machine, String> {
    let text = match arg.contains('=') {
        true => arg.to_string(),
        false => std::fs::read_to_string(arg).map_err(|e| format!("--fits: cannot read {arg}: {e}"))?,
    };
    Machine::parse(&text).map_err(|e| format!("--fits: {e}"))
}

/// Leaked so the options stay `Copy`; held for the whole run anyway.
fn leak(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

fn parse_args(argv: &[String]) -> Result<Parsed, String> {
    let mut path: Option<PathBuf> = None;
    let mut render_to: Option<PathBuf> = None;
    let mut compile_to: Option<PathBuf> = None;
    let mut fits: Option<Machine> = None;
    let mut duration: Option<Duration> = None;
    let mut check = false;
    let mut input_channel: Option<usize> = None;
    let mut input_file: Option<PathBuf> = None;
    let mut events: Option<PathBuf> = None;
    let mut play = PlayOptions::default();
    // Playback-only flags given, for the error a render or check gives.
    let mut playback_flags: Vec<&str> = Vec::new();
    let mut input = false;
    let mut json = false;
    let mut version = false;
    let (mut midi, mut midi_to, mut midi_list) = (None, None, false);

    let mut i = 1;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if arg == "--midi" {
            // A name, unless what follows is another flag or the patch.
            let port = argv.get(i + 1).filter(|next| !next.starts_with('-') && (path.is_some() || !Path::new(next).is_file()));
            midi = Some(MidiFrom { port: port.map(|p| leak(p)), to: None });
            playback_flags.push(arg);
            i += 1 + usize::from(port.is_some());
            continue;
        }
        let mut value = |what: &str| -> Result<&str, String> {
            i += 1;
            argv.get(i).map(String::as_str).ok_or_else(|| format!("{arg} requires {what}"))
        };
        match arg {
            "-h" | "--help" => return Ok(Parsed::Help),
            "--version" => version = true,
            "--check" => check = true,
            "--json" => json = true,
            "--render" => render_to = Some(PathBuf::from(value("<path>")?)),
            "--compile" => compile_to = Some(PathBuf::from(value("<path>")?)),
            "--fits" => fits = Some(machine(value("<machine>")?)?),
            "--duration" => duration = Some(parse_duration(value("<time>")?)?),
            "--input-file" => input_file = Some(PathBuf::from(value("<wav>")?)),
            "--events" => events = Some(PathBuf::from(value("<file>")?)),
            "--input-channel" => {
                let v = value("<n>")?;
                input_channel = Some(v.parse().ok().filter(|n| *n >= 1).ok_or("--input-channel counts from 1")?);
            }
            "--input" => {
                input = true;
                playback_flags.push(arg);
            }
            "--load" => {
                play.load = true;
                playback_flags.push(arg);
            }
            "--control" => {
                play.control = true;
                playback_flags.push(arg);
            }
            "--buffer" => {
                let v = value("<frames>")?;
                play.buffer = Some(v.parse().ok().filter(|n| *n >= 16).ok_or("--buffer needs at least 16 frames")?);
                playback_flags.push(arg);
            }
            "--midi-list" => midi_list = true,
            "--midi-to" => {
                midi_to = Some(leak(value("<process>")?));
                playback_flags.push(arg);
            }
            "--device" => {
                play.device = Some(leak(value("<name>")?));
                playback_flags.push(arg);
            }
            "--record" => {
                play.record = Some(leak(value("<path>")?));
                playback_flags.push(arg);
            }
            "--tap-input" => {
                play.tap_input = Some(leak(value("<path>")?));
                playback_flags.push(arg);
            }
            other if other.starts_with('-') && other != "-" => return Err(format!("unknown flag: {other}")),
            _ => {
                if path.is_some() {
                    return Err(format!("unexpected positional arg: {arg}"));
                }
                path = Some(PathBuf::from(arg));
            }
        }
        i += 1;
    }
    if version {
        return Ok(Parsed::Version { json });
    }
    if midi_list {
        return Ok(Parsed::MidiList { json });
    }
    let path = path.ok_or("missing <path-to-.fugue-file>")?;
    if input_channel.is_some() && !input && input_file.is_none() {
        return Err("--input-channel needs --input or --input-file".into());
    }
    let mode = if check || compile_to.is_some() || fits.is_some() {
        let extra = [
            ("--check", check && (compile_to.is_some() || fits.is_some())),
            ("--compile", compile_to.is_some() && fits.is_some()),
            ("--render", render_to.is_some()),
            ("--duration", duration.is_some()),
            ("--input-file", input_file.is_some()),
            ("--events", events.is_some()),
        ];
        if let Some(flag) = extra.iter().find(|f| f.1).map(|f| f.0).or(playback_flags.first().copied()) {
            return Err(match (fits, compile_to) {
                (Some(_), _) => format!("--fits takes no {flag}: it weighs the patch, and plays and writes nothing"),
                (_, Some(_)) => format!("--compile takes no {flag}: it checks the patch and writes it, and plays nothing"),
                _ => format!("--check takes no {flag}: it plays and writes nothing"),
            });
        }
        match (fits, compile_to) {
            (Some(machine), _) => Mode::Fits(machine),
            (_, Some(to)) => Mode::Compile { to },
            _ => Mode::Check,
        }
    } else if let Some(to) = render_to {
        if let Some(flag) = playback_flags.first() {
            return Err(format!("{flag} is for playback, not --render"));
        }
        if duration.is_none() && input_file.is_none() {
            return Err("--render requires --duration (or --input-file, whose length it takes)".into());
        }
        Mode::Render { to, input_file, events }
    } else {
        if events.is_some() {
            return Err("--events needs --render".into());
        }
        if input_file.is_some() {
            return Err("--input-file needs --render; live playback from a file is not supported".into());
        }
        if play.tap_input.is_some() && !input {
            return Err("--tap-input needs --input".into());
        }
        if midi_to.is_some() && midi.is_none() {
            return Err("--midi-to needs --midi".into());
        }
        play.midi = midi.map(|m| MidiFrom { to: midi_to, ..m });
        Mode::Play(play)
    };
    let input_channel = input_channel.unwrap_or(1);
    let mode = match mode {
        Mode::Play(mut p) => {
            p.json = json;
            p.duration = duration;
            p.input = input;
            p.input_channel = input_channel - 1;
            Mode::Play(p)
        }
        mode => mode,
    };
    Ok(Parsed::Run(Box::new(Args { path, mode, json, duration, input_channel })))
}

/// Compile `path` and build its engine, reporting any rejection: what
/// `--check` does, and the first step of every mode, so a render or a
/// playback reports a rejected patch the same way. `Err` carries the exit code.
fn check(path: &Path, json: bool) -> Result<(Module, ArrangementEngine), u8> {
    let refuse = |why: String, code| {
        // `cannot read x.fugue: …`, and `x.fugue: the engine …`.
        match why.strip_prefix("cannot read: ") {
            Some(why) => eprintln!("fugue-play: cannot read {}: {why}", path.display()),
            None => eprintln!("fugue-play: {}: {why}", path.display()),
        }
        if json {
            emit(json!({ "ok": false, "file": path, "error": why }));
        }
        Err(code)
    };
    let (src, compiled) = match PatchFile::read(path) {
        Ok(PatchFile::Source(src)) => {
            let compiled = fugue_compiler::compile_to_module(&src);
            (src, compiled)
        }
        Ok(PatchFile::Compiled(module)) => (String::new(), Ok(*module)),
        Err(PlayError::Io(_, e)) => return refuse(format!("cannot read: {e}"), EXIT_FAILURE),
        Err(e) => return refuse(e.to_string(), EXIT_REJECTED),
    };
    let diags = match compiled {
        Ok(module) => match build_arrangement_from_module(&module, SAMPLE_RATE as f32) {
            Ok(engine) => return Ok((module, engine)),
            // A pattern atom that is not a note: placed like a compile error.
            Err(BuildError::Pattern { message, at: Some(at) }) if !src.is_empty() => {
                vec![fugue_compiler::Diagnostic { message, span: at as usize..at as usize + 1 }]
            }
            Err(e) => return refuse(format!("the engine cannot be built: {e}"), EXIT_REJECTED),
        },
        Err(diags) => diags,
    };
    eprintln!("fugue-play: {}: {}", path.display(), fugue_compiler::render_diagnostics(&src, &diags));
    if json {
        let rows: Vec<_> = diags
            .iter()
            .map(|d| {
                let start = d.span.start.min(src.len());
                let end = d.span.end.clamp(start, src.len());
                let line_start = src[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
                json!({
                    "severity": "error",
                    "message": d.message,
                    "line": src[..line_start].bytes().filter(|&b| b == b'\n').count() + 1,
                    "col": src.get(line_start..start).map_or(1, |s| s.chars().count() + 1),
                    "start": start,
                    "end": end,
                })
            })
            .collect();
        emit(json!({ "ok": false, "file": path, "diagnostics": rows }));
    }
    Err(EXIT_REJECTED)
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let prog = argv.first().map_or("fugue-play", String::as_str);
    match argv.get(1).map(String::as_str) {
        Some("--fmt") => return fmt(prog, &argv[2..]),
        Some("--library") => return library(prog, &argv[2..]),
        _ => {}
    }
    let args = match parse_args(&argv) {
        Ok(Parsed::Run(a)) => a,
        Ok(Parsed::Help) => {
            print!("{}", usage(prog));
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Version { json }) => {
            // Version, OS and architecture name the release, not the build.
            // A cache that must tell two builds apart hashes this binary.
            let version = env!("CARGO_PKG_VERSION");
            let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
            if json {
                emit(json!({ "name": "fugue-play", "version": version, "os": os, "arch": arch }));
            } else {
                println!("fugue-play {version} ({os} {arch})");
            }
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::MidiList { json }) => {
            let ports = match midi::names() {
                Ok(ports) => ports,
                Err(why) => {
                    eprintln!("fugue-play: {why}");
                    return ExitCode::from(EXIT_FAILURE);
                }
            };
            if json {
                emit(json!({ "midi_inputs": ports }));
            } else if ports.is_empty() {
                eprintln!("there is no MIDI input port");
            } else {
                ports.iter().enumerate().for_each(|(i, name)| println!("{} {name}", i + 1));
            }
            return ExitCode::SUCCESS;
        }
        Err(msg) => {
            eprintln!("fugue-play: {msg}");
            eprintln!("run `{prog} --help` for the options");
            return ExitCode::from(EXIT_USAGE);
        }
    };

    let (module, engine) = match check(&args.path, args.json) {
        Ok(both) => both,
        Err(code) => return ExitCode::from(code),
    };
    if let Mode::Check = args.mode {
        note_unheard(&engine);
    }
    drop(engine);
    match &args.mode {
        Mode::Check => {
            eprintln!("{}: ok", args.path.display());
            if args.json {
                emit(json!({ "ok": true, "file": args.path, "diagnostics": [], "params": module.signal.params.params }));
            }
            ExitCode::SUCCESS
        }
        Mode::Compile { to } => {
            let bytes = module.to_bytes();
            if let Err(e) = std::fs::write(to, &bytes) {
                eprintln!("fugue-play: cannot write {}: {e}", to.display());
                if args.json {
                    emit(json!({ "ok": false, "file": args.path, "error": format!("cannot write {}: {e}", to.display()) }));
                }
                return ExitCode::from(EXIT_FAILURE);
            }
            eprintln!("wrote {} ({} bytes)", to.display(), bytes.len());
            if args.json {
                emit(json!({ "ok": true, "file": args.path, "compiled": to, "bytes": bytes.len() }));
            }
            ExitCode::SUCCESS
        }
        Mode::Fits(machine) => weigh(&args, &module, machine),
        Mode::Render { to, input_file, events } => render(&args, to, input_file.as_deref(), events.as_deref()),
        Mode::Play(opts) => play(&args, *opts),
    }
}

fn weigh(args: &Args, module: &Module, machine: &Machine) -> ExitCode {
    let path = args.path.display();
    let uses = match fits::check(module, machine) {
        Ok(uses) => uses,
        Err(why) => {
            eprintln!("fugue-play: {path}: {why}");
            if args.json {
                emit(json!({ "ok": false, "file": args.path, "error": why }));
            }
            return ExitCode::from(EXIT_REJECTED);
        }
    };
    let fits = fits::verdict(&uses);
    eprint!("{path}: {}\n\n{}", fits::word(fits), fits::report(&uses, machine));
    if args.json {
        let mut out = fits::as_json(&uses, machine);
        out["ok"] = json!(fits == Some(true));
        out["file"] = json!(args.path);
        emit(out);
    }
    match fits {
        Some(true) => ExitCode::SUCCESS,
        Some(false) => ExitCode::from(EXIT_DOES_NOT_FIT),
        None => ExitCode::from(EXIT_TOO_CLOSE),
    }
}

fn render(args: &Args, to: &Path, input_file: Option<&Path>, events: Option<&Path>) -> ExitCode {
    let fail = |e: &RenderError, written: bool| {
        eprintln!("fugue-play: {e}");
        if args.json {
            let render = written.then_some(to);
            emit(json!({ "ok": false, "file": args.path, "render": render, "error": e.to_string() }));
        }
        let rejected = matches!(e, RenderError::Play(PlayError::Compile(_) | PlayError::Module(_) | PlayError::Engine(_)));
        ExitCode::from(if rejected { EXIT_REJECTED } else { EXIT_FAILURE })
    };
    let samples = match input_file.map(|f| read_input_wav(f, args.input_channel - 1)).transpose() {
        Ok(samples) => samples,
        Err(e) => return fail(&e, false),
    };
    let events = match events.map(read_events).transpose() {
        Ok(events) => events.unwrap_or_default(),
        Err(e) => return fail(&e, false),
    };
    // Without --duration, the length of the input file.
    let duration = args.duration.unwrap_or_else(|| {
        Duration::from_secs_f64(samples.as_ref().map_or(0, Vec::len) as f64 / f64::from(SAMPLE_RATE))
    });
    eprintln!(
        "rendering {} → {} ({SAMPLE_RATE} Hz, {:.3}s)",
        args.path.display(),
        to.display(),
        duration.as_secs_f64(),
    );
    match render_fugue_file(&args.path, duration, to, samples.as_deref(), &events) {
        Ok(()) => {
            eprintln!("wrote {}", to.display());
            if args.json {
                emit(json!({
                    "ok": true,
                    "file": args.path,
                    "render": to,
                    "sample_rate": SAMPLE_RATE,
                    "seconds": duration.as_secs_f64(),
                }));
            }
            ExitCode::SUCCESS
        }
        Err(e @ RenderError::NonFinite { .. }) => {
            eprintln!("wrote {}", to.display());
            fail(&e, true)
        }
        Err(e) => fail(&e, false),
    }
}

#[allow(clippy::disallowed_methods, reason = "a level printed after playback, not the audio path")]
fn play(args: &Args, opts: PlayOptions) -> ExitCode {
    install_stop_handler();
    match play_fugue_file(&args.path, opts, &STOP) {
        Ok(s) => {
            let late = s.late_callbacks.map_or("not measured".to_string(), |n| n.to_string());
            eprintln!("played {:.1}s: {} stream error(s), late callbacks: {late}", s.seconds, s.stream_errors);
            if let Some(i) = s.input {
                eprintln!(
                    "live input: peak {:.1} dBFS, {} frame(s) starved, {} dropped, {} trimmed",
                    20.0 * i.peak.max(1e-9).log10(),
                    i.underflow_frames,
                    i.overflow_frames,
                    i.trimmed_frames,
                );
            }
            if let Some(m) = s.midi {
                eprintln!(
                    "midi: {} message(s), each {:.1} ms after it was sent; {} off their sample, {} dropped, {} stamped later than they came",
                    m.messages, m.latency_ms, m.off_time, m.lost, m.ahead,
                );
            }
            if args.json {
                emit(json!({
                    "type": "summary",
                    "seconds": s.seconds,
                    "stream_errors": s.stream_errors,
                    "late_callbacks": s.late_callbacks,
                    "input": s.input.map(|i| json!({
                        "peak": i.peak,
                        "underflow_frames": i.underflow_frames,
                        "overflow_frames": i.overflow_frames,
                        "trimmed_frames": i.trimmed_frames,
                    })),
                    "midi": s.midi.map(|m| json!({
                        "messages": m.messages,
                        "off_time": m.off_time,
                        "dropped": m.lost,
                        "ahead": m.ahead,
                        "latency_ms": m.latency_ms,
                        "slowest_ms": m.slowest_ms,
                        "clock": m.clock,
                    })),
                    "dropped": s.dropped(),
                }));
            }
            if s.dropped() { ExitCode::from(EXIT_DROPPED) } else { ExitCode::SUCCESS }
        }
        Err(e) => {
            eprintln!("fugue-play: {e}");
            if args.json {
                emit(json!({ "type": "error", "error": e.to_string() }));
            }
            ExitCode::from(EXIT_FAILURE)
        }
    }
}

/// `--fmt [--check] <file>…`: rewrite files in the canonical layout, or name
/// those that are not in it. A file that does not parse is left as it is.
fn fmt(prog: &str, args: &[String]) -> ExitCode {
    let check = args.first().is_some_and(|a| a == "--check");
    let paths = &args[usize::from(check)..];
    if paths.is_empty() || paths.iter().any(|p| p.starts_with("--")) {
        eprintln!("fugue-play: usage: {prog} --fmt [--check] <file.fugue>…");
        return ExitCode::from(EXIT_USAGE);
    }
    let mut code = 0;
    for path in paths {
        let done = std::fs::read_to_string(path).map_err(|e| (EXIT_FAILURE, e.to_string())).and_then(|src| {
            let out = fugue_compiler::fmt::format(&src).map_err(|d| (EXIT_REJECTED, fugue_compiler::render_diagnostics(&src, &[d])))?;
            match (out == src, check) {
                (true, _) => Ok(()),
                (false, true) => Err((EXIT_FAILURE, format!("not formatted; `fugue-play --fmt {path}` formats it"))),
                (false, false) => std::fs::write(path, out).map_err(|e| (EXIT_FAILURE, e.to_string())),
            }
        });
        if let Err((c, why)) = done {
            eprintln!("fugue-play: {path}: {why}");
            code = code.max(c);
        }
    }
    ExitCode::from(code)
}

/// `--library [<item>]`: every item, its ports and its knobs, or one's source.
fn library(prog: &str, args: &[String]) -> ExitCode {
    let mut text = String::new();
    match args {
        [] => {
            for i in fugue_compiler::library::items() {
                let _ = writeln!(text, "{}({})\n    {}", i.name, i.ports.join(", "), i.about);
                for k in &i.knobs {
                    let _ = writeln!(text, "    {:<10} {} to {}, {}", k.name, k.lo, k.hi, k.default);
                }
            }
        }
        [item] => match fugue_compiler::library::source(item) {
            Ok(source) => text.push_str(source),
            Err(why) => {
                eprintln!("fugue-play: {why}");
                return ExitCode::from(EXIT_USAGE);
            }
        },
        _ => {
            eprintln!("fugue-play: usage: {prog} --library [<item>]");
            return ExitCode::from(EXIT_USAGE);
        }
    }
    let _ = std::io::stdout().write_all(text.as_bytes());
    ExitCode::SUCCESS
}

fn usage(prog: &str) -> String {
    format!(
        "\
usage: {prog} <path-to-.fugue-file> [OPTIONS]

The file is a source, or what --compile wrote.

A patch runs at 48000 samples a second, played or rendered.

Playback (the default) plays through the audio device until stopped (one that
cannot run at 48 kHz is refused), and reloads the file each time it is saved; an edit that
does not load is reported and the last good version keeps playing. A limiter,
1 ms late, turns the output down to a true peak of -1 dBTP; a sample that is
NaN or inf plays as silence, with a warning.

A save goes on from the bar the music has reached, also when it puts another
piece in the file. To hear a piece from its beginning, stop fugue-play and
run it again.

Render (--render) writes a 32-bit float WAV, one channel per output of the
patch, not limited. Two renders with the same arguments are byte-identical. A
NaN or inf sample is written as it is, with a warning, and exits 1.

Check (--check) compiles the patch and builds its engine, with no audio.

OPTIONS
  --check                   compile and build only
  --compile <path>          write the compiled patch to <path>. It is played,
                            rendered and checked as its source is, by a fugue
                            of the same compiled format, and by an engine
                            built without the compiler
  --fits <machine>          say whether a small machine could play the patch,
                            what share of its memory and time that takes, and
                            what costs the most. The memory is the most there
                            ever is, while the patch is built, and if yours is
                            in pieces, one of them has to be as long as the
                            longest single block. Exits 5 if it does not fit
                            and 6 if it is too close to say. The machine is
                            `key=value` pairs with commas between, or a file
                            of them, one a line:
                              core       m7, m33 or m4 (ARM Cortex-M)
                              clock      600MHz
                              ram        1MB
                              program    2MB of program memory
                              host       how much of that your own code and
                                         its libraries take (0): a build of
                                         libDaisy took 95KB, for example
                              fpu        double or single (double on an m7)
                              block      samples a block (48)
                              hot-swap   yes if a new patch is to take over
                                         from one that plays (no)
                              opt-level  how the engine is built: 3, or s for
                                         a smaller, slower one (3)
                            A microcontroller of 2020, for example:
                            --fits \"core=m7, clock=600MHz, ram=1MB,
                            program=8MB\"
  --fmt [--check] <file>…   rewrite the files in the canonical layout, or
                            only name those that are not in it (exit 1);
                            --fmt comes first
  --library [<item>]        list the built-in instruments and effects with
                            their knobs, or print one's source
                            (--library drums.kick)
  --render <path>           write a WAV to <path> instead of playing
  --duration <time>         render length, or how long to play (e.g. 5s,
                            1500ms, 2.5); a render is rounded to the nearest
                            frame. With --input-file it defaults to the
                            file's length
  --input                   play: the patch's `live` hears the capture
                            device (`live -> fx` routes it); with no device
                            it is silent
  --input-file <wav>        render: the patch's `live` hears a 16-bit, 24-bit
                            or 32-bit float WAV at 48 kHz; silence
                            after the file ends
  --input-channel <n>       capture or --input-file channel to use (default 1)
  --events <file>           render: play MIDI from a file, as from a keyboard.
                            A line is a sample, counted from the start, and
                            the bytes sent then: `4800 90 45 64` strikes the A
                            of 440 Hz at 0.1 s. Keys, knobs and pads do what
                            they do with --midi: the keys play the first
                            process that takes `note`
  --load                    play: report DSP load + callback gaps every 2 s
  --buffer <frames>         play: block size to ask the device for, at least 16
                            (e.g. 128)
  --device <name>           play: open this device for output and input, e.g.
                            plughw:CARD=USB,DEV=0 reaches a sound card
                            directly, for the lowest latency
  --control                 play: take `set <process.knob> <value>` lines on
                            stdin; one that is refused (an unknown knob, one
                            the score drives, a value out of range) is reported
  --midi [<port>]           play: a MIDI device plays along. <port> is the name of
                            an input port, a part of it, or its number in
                            --midi-list; with none, every port there is at the
                            start is heard, and one plugged in later is not
                            until fugue-play is started again. The keys play
                            the first process that takes `note`,
                            whose pattern is silent while one is down. How hard a
                            key is struck is the strength `vel`, the square of its
                            velocity. The wheel bends 2 semitones, or as many
                            as the device says; the sustain pedal holds. The
                            first knob of the device that you turn turns the
                            first knob of the process that the keys play, the
                            next one its second, and so on; the list is printed
                            at the start. (A button that sends 0 and 127 turns
                            nothing.) A knob that the
                            score drives does not turn. Pads, which are keys on
                            channel 10, strike the drums: 36 the first process
                            that takes `trig` or `gate` and no `note`, 37 the
                            second. These two rules are provisional, and the
                            same on the web page. All is heard on its
                            sample, a fixed time later: two blocks and 3 ms
                            on a Mac, 24 ms in all, and 8 with --buffer 128
  --midi-to <process>       play, with --midi: the keys play this process
  --midi-list               print the MIDI input ports, and exit
  --record <wav>            play: write the patch's output, before the
                            limiter, to a 32-bit float WAV
  --tap-input <pipe>        play, with --input: stream the captured input,
                            before the patch, to a named pipe (u32 sample
                            rate, then mono f32 samples, both little-endian;
                            a read may end inside a sample) for a reader such
                            as a tuner
  --json                    data on stdout: one object, or JSON lines for
                            playback
  --version                 print the version
  -h, --help                this message

EXIT CODES
  0 success
  1 runtime failure: a file that cannot be read or written, the audio
    device, a render that output NaN or inf
  2 usage error
  3 the patch is rejected: it does not compile or its engine cannot be built
  4 playback dropped audio
  5 the patch does not fit the machine of --fits
  6 the estimate of --fits is too close to say

Examples:
  {prog} examples/songs/undertow.fugue
  {prog} examples/synths/filtered-saw.fugue --check --json
  {prog} examples/synths/filtered-saw.fugue --render out.wav --duration 5s
  {prog} examples/guitar/play-along.fugue --input
  {prog} examples/synths/filtered-saw.fugue --fits \"core=m33, clock=150MHz, ram=520KB, program=4MB\"
  {prog} tone.fugue --render wet.wav --input-file dry.wav
",
    )
}
