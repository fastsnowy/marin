//! Where the picture sits in the ring buffer, and where a seek lands.
//!
//! Positions are the stream index's `elapsed` ticks, which run on across PTS jumps, so a looping
//! source and a splice still have one time axis. A seek opens a new playhead at the keyframe at or
//! before its goal (see `tune::Playhead::open`).

use marin_buffer::RingBuffer;
use marin_capture::Target;
use marin_core::Pts90k;
use marin_ts::{IndexEntry, Pid, StreamIndex};

use crate::model::Playback;

/// Ticks per second.
pub const SECOND: i64 = Pts90k::HZ as i64;
/// A seek this close to the newest data goes live instead.
const LIVE_SLACK: i64 = 3 * SECOND;
/// Until the buffer holds this much, the bar spans this much, so the first seconds after a tune
/// do not fill it.
const MIN_WINDOW: i64 = 60 * SECOND;
/// How much further from the wanted position than the main video's a picked video's picture may be;
/// past it the track was not in the programme there, and the main video stands in.
const TRACK_REACH: i64 = 2 * SECOND;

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
        Self::read_for_pid(buffer, None, shown)
    }

    /// [`Timeline::read`] with `shown` a frame of the video on `video_pid`.
    pub fn read_for_pid(buffer: &RingBuffer, video_pid: Option<Pid>, shown: Option<(Pts90k, u64)>) -> Option<Timeline> {
        let retained = buffer.retained();
        buffer.with_index(|index| {
            let (oldest, live) = index.elapsed_span()?;
            let (at, at_offset) = match shown.and_then(|(pts, read)| Some((pts, locate(index, video_pid, pts, read)?))) {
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

/// The coded frame showing `pts` on the video on `video_pid`, else on the main video, which stands
/// in where the picked one is missing.
fn locate(index: &StreamIndex, video_pid: Option<Pid>, pts: Pts90k, read_before: u64) -> Option<IndexEntry> {
    index.locate_for_pid(video_pid, pts, read_before).or_else(|| index.locate(pts, read_before))
}

/// The `elapsed` of `target`, a frame of the video on `video_pid`.
pub fn elapsed_of(index: &StreamIndex, video_pid: Option<Pid>, target: Target) -> Option<i64> {
    locate(index, video_pid, target.pts, target.read_before).map(|e| e.elapsed + target.pts.since(e.pts))
}

/// Resolves an `elapsed` tick inside `buffer` to a decodable capture [`Target`], clamped to frames
/// at or after the earliest retained keyframe so decoding always has a starting keyframe.
pub fn resolve_capture_target(buffer: &RingBuffer, target_elapsed: i64) -> Option<Target> {
    resolve_capture_target_for_pid(buffer, None, target_elapsed)
}

/// [`resolve_capture_target`] to a frame of the video on `video_pid`, or of the main video where
/// the picked one is missing.
pub fn resolve_capture_target_for_pid(buffer: &RingBuffer, video_pid: Option<Pid>, target_elapsed: i64) -> Option<Target> {
    buffer.with_index(|index| {
        let nearest = |pid: Option<Pid>| {
            let first_kf = index.frames_for_pid(pid).find(|f| f.keyframe)?;
            let wanted = target_elapsed.max(first_kf.elapsed);
            index
                .frames_for_pid(pid)
                .filter(|f| f.offset >= first_kf.offset)
                .min_by_key(|f| f.elapsed.abs_diff(wanted))
                .copied()
        };
        let best = picked_or_main(video_pid, target_elapsed, nearest)?;
        Some(Target { pts: best.pts, read_before: best.offset.saturating_add(1) })
    })
}

/// What `find` gives near `target_elapsed` for the video on `video_pid`, or for the main video when
/// that is more than [`TRACK_REACH`] closer.
fn picked_or_main(video_pid: Option<Pid>, target_elapsed: i64, find: impl Fn(Option<Pid>) -> Option<IndexEntry>) -> Option<IndexEntry> {
    let main = find(None);
    let Some(picked) = video_pid.and_then(|pid| find(Some(pid))) else { return main };
    match main {
        Some(main) if picked.elapsed.abs_diff(target_elapsed) > main.elapsed.abs_diff(target_elapsed) + TRACK_REACH as u64 => Some(main),
        _ => Some(picked),
    }
}

/// Resolves an `elapsed` tick inside `buffer` to the nearest retained keyframe's
/// `(offset, pts, elapsed)` for single-frame scrubbing, as [`nearest_keyframe`] finds it.
pub fn resolve_scrub_keyframe(buffer: &RingBuffer, video_pid: Option<Pid>, target_elapsed: i64) -> Option<(u64, Pts90k, i64)> {
    buffer.with_index(|index| {
        let best = nearest_keyframe(index, video_pid, target_elapsed)?;
        Some((best.offset, best.pts, best.elapsed))
    })
}

/// The keyframe nearest `target_elapsed` of the video on `video_pid`, or of the main video where the
/// picked one is missing.
pub fn nearest_keyframe(index: &StreamIndex, video_pid: Option<Pid>, target_elapsed: i64) -> Option<IndexEntry> {
    picked_or_main(video_pid, target_elapsed, |pid| index.nearest_keyframe_elapsed_for_pid(pid, target_elapsed))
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

    #[test]
    fn a_position_resolves_to_the_picked_video_and_to_the_main_one_where_it_is_missing() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tracks.ts");
        let ts = std::fs::read(&path).expect("fixtures/tracks.ts missing; run scripts/make-tracks-fixture.sh");
        let file = std::env::temp_dir().join(format!("marin-timeshift-video-{}", std::process::id()));
        let packets = std::num::NonZeroU64::new((ts.len() / marin_ts::PACKET_LEN + 1) as u64).unwrap();
        let (mut writer, buffer) = marin_buffer::create(&file, packets).unwrap();
        ts.chunks(50_000).for_each(|c| writer.append(c).unwrap());

        let sub = Some(Pid::new(0x101));
        for pid in [None, sub] {
            let target = resolve_capture_target_for_pid(&buffer, pid, 5 * SECOND).unwrap();
            let (offset, pts, _) = resolve_scrub_keyframe(&buffer, pid, 5 * SECOND).unwrap();
            buffer.with_index(|index| {
                assert!(index.frames_for_pid(pid).any(|f| f.pts == target.pts && f.offset + 1 == target.read_before), "{pid:?}");
                assert!(index.frames_for_pid(pid).any(|f| f.keyframe && (f.offset, f.pts) == (offset, pts)), "{pid:?}");
                assert!(elapsed_of(index, pid, target).unwrap().abs_diff(5 * SECOND) <= 3003, "{pid:?}");
            });
            let shown = Timeline::read_for_pid(&buffer, pid, Some((target.pts, target.read_before))).unwrap();
            assert!(shown.at.abs_diff(5 * SECOND) <= 3003, "{pid:?} {shown:?}");
        }

        let entry = |elapsed| IndexEntry { offset: 0, pts: Pts90k::new(0), keyframe: true, elapsed };
        let pick = |main: Option<i64>, picked: Option<i64>| picked_or_main(sub, 10 * SECOND, |pid| pid.map_or(main, |_| picked).map(entry)).map(|e| e.elapsed);
        assert_eq!(pick(Some(10 * SECOND), Some(9 * SECOND)), Some(9 * SECOND));
        assert_eq!(pick(Some(10 * SECOND), Some(5 * SECOND)), Some(10 * SECOND), "the track left the programme");
        assert_eq!(pick(Some(10 * SECOND), None), Some(10 * SECOND));
        assert_eq!(pick(Some(5 * SECOND), Some(9 * SECOND)), Some(9 * SECOND));
        let _ = std::fs::remove_file(&file);
    }
}
