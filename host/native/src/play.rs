//! Load a `.fugue` file, render it to a WAV file, or play it through cpal on
//! the arrangement engine (the one the browser runs). `fugue-play` sits on
//! top of this.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use fugue_eval::BuildError;
use fugue_eval::arrangement::{ArrangementEngine, build_arrangement_from_module};
use fugue_eval::limiter::{CEILING, Limiter};
use fugue_module::wire::WireError;
use fugue_module::{Module, ParamError, SAMPLE_RATE};
use rtrb::{Consumer, Producer};

use crate::load::{LoadMeter, LoadTotals};
use crate::midi::{self, Choice, Counts, Keyboard, MidiSummary};
use crate::swap::{Build, Stamp, Swap, commit_swap, file_stamp, run_watcher};

#[derive(Debug)]
pub enum PlayError {
    /// The source file could not be read.
    Io(PathBuf, std::io::Error),
    /// The source is rejected; the diagnostics, rendered with line, column
    /// and caret.
    Compile(String),
    /// A compiled patch that cannot be read.
    Module(WireError),
    /// The engine could not be built from a module that compiled.
    Engine(BuildError),
    /// The host has an input and the patch has no `live`.
    NoLive,
}

impl std::fmt::Display for PlayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlayError::Io(path, e) => write!(f, "cannot read {}: {e}", path.display()),
            PlayError::Compile(s) => f.write_str(s),
            PlayError::Module(e) => write!(f, "{e}"),
            PlayError::Engine(e) => write!(f, "the engine cannot be built: {e}"),
            PlayError::NoLive => f.write_str("this patch has no audio input: route it with `live -> <process>`"),
        }
    }
}

impl std::error::Error for PlayError {}

/// A build error placed in `src` when it names a byte there (a pattern atom
/// that is not a note), so it prints with line, column and caret like a
/// compile error; otherwise [`PlayError::Engine`].
pub fn locate(src: &str, e: BuildError) -> PlayError {
    match e {
        // A compiled patch comes without its source.
        BuildError::Pattern { message, at: Some(at) } if !src.is_empty() => {
            let at = at as usize;
            let diag = fugue_compiler::Diagnostic { message, span: at..at + 1 };
            PlayError::Compile(fugue_compiler::render_diagnostics(src, &[diag]))
        }
        e => PlayError::Engine(e),
    }
}

/// The most sample data one WAV file holds: its sizes are 32-bit, and the
/// header (at most 68 bytes as `hound` writes it) counts against the
/// file's.
const WAV_DATA_MAX: u64 = u32::MAX as u64 - 68;

/// How native playback runs and what it reports.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlayOptions {
    /// Measure DSP load and callback gaps, reported every 2 s.
    pub load: bool,
    /// Machine-readable reports as JSON lines on stdout.
    pub json: bool,
    /// Stop after this long. `None` plays until stopped.
    pub duration: Option<Duration>,
    /// Capture from the input device and feed it to the patch's `live`.
    pub input: bool,
    /// Which capture channel to use, counting from 0.
    pub input_channel: usize,
    /// Ask the device for this many frames per block. `None` takes its default.
    pub buffer: Option<u32>,
    /// Open this device for output and input instead of the defaults, e.g.
    /// `plughw:CARD=USB,DEV=0` to reach a sound card without the audio
    /// server in between.
    pub device: Option<&'static str>,
    /// Write what the engine plays (before the [`Limiter`]) to this WAV file.
    pub record: Option<&'static str>,
    /// Stream the captured input, before the patch, to this path as it
    /// arrives: the sample rate as a little-endian `u32`, then mono `f32`
    /// samples. Meant for a named pipe with a reader on the other end.
    pub tap_input: Option<&'static str>,
    /// Take `set <param> <value>` lines on stdin while playing.
    pub control: bool,
    /// Play what MIDI devices send.
    pub midi: Option<MidiFrom>,
}

/// Which devices play, and what.
#[derive(Debug, Clone, Copy, Default)]
pub struct MidiFrom {
    /// The input port, by its name, a part of it or its number. `None` listens to each there is at the start.
    pub port: Option<&'static str>,
    /// The process that the keys play. `None` is the first that takes `note`.
    pub to: Option<&'static str>,
}

/// What happened during one playback run.
#[derive(Debug, Clone, Copy)]
pub struct PlaySummary {
    pub seconds: f64,
    /// Errors the audio backend reported that may have been heard (buffer
    /// underruns and overruns, backend errors), output and input together.
    pub stream_errors: u64,
    /// Callbacks whose DSP work overran the block. `None` unless
    /// [`PlayOptions::load`] measured it.
    pub late_callbacks: Option<u64>,
    /// `None` unless the run had a live input.
    pub input: Option<InputSummary>,
    /// `None` unless MIDI was listened to.
    pub midi: Option<MidiSummary>,
}

/// What happened to a live input during one playback run.
#[derive(Debug, Clone, Copy)]
pub struct InputSummary {
    /// Frames the patch wanted before capture had delivered them (heard as silence).
    pub underflow_frames: u64,
    /// Captured frames dropped because the queue was full.
    pub overflow_frames: u64,
    /// Captured frames skipped to keep latency from creeping.
    pub trimmed_frames: u64,
    /// Largest absolute sample captured, 1.0 = full scale.
    pub peak: f32,
}

impl PlaySummary {
    /// True when the listener may have heard a gap.
    pub fn dropped(&self) -> bool {
        self.stream_errors > 0
            || self.late_callbacks.unwrap_or(0) > 0
            || self.input.is_some_and(|i| i.underflow_frames > 0 || i.overflow_frames > 0)
    }
}

/// A stream that reports more errors than this inside one second is not
/// recovering (seen as an endless `POLLERR` on the ALSA backend); playback
/// ends with an error instead of spinning.
const STREAM_FAILED_PER_SEC: u64 = 1000;

/// The error kinds a stream reports, by the code [`StreamHealth`] stores
/// (index + 1; 0 is "none"). A kind added to cpal later counts as `Other`,
/// the last.
const ERROR_KINDS: [cpal::ErrorKind; 14] = {
    use cpal::ErrorKind::*;
    [
        DeviceBusy, DeviceChanged, DeviceNotAvailable, HostUnavailable, InvalidInput, PermissionDenied,
        RealtimeDenied, ResourceExhausted, StreamInvalidated, UnsupportedConfig, UnsupportedOperation, Xrun,
        BackendError, Other,
    ]
};

/// What one stream's error callback has seen, for the thread that waits on
/// playback to report. The callback only touches atomics: on ALSA it runs on
/// the audio thread, so it must not print.
// Ordering rationale: Relaxed throughout. Each field is an independent
// counter or flag that the waiting thread polls as a best-effort snapshot;
// nothing is ordered against them, and a poll late is harmless.
#[derive(Clone, Default)]
struct StreamHealth {
    /// Errors that may have been heard: xruns and backend errors.
    errors: Arc<AtomicU64>,
    /// The device went away or the stream must be rebuilt.
    lost: Arc<AtomicBool>,
    /// The kind of the latest error, as an [`ERROR_KINDS`] code.
    last: Arc<AtomicU8>,
    /// Reports of any kind since the waiting thread last printed.
    unreported: Arc<AtomicU64>,
}

impl StreamHealth {
    fn error_fn(&self) -> impl FnMut(cpal::Error) + Send + 'static {
        let health = self.clone();
        move |err| {
            let kind = err.kind();
            let code = ERROR_KINDS.iter().position(|&k| k == kind).unwrap_or(ERROR_KINDS.len() - 1) + 1;
            // Ordering rationale: Relaxed, see `StreamHealth`.
            health.last.store(code as u8, Relaxed);
            health.unreported.fetch_add(1, Relaxed);
            match kind {
                cpal::ErrorKind::DeviceNotAvailable
                | cpal::ErrorKind::StreamInvalidated
                | cpal::ErrorKind::HostUnavailable => health.lost.store(true, Relaxed),
                // The stream follows the new route, and a refused priority
                // is a risk, not a gap: neither was heard.
                cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied => {}
                _ => {
                    health.errors.fetch_add(1, Relaxed);
                }
            }
        }
    }

    /// The text of the latest error kind.
    fn last_kind(&self) -> String {
        // Ordering rationale: Relaxed, see `StreamHealth`.
        match self.last.load(Relaxed) {
            0 => "no error".into(),
            code => ERROR_KINDS[code as usize - 1].to_string(),
        }
    }
}

/// The waiting thread's side of a [`StreamHealth`]: prints at most one line a
/// second, and flags a stream that has stopped recovering.
struct HealthReport {
    what: &'static str,
    health: StreamHealth,
    printed_at: Option<Instant>,
    window_start: Instant,
    errors_at_window_start: u64,
    flooded: bool,
}

impl HealthReport {
    fn new(what: &'static str, health: &StreamHealth) -> Self {
        Self {
            what,
            health: health.clone(),
            printed_at: None,
            window_start: Instant::now(),
            errors_at_window_start: 0,
            flooded: false,
        }
    }

    /// Print what has arrived, if a second has passed since the last print.
    fn poll(&mut self) {
        let now = Instant::now();
        // Ordering rationale: Relaxed, see `StreamHealth`.
        let errors = self.health.errors.load(Relaxed);
        if now.duration_since(self.window_start) >= Duration::from_secs(1) {
            self.flooded |= errors - self.errors_at_window_start > STREAM_FAILED_PER_SEC;
            self.window_start = now;
            self.errors_at_window_start = errors;
        }
        if self.printed_at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
            return;
        }
        let n = self.health.unreported.swap(0, Relaxed);
        if n > 0 {
            eprintln!("{} stream: {} ({n} report(s))", self.what, self.health.last_kind());
            self.printed_at = Some(now);
        }
    }

    /// The stream is gone or not recovering.
    fn failed(&self) -> bool {
        // Ordering rationale: Relaxed, see `StreamHealth`.
        self.flooded || self.health.lost.load(Relaxed)
    }
}

/// The `errno` of a refused real-time promotion, for the waiting thread to
/// report; 0 when none was refused.
// Ordering rationale: Relaxed — a lone value written once by an audio
// thread and polled by the waiting thread; nothing is ordered against it.
static PROMOTION_REFUSED: AtomicI32 = AtomicI32::new(0);

/// Real-time priority for the audio threads: above ordinary work, below the
/// audio server's own threads.
#[cfg(target_os = "linux")]
const AUDIO_THREAD_PRIORITY: libc::c_int = 70;

/// Give the calling thread real-time scheduling, the first time it is called.
///
/// With small blocks the deadline is about a millisecond, and a thread at
/// normal priority waits behind whatever else is running. A process without
/// the permission keeps normal priority; the waiting thread says so.
fn promote_audio_thread(done: &mut bool) {
    let first = !std::mem::replace(done, true);
    #[cfg(not(target_os = "linux"))]
    let _ = first;
    #[cfg(target_os = "linux")]
    if first {
        let param = libc::sched_param { sched_priority: AUDIO_THREAD_PRIORITY };
        // SAFETY: pid 0 is the calling thread, and `param` is a valid
        // `sched_param` that outlives the call.
        // `SCHED_RESET_ON_FORK` keeps the priority from being inherited.
        let policy = libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK;
        if unsafe { libc::sched_setscheduler(0, policy, &param) } != 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
            // Ordering rationale: Relaxed, see `PROMOTION_REFUSED`.
            PROMOTION_REFUSED.store(errno, Relaxed);
        }
    }
}

/// An output callback that promotes its thread on the first block and runs
/// `f` under the real-time checks. The promotion is a syscall, made once,
/// so it sits outside them.
fn realtime_callback<T, I, F>(f: F) -> impl FnMut(&mut [T], &I) + Send + 'static
where
    F: FnMut(&mut [T], &I) + Send + 'static,
    T: 'static,
    I: 'static,
{
    let mut checked = crate::rt_effect::rt_audio_callback(f);
    let mut promoted = false;
    move |data, info| {
        promote_audio_thread(&mut promoted);
        checked(data, info)
    }
}

/// Capture-to-playback queue length in frames. Far above the latency target:
/// the playback side trims it, so this only bounds a stalled reader.
const INPUT_QUEUE_FRAMES: usize = 1 << 14;

/// Playback blocks of captured audio queued before the patch starts reading.
const INPUT_PRIME_BLOCKS: usize = 2;

/// Playback-side bookkeeping for the capture queue.
///
/// The two callbacks arrive in bursts whose pattern depends on the audio
/// server, so no fixed queue length is right: too short starves, too long is
/// latency. Instead the queue is watched for a second at a time, and only
/// audio it never came close to needing is discarded.
struct InputFeed {
    rx: rtrb::Consumer<f32>,
    stats: Arc<InputStats>,
    /// False until the queue first holds [`INPUT_PRIME_BLOCKS`]; the patch
    /// hears silence until then, and that silence is not a dropout.
    primed: bool,
    /// Lowest queue level left after a block was taken, this window.
    low: isize,
    /// Frames played in this window.
    window: usize,
}

impl InputFeed {
    fn new(rx: rtrb::Consumer<f32>, stats: Arc<InputStats>) -> Self {
        Self { rx, stats, primed: false, low: isize::MAX, window: 0 }
    }

    fn discard(&mut self, frames: usize) {
        if frames > 0
            && let Ok(chunk) = self.rx.read_chunk(frames)
        {
            chunk.commit_all();
            // Ordering rationale: Relaxed, see `InputStats`.
            self.stats.trimmed.fetch_add(frames as u64, Relaxed);
        }
    }

    /// Call once at the top of each playback block of `block` frames.
    #[inline]
    fn begin_block(&mut self, block: usize, sr: u32) {
        let queued = self.rx.slots();
        if !self.primed {
            let want = INPUT_PRIME_BLOCKS * block;
            if queued >= want {
                // Whatever piled up while the streams started is stale.
                self.discard(queued - want);
                self.primed = true;
            }
            return;
        }
        self.low = self.low.min(queued as isize - block as isize);
        self.window += block;
        if self.window >= sr as usize {
            // Keep one block above the worst case seen; drop the rest.
            let spare = self.low - block as isize;
            if spare > 0 {
                self.discard(spare as usize);
            }
            self.low = isize::MAX;
            self.window = 0;
        }
    }

    /// The next captured sample, or silence. Returns whether it starved.
    #[inline]
    fn next(&mut self) -> (f32, bool) {
        if !self.primed {
            return (0.0, false);
        }
        match self.rx.pop() {
            Ok(x) => (x, false),
            Err(_) => (0.0, true),
        }
    }
}

/// Counters for a live input, written by the two audio callbacks.
// Ordering rationale: Relaxed throughout — independent statistics, read as a
// snapshot after both streams have been dropped.
#[derive(Default)]
struct InputStats {
    underflow: AtomicU64,
    overflow: AtomicU64,
    trimmed: AtomicU64,
    /// Bits of the largest absolute sample. Non-negative floats order the
    /// same as their bit patterns, so `fetch_max` is a float max.
    peak_bits: AtomicU32,
}

impl InputStats {
    fn summary(&self) -> InputSummary {
        InputSummary {
            underflow_frames: self.underflow.load(Relaxed),
            overflow_frames: self.overflow.load(Relaxed),
            trimmed_frames: self.trimmed.load(Relaxed),
            peak: f32::from_bits(self.peak_bits.load(Relaxed)),
        }
    }
}

/// Device sample formats playback and capture can use.
fn usable_format(f: SampleFormat) -> bool {
    matches!(f, SampleFormat::F32 | SampleFormat::I32 | SampleFormat::I16 | SampleFormat::U16)
}

/// The best of `configs` that runs at [`SAMPLE_RATE`] with at least `need` channels:
/// f32 first, then a config with `prefer` channels or more, then the fewest
/// channels.
fn pick_config(
    configs: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
    need: usize,
    prefer: usize,
) -> Option<cpal::SupportedStreamConfig> {
    configs
        .filter(|c| {
            usable_format(c.sample_format())
                && (c.min_sample_rate()..=c.max_sample_rate()).contains(&SAMPLE_RATE)
                && c.channels() as usize >= need
        })
        .min_by_key(|c| (c.sample_format() != SampleFormat::F32, (c.channels() as usize) < prefer, c.channels()))
        .map(|c| c.with_sample_rate(SAMPLE_RATE))
}

/// The device called `name`, or an error listing the names that exist.
fn named_device(host: &cpal::Host, name: &str) -> Result<cpal::Device, Box<dyn std::error::Error>> {
    let id = |d: &cpal::Device| d.id().map(|id| id.id().to_string()).unwrap_or_default();
    if let Some(device) = host.devices()?.find(|d| id(d) == name) {
        return Ok(device);
    }
    let known: Vec<String> = host.devices()?.map(|d| id(&d)).collect();
    Err(format!("no audio device named `{name}`; known devices:\n  {}", known.join("\n  ")).into())
}

/// What to open an output device with: `own`, the config it runs in already,
/// where that will do, else the best of `offered`. There is no resampler, so a
/// device that cannot run at [`SAMPLE_RATE`] is refused.
fn output_config(
    own: Option<cpal::SupportedStreamConfig>,
    offered: Vec<cpal::SupportedStreamConfigRange>,
) -> Result<cpal::SupportedStreamConfig, String> {
    let fits = |c: &cpal::SupportedStreamConfig| usable_format(c.sample_format()) && c.sample_rate() == SAMPLE_RATE;
    own.filter(fits).or_else(|| pick_config(offered.iter().copied(), 1, 2)).ok_or_else(|| {
        let mut rates: Vec<String> = offered
            .iter()
            .map(|c| match (c.min_sample_rate(), c.max_sample_rate()) {
                (lo, hi) if lo == hi => format!("{lo}"),
                (lo, hi) => format!("{lo} to {hi}"),
            })
            .collect();
        rates.dedup();
        format!(
            "the output device cannot play: fugue runs at {SAMPLE_RATE} Hz, in f32, i32, i16 or u16, and it offers {}; \
             set it to {SAMPLE_RATE} Hz, or pick another with --device",
            if rates.is_empty() { "nothing".into() } else { format!("{} Hz", rates.join(", ")) }
        )
    })
}

/// The output device, the default or the named one, and its config.
fn open_output(
    host: &cpal::Host,
    opts: PlayOptions,
) -> Result<(cpal::Device, cpal::SupportedStreamConfig), Box<dyn std::error::Error>> {
    let (device, own) = match opts.device {
        None => {
            let device = host.default_output_device().ok_or("no default output device available")?;
            let own = device.default_output_config()?;
            (device, Some(own))
        }
        Some(name) => (named_device(host, name)?, None),
    };
    let config = output_config(own, device.supported_output_configs()?.collect())?;
    Ok((device, config))
}

/// Longest parameter name a control line can carry.
const CONTROL_NAME_MAX: usize = 48;

/// One parameter change on its way to the audio callback. The name travels
/// inline so the message needs no allocation and survives a hot-swap that
/// renumbers the parameters.
#[derive(Clone, Copy)]
struct ParamSet {
    name: [u8; CONTROL_NAME_MAX],
    len: u8,
    value: f32,
}

impl ParamSet {
    fn parse(line: &str) -> Option<Self> {
        let mut words = line.split_whitespace();
        let (Some("set"), Some(name), Some(value), None) = (words.next(), words.next(), words.next(), words.next())
        else {
            return None;
        };
        let value: f32 = value.parse().ok().filter(|v: &f32| v.is_finite())?;
        if name.len() > CONTROL_NAME_MAX {
            return None;
        }
        let mut buf = [0u8; CONTROL_NAME_MAX];
        buf[..name.len()].copy_from_slice(name.as_bytes());
        Some(Self { name: buf, len: name.len() as u8, value })
    }

    fn name(&self) -> &str {
        // Built from a `&str`, so this cannot fail.
        std::str::from_utf8(&self.name[..self.len as usize]).unwrap_or("")
    }
}

/// Read `set <param> <value>` lines from stdin until it closes, handing each
/// to the audio callback. A full queue drops the line: the next slider
/// movement supersedes it.
fn spawn_control_reader() -> std::io::Result<Consumer<ParamSet>> {
    let (mut tx, rx) = rtrb::RingBuffer::<ParamSet>::new(256);
    std::thread::Builder::new().name("fugue-host-control".into()).spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            match ParamSet::parse(&line) {
                Some(msg) => {
                    let _ = tx.push(msg);
                }
                None if line.trim().is_empty() => {}
                None => eprintln!("control: expected `set <param> <value>`, got `{}`", line.trim()),
            }
        }
    })?;
    Ok(rx)
}

/// What the engine did not take, on its way to the thread that prints. `None`
/// is a name the patch does not have.
type Refusal = (ParamSet, Option<ParamError>);

/// Set what the control reader sent, on the audio thread; a refusal goes to
/// `refused`, or nowhere once that is full.
fn take_control(engine: &mut ArrangementEngine, sent: &mut Consumer<ParamSet>, refused: &mut Producer<Refusal>) {
    while let Ok(msg) = sent.pop() {
        // Looked up first: the engine's error for an unknown name allocates.
        let known = engine.param_specs().iter().any(|p| p.name == msg.name());
        let error = if known { engine.set_param(msg.name(), msg.value).err() } else { None };
        if !known || error.is_some() {
            let _ = refused.push((msg, error));
        }
    }
}

fn refused_line((msg, error): &Refusal) -> String {
    match error {
        Some(e) => format!("control: `{}` not set: {e}", msg.name()),
        None => format!("control: the patch has no knob `{}` (a knob is `process.knob`)", msg.name()),
    }
}

/// Writes live audio to a file from its own thread: playback to a WAV file,
/// or the captured input to a pipe. The audio callback only pushes samples
/// into a queue; a full queue drops them and counts the loss. What the pipe's
/// reader is absent or too slow for is discarded without being counted.
//
// Ordering rationale: Relaxed throughout — `done` is a lone stop flag the
// writer polls, and `lost` a statistic the audio thread adds to and `Drop`
// reads once the stream is gone; a stale value would be harmless.
struct Recorder {
    what: &'static str,
    done: Arc<AtomicBool>,
    lost: Arc<AtomicU64>,
    /// Returns why the writer stopped early, if it did.
    writer: Option<std::thread::JoinHandle<Option<String>>>,
}

impl Recorder {
    fn start(path: &str, channels: usize) -> Result<(Self, rtrb::Producer<f32>), Box<dyn std::error::Error>> {
        let spec = hound::WavSpec {
            channels: channels as u16,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut wav = hound::WavWriter::create(path, spec).map_err(|e| format!("--record {path}: {e}"))?;
        // Whole frames up to the WAV size limit.
        let max_samples = WAV_DATA_MAX / 4 / channels as u64 * channels as u64;
        // Two seconds of headroom for a writer that wakes every 20 ms.
        let (tx, mut rx) = rtrb::RingBuffer::<f32>::new(SAMPLE_RATE as usize * channels * 2);
        let done = Arc::new(AtomicBool::new(false));
        let lost = Arc::new(AtomicU64::new(0));
        let finished = Arc::clone(&done);
        let writer = std::thread::Builder::new().name("fugue-host-recorder".into()).spawn(move || {
            let mut written = 0_u64;
            let mut stopped = None;
            loop {
                let last = finished.load(Relaxed);
                while let Ok(x) = rx.pop() {
                    // After a stop the queue is still drained, so the audio
                    // side never sees it full.
                    if stopped.is_some() {
                        continue;
                    }
                    if written == max_samples {
                        stopped = Some(format!("stopped at the WAV size limit, {:.0} s in", written as f64 / (f64::from(SAMPLE_RATE) * channels as f64)));
                    } else if let Err(e) = wav.write_sample(x) {
                        stopped = Some(format!("stopped: {e}"));
                    } else {
                        written += 1;
                    }
                }
                if last {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if let Err(e) = wav.finalize() {
                stopped.get_or_insert(format!("could not finish the file: {e}"));
            }
            stopped
        })?;
        Ok((Self { what: "recording", done, lost, writer: Some(writer) }, tx))
    }

    /// Stream mono samples to `path`, which is opened when something is
    /// reading it and reopened if the reader goes away. Nothing here waits
    /// on the reader: what it is not there for, or is too slow for, is
    /// discarded. `path` must be a named pipe; anything else is refused, so
    /// a mistyped path cannot overwrite a file. While the patch is starved
    /// of input the reader gets the same silence the patch does.
    #[cfg(unix)]
    fn tap(path: &'static str) -> std::io::Result<(Self, rtrb::Producer<f32>)> {
        use std::os::unix::fs::FileTypeExt;
        use std::os::unix::fs::OpenOptionsExt;
        /// Bytes every pipe takes whole or not at all (the least POSIX
        /// allows `PIPE_BUF` to be), so a write never ends inside a sample.
        const WHOLE_WRITE: usize = 512;
        let is_pipe = |m: std::io::Result<fs::Metadata>| m.is_ok_and(|m| m.file_type().is_fifo());
        if !is_pipe(fs::metadata(path)) {
            return Err(std::io::Error::other(format!("--tap-input: {path} is not a named pipe (make one with mkfifo)")));
        }
        let (tx, mut rx) = rtrb::RingBuffer::<f32>::new(SAMPLE_RATE as usize * 2);
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let writer = std::thread::Builder::new().name("fugue-host-input-tap".into()).spawn(move || {
            let mut sink: Option<fs::File> = None;
            let mut bytes = Vec::with_capacity(WHOLE_WRITE);
            loop {
                let last = finished.load(Relaxed);
                if sink.is_none() {
                    // Fails until a reader has the pipe open.
                    sink = fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(path).ok().filter(|f| is_pipe(f.metadata()));
                    if let Some(f) = sink.as_mut()
                        && f.write_all(&SAMPLE_RATE.to_le_bytes()).is_err()
                    {
                        sink = None;
                    }
                }
                while !rx.is_empty() {
                    bytes.clear();
                    while bytes.len() < WHOLE_WRITE
                        && let Ok(x) = rx.pop()
                    {
                        bytes.extend_from_slice(&x.to_le_bytes());
                    }
                    if let Some(f) = sink.as_mut() {
                        match f.write(&bytes) {
                            Ok(n) if n == bytes.len() => {}
                            // The reader is behind: these samples are dropped.
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                            _ => sink = None,
                        }
                    }
                }
                if last {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        })?;
        Ok((Self { what: "input tap", done, lost: Arc::new(AtomicU64::new(0)), writer: Some(writer) }, tx))
    }
}

/// Queue one frame for a [`Recorder`] of `channels` channels, whole or not at
/// all: after a part of one, every later sample would be in another channel.
/// Returns the samples lost. For the audio thread: it never waits.
///
/// The file keeps the channel count it started with; a narrowed engine's first
/// output fills the rest, and a widened one's extra outputs are left out.
fn record_frame(tx: &mut Producer<f32>, frame: &[f32], channels: usize) -> u64 {
    if tx.slots() < channels {
        return channels as u64;
    }
    for c in 0..channels {
        // There is room: nothing else pushes.
        _ = tx.push(frame.get(c).or(frame.first()).copied().unwrap_or(0.0));
    }
    0
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.done.store(true, Relaxed);
        if let Some(writer) = self.writer.take()
            && let Ok(Some(why)) = writer.join()
        {
            eprintln!("{}: {why}", self.what);
        }
        let lost = self.lost.load(Relaxed);
        if lost > 0 {
            eprintln!("{}: {lost} sample(s) lost to a full queue", self.what);
        }
    }
}

/// Frames of f32 scratch the output callback renders into before
/// converting to the device's format.
const DEVICE_SCRATCH_FRAMES: usize = 8192;

/// Engine samples, already limited, in the device's format. `as`-style saturation at full scale; f32 passes through
/// bit for bit.
pub fn to_device_format<T: FromSample<f32>>(out: &mut [T], from: &[f32]) {
    for (o, &x) in out.iter_mut().zip(from) {
        *o = x.to_sample::<T>();
    }
}

/// One captured sample in the device's format as f32, full scale ±1.
pub fn from_device_format<T: Sample>(x: T) -> f32
where
    f32: FromSample<T>,
{
    x.to_sample::<f32>()
}

/// An output stream in the device's sample format `T`. `render(data,
/// callback_frames, heard, first, last)` fills f32 `data`, which is the whole
/// device block or one scratch-sized part of it; `heard` is when the block's
/// first sample is ([`midi::heard`]), and the once-per-callback work runs on the
/// `first` / `last` part only. The scratch is allocated here, before the stream
/// starts.
fn output_stream<T, R>(
    device: &cpal::Device,
    config: StreamConfig,
    n_channels: usize,
    mut render: R,
    err_fn: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
    R: FnMut(&mut [f32], usize, u64, bool, bool) + Send + 'static,
{
    let mut scratch = vec![0.0_f32; DEVICE_SCRATCH_FRAMES * n_channels];
    midi::now();
    device.build_output_stream(
        config,
        realtime_callback(move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            let heard = midi::heard(info);
            let (frames, parts) = (data.len() / n_channels, data.len().div_ceil(scratch.len()));
            for (i, chunk) in data.chunks_mut(scratch.len()).enumerate() {
                let block = &mut scratch[..chunk.len()];
                render(block, frames, heard, i == 0, i + 1 == parts);
                to_device_format(chunk, block);
            }
        }),
        err_fn,
        None,
    )
}

/// A capture stream pushing one channel of `T` samples into `tx` as `f32`.
fn capture<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    channel: usize,
    mut tx: rtrb::Producer<f32>,
    stats: Arc<InputStats>,
    health: &StreamHealth,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let mut promoted = false;
    device.build_input_stream(
        *config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            promote_audio_thread(&mut promoted);
            // The same real-time checks `rt_audio_callback` gives an output
            // callback, which cannot wrap this one: input data is `&[T]`.
            let _ftz = crate::rt_effect::FtzGuard::new();
            let _rt = crate::rt_effect::ScopedSanitizeRealtime::default();
            let (mut peak, mut dropped) = (0.0_f32, 0_u64);
            for frame in data.chunks_exact(channels) {
                let x = from_device_format(frame[channel]);
                peak = peak.max(x.abs());
                if tx.push(x).is_err() {
                    dropped += 1;
                }
            }
            // Ordering rationale: Relaxed, see `InputStats`.
            stats.peak_bits.fetch_max(peak.to_bits(), Relaxed);
            if dropped > 0 {
                stats.overflow.fetch_add(dropped, Relaxed);
            }
        },
        health.error_fn(),
        None,
    )
}

/// Open the capture device at the playback sample rate and push one channel
/// of it into a lock-free queue for the playback callback.
///
/// cpal has no duplex stream, so capture and playback are two callbacks
/// joined by the queue. Both ends are wait-free: no allocation, no lock.
/// The two devices share the rate (nothing resamples) but not the block
/// size; [`InputFeed`] absorbs the difference.
fn open_live_input(
    host: &cpal::Host,
    opts: PlayOptions,
    health: &StreamHealth,
    stats: Arc<InputStats>,
) -> Result<(cpal::Stream, rtrb::Consumer<f32>), Box<dyn std::error::Error>> {
    let channel = opts.input_channel;
    let device = match opts.device {
        Some(name) => named_device(host, name)?,
        None => host.default_input_device().ok_or("there is no input device")?,
    };
    let range = pick_config(device.supported_input_configs()?, channel + 1, channel + 1).ok_or_else(|| {
        format!("the input device has no f32, i32, i16 or u16 config at {SAMPLE_RATE} Hz with a channel {}", channel + 1)
    })?;
    let format = range.sample_format();
    let mut config: StreamConfig = range.into();
    if let Some(frames) = opts.buffer {
        config.buffer_size = cpal::BufferSize::Fixed(frames);
    }
    let channels = config.channels as usize;
    if let Ok(desc) = device.description() {
        eprintln!("input device: {}", desc.name());
    }
    eprintln!("live input: channel {} of {channels}, {SAMPLE_RATE} Hz, {format:?}", channel + 1);

    let (tx, rx) = rtrb::RingBuffer::<f32>::new(INPUT_QUEUE_FRAMES);
    let stream = match format {
        SampleFormat::F32 => capture::<f32>(&device, &config, channel, tx, stats, health)?,
        SampleFormat::I32 => capture::<i32>(&device, &config, channel, tx, stats, health)?,
        SampleFormat::I16 => capture::<i16>(&device, &config, channel, tx, stats, health)?,
        SampleFormat::U16 => capture::<u16>(&device, &config, channel, tx, stats, health)?,
        other => return Err(format!("unsupported input sample format {other:?}").into()),
    };
    stream.play()?;
    Ok((stream, rx))
}

fn announce(opts: PlayOptions, channels: usize) {
    eprintln!("playing — Ctrl-C to stop (a limiter holds the true peak at −1 dBTP; renders have none)");
    if opts.json {
        // A closed stdout must not panic the player.
        let _ = writeln!(
            std::io::stdout(),
            "{{\"type\":\"start\",\"sample_rate\":{SAMPLE_RATE},\"channels\":{channels},\"ceiling\":{CEILING}}}"
        );
    }
}

/// Read a patch from disk ([`PatchFile`]) and compile it if it is a source.
pub fn load_module(path: impl AsRef<Path>) -> Result<Module, PlayError> {
    Ok(load_source(path)?.1)
}

/// [`load_module`], keeping the source text for [`locate`]; none for a
/// compiled patch.
pub fn load_source(path: impl AsRef<Path>) -> Result<(String, Module), PlayError> {
    let src = match PatchFile::read(path.as_ref())? {
        PatchFile::Source(src) => src,
        PatchFile::Compiled(module) => return Ok((String::new(), *module)),
    };
    match fugue_compiler::compile_to_module(&src) {
        Ok(module) => Ok((src, module)),
        Err(diags) => Err(PlayError::Compile(fugue_compiler::render_diagnostics(&src, &diags))),
    }
}

/// What a patch's file holds; its first bytes say which.
pub enum PatchFile {
    Source(String),
    /// What `fugue-play --compile` wrote.
    Compiled(Box<Module>),
}

impl PatchFile {
    pub fn read(path: &Path) -> Result<Self, PlayError> {
        let io = |e| PlayError::Io(path.to_path_buf(), e);
        let bytes = fs::read(path).map_err(io)?;
        if Module::is_compiled(&bytes) {
            return Module::from_bytes(&bytes).map(|m| Self::Compiled(Box::new(m))).map_err(PlayError::Module);
        }
        // Worded as `fs::read_to_string` words it.
        std::io::read_to_string(&bytes[..]).map(Self::Source).map_err(io)
    }
}

/// Errors specific to the render path.
#[derive(Debug)]
pub enum RenderError {
    Play(PlayError),
    Wav(hound::Error),
    ZeroOutputArity,
    ZeroDuration,
    /// The render would not fit in one WAV file.
    TooLong { seconds: f64, max_seconds: f64 },
    /// The `--input-file` could not feed this render.
    Input(String),
    /// The `--events` file cannot be read, or not be played on this patch.
    Events(String),
    /// The patch output samples that are not finite. The file is complete,
    /// with them where they occurred.
    NonFinite { count: u64, frame: u64, channel: usize },
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::Play(e) => write!(f, "{e}"),
            RenderError::Wav(e) => write!(f, "wav: {e}"),
            RenderError::Input(s) => write!(f, "--input-file: {s}"),
            RenderError::Events(s) => write!(f, "--events: {s}"),
            RenderError::ZeroOutputArity => write!(f, "patch has zero outputs — nothing to render to WAV"),
            RenderError::ZeroDuration => write!(f, "duration must be > 0"),
            RenderError::TooLong { seconds, max_seconds } => write!(
                f,
                "a {seconds:.0} s render does not fit in a WAV file (4 GiB); at this width the most is {:.0} s",
                max_seconds.floor(),
            ),
            RenderError::NonFinite { count, frame, channel } => write!(
                f,
                "the patch output {count} non-finite sample(s) (NaN or inf), the first at {:.6} s (frame {frame}, channel {}); \
                 the file is complete, with them where they occurred",
                *frame as f64 / f64::from(SAMPLE_RATE),
                channel + 1,
            ),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<PlayError> for RenderError {
    fn from(e: PlayError) -> Self {
        RenderError::Play(e)
    }
}
impl From<hound::Error> for RenderError {
    fn from(e: hound::Error) -> Self {
        RenderError::Wav(e)
    }
}

/// Read one channel (`channel` counts from 0) of a WAV file as `f32` for
/// `--input-file`. Accepts 16- and 24-bit integer and 32-bit float WAV; the
/// file's rate must be [`SAMPLE_RATE`] (there is no resampler).
pub fn read_input_wav(path: impl AsRef<Path>, channel: usize) -> Result<Vec<f32>, RenderError> {
    let path = path.as_ref();
    let input = |e: hound::Error| RenderError::Input(format!("{}: {e}", path.display()));
    let reader = hound::WavReader::open(path).map_err(input)?;
    let spec = reader.spec();
    if spec.sample_rate != SAMPLE_RATE {
        return Err(RenderError::Input(format!(
            "{} is {} Hz and fugue runs at {SAMPLE_RATE} Hz: resample the file",
            path.display(), spec.sample_rate,
        )));
    }
    let channels = spec.channels as usize;
    if channel >= channels {
        return Err(RenderError::Input(format!(
            "{} has {channels} channel(s); there is no channel {}", path.display(), channel + 1,
        )));
    }
    let samples: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Float, 32) => reader.into_samples::<f32>().collect::<Result<_, _>>().map_err(input)?,
        (hound::SampleFormat::Int, bits @ (16 | 24)) => {
            let scale = 1.0 / (1_i32 << (bits - 1)) as f32;
            reader.into_samples::<i32>().map(|s| s.map(|s| s as f32 * scale)).collect::<Result<_, _>>().map_err(input)?
        }
        (format, bits) => {
            return Err(RenderError::Input(format!(
                "{}: {bits}-bit {format:?} WAV is not supported; use 16-bit, 24-bit or 32-bit float",
                path.display(),
            )));
        }
    };
    if samples.is_empty() {
        return Err(RenderError::Input(format!("{} has no samples", path.display())));
    }
    Ok(samples.into_iter().skip(channel).step_by(channels).collect())
}

/// Read a file for `--events`: a line is a sample, counted from the start of the render, and the
/// bytes that a MIDI device sent then, in hexadecimal. What comes after a `#` is left out.
pub fn read_events(path: impl AsRef<Path>) -> Result<Vec<(u64, Vec<u8>)>, RenderError> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path).map_err(|e| RenderError::Events(format!("{}: {e}", path.display())))?;
    let mut events: Vec<(u64, Vec<u8>)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let wrong = |why: &str| RenderError::Events(format!("{}:{}: {why}", path.display(), i + 1));
        let mut words = line.split('#').next().unwrap_or("").split_whitespace();
        let Some(at) = words.next() else { continue };
        let at = at.parse().map_err(|_| wrong(&format!("`{at}` is not a sample")))?;
        if events.last().is_some_and(|e| e.0 > at) {
            return Err(wrong("earlier than the line before it"));
        }
        let byte = |w: &str| u8::from_str_radix(w, 16).ok().filter(|_| w.len() == 2 && w.bytes().all(|b| b.is_ascii_hexdigit()));
        let bytes = words.map(|w| byte(w).ok_or_else(|| wrong(&format!("`{w}` is not a byte (two digits, such as 9F)"))));
        events.push((at, bytes.collect::<Result<_, _>>()?));
    }
    Ok(events)
}

/// Render a module to a 32-bit float WAV through the arrangement engine,
/// the one the browser runs. The WAV has one channel per master-bus
/// channel: mono patches give mono WAVs, stereo give stereo. The length is
/// `duration` rounded to the nearest frame.
///
/// `input` (`--input-file`) is what the patch's `live` hears: mono, at
/// [`SAMPLE_RATE`], silent past its end; with `None`, `live` is silent. Params
/// carry their declared defaults. `events` ([`read_events`]) is played as from a keyboard, each on
/// its sample: `docs/DESIGN.md` §24.
///
/// Two renders of the same `(module, duration, input, events)` produce byte-identical
/// WAVs: K-Golden compares the hash of each with one from an earlier run.
/// Nothing on the render path reads the wall clock.
///
/// A sample that is not finite is written as it is, and the render returns
/// [`RenderError::NonFinite`] once the file is complete.
pub fn render_arrangement_to_wav(
    module: &Module,
    duration: Duration,
    out_path: impl AsRef<Path>,
    input: Option<&[f32]>,
    events: &[(u64, Vec<u8>)],
) -> Result<(), RenderError> {
    if duration.is_zero() {
        return Err(RenderError::ZeroDuration);
    }
    let mut engine = build_arrangement_from_module(module, SAMPLE_RATE as f32).map_err(PlayError::Engine)?;
    let out_arity = engine.output_arity();
    if out_arity == 0 {
        return Err(RenderError::ZeroOutputArity);
    }
    if input.is_some() && !engine.manifest().live {
        return Err(RenderError::Input(PlayError::NoLive.to_string()));
    }
    let (map, _) = midi::map(&engine, None);
    if !events.is_empty() {
        if !engine.manifest().voices.iter().any(|v| v.armable) {
            return Err(RenderError::Events("no process of this patch has a `gate` or a `trig` for a key to play".into()));
        }
        if map.keys[0].is_none() {
            eprintln!("note: --events: no process takes `note` and a `gate` or a `trig`, so keys and knobs play nothing; keys from {} up on channel 10 strike the drums", fugue_midi::FIRST_DRUM);
        }
    }
    let mut midi = fugue_midi::Midi::new(map);
    let (mut events, mut early) = (events.iter().peekable(), 0_u32);

    note_unheard(&engine);

    let sr_f64 = f64::from(SAMPLE_RATE);
    let n_frames = (duration.as_secs_f64() * sr_f64).round() as u64;
    let frame_bytes = out_arity as u64 * 4;
    if n_frames.saturating_mul(frame_bytes) > WAV_DATA_MAX {
        return Err(RenderError::TooLong {
            seconds: duration.as_secs_f64(),
            max_seconds: (WAV_DATA_MAX / frame_bytes) as f64 / sr_f64,
        });
    }

    let spec = hound::WavSpec {
        channels: out_arity as u16,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(out_path.as_ref(), spec)?;

    // Render in fixed 128-sample blocks — same quantum as the AudioWorklet
    // path, so the per-sample gate writes inside ArrangementEngine match
    // the wasm-side schedule sample-for-sample.
    const BLOCK: usize = 128;
    let mut block_buf = vec![0.0_f32; BLOCK * out_arity];
    let mut live_block = [0.0_f32; BLOCK];
    let (mut non_finite, mut first_non_finite) = (0_u64, None);
    let mut written: u64 = 0;
    while written < n_frames {
        let this_block = (n_frames - written).min(BLOCK as u64) as usize;
        let slice = &mut block_buf[..this_block * out_arity];
        while let Some((at, bytes)) = events.next_if(|e| e.0 < written + this_block as u64) {
            midi.feed(*at, bytes, |event| early += u32::from(!engine.schedule(written, event)));
        }
        match input {
            None => engine.step_block(slice),
            Some(samples) => {
                let block = &mut live_block[..this_block];
                let rest = samples.get(written as usize..).unwrap_or(&[]);
                let have = rest.len().min(this_block);
                block[..have].copy_from_slice(&rest[..have]);
                block[have..].fill(0.0);
                engine.step_block_live(block, slice);
            }
        }
        for (i, &s) in slice.iter().enumerate() {
            if !s.is_finite() {
                non_finite += 1;
                first_non_finite.get_or_insert((written + (i / out_arity) as u64, i % out_arity));
            }
            writer.write_sample(s)?;
        }
        written += this_block as u64;
    }
    writer.finalize()?;
    if early > 0 {
        eprintln!("note: {early} event(s) played ahead of their sample: more than {} in one block of {BLOCK}", fugue_eval::arrangement::DUE);
    }
    match first_non_finite {
        Some((frame, channel)) => Err(RenderError::NonFinite { count: non_finite, frame, channel }),
        None => Ok(()),
    }
}

/// Say so when no line of the patch sends anything to `out`.
pub fn note_unheard(engine: &ArrangementEngine) {
    let m = engine.manifest();
    if let (false, Some(v)) = (m.heard, m.voices.first()) {
        eprintln!("note: nothing is sent to `out`, so nothing is heard: `{} -> out` sends a process there", v.address);
    }
}

/// Load a `.fugue` source from disk and render it to WAV through
/// [`render_arrangement_to_wav`]. A pattern atom that does not build is
/// reported with line and column.
pub fn render_fugue_file(
    path: impl AsRef<Path>,
    duration: Duration,
    out_path: impl AsRef<Path>,
    input: Option<&[f32]>,
    events: &[(u64, Vec<u8>)],
) -> Result<(), RenderError> {
    let (src, module) = load_source(path.as_ref())?;
    render_arrangement_to_wav(&module, duration, out_path, input, events).map_err(|e| match e {
        RenderError::Play(PlayError::Engine(e)) => RenderError::Play(locate(&src, e)),
        e => e,
    })
}

/// Play a `.fugue` file through cpal on the arrangement engine, the one
/// the browser runs, and reload it on save: the file watcher builds the
/// successor off the audio thread and the callback commits it
/// ([`crate::swap`]).
///
/// Plays until `stop` is set, [`PlayOptions::duration`] elapses, or the
/// output stream fails, then reports what was dropped.
pub fn play_fugue_file(
    path: impl AsRef<Path>,
    opts: PlayOptions,
    stop: &AtomicBool,
) -> Result<PlaySummary, Box<dyn std::error::Error>> {
    let path = path.as_ref();
    // Before the read, so that the watcher sees a save made after it.
    let stamp = file_stamp(path);
    let (src, module) = load_source(path)?;
    let bindings = module.schedule.as_ref().map(|s| s.bindings.len()).unwrap_or(0);
    let bpm = module.transport.map(|t| t.bpm).unwrap_or(120.0);
    eprintln!(
        "loaded {}: {} process(es), {} param(s), {} binding(s), bpm {}",
        path.display(),
        module.exports.processes.len(),
        module.signal.params.params.len(),
        bindings,
        bpm,
    );
    play_module(&src, &module, path.to_path_buf(), stamp, opts, stop)
}

/// Frames rendered per pass, and the block the engines are built for. A larger
/// device block is rendered in several passes.
pub(crate) const MAX_FRAMES: usize = 512;

/// The same with a MIDI device: no longer than as many events as wait in the engine, or a burst of
/// them plays ahead of its samples.
const MIDI_FRAMES: usize = fugue_eval::arrangement::DUE;

fn play_module(
    src: &str,
    module: &Module,
    path: PathBuf,
    stamp: Stamp,
    opts: PlayOptions,
    stop: &AtomicBool,
) -> Result<PlaySummary, Box<dyn std::error::Error>> {
    let host = cpal::default_host();
    let (device, config) = open_output(&host, opts)?;
    if let Ok(desc) = device.description() {
        eprintln!("output device: {}", desc.name());
    }
    let n_channels = config.channels() as usize;
    let sample_format = config.sample_format();
    eprintln!("config: {n_channels} ch, {SAMPLE_RATE} Hz, {sample_format:?}");

    let started_with = Build { input: opts.input, out_cap: 0 };
    let mut engine = started_with.engine(module).map_err(|e| match e {
        PlayError::Engine(e) => locate(src, e),
        e => e,
    })?;
    let out_arity = engine.output_arity();
    eprintln!("patch: {out_arity} output(s)");
    if engine.manifest().live && !opts.input {
        eprintln!("note: the patch has an audio input and it is fed silence; pass --input to capture");
    }
    note_unheard(&engine);
    // Output buffers sized for a port-width edit (docs/DESIGN.md §17), which
    // can at most double the channels; the watcher refuses a swap wider
    // than this.
    let build = Build { out_cap: out_arity.max(1) * 2, ..started_with };

    // Hot-swap channels: watcher → audio carries the successor; audio →
    // watcher carries the outgoing engines for off-thread drop. rtrb pushes
    // and pops without allocating. The drop queue is sized for bursts: with
    // a 200 ms watcher poll, a user mashing save can queue many swaps before
    // the watcher drains; 64 slots keep the drop off the audio thread (a
    // full queue leaks the engine in `commit_swap` rather than free it
    // there). The swap queue stays small: a save that finds it full waits on
    // the watcher thread for room.
    let (swap_writer, mut swap_reader) = rtrb::RingBuffer::<Swap>::new(8);
    let (mut drop_writer, drop_reader) = rtrb::RingBuffer::<Swap>::new(64);
    // The watcher plans each migration against a second build of the
    // current source; it loops for the life of the process and is not joined.
    let stand_in = build.engine(module)?;
    let mut choice = opts.midi.map(|from| Choice::new(from.to));
    let map = choice.as_mut().map(|c| c.map(&engine));
    match choice.as_ref().map(|c| &c.said) {
        Some(Ok(text)) => eprintln!("{text}"),
        Some(Err(why)) if opts.midi.is_some_and(|from| from.to.is_some()) => return Err(why.clone().into()),
        Some(Err(why)) => eprintln!("note: {why}"),
        None => {}
    }
    std::thread::Builder::new()
        .name("fugue-host-hotswap-watcher".into())
        .spawn(move || run_watcher(path, stamp, build, stand_in, choice, swap_writer, drop_reader))?;

    let mut stream_config: StreamConfig = config.into();
    if let Some(frames) = opts.buffer {
        stream_config.buffer_size = cpal::BufferSize::Fixed(frames);
    }
    let health = StreamHealth::default();
    let input_health = StreamHealth::default();
    let (mut meter, totals) = LoadMeter::spawn_if(opts.load, SAMPLE_RATE, opts.json)?;

    // Live input: a capture stream feeding the patch's audio input through a
    // queue. A device that cannot be opened leaves the input silent and the
    // patch playing.
    let input_stats = Arc::new(InputStats::default());
    let (input_stream, mut live) = match opts.input {
        true => match open_live_input(&host, opts, &input_health, Arc::clone(&input_stats)) {
            Ok((stream, rx)) => (Some(stream), Some(InputFeed::new(rx, Arc::clone(&input_stats)))),
            Err(e) => {
                eprintln!("warning: no live input ({e}); the patch plays with its input silent");
                (None, None)
            }
        },
        false => (None, None),
    };

    let counts = Arc::new(Counts::default());
    // Held until the stream is gone.
    let (_connections, mut keyboard) = match opts.midi.zip(map) {
        Some((from, map)) => {
            let open = match midi::open(from.port, &counts) {
                Err(e) if from.port.is_some() => return Err(e.into()),
                Err(e) => {
                    eprintln!("warning: {e}; the patch plays without");
                    midi::Open::default()
                }
                Ok(open) if open.names.is_empty() => {
                    eprintln!("warning: --midi: there is no MIDI input port; the patch plays without. Plug one in and start again");
                    open
                }
                Ok(open) => {
                    eprintln!("midi: listening to {}", open.names.join(", "));
                    open
                }
            };
            (open.connections, Some(Keyboard::new(open.rings, map, &mut engine, Arc::clone(&counts))))
        }
        None => (Vec::new(), None),
    };

    let mut control = if opts.control { Some(spawn_control_reader()?) } else { None };
    let (mut refused_tx, mut refused_rx) = rtrb::RingBuffer::new(64);

    // Before the recorder, so a refused tap leaves no empty recording.
    let (_tap, mut tap_tx) = match opts.tap_input {
        Some(_) if live.is_none() => {
            eprintln!("warning: --tap-input: there is no live input to tap");
            (None, None)
        }
        #[cfg(unix)]
        Some(path) => {
            let (r, tx) = Recorder::tap(path)?;
            (Some(r), Some(tx))
        }
        #[cfg(not(unix))]
        Some(_) => return Err("--tap-input is not available on this platform".into()),
        None => (None, None),
    };
    let tap_lost = _tap.as_ref().map(|r| Arc::clone(&r.lost));
    // Declared before the stream so it outlives it and finishes the file.
    let (_recorder, mut rec_tx) = match opts.record {
        Some(path) => {
            let (r, tx) = Recorder::start(path, out_arity.max(1))?;
            (Some(r), Some(tx))
        }
        None => (None, None),
    };
    let rec_lost = _recorder.as_ref().map(|r| Arc::clone(&r.lost));

    // Scratch sized before the stream starts, for the widest engine a
    // hot-swap may install, so the audio thread never allocates (N4).
    let mut scratch = vec![0.0_f32; MAX_FRAMES * build.out_cap];
    let mut live_in = vec![0.0_f32; if live.is_some() { MAX_FRAMES } else { 0 }];
    let mut limiter = Limiter::new(SAMPLE_RATE as f32, n_channels);

    // Non-finite engine samples the device was spared. Ordering rationale:
    // Relaxed — a lone counter the callback adds to and the main thread polls
    // to print one warning; nothing is ordered against it, and a poll late is
    // harmless.
    let nonfinite = Arc::new(AtomicU64::new(0));
    let nonfinite_cb = Arc::clone(&nonfinite);
    // `render(data, callback_frames, heard, first, last)` fills `data`, the device
    // block or one scratch-sized part of it ([`output_stream`]). The
    // once-per-callback work (swap commit, MIDI clock, control, input pacing,
    // load meter) runs on the `first` / `last` part only.
    let mut t0 = None;
    let render = move |data: &mut [f32], callback_frames: usize, heard: u64, first: bool, last: bool| {
        if first {
            t0 = meter.as_mut().map(LoadMeter::begin);
            // Commit a pending hot-swap (if any) before processing the block.
            commit_swap(&mut engine, &mut swap_reader, &mut drop_writer, keyboard.as_mut());
            if let Some(keyboard) = keyboard.as_mut() {
                keyboard.begin(callback_frames, heard, midi::now());
            }

            if let Some(rx) = control.as_mut() {
                take_control(&mut engine, rx, &mut refused_tx);
            }
            if let Some(feed) = live.as_mut() {
                feed.begin_block(callback_frames, SAMPLE_RATE);
            }
        }

        let no = engine.output_arity();
        let total = data.len() / n_channels;
        let (mut starved, mut rec_dropped, mut tap_dropped, mut bad) = (0_u64, 0_u64, 0_u64, 0_u64);
        let mut off = 0;
        while off < total {
            let chunk = (total - off).min(if keyboard.is_some() { MIDI_FRAMES } else { MAX_FRAMES });
            let outputs = &mut scratch[..chunk * no];
            if let Some(keyboard) = keyboard.as_mut() {
                keyboard.play(&mut engine, chunk);
            }
            match live.as_mut() {
                Some(feed) => {
                    // One captured sample per frame, or silence.
                    for x in &mut live_in[..chunk] {
                        let (y, starving) = feed.next();
                        starved += starving as u64;
                        if let Some(tx) = tap_tx.as_mut()
                            && tx.push(y).is_err()
                        {
                            tap_dropped += 1;
                        }
                        *x = y;
                    }
                    engine.step_block_live(&live_in[..chunk], outputs);
                }
                None => engine.step_block(outputs),
            }
            for f in 0..chunk {
                let frame_out = &outputs[f * no..(f + 1) * no];
                if let Some(tx) = rec_tx.as_mut() {
                    rec_dropped += record_frame(tx, frame_out, out_arity.max(1));
                }
                let di = (off + f) * n_channels;
                let frame = &mut data[di..di + n_channels];
                bad += write_frame(frame, frame_out, n_channels);
                limiter.step(frame);
            }
            off += chunk;
        }
        // Ordering rationale for the four adds below: Relaxed — independent
        // statistics; see `Recorder`, `nonfinite` and `InputStats`.
        if rec_dropped > 0
            && let Some(lost) = rec_lost.as_ref()
        {
            lost.fetch_add(rec_dropped, Relaxed);
        }
        if tap_dropped > 0
            && let Some(lost) = tap_lost.as_ref()
        {
            lost.fetch_add(tap_dropped, Relaxed);
        }
        if bad > 0 {
            nonfinite_cb.fetch_add(bad, Relaxed);
        }
        if starved > 0
            && let Some(feed) = live.as_ref()
        {
            feed.stats.underflow.fetch_add(starved, Relaxed);
        }
        if last && let (Some(m), Some(t0)) = (meter.as_mut(), t0.take()) {
            m.end(t0, callback_frames);
        }
    };
    let err_fn = health.error_fn();
    let stream = match sample_format {
        SampleFormat::F32 => output_stream::<f32, _>(&device, stream_config, n_channels, render, err_fn)?,
        SampleFormat::I32 => output_stream::<i32, _>(&device, stream_config, n_channels, render, err_fn)?,
        SampleFormat::I16 => output_stream::<i16, _>(&device, stream_config, n_channels, render, err_fn)?,
        SampleFormat::U16 => output_stream::<u16, _>(&device, stream_config, n_channels, render, err_fn)?,
        other => return Err(format!("unsupported output sample format {other:?}").into()),
    };
    stream.play()?;
    announce(opts, n_channels);
    let started = Instant::now();
    let deadline = opts.duration.map(|d| started + d);

    // The waiting thread: everything the audio threads must not print.
    let mut out_report = HealthReport::new("output", &health);
    let mut in_report = HealthReport::new("input", &input_health);
    let (mut warned_nonfinite, mut warned_input, mut warned_priority) = (false, false, false);
    let recording = opts.record.is_some();
    let mut said = String::new();
    let mut poll = || {
        out_report.poll();
        in_report.poll();
        while let Ok(refusal) = refused_rx.pop() {
            // A slider sends its refused value over and over.
            let line = refused_line(&refusal);
            if line != said {
                eprintln!("{line}");
                said = line;
            }
        }
        // Ordering rationale: Relaxed — see `nonfinite` and `PROMOTION_REFUSED`.
        if !warned_nonfinite && nonfinite.load(Relaxed) > 0 {
            warned_nonfinite = true;
            eprintln!(
                "warning: the patch output a non-finite sample (NaN or inf); the device got silence in its place{}. \
                 `--render` the patch to find where it starts.",
                if recording { " (the recording has it as it was)" } else { "" },
            );
        }
        if !warned_input && input_stream.is_some() && in_report.failed() {
            warned_input = true;
            eprintln!("warning: the live input stopped ({}); the patch plays on with its input silent", input_health.last_kind());
        }
        let errno = PROMOTION_REFUSED.load(Relaxed);
        if !warned_priority && errno != 0 {
            warned_priority = true;
            eprintln!(
                "note: audio thread kept normal priority ({}); expect dropouts under load",
                std::io::Error::from_raw_os_error(errno)
            );
        }
        // Ordering rationale: Relaxed — a lone stop flag, polled; seeing it
        // a poll late is harmless.
        !(stop.load(Relaxed) || out_report.failed() || deadline.is_some_and(|d| Instant::now() >= d))
    };
    while poll() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let failed = out_report.failed();
    drop(stream);
    let had_input = input_stream.is_some();
    drop(input_stream);
    // Ordering rationale: Relaxed — both streams are gone; these are final.
    let summary = PlaySummary {
        seconds: started.elapsed().as_secs_f64(),
        stream_errors: health.errors.load(Relaxed) + input_health.errors.load(Relaxed),
        late_callbacks: totals.as_ref().map(LoadTotals::late),
        input: had_input.then(|| input_stats.summary()),
        midi: opts.midi.map(|_| counts.summary()),
    };
    if failed {
        return Err(format!(
            "the audio output stopped: {} ({} stream error(s))",
            health.last_kind(),
            summary.stream_errors
        )
        .into());
    }
    Ok(summary)
}

/// One engine sample as the limiter gets it: itself, or, when it is not finite
/// (NaN, ±inf), silence, counted in `bad`.
/// `--render` writes the engine's samples as they are and reports any that
/// are not finite.
fn to_device(x: f32, bad: &mut u64) -> f32 {
    if x.is_finite() {
        x
    } else {
        *bad += 1;
        0.0
    }
}

/// Map the engine's output channels onto the cpal frame: a mono engine on
/// every device channel, a wider one channel by channel (extra device
/// channels silent), and onto a mono device as the sum at -3 dB. Returns the
/// number of non-finite engine samples replaced with silence (`to_device`).
pub fn write_frame(frame: &mut [f32], outputs: &[f32], n_channels: usize) -> u64 {
    let mut bad = 0;
    match (outputs.len(), n_channels) {
        (0, _) => {
            for s in frame {
                *s = 0.0;
            }
        }
        (1, _) => {
            let y = to_device(outputs[0], &mut bad);
            for s in frame {
                *s = y;
            }
        }
        (_, 1) => {
            // Multi-output → mono device. Sum at -3 dB so nothing is dropped.
            let mut acc = 0.0;
            for &y in outputs {
                acc += y;
            }
            frame[0] = to_device(acc * std::f32::consts::FRAC_1_SQRT_2, &mut bad);
        }
        (n_out, _) => {
            for (i, s) in frame.iter_mut().enumerate() {
                *s = if i < n_out { to_device(outputs[i], &mut bad) } else { 0.0 };
            }
        }
    }
    bad
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write `frames` (one inner slice per frame) to a temp WAV.
    fn write_wav(spec: hound::WavSpec, frames: &[Vec<f32>]) -> tempfile::NamedTempFile {
        let tmp = tempfile::Builder::new().suffix(".wav").tempfile().expect("temp wav");
        let mut w = hound::WavWriter::create(tmp.path(), spec).expect("wav create");
        let full = (1_i64 << (spec.bits_per_sample - 1)) as f32;
        for frame in frames {
            for &s in frame {
                match spec.sample_format {
                    hound::SampleFormat::Float => w.write_sample(s).unwrap(),
                    hound::SampleFormat::Int => w.write_sample((s * full) as i32).unwrap(),
                }
            }
        }
        w.finalize().expect("wav finalize");
        tmp
    }

    fn spec(channels: u16, bits: u16, sample_format: hound::SampleFormat, sample_rate: u32) -> hound::WavSpec {
        hound::WavSpec { channels, sample_rate, bits_per_sample: bits, sample_format }
    }

    /// A deterministic test signal that is exact in 16-bit (k / 32768).
    fn ramp(n: usize) -> Vec<f32> {
        (0..n).map(|i| (((i * 977) % 2000) as f32 - 983.0) / 32768.0).collect()
    }

    fn render(src: &str, secs: f64, input: Option<&[f32]>) -> Result<Vec<u8>, RenderError> {
        let module = fugue_compiler::compile_to_module(src).expect("source compiles");
        let out = tempfile::Builder::new().suffix(".wav").tempfile().expect("temp wav");
        render_arrangement_to_wav(&module, Duration::from_secs_f64(secs), out.path(), input, &[])?;
        Ok(std::fs::read(out.path()).expect("read render"))
    }

    /// Render `src` with `input` on its `live`; returns the WAV bytes.
    fn render_with_input(src: &str, input: &[f32], secs: f64) -> Vec<u8> {
        render(src, secs, Some(input)).expect("render")
    }

    fn wav_samples(bytes: &[u8]) -> Vec<f32> {
        let reader = hound::WavReader::new(std::io::Cursor::new(bytes)).expect("wav parse");
        reader.into_samples::<f32>().collect::<Result<_, _>>().expect("wav read")
    }

    const THRU: &str = "process main(in: audio) { out = in }\nlive -> main -> out";

    /// The device guard: a finite sample passes; NaN
    /// and ±inf become silence and are counted, on every channel mapping.
    #[test]
    fn write_frame_silences_and_counts_non_finite_samples() {
        let mut f = [9.0_f32; 2];
        assert_eq!(write_frame(&mut f, &[0.4, 4.0], 2), 0);
        assert_eq!(f, [0.4, 4.0]);
        assert_eq!(write_frame(&mut f, &[f32::NAN, f32::NEG_INFINITY], 2), 2);
        assert_eq!(f, [0.0, 0.0]);
        assert_eq!(write_frame(&mut f, &[f32::INFINITY], 2), 1, "mono to both sides");
        assert_eq!(f, [0.0, 0.0]);
        let mut m = [9.0_f32; 1];
        assert_eq!(write_frame(&mut m, &[0.5, f32::NAN], 1), 1, "the mono fold");
        assert_eq!(m, [0.0]);
        let mut wide = [9.0_f32; 3];
        assert_eq!(write_frame(&mut wide, &[f32::NAN, 0.5], 3), 1);
        assert_eq!(wide, [0.0, 0.5, 0.0]);
    }

    /// Every device format the player opens: f32 passes through bit for bit;
    /// the integer formats land on the expected codes, saturate at full scale,
    /// and come back from capture within one code.
    #[test]
    fn device_formats_convert_both_ways() {
        let x = [0.0_f32, 0.5, -0.5, CEILING, -1.0, 1.0, 0.123_456_7];
        let mut f = [0.0_f32; 7];
        to_device_format(&mut f, &x);
        assert_eq!(f.map(f32::to_bits), x.map(f32::to_bits));

        let mut i16s = [0_i16; 7];
        to_device_format(&mut i16s, &x);
        assert_eq!(&i16s[..3], &[0, 16_384, -16_384]);
        assert_eq!((i16s[4], i16s[5]), (i16::MIN, i16::MAX), "full scale saturates");
        let mut u16s = [0_u16; 7];
        to_device_format(&mut u16s, &x);
        assert_eq!(&u16s[..3], &[32_768, 49_152, 16_384], "u16 is offset by half scale");
        let mut i32s = [0_i32; 7];
        to_device_format(&mut i32s, &x);
        assert_eq!(&i32s[..3], &[0, 1 << 30, -(1 << 30)]);
        assert_eq!(i32s[5], i32::MAX);

        for (k, &v) in x.iter().enumerate() {
            let v = v.clamp(-1.0, 1.0);
            assert!((from_device_format(i16s[k]) - v).abs() <= 1.0 / 32_768.0, "i16 {v}");
            assert!((from_device_format(u16s[k]) - v).abs() <= 1.0 / 32_768.0, "u16 {v}");
            assert!((from_device_format(i32s[k]) - v).abs() <= 1e-6, "i32 {v}");
        }
        assert_eq!(from_device_format(0.25_f32), 0.25);
    }

    fn feed(capacity: usize) -> (rtrb::Producer<f32>, InputFeed) {
        let (tx, rx) = rtrb::RingBuffer::<f32>::new(capacity);
        (tx, InputFeed::new(rx, Arc::new(InputStats::default())))
    }

    /// The capture queue: silence (not counted as starving) until two blocks
    /// are queued, stale audio from start-up discarded, a starved sample
    /// counted, and a push into a full queue refused without blocking.
    #[test]
    fn input_feed_primes_starves_and_never_blocks() {
        let (mut tx, mut feed) = feed(64);
        feed.begin_block(4, 48_000);
        assert!(!feed.primed, "nothing captured yet");
        assert_eq!(feed.next(), (0.0, false), "unprimed is silence, not a dropout");
        for i in 0..10 {
            tx.push(i as f32).unwrap();
        }
        feed.begin_block(4, 48_000);
        assert!(feed.primed);
        assert_eq!(feed.stats.trimmed.load(Relaxed), 2, "the 2 frames past 2 blocks are stale");
        let got: Vec<_> = (0..9).map(|_| feed.next()).collect();
        assert_eq!(&got[..8], &(2..10).map(|i| (i as f32, false)).collect::<Vec<_>>()[..]);
        assert_eq!(got[8], (0.0, true), "an empty queue starves");

        let (mut tx, _feed) = self::feed(4);
        for i in 0..4 {
            tx.push(i as f32).unwrap();
        }
        assert!(tx.push(9.0).is_err(), "a full queue refuses at once");
    }

    /// Latency does not creep: after a second of blocks that each left more
    /// than a block queued, the surplus over one block is discarded.
    #[test]
    fn input_feed_trims_audio_it_never_needed() {
        let (mut tx, mut feed) = feed(1024);
        let (block, sr) = (4_usize, 16_u32);
        for _ in 0..2 * block {
            tx.push(0.0).unwrap();
        }
        feed.begin_block(block, sr);
        assert!(feed.primed);
        // Capture delivers 3 blocks ahead of playback for a whole window.
        for _ in 0..3 * block {
            tx.push(0.0).unwrap();
        }
        for _ in 0..sr as usize / block {
            feed.begin_block(block, sr);
            for _ in 0..block {
                tx.push(0.0).unwrap();
                assert!(!feed.next().1);
            }
        }
        // The lowest level left after a block was 4 blocks; 3 are discarded,
        // so one block is spare once the next is taken.
        assert_eq!(feed.stats.trimmed.load(Relaxed), (3 * block) as u64);
        assert_eq!(feed.rx.slots(), 2 * block);
    }

    /// A mono file through `out = in` comes back sample for sample, in both
    /// 16-bit and 32-bit float, and a render longer than the file is silent
    /// past its end. Rendering twice gives identical bytes.
    #[test]
    fn input_file_passes_through_sample_for_sample() {
        let dry = ramp(4800);
        for (bits, format) in [(16, hound::SampleFormat::Int), (32, hound::SampleFormat::Float)] {
            let frames: Vec<_> = dry.iter().map(|&s| vec![s]).collect();
            let file = write_wav(spec(1, bits, format, 48_000), &frames);
            let input = read_input_wav(file.path(), 0).expect("read input");
            assert_eq!(input, dry, "{bits}-bit read");

            let bytes = render_with_input(THRU, &input, 0.2); // 9600 samples, file is 4800
            let wet = wav_samples(&bytes);
            assert_eq!(wet.len(), 9600);
            assert_eq!(&wet[..4800], &dry[..], "{bits}-bit pass-through");
            assert!(wet[4800..].iter().all(|&s| s == 0.0), "silence after the file ends");
            assert_eq!(bytes, render_with_input(THRU, &input, 0.2), "render is deterministic");
        }
    }

    /// The host's one input channel into a `(audio, audio)` port lands on both
    /// sides (docs/DESIGN.md §17).
    #[test]
    fn input_file_feeds_both_sides_of_a_wide_port() {
        let dry = ramp(4800);
        let wet = wav_samples(&render_with_input("process main(in: (audio, audio)) { out = (in[0], in[1] * 0.5) }\nlive -> main -> out", &dry, 0.1));
        assert_eq!(wet.len(), 9600, "two channels");
        for (f, &x) in dry.iter().enumerate() {
            assert_eq!((wet[f * 2], wet[f * 2 + 1]), (x, x * 0.5), "frame {f}");
        }
    }

    /// `--input-channel 2` of a 24-bit stereo file picks the second channel.
    #[test]
    fn input_file_picks_a_channel() {
        let left = ramp(2400);
        let right: Vec<f32> = left.iter().map(|s| -s * 0.5).collect();
        let frames: Vec<_> = left.iter().zip(&right).map(|(&l, &r)| vec![l, r]).collect();
        let file = write_wav(spec(2, 24, hound::SampleFormat::Int, 48_000), &frames);
        let input = read_input_wav(file.path(), 1).expect("read input");
        assert_eq!(input, right);
        assert_eq!(wav_samples(&render_with_input(THRU, &input, 0.05)), right);
        let err = read_input_wav(file.path(), 2).unwrap_err().to_string();
        assert!(err.contains("2 channel(s)") && err.contains("no channel 3"), "{err}");
    }

    /// A file at another rate is refused, naming both rates; a missing, empty
    /// or 8-bit file is refused naming the file.
    #[test]
    fn input_file_that_cannot_feed_the_render_is_refused() {
        let file = write_wav(spec(1, 16, hound::SampleFormat::Int, 44_100), &[vec![0.0]]);
        let err = read_input_wav(file.path(), 0).unwrap_err().to_string();
        assert!(err.contains("44100 Hz") && err.contains("48000 Hz"), "{err}");
        let err = read_input_wav("/nonexistent/dry.wav", 0).unwrap_err().to_string();
        assert!(err.starts_with("--input-file: /nonexistent/dry.wav: "), "{err}");
        let empty = write_wav(spec(1, 16, hound::SampleFormat::Int, 48_000), &[]);
        let err = read_input_wav(empty.path(), 0).unwrap_err().to_string();
        assert!(err.ends_with("has no samples"), "{err}");
        let eight = write_wav(spec(1, 8, hound::SampleFormat::Int, 48_000), &[vec![0.0]]);
        let err = read_input_wav(eight.path(), 0).unwrap_err().to_string();
        assert!(err.contains("8-bit"), "{err}");
    }

    /// A file with a score takes the input file too, where its `live` line
    /// says, alongside the voices the patterns play. A patch with no such line
    /// refuses one, and names the line.
    #[test]
    fn input_file_feeds_a_voice_beside_a_score() {
        let dry = ramp(4800);
        let src = "tempo = 120bpm\nprocess hit(gate) { out = sine(220Hz) * ar(1ms, 10ms, gate) * 0.0 }\nprocess fx(in: audio) { out = in }\n\"1 ~\" -> hit -> out\nlive -> fx -> out";
        assert_eq!(&wav_samples(&render_with_input(src, &dry, 0.1))[..4800], &dry[..]);
        let err = render("process main() { out = sine(220Hz) }\nmain -> out", 1.0, Some(&dry)).unwrap_err();
        assert_eq!(err.to_string(), "--input-file: this patch has no audio input: route it with `live -> <process>`");
    }

    /// A `--control` line the engine refuses comes back with the reason, one it
    /// takes does not, and a slider that keeps sending fills no more than the ring.
    #[test]
    fn a_refused_control_line_is_reported() {
        let src = "process v() { a = param.lin(0, 1) 0.5\n b = param.lin(0, 1) 0.5\n out = a + b }\n\"0\" -> v.a\nv -> out";
        let mut engine = build_arrangement_from_module(&fugue_compiler::compile_to_module(src).unwrap(), 48_000.0).unwrap();
        let (mut tx, mut rx) = rtrb::RingBuffer::new(16);
        let (mut refused, mut said) = rtrb::RingBuffer::new(3);
        for line in ["set v.b 0.25", "set v.a 0.9", "set v.b 7", "set v_b 0.9", "set v.a 0.9"] {
            tx.push(ParamSet::parse(line).unwrap()).unwrap();
        }
        take_control(&mut engine, &mut rx, &mut refused);
        let lines: Vec<String> = std::iter::from_fn(|| said.pop().ok()).map(|r| refused_line(&r)).collect();
        assert_eq!(
            lines,
            [
                "control: `v.a` not set: a line of the score drives this knob; delete the line to set it by hand",
                "control: `v.b` not set: value 7 outside declared range [0, 1]",
                "control: the patch has no knob `v_b` (a knob is `process.knob`)",
            ]
        );
        let mut out = [0.0_f32; 1];
        engine.step_block(&mut out);
        assert_eq!(out[0], 0.25);
    }

    /// A 10 ms delay shifts the input by 480 samples at 48 kHz.
    #[test]
    fn input_file_through_a_delay_is_shifted() {
        let dry = ramp(2400);
        let wet = wav_samples(&render_with_input("process main(in: audio) { out = in |> delay(10ms) }\nlive -> main -> out", &dry, 0.06));
        assert!(wet[..480].iter().all(|&s| s == 0.0), "nothing before the delay");
        assert_eq!(&wet[480..2880], &dry[..]);
    }

    /// The header says what the data is: IEEE float, 32-bit, the patch's
    /// channel count, 48 kHz; and a 1 kHz sine measures 1 kHz (rising zero
    /// crossings over one second).
    #[test]
    fn render_header_and_rate_are_honoured() {
        let bytes = render("process main() { out = sine(1kHz) * 0.5 }\nmain -> out", 1.0, None).unwrap();
        let reader = hound::WavReader::new(std::io::Cursor::new(&bytes[..])).unwrap();
        assert_eq!(reader.spec(), spec(1, 32, hound::SampleFormat::Float, 48_000));
        let fmt_tag = u16::from_le_bytes([bytes[20], bytes[21]]);
        assert!(fmt_tag == 3 || fmt_tag == 0xFFFE, "IEEE float or extensible, got {fmt_tag:#x}");
        let y = wav_samples(&bytes);
        assert_eq!(y.len(), 48_000, "one second");
        let rising = y.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((999..=1000).contains(&rising), "{rising} cycles in a second");
        let stereo = render("process main() { out = (sine(1kHz), sine(2kHz)) }\nmain -> out", 0.01, None).unwrap();
        assert_eq!(hound::WavReader::new(std::io::Cursor::new(&stereo[..])).unwrap().spec().channels, 2);
        // 10.4 ms at 48 kHz is 499.2 frames: the nearest frame.
        let n = wav_samples(&render(THRU, 0.0104, None).unwrap()).len();
        assert_eq!(n, 499);
    }

    /// A frame that the recorder's queue has no room for is lost whole, so the
    /// channels of what follows stay in their places.
    #[test]
    fn a_full_recording_queue_loses_whole_frames() {
        let (mut tx, mut rx) = rtrb::RingBuffer::new(3);
        assert_eq!(record_frame(&mut tx, &[1.0, -1.0], 2), 0);
        assert_eq!(record_frame(&mut tx, &[2.0, -2.0], 2), 2, "one slot is free, and it takes no half frame");
        let mut file: Vec<f32> = std::iter::from_fn(|| rx.pop().ok()).collect();
        assert_eq!(record_frame(&mut tx, &[3.0, -3.0], 2), 0);
        file.extend(std::iter::from_fn(|| rx.pop().ok()));
        assert_eq!(file, [1.0, -1.0, 3.0, -3.0]);
    }

    /// Recording in the callback's wrapper while another thread empties the queue, for one to three channels and an
    /// engine narrower or wider than the file: what is lost is counted, and no channel is out of its place. The real-time
    /// sanitizer checks it in a build with `RTSAN_ENABLE=1`.
    #[test]
    fn a_recording_is_whole_frames_in_the_callback() {
        const FRAMES: usize = 200_000;
        for (channels, arity) in [(1, 1), (2, 2), (3, 3), (2, 1), (1, 2)] {
            // No multiple of 2 or 3, so a full queue has part of a frame free.
            let (mut tx, mut rx) = rtrb::RingBuffer::<f32>::new(67);
            // Ordering rationale: Relaxed, read when the callback is over, on the same thread.
            let lost = Arc::new(AtomicU64::new(0));
            let lost_cb = Arc::clone(&lost);
            let mut callback = crate::rt_effect::rt_audio_callback(move |out: &mut [f32], _: &()| {
                let lost: u64 = out.chunks_exact(arity).map(|frame| record_frame(&mut tx, frame, channels)).sum();
                lost_cb.fetch_add(lost, Relaxed);
            });
            // Sample `c` of frame `f` is `4 f + c`, exact in an `f32`.
            let sent: Vec<f32> = (0..FRAMES).flat_map(|f| (0..arity).map(move |c| (4 * f + c) as f32)).collect();
            let mut blocks = sent.chunks(128 * arity);
            // Longer than the queue, and nothing takes from it yet.
            callback(&mut blocks.next().unwrap().to_vec(), &());
            assert!(lost.load(Relaxed) > 0, "the queue was never full");
            let reader = std::thread::spawn(move || {
                let mut file = vec![];
                loop {
                    let last = rx.is_abandoned();
                    file.extend(std::iter::from_fn(|| rx.pop().ok()));
                    if last {
                        return file;
                    }
                }
            });
            blocks.for_each(|block| callback(&mut block.to_vec(), &()));
            drop(callback);
            let file = reader.join().unwrap();
            assert_eq!(file.len() as u64 + lost.load(Relaxed), (FRAMES * channels) as u64, "{channels} of {arity}");
            for frame in file.chunks(channels) {
                let whole = frame.iter().enumerate().all(|(c, x)| *x == frame[0] + if c < arity { c as f32 } else { 0.0 });
                assert!(whole && frame[0] % 4.0 == 0.0, "{channels} of {arity}: {frame:?}");
            }
        }
    }

    /// A render that would not fit in a WAV file is refused before anything is
    /// written.
    #[test]
    fn render_refuses_what_a_wav_cannot_hold() {
        let module = fugue_compiler::compile_to_module("process main() { out = (sine(1kHz), sine(2kHz)) }\nmain -> out").unwrap();
        let out = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        // 4 GiB of stereo float at 48 kHz is 11,184.8 s.
        let err = render_arrangement_to_wav(&module, Duration::from_secs(11_185), out.path(), None, &[]).unwrap_err();
        assert!(matches!(err, RenderError::TooLong { .. }), "{err}");
        assert!(err.to_string().contains("the most is 11184 s"), "{err}");
    }

    /// A device plays at 48 kHz or not at all: its own config where that is
    /// one, else one it offers, and else it is refused with what it has.
    #[test]
    fn an_output_device_runs_at_48_khz_or_is_refused() {
        use cpal::{SupportedBufferSize::Unknown, SupportedStreamConfig as Own, SupportedStreamConfigRange as Range};
        let own = |sr| Some(Own::new(8, sr, Unknown, SampleFormat::F32));
        let offers = |lo, hi| Range::new(2, lo, hi, Unknown, SampleFormat::F32);
        let picked = |own, offered| output_config(own, offered).map(|c| (c.channels(), c.sample_rate()));
        assert_eq!(picked(own(48_000), vec![offers(44_100, 96_000)]), Ok((8, 48_000)));
        assert_eq!(picked(own(44_100), vec![offers(44_100, 44_100), offers(44_100, 96_000)]), Ok((2, 48_000)));
        assert_eq!(picked(None, vec![offers(48_000, 48_000)]), Ok((2, 48_000)));
        let err = picked(own(44_100), vec![offers(44_100, 44_100), offers(8_000, 32_000)]).unwrap_err();
        assert!(err.contains("fugue runs at 48000 Hz") && err.contains("offers 44100, 8000 to 32000 Hz"), "{err}");
    }

    /// A patch that outputs NaN renders to the end and says where the first
    /// one is; the file holds every sample as the engine made it.
    #[test]
    fn render_reports_the_first_non_finite_sample() {
        let src = "process main() { out = (sine(1kHz), sqrt(sine(1kHz))) }\nmain -> out";
        let module = fugue_compiler::compile_to_module(src).unwrap();
        let out = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        let err = render_arrangement_to_wav(&module, Duration::from_secs_f64(0.01), out.path(), None, &[]).unwrap_err();
        let RenderError::NonFinite { count, frame, channel } = err else { panic!("{err}") };
        let y = wav_samples(&std::fs::read(out.path()).unwrap());
        assert_eq!(y.len(), 960, "the file is complete");
        let first = y.iter().position(|s| !s.is_finite()).unwrap();
        assert_eq!((frame, channel), ((first / 2) as u64, first % 2));
        assert_eq!(count, y.iter().filter(|s| !s.is_finite()).count() as u64);
    }

    /// A pattern atom that is not a note is placed in the source, like a
    /// compile error.
    #[test]
    fn a_bad_pattern_atom_is_reported_at_its_place() {
        let file = tempfile::Builder::new().suffix(".fugue").tempfile().unwrap();
        std::fs::write(file.path(), "tempo = 120bpm\nprocess k(note, gate) { out = sine(note) * ar(1ms, 50ms, gate) }\n\"zz9 c4\" -> k\n").unwrap();
        let out = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        let err = render_fugue_file(file.path(), Duration::from_secs(1), out.path(), None, &[]).unwrap_err().to_string();
        assert!(err.contains("`zz9` is not a number or note name") && err.contains("line 3, col 2"), "{err}");
    }
}
