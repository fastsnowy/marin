//! What the guide window's frames cost the platform: nsh's performance monitor, hidden, read
//! for the `guide: frames` lines. macOS only; Windows' backend has no monitor to read.

#[cfg(target_os = "macos")]
mod imp {
    use std::sync::{Arc, Mutex};

    use nsh_engine::perf::PerfMonitor;

    use crate::windows::AppView;

    static MONITOR: Mutex<Option<Arc<PerfMonitor>>> = Mutex::new(None);

    pub fn install(view: &AppView) {
        view.set_fps_mode(nsh_core::FpsMode::Hidden);
        view.set_fps_monitor(true);
        *MONITOR.lock().unwrap() = view.perf_monitor();
    }

    pub fn remove() {
        MONITOR.lock().unwrap().take();
    }

    /// The engine's work per commit and the main thread's per shown frame over the last frames,
    /// and `frame_ms`: those with `update_ms` (the guide's own work per scroll step).
    pub fn line(update_ms: f64) -> String {
        let Some(snap) = MONITOR.lock().unwrap().as_ref().map(|m| m.snapshot()) else { return "core_ms=- main_ms=-".into() };
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
        let core = ms(snap.layout.mean) + ms(snap.js.mean);
        format!(
            "core_ms mean={core:.3} p95={:.3} js_ms={:.3} layout_ms={:.3} commits={:.0} items={:.1} latency_ms={:.3} main_ms mean={:.3} p95={:.3} max={:.3} fps={:.0} frame_ms={:.3}",
            ms(snap.layout.p95) + ms(snap.js.p95),
            ms(snap.js.mean),
            ms(snap.layout.mean),
            snap.commits,
            snap.items,
            ms(snap.latency.mean),
            ms(snap.frame.mean),
            ms(snap.frame.p95),
            ms(snap.frame.max),
            snap.fps,
            update_ms + core + ms(snap.frame.mean)
        )
    }
}

#[cfg(windows)]
mod imp {
    use crate::windows::AppView;

    pub fn install(_: &AppView) {}

    pub fn remove() {}

    pub fn line(update_ms: f64) -> String {
        format!("core_ms=- main_ms=- frame_ms={update_ms:.3}")
    }
}

pub use imp::*;
