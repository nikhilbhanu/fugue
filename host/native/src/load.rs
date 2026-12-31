//! DSP-load meter for native playback (`fugue-play --load`).
//!
//! Separates the two causes of an underrun: the callback's *work* running
//! past its block budget (`frames / sr`), versus the callback *arriving*
//! late (a start-to-start gap well over the budget — scheduler / audio
//! server, not DSP). The audio side is two `Instant::now()` reads (vDSO
//! `clock_gettime`, no syscall) plus relaxed atomic adds/maxes — no
//! alloc, no lock. A reporter thread swaps the window out every 2 s.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Gap threshold: a callback starting > 1.5 budgets after the previous
/// one counts as a scheduling gap.
const GAP_FACTOR: f64 = 1.5;

// Relaxed throughout: these are independent statistics counters read
// as a best-effort snapshot; no cross-variable ordering is relied on.
#[derive(Default)]
struct Window {
    callbacks: AtomicU64,
    work_ns: AtomicU64,
    budget_ns: AtomicU64,
    /// Peak work/budget, in hundredths of a percent.
    peak_load: AtomicU64,
    late: AtomicU64,
    /// Late callbacks since the stream started; never reset by the reporter.
    /// Ordering rationale: Relaxed, like its neighbours — a lone statistic,
    /// and its one reader runs after the stream thread has been joined.
    late_total: AtomicU64,
    /// Peak start-to-start gap / budget, in hundredths of a percent.
    peak_gap: AtomicU64,
    gaps: AtomicU64,
    frames: AtomicU64,
}

/// Audio-thread half. Call [`LoadMeter::begin`] at the top of the
/// callback and [`LoadMeter::end`] at the bottom.
pub struct LoadMeter {
    w: Arc<Window>,
    sr: f64,
    last_start: Option<Instant>,
    last_budget_ns: u64,
}

/// Whole-run counts, readable after the meter has moved into the callback.
pub struct LoadTotals(Arc<Window>);

impl LoadTotals {
    /// Callbacks whose DSP work overran the block, since the stream started.
    pub fn late(&self) -> u64 {
        self.0.late_total.load(Relaxed)
    }
}

impl LoadMeter {
    /// Build the meter and spawn its reporter thread. `json` reports each
    /// window as one JSON line on stdout instead of text on stderr.
    pub fn spawn(sr: u32, json: bool) -> std::io::Result<(Self, LoadTotals)> {
        let w = Arc::new(Window::default());
        let r = Arc::clone(&w);
        std::thread::Builder::new()
            .name("fugue-host-load-report".into())
            .spawn(move || report_loop(&r, json))?;
        let totals = LoadTotals(Arc::clone(&w));
        Ok((Self { w, sr: sr as f64, last_start: None, last_budget_ns: 0 }, totals))
    }

    /// [`LoadMeter::spawn`] when `enabled`, otherwise nothing.
    pub fn spawn_if(enabled: bool, sr: u32, json: bool) -> std::io::Result<(Option<Self>, Option<LoadTotals>)> {
        if !enabled {
            return Ok((None, None));
        }
        let (meter, totals) = Self::spawn(sr, json)?;
        Ok((Some(meter), Some(totals)))
    }

    #[inline]
    pub fn begin(&mut self) -> Instant {
        let now = Instant::now();
        if let Some(prev) = self.last_start
            && self.last_budget_ns > 0
        {
            let gap = now.duration_since(prev).as_nanos() as u64;
            let ratio = gap * 10_000 / self.last_budget_ns;
            self.w.peak_gap.fetch_max(ratio, Relaxed);
            if gap as f64 > GAP_FACTOR * self.last_budget_ns as f64 {
                self.w.gaps.fetch_add(1, Relaxed);
            }
        }
        self.last_start = Some(now);
        now
    }

    #[inline]
    pub fn end(&mut self, start: Instant, frames: usize) {
        let work = start.elapsed().as_nanos() as u64;
        let budget = (frames as f64 / self.sr * 1e9) as u64;
        self.last_budget_ns = budget;
        let w = &self.w;
        w.callbacks.fetch_add(1, Relaxed);
        w.work_ns.fetch_add(work, Relaxed);
        w.budget_ns.fetch_add(budget, Relaxed);
        w.frames.store(frames as u64, Relaxed);
        if let Some(ratio) = (work * 10_000).checked_div(budget) {
            w.peak_load.fetch_max(ratio, Relaxed);
        }
        if work > budget {
            w.late.fetch_add(1, Relaxed);
            w.late_total.fetch_add(1, Relaxed);
        }
    }
}

fn report_loop(w: &Window, json: bool) {
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let n = w.callbacks.swap(0, Relaxed);
        let work = w.work_ns.swap(0, Relaxed);
        let budget = w.budget_ns.swap(0, Relaxed);
        let peak = w.peak_load.swap(0, Relaxed);
        let late = w.late.swap(0, Relaxed);
        let gap = w.peak_gap.swap(0, Relaxed);
        let gaps = w.gaps.swap(0, Relaxed);
        let frames = w.frames.load(Relaxed);
        if n == 0 || budget == 0 {
            eprintln!("load: no callbacks in window");
            continue;
        }
        if json {
            // A closed stdout must not kill the reporter.
            let _ = writeln!(
                std::io::stdout(),
                "{{\"type\":\"load\",\"callbacks\":{n},\"frames\":{frames},\"dsp_avg\":{:.4},\"dsp_peak\":{:.4},\"late\":{late},\"gap_peak\":{:.4},\"gaps\":{gaps}}}",
                work as f64 / budget as f64,
                peak as f64 / 10_000.0,
                gap as f64 / 10_000.0,
            );
            continue;
        }
        eprintln!(
            "load: {n} cb × {frames} fr | dsp avg {:5.1}% peak {:5.1}% late {late} | \
             gap peak {:5.0}% (>{:.0}%: {gaps})",
            work as f64 / budget as f64 * 100.0,
            peak as f64 / 100.0,
            gap as f64 / 100.0,
            GAP_FACTOR * 100.0,
        );
    }
}
