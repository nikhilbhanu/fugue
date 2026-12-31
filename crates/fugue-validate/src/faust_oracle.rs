//! Faust reference oracle.
//!
//! Given a Faust source string and an input signal, render the patch
//! offline through `faust2sndfile` and return the output samples. The
//! caller then compares those against fugue's own runtime output via
//! [`crate::snr::snr_db`].
//!
//! ## External dependency
//!
//! Requires `faust2sndfile` and `libsndfile` on `PATH` / link path.
//! On macOS Homebrew installs, `libmp3lame` lives at
//! `/opt/homebrew/opt/lame/lib`; the harness adds that to `LIBRARY_PATH`
//! automatically so a fresh `brew install faust libsndfile lame` works
//! out of the box. Linux and other layouts inherit the parent process
//! environment unchanged.
//!
//! ## What this is and isn't
//!
//! This module ships the Faust round-trip mechanism. It does not
//! prescribe how a fugue patch is run — the test owns that. The
//! typical pattern is:
//!
//! 1. Compile a fugue patch and render it through the interpreter
//!    (`fugue_eval::Engine`) for the fugue side of the comparison.
//! 2. Translate the same patch to Faust source via
//!    `fugue_validate::to_faust::to_faust`.
//! 3. Pass the Faust source plus the same input signal here; receive
//!    the reference output.
//! 4. SNR-compare and assert.
//!
//! The oracle tests share those steps in `tests/common/mod.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Errors raised by the Faust oracle pipeline. Distinct variants so
/// tests can choose to skip on `FaustNotInstalled` while panicking on
/// genuine pipeline failures.
#[derive(Debug)]
pub enum OracleError {
    /// `faust2sndfile` was not on `PATH`. The oracle tests report SKIPPED,
    /// or fail when `FUGUE_REQUIRE_FAUST` is set (the K-Oracle gate sets it).
    FaustNotInstalled,
    /// `faust2sndfile` ran but compilation failed. The captured stderr
    /// usually contains a Faust syntax error on a specific source line.
    FaustCompileFailed { stderr: String },
    /// The compiled binary ran but exited non-zero.
    BinaryRunFailed { stderr: String, code: Option<i32> },
    /// WAV I/O failed (writing the input or reading the output).
    Wav(String),
    /// Other I/O failures (tempdir creation, file writes, etc).
    Io(std::io::Error),
}

impl std::fmt::Display for OracleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OracleError::FaustNotInstalled => {
                f.write_str("faust2sndfile not found on PATH (install via `brew install faust libsndfile lame`)")
            }
            OracleError::FaustCompileFailed { stderr } => {
                write!(f, "faust2sndfile compilation failed:\n{stderr}")
            }
            OracleError::BinaryRunFailed { stderr, code } => {
                write!(f, "compiled Faust binary failed (exit {code:?}):\n{stderr}")
            }
            OracleError::Wav(msg) => write!(f, "WAV I/O: {msg}"),
            OracleError::Io(e) => write!(f, "I/O: {e}"),
        }
    }
}

impl std::error::Error for OracleError {}

impl From<std::io::Error> for OracleError {
    fn from(e: std::io::Error) -> Self {
        OracleError::Io(e)
    }
}

/// Render `faust_source` against `input` at `sample_rate`, returning
/// the output samples. The input is treated as a single-channel signal.
///
/// We always use Faust's INPUT_FILE mode because OUTPUT_FILE mode only
/// supports PCM int output (`-bd 16/24/32`) — values outside [-1, 1]
/// wrap modulo 2.0 on read-back. INPUT_FILE mode preserves the input
/// WAV's format, and we write 32-bit float; that round-trips bit-exact.
///
/// Generator patches (no fugue process inputs) are wrapped at the
/// `fugue_validate::to_faust` translator layer to take a dummy input that gets
/// dropped, so they look 1-input to Faust. The caller doesn't need to
/// know whether a patch is a generator or a transformer; just pass the
/// input you want it to process (zeros are fine for generators).
///
/// Each call writes to a fresh tempdir and cleans up on success. On
/// failure it is left in place for debugging, as
/// `fugue-validate-<time>-<pid>-<n>` under the system temp directory.
pub fn faust_render(
    faust_source: &str,
    sample_rate: u32,
    input: &[f32],
) -> Result<Vec<f32>, OracleError> {
    render_with("faust2sndfile", &[], faust_source, sample_rate, input)
}

/// [`faust_render`] with the patch's arithmetic in double precision
/// (`-double`), for a stage that rounds less than Faust's single does. The input
/// and the output are `f32` as before.
pub fn faust_render_double(
    faust_source: &str,
    sample_rate: u32,
    input: &[f32],
) -> Result<Vec<f32>, OracleError> {
    render_with("faust2sndfile", &["-double"], faust_source, sample_rate, input)
}

fn render_with(
    tool: &str,
    options: &[&str],
    faust_source: &str,
    sample_rate: u32,
    input: &[f32],
) -> Result<Vec<f32>, OracleError> {
    // ─── tempdir + paths ────────────────────────────────────────────
    let tmp = unique_tempdir("fugue-validate-")?;
    let dsp_path = tmp.join("patch.dsp");
    let in_wav = tmp.join("input.wav");
    let out_wav = tmp.join("output.wav");
    let bin_path = tmp.join("patch");

    // ─── 1. write the .dsp source ───────────────────────────────────
    fs::write(&dsp_path, faust_source)?;

    // ─── 2. write input as 32-bit float WAV ─────────────────────────
    write_wav_f32(&in_wav, sample_rate, input)?;

    // ─── 3. invoke faust2sndfile ────────────────────────────────────
    // It takes its compiler flags from the first `faustoptflags` on PATH, and its
    // own are `-Ofast -march=native`: fast-math, tuned to the machine at hand.
    // With those, GCC on Linux puts the 8 kHz sine at 70.6 dB from ours and the
    // LFO effects under their thresholds; compiled strictly the reference is
    // the same on Linux and macOS.
    fs::write(tmp.join("faustoptflags"), STRICT_FLAGS)?;
    let path = format!("{}:{}", tmp.display(), std::env::var("PATH").unwrap_or_default());
    let output = match Command::new(tool)
        .current_dir(&tmp)
        .env("PATH", path)
        .env("LIBRARY_PATH", augmented_library_path())
        .args(options)
        .arg(&dsp_path)
        .output()
    {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(OracleError::FaustNotInstalled);
        }
        Err(e) => return Err(OracleError::Io(e)),
    };
    if !output.status.success() {
        return Err(OracleError::FaustCompileFailed {
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }

    // ─── 4. run the compiled binary against the input ───────────────
    let run = Command::new(&bin_path)
        .arg(&in_wav)
        .arg(&out_wav)
        .output()?;
    if !run.status.success() {
        return Err(OracleError::BinaryRunFailed {
            stderr: String::from_utf8_lossy(&run.stderr).into_owned(),
            code: run.status.code(),
        });
    }

    // ─── 5. read the output WAV (channel 0) ─────────────────────────
    let samples = read_wav_first_channel(&out_wav)?;

    // ─── 6. clean up on success ─────────────────────────────────────
    let _ = fs::remove_dir_all(&tmp);

    Ok(samples)
}

// ─────────────────────────────────────────────────────────────────────────────
// Helpers.
// ─────────────────────────────────────────────────────────────────────────────

fn unique_tempdir(prefix: &str) -> std::io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    // {nanos}-{pid} alone can collide when two threads in the same process
    // call within the same nanosecond — the cargo test runner does this
    // routinely. The atomic counter ensures global uniqueness within the
    // process; the nanos and pid keep collisions across processes/builds
    // vanishingly unlikely.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut p = std::env::temp_dir();
    p.push(format!(
        "{prefix}{nanos}-{}-{n}",
        std::process::id()
    ));
    fs::create_dir_all(&p)?;
    Ok(p)
}

/// What `faust2sndfile` sources in place of Faust's `faustoptflags`.
const STRICT_FLAGS: &str = "MYGCCFLAGS=\"-std=c++14 -O2 -ffp-contract=off\"\nMYGCCFLAGSGENERIC=\"$MYGCCFLAGS\"\n: ${CXX:=c++}\n: ${LIPO:=lipo}\n";

/// Augmented LIBRARY_PATH so a vanilla Homebrew Faust install on macOS
/// finds libmp3lame at link time. On other platforms this is mostly a
/// no-op (the prefixed path doesn't exist); the existing env value is
/// preserved.
fn augmented_library_path() -> String {
    let existing = std::env::var("LIBRARY_PATH").unwrap_or_default();
    let lame = "/opt/homebrew/opt/lame/lib";
    if existing.is_empty() {
        lame.to_string()
    } else {
        format!("{lame}:{existing}")
    }
}

fn write_wav_f32(path: &Path, sample_rate: u32, samples: &[f32]) -> Result<(), OracleError> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| OracleError::Wav(e.to_string()))?;
    for &s in samples {
        writer.write_sample(s).map_err(|e| OracleError::Wav(e.to_string()))?;
    }
    writer.finalize().map_err(|e| OracleError::Wav(e.to_string()))
}

fn read_wav_first_channel(path: &Path) -> Result<Vec<f32>, OracleError> {
    let mut reader = hound::WavReader::open(path).map_err(|e| OracleError::Wav(e.to_string()))?;
    let spec = reader.spec();
    let n_channels = spec.channels as usize;
    let samples: Result<Vec<f32>, _> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect(),
        hound::SampleFormat::Int => {
            let max = match spec.bits_per_sample {
                16 => 32_768.0_f32,
                24 => 8_388_608.0_f32,
                32 => 2_147_483_648.0_f32,
                bits => return Err(OracleError::Wav(format!("unsupported int width: {bits}"))),
            };
            reader
                .samples::<i32>()
                .map(|r| r.map(|s| s as f32 / max))
                .collect()
        }
    };
    let interleaved = samples.map_err(|e| OracleError::Wav(e.to_string()))?;
    if n_channels == 1 {
        Ok(interleaved)
    } else {
        // Strided read of channel 0.
        Ok(interleaved.into_iter().step_by(n_channels).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_tool_is_a_typed_error() {
        match render_with("fugue-no-such-faust2sndfile", &[], "process = _;", 48_000, &[1.0, 0.0]) {
            Err(OracleError::FaustNotInstalled) => {}
            other => panic!("expected FaustNotInstalled, got {other:?}"),
        }
    }
}
