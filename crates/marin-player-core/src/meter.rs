//! One line of playback numbers per second on stdout, which scripts/check-player.sh and
//! scripts/check-live.sh read.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use marin_media::{Player, Pts90k, Stats};

pub struct Meter {
    start: Instant,
    last: Instant,
    last_stats: Stats,
    shown: u32,
    dropped: u32,
    dropped_total: u64,
    offset_sum: f64,
    offset_min: f64,
    offset_max: f64,
    shown_pts: Option<Pts90k>,
    /// Epoch of the last frame shown: how many PTS jumps back playback has crossed.
    epoch: u32,
    /// Main-thread time spent painting each new frame, which is when GPUI uploads it to the atlas.
    pub upload: Rc<Cell<Duration>>,
}

impl Default for Meter {
    fn default() -> Self {
        Self::new()
    }
}

impl Meter {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            start: now,
            last: now,
            last_stats: Stats::default(),
            shown: 0,
            dropped: 0,
            dropped_total: 0,
            offset_sum: 0.0,
            offset_min: f64::MAX,
            offset_max: f64::MIN,
            shown_pts: None,
            epoch: 0,
            upload: Rc::default(),
        }
    }

    pub fn frame(&mut self, pts: Pts90k, clock: Pts90k, epoch: u32, dropped: u32) {
        let offset = pts.since(clock) as f64 / 90.0;
        self.shown += 1;
        self.dropped += dropped;
        self.dropped_total += dropped as u64;
        self.offset_sum += offset;
        self.offset_min = self.offset_min.min(offset);
        self.offset_max = self.offset_max.max(offset);
        self.shown_pts = Some(pts);
        self.epoch = epoch;
    }

    pub fn tick<T>(&mut self, player: &Player<T>) {
        if self.last.elapsed() < Duration::from_secs(1) {
            return;
        }
        let s = player.stats();
        let frames = s.frames.saturating_sub(self.last_stats.frames);
        let per_frame = |ns: u64| if frames == 0 { 0.0 } else { ns as f64 / frames as f64 / 1e6 };
        let secs = |p: Option<Pts90k>| p.map_or(f64::NAN, |p| p.ticks() as f64 / Pts90k::HZ as f64);
        let (avg, min, max, upload) = if self.shown == 0 {
            (f64::NAN, f64::NAN, f64::NAN, f64::NAN)
        } else {
            let shown = self.shown as f64;
            (self.offset_sum / shown, self.offset_min, self.offset_max, self.upload.take().as_secs_f64() * 1e3 / shown)
        };
        println!(
            "t={:6.1}s pts={:.3} clock={:.3} epoch={} av_ms={avg:+.1} av_min={min:+.1} av_max={max:+.1} shown={} dropped={} dropped_total={} decoded={frames} decode_ms={:.2} convert_ms={:.2} upload_ms={upload:.2} vq={} aq_ms={} out_latency_ms={:.1}{}",
            self.start.elapsed().as_secs_f64(),
            secs(self.shown_pts),
            secs(player.clock()),
            self.epoch,
            self.shown,
            self.dropped,
            self.dropped_total,
            per_frame(s.decode_ns.saturating_sub(self.last_stats.decode_ns)),
            per_frame(s.present_ns.saturating_sub(self.last_stats.present_ns)),
            s.queued_frames,
            s.queued_audio_ms,
            s.output_latency_us as f64 / 1000.0,
            if player.is_paused() { " paused" } else { "" },
        );
        *self = Self {
            start: self.start,
            dropped_total: self.dropped_total,
            last_stats: s,
            shown_pts: self.shown_pts,
            epoch: self.epoch,
            upload: self.upload.clone(),
            ..Self::new()
        };
    }
}
