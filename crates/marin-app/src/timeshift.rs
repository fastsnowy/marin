//! Where the picture sits in the ring buffer, and where a seek lands.
//!
//! Positions are the stream index's `elapsed` ticks, which run on across PTS jumps, so a looping
//! source and a splice still have one time axis. A seek opens a new playhead at the keyframe at or
//! before its goal (see `tune::Playhead::open`).

use marin_buffer::RingBuffer;
use marin_capture::Target;
use marin_core::Pts90k;

use crate::model::Playback;

/// Ticks per second.
pub const SECOND: i64 = Pts90k::HZ as i64;
/// A seek this close to the newest data goes live instead.
const LIVE_SLACK: i64 = 3 * SECOND;
/// Until the buffer holds this much, the bar spans this much, so the first seconds after a tune
/// do not fill it.
const MIN_WINDOW: i64 = 60 * SECOND;

/// The buffer as the seek bar shows it, in `elapsed` ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    /// The oldest frame still in the buffer.
    pub oldest: i64,
    /// The newest frame: the live edge.
    pub live: i64,
    /// The frame on screen.
    pub at: i64,
    /// How much stream the whole buffer holds once full, estimated from the byte rate so far.
    /// The bar spans `[live - window, live]`.
    pub window: i64,
    /// Buffer offsets of the frame on screen and of the newest data.
    pub at_offset: u64,
    pub live_offset: u64,
}

impl Timeline {
    /// Reads the buffer's index. `shown` is the PTS on screen and an offset it was read before;
    /// without it the position is the live edge.
    pub fn read(buffer: &RingBuffer, shown: Option<(Pts90k, u64)>) -> Option<Timeline> {
        let retained = buffer.retained();
        buffer.with_index(|index| {
            let (oldest, live) = index.elapsed_span()?;
            let (at, at_offset) = match shown.and_then(|(pts, read)| Some((pts, index.locate(pts, read)?))) {
                Some((pts, entry)) => (entry.elapsed + pts.since(entry.pts), entry.offset),
                None => (live, retained.end),
            };
            let bytes = retained.end - retained.start;
            let span = live - oldest;
            let full = if bytes > 0 && span > SECOND { (buffer.capacity() as f64 / bytes as f64 * span as f64) as i64 } else { 0 };
            Some(Timeline { oldest, live, at: at.clamp(oldest, live), window: full.max(span).max(MIN_WINDOW), at_offset, live_offset: retained.end })
        })
    }

    pub fn behind(&self) -> i64 {
        self.live - self.at
    }

    /// Where `t` falls on the bar, 0 at its left end and 1 at the live edge.
    pub fn fraction(&self, t: i64) -> f32 {
        (1.0 - (self.live - t) as f64 / self.window as f64).clamp(0.0, 1.0) as f32
    }

    /// The position at `fraction` of the bar, kept inside what the buffer holds.
    pub fn at_fraction(&self, fraction: f32) -> i64 {
        (self.live - ((1.0 - f64::from(fraction.clamp(0.0, 1.0))) * self.window as f64) as i64).clamp(self.oldest, self.live)
    }
}

/// Where a seek should go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    Live,
    At(i64),
}

/// Where to open the player for `goal`: the keyframe offset, its position, and the mode the
/// player will be in. A goal within [`LIVE_SLACK`] of the newest data goes live.
pub fn resolve(buffer: &RingBuffer, goal: Goal) -> Option<(u64, i64, Playback)> {
    buffer.with_index(|index| {
        let (_, live) = index.elapsed_span()?;
        let (target, mode) = match goal {
            Goal::At(t) if t < live - LIVE_SLACK => (t, Playback::Shifted),
            _ => (live, Playback::Live),
        };
        let key = index.keyframe_at_or_before_elapsed(target)?;
        Some((key.offset, key.elapsed, mode))
    })
}

/// The offset of the keyframe at or before `elapsed` (else the oldest keyframe), with no snapping
/// to the newest data: where a seek inside a recording's buffer opens.
pub fn keyframe_at_or_before(buffer: &RingBuffer, elapsed: i64) -> Option<u64> {
    buffer.with_index(|index| index.keyframe_at_or_before_elapsed(elapsed).map(|k| k.offset))
}

/// Resolves an `elapsed` tick inside `buffer` to a decodable capture [`Target`], clamped to frames
/// at or after the earliest retained keyframe so decoding always has a starting keyframe.
pub fn resolve_capture_target(buffer: &RingBuffer, target_elapsed: i64) -> Option<Target> {
    buffer.with_index(|index| {
        let first_kf = index.frames().find(|f| f.keyframe)?;
        let wanted = target_elapsed.max(first_kf.elapsed);
        let best = index
            .frames()
            .filter(|f| f.offset >= first_kf.offset)
            .min_by_key(|f| f.elapsed.abs_diff(wanted))?;
        Some(Target { pts: best.pts, read_before: best.offset.saturating_add(1) })
    })
}

/// Resolves an `elapsed` tick inside `buffer` to the nearest retained keyframe's `(offset, pts, elapsed)`
/// for instant single-frame scrubbing previews.
pub fn resolve_scrub_keyframe(buffer: &RingBuffer, target_elapsed: i64) -> Option<(u64, Pts90k, i64)> {
    buffer.with_index(|index| {
        let best = index
            .frames()
            .filter(|f| f.keyframe)
            .min_by_key(|f| f.elapsed.abs_diff(target_elapsed))?;
        Some((best.offset, best.pts, best.elapsed))
    })
}

/// `-1:05` for 65 seconds behind; `0:00` at the live edge.
pub fn behind_label(ticks: i64) -> String {
    let secs = (ticks.max(0) + SECOND / 2) / SECOND;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("-{h}:{m:02}:{s:02}") } else { format!("-{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeline(oldest: i64, live: i64, at: i64, window: i64) -> Timeline {
        Timeline { oldest, live, at, window, at_offset: 0, live_offset: 0 }
    }

    #[test]
    fn fractions_map_the_window_onto_the_bar_and_stay_in_the_buffer() {
        let t = timeline(100 * SECOND, 160 * SECOND, 130 * SECOND, 120 * SECOND);
        assert_eq!(t.fraction(160 * SECOND), 1.0);
        assert_eq!(t.fraction(100 * SECOND), 0.5);
        assert_eq!(t.fraction(0), 0.0);
        assert_eq!(t.at_fraction(0.75), 130 * SECOND);
        // Left of the oldest frame is not in the buffer.
        assert_eq!(t.at_fraction(0.1), 100 * SECOND);
        assert_eq!(t.behind(), 30 * SECOND);
    }

    #[test]
    fn labels_round_to_the_second() {
        assert_eq!(behind_label(0), "-0:00");
        assert_eq!(behind_label(30 * SECOND + SECOND / 3), "-0:30");
        assert_eq!(behind_label(65 * SECOND), "-1:05");
        assert_eq!(behind_label(3725 * SECOND), "-1:02:05");
    }
}
