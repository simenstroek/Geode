//! A small built-in profiler: named scopes timed per frame, shown in a window (Help > Profiler) or written out by
//! `--bench`. Off by default; a scope costs one atomic load while it is off.

use eframe::egui;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// How many frames the averages cover.
const HISTORY: usize = 120;

#[derive(Default)]
struct State {
    /// The frame being recorded: total time and calls per scope.
    current: BTreeMap<&'static str, (Duration, u32)>,
    /// Finished frames, oldest first.
    frames: Vec<Frame>,
    frame_start: Option<Instant>,
    /// Every frame since profiling started, and when it started.
    total_frames: u64,
    since: Option<Instant>,
}

struct Frame {
    scopes: BTreeMap<&'static str, (Duration, u32)>,
    /// From the start of this frame's `ui` to the start of the next one's, idle time included.
    wall: Duration,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if !on && let Ok(mut s) = STATE.lock() {
        *s = State::default();
    }
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Times the rest of the enclosing block under `name` while the profiler is on.
#[must_use]
pub fn scope(name: &'static str) -> Option<Scope> {
    enabled().then(|| Scope { name, start: Instant::now() })
}

/// Counts a call under `name` without timing anything: for finding out what keeps asking for frames.
pub fn mark(name: &'static str) {
    drop(scope(name));
}

pub struct Scope {
    name: &'static str,
    start: Instant,
}

impl Drop for Scope {
    fn drop(&mut self) {
        let took = self.start.elapsed();
        if let Ok(mut s) = STATE.lock() {
            let entry = s.current.entry(self.name).or_default();
            entry.0 += took;
            entry.1 += 1;
        }
    }
}

/// Ends the previous frame and starts a new one. Called first thing in every frame.
pub fn begin_frame() {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    if let Ok(mut s) = STATE.lock() {
        s.total_frames += 1;
        s.since.get_or_insert(now);
        if let Some(start) = s.frame_start {
            let scopes = std::mem::take(&mut s.current);
            s.frames.push(Frame { scopes, wall: now - start });
            if s.frames.len() > HISTORY {
                s.frames.remove(0);
            }
        }
        s.frame_start = Some(now);
    }
}

/// Per scope over the recorded frames: (name, mean ms per frame, worst ms in a frame, mean calls per frame).
pub fn summary() -> Vec<(&'static str, f64, f64, f64)> {
    let Ok(s) = STATE.lock() else { return Vec::new() };
    let n = s.frames.len().max(1) as f64;
    let mut totals: BTreeMap<&'static str, (f64, f64, f64)> = BTreeMap::new();
    for frame in &s.frames {
        for (name, (took, calls)) in &frame.scopes {
            let ms = took.as_secs_f64() * 1000.0;
            let t = totals.entry(name).or_default();
            t.0 += ms;
            t.1 = t.1.max(ms);
            t.2 += *calls as f64;
        }
    }
    let mut rows: Vec<_> = totals.into_iter().map(|(name, (sum, worst, calls))| (name, sum / n, worst, calls / n)).collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    rows
}

/// Frames recorded and their mean wall time in milliseconds.
pub fn frame_stats() -> (usize, f64) {
    let Ok(s) = STATE.lock() else { return (0, 0.0) };
    let n = s.frames.len();
    let mean = if n == 0 { 0.0 } else { s.frames.iter().map(|f| f.wall.as_secs_f64()).sum::<f64>() * 1000.0 / n as f64 };
    (n, mean)
}

/// Frames drawn since profiling started, and how many per second.
pub fn frame_rate() -> (u64, f64) {
    let Ok(s) = STATE.lock() else { return (0, 0.0) };
    let seconds = s.since.map_or(0.0, |t| t.elapsed().as_secs_f64());
    (s.total_frames, if seconds > 0.0 { s.total_frames as f64 / seconds } else { 0.0 })
}

pub fn report() -> String {
    let (frames, wall) = frame_stats();
    let (total, rate) = frame_rate();
    let mut out = format!("{total} frames in all ({rate:.1} per second); last {frames}: mean frame interval {wall:.2} ms\n{:<36} {:>10} {:>10} {:>8}\n", "scope", "mean ms", "worst ms", "calls");
    for (name, mean, worst, calls) in summary() {
        out += &format!("{name:<36} {mean:>10.3} {worst:>10.3} {calls:>8.1}\n");
    }
    out
}

pub fn window(ctx: &egui::Context, open: &mut bool) {
    let was = *open;
    egui::Window::new("Profiler").open(open).default_width(460.0).show(ctx, |ui| {
        let (frames, wall) = frame_stats();
        ui.weak(format!("Last {frames} frames. Mean time between frames {wall:.1} ms. Times are CPU time on the UI thread."));
        egui::Grid::new("profiler rows").striped(true).num_columns(4).show(ui, |ui| {
            ui.strong("Scope");
            ui.strong("mean ms");
            ui.strong("worst ms");
            ui.strong("calls");
            ui.end_row();
            for (name, mean, worst, calls) in summary() {
                ui.monospace(name);
                ui.monospace(format!("{mean:.3}"));
                ui.monospace(format!("{worst:.3}"));
                ui.monospace(format!("{calls:.1}"));
                ui.end_row();
            }
        });
        // Keep the numbers moving while the window is open.
        ctx.request_repaint_after(Duration::from_millis(250));
    });
    if *open != was {
        set_enabled(*open);
    }
}

/// `--bench SECONDS OUT`: profiles for that long without forcing redraws (so an idle app shows few frames), then writes
/// the report to OUT and closes the app. `--bench-busy` redraws continuously instead, to time the per-frame work.
pub struct Bench {
    pub until: Instant,
    pub out: std::path::PathBuf,
    pub busy: bool,
    /// Ignore the first moments of start-up.
    pub warmup_until: Instant,
    started: bool,
    /// `--bench-flip SECONDS`: the app switches the node preview on and off this often, so a run shows whether
    /// returning to a graph reuses its pipeline.
    pub flip: Option<Duration>,
    last_flip: Option<Instant>,
}

impl Bench {
    pub fn new(seconds: f64, out: std::path::PathBuf, busy: bool, warmup: f64) -> Bench {
        let now = Instant::now();
        let warmup_until = now + Duration::from_secs_f64(warmup);
        Bench { until: warmup_until + Duration::from_secs_f64(seconds), out, busy, warmup_until, started: false, flip: None, last_flip: None }
    }

    /// True when it is time to flip (see `flip`).
    pub fn should_flip(&mut self) -> bool {
        let (Some(every), true) = (self.flip, self.started) else { return false };
        let now = Instant::now();
        if self.last_flip.is_none_or(|t| now - t >= every) {
            self.last_flip = Some(now);
            return true;
        }
        false
    }

    /// Called once per frame. Returns true when the app should close.
    pub fn tick(&mut self, ctx: &egui::Context) -> bool {
        let now = Instant::now();
        if now < self.warmup_until {
            ctx.request_repaint_after(self.warmup_until - now);
            return false;
        }
        if !self.started {
            self.started = true;
            set_enabled(true);
            begin_frame();
        }
        if now >= self.until {
            let _ = std::fs::write(&self.out, report());
            return true;
        }
        if self.busy {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(self.until - now);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_are_timed_per_frame_only_while_profiling_is_on() {
        set_enabled(false);
        assert!(scope("off").is_none());
        set_enabled(true);
        begin_frame();
        for _ in 0..3 {
            let _p = scope("test: three calls");
        }
        begin_frame();
        let rows = summary();
        let row = rows.iter().find(|r| r.0 == "test: three calls").expect("the scope is reported");
        assert_eq!(row.3, 3.0, "three calls in the one finished frame");
        assert!(report().contains("test: three calls"));
        set_enabled(false);
    }
}
