use std::collections::VecDeque;

use jiff::{SignedDuration, Timestamp};
use marin_core::Pts90k;

use crate::{Pes, Pid, Pmt, StreamKind, TsEvent};

/// One video PES start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub offset: u64,
    pub pts: Pts90k,
    pub keyframe: bool,
    /// 90 kHz ticks since the first frame indexed, on a timeline that runs on across PTS jumps
    /// (a splice, a looping source): between two frames with no jump in between, the difference
    /// of `elapsed` is the difference of PTS. A jump counts as one frame.
    pub elapsed: i64,
}

/// Neighbouring PTS further apart than this are a jump, not a step.
const MAX_STEP_TICKS: i64 = Pts90k::HZ as i64;
/// What a jump adds to `elapsed`: one coded frame at 29.97 fps.
const JUMP_TICKS: i64 = 3003;
/// A field's PTS is at most one coded frame (25 fps, the longest in use) after its picture's.
const MAX_FRAME_TICKS: i64 = 3600;
/// How many frames a decoder may hold back to put them in display order (H.264's limit; MPEG-2
/// holds one): frames this far apart in stream order are in display order.
const MAX_REORDER: usize = 16;
/// How far back from a read position [`StreamIndex::locate`] looks: ten seconds of frames.
const LOCATE_REACH: usize = 600;

/// A TOT pinned to the system clock: at `stc`, the broadcaster's clock read `time`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeAnchor {
    pub offset: u64,
    pub stc: Pts90k,
    pub time: Timestamp,
}

/// The frames of one video track, in stream order.
#[derive(Clone, Debug, Default)]
struct Lane {
    frames: VecDeque<IndexEntry>,
    /// PTS and `elapsed` of the newest frame, kept when `drop_before` empties `frames`.
    newest: Option<(Pts90k, i64)>,
}

impl Lane {
    /// Adds a picture. `axis` is the newest frame of the track whose `elapsed` this one follows
    /// wherever the two are on the same stretch of PTS.
    fn push(&mut self, pes: &Pes, axis: Option<(Pts90k, i64)>) {
        let Some(pts) = pes.pts else { return };
        let on_axis = axis
            .map(|(last, e)| (pts.since(last), e))
            .filter(|(step, _)| step.abs() <= MAX_STEP_TICKS)
            .map(|(step, e)| e + step);
        let elapsed = on_axis.unwrap_or_else(|| match self.newest {
            None => 0,
            Some((last, e)) => {
                let step = pts.since(last);
                e + if step.abs() <= MAX_STEP_TICKS {
                    step
                } else {
                    JUMP_TICKS
                }
            }
        });
        self.newest = Some((pts, elapsed));
        self.frames.push_back(IndexEntry {
            offset: pes.offset,
            pts,
            keyframe: pes.random_access,
            elapsed,
        });
    }

    /// Moves frames indexed before the first frame of `axis` onto its `elapsed`.
    fn align(&mut self, axis: (Pts90k, i64)) {
        let Some((pts, elapsed)) = self.newest else { return };
        let step = pts.since(axis.0);
        if step.abs() > MAX_STEP_TICKS {
            return;
        }
        let shift = axis.1 + step - elapsed;
        self.newest = Some((pts, elapsed + shift));
        for f in &mut self.frames {
            f.elapsed += shift;
        }
    }

    fn locate(&self, pts: Pts90k, read_before: u64) -> Option<IndexEntry> {
        let end = self.frames.partition_point(|f| f.offset < read_before);
        self.frames
            .range(..end)
            .rev()
            .take(LOCATE_REACH)
            .find(|f| (0..MAX_FRAME_TICKS).contains(&pts.since(f.pts)))
            .copied()
    }

    /// The retained keyframe whose `elapsed` is closest to `target_elapsed`, found by binary
    /// search across `frames` (accounting for [`MAX_REORDER`] B-frame reordering).
    fn nearest_keyframe_elapsed(&self, target_elapsed: i64) -> Option<IndexEntry> {
        if self.frames.is_empty() {
            return None;
        }
        let mid = self.frames.partition_point(|f| f.elapsed < target_elapsed);
        let back_end = (mid + MAX_REORDER + 1).min(self.frames.len());
        let fwd_start = mid.saturating_sub(MAX_REORDER + 1);

        let mut best: Option<IndexEntry> = None;
        let mut consider = |entry: IndexEntry| {
            let better = best.is_none_or(|b| {
                entry.elapsed.abs_diff(target_elapsed) < b.elapsed.abs_diff(target_elapsed)
            });
            if better {
                best = Some(entry);
            }
        };

        // Nearest keyframe at or before `target_elapsed` (plus reorder slack around `mid`).
        for f in self.frames.range(..back_end).rev() {
            if f.keyframe {
                consider(*f);
                if f.elapsed <= target_elapsed {
                    break;
                }
            }
        }
        // Nearest keyframe at or after `target_elapsed` (minus reorder slack around `mid`).
        for f in self.frames.range(fwd_start..) {
            if f.keyframe {
                consider(*f);
                if f.elapsed >= target_elapsed {
                    break;
                }
            }
        }
        best
    }

    fn drop_before(&mut self, offset: u64) {
        while self.frames.front().is_some_and(|f| f.offset < offset) {
            self.frames.pop_front();
        }
    }
}

/// Video frames and TOT anchors of one stream, in stream order. Fed from [`TsEvent`]s.
///
/// Every method without a PID works on the primary video, the first one in the PMT.
#[derive(Clone, Debug, Default)]
pub struct StreamIndex {
    video_pid: Option<Pid>,
    /// The primary video, carried on across PMTs that move it to another PID.
    primary: Lane,
    /// The other video tracks. One that left the PMT stays until its frames are dropped.
    secondary: Vec<(Pid, Lane)>,
    anchors: VecDeque<TimeAnchor>,
}

impl StreamIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, event: &TsEvent) {
        match event {
            TsEvent::Pmt(pmt) => self.set_videos(pmt),
            TsEvent::Pes(pes) if Some(pes.pid) == self.video_pid => {
                let first = self.primary.newest.is_none();
                self.primary.push(pes, None);
                if first && let Some(axis) = self.primary.newest {
                    self.secondary.iter_mut().for_each(|(_, lane)| lane.align(axis));
                }
            }
            TsEvent::Pes(pes) => {
                if let Some((_, lane)) = self.secondary.iter_mut().find(|(p, _)| *p == pes.pid) {
                    lane.push(pes, self.primary.newest);
                }
            }
            TsEvent::Tot(tot) => {
                if let Some(stc) = tot.stc {
                    self.anchors.push_back(TimeAnchor {
                        offset: tot.offset,
                        stc,
                        time: tot.time,
                    });
                }
            }
            _ => {}
        }
    }

    fn set_videos(&mut self, pmt: &Pmt) {
        self.video_pid = pmt.video_pid();
        let videos: Vec<Pid> = pmt
            .streams
            .iter()
            .filter(|s| matches!(s.kind, StreamKind::Video(_)))
            .map(|s| s.pid)
            .filter(|p| Some(*p) != self.video_pid)
            .collect();
        self.secondary.retain(|(p, lane)| {
            Some(*p) != self.video_pid && (videos.contains(p) || !lane.frames.is_empty())
        });
        for pid in videos {
            if self.secondary.iter().all(|(p, _)| *p != pid) {
                self.secondary.push((pid, Lane::default()));
            }
        }
    }

    /// The lane of `pid`; the primary one for `None` or a PID that is not an indexed video, as a
    /// track pick falls back to the main track.
    fn lane(&self, pid: Option<Pid>) -> &Lane {
        pid.and_then(|pid| self.secondary.iter().find(|(p, _)| *p == pid))
            .map_or(&self.primary, |(_, lane)| lane)
    }

    pub fn frames(&self) -> impl DoubleEndedIterator<Item = &IndexEntry> + ExactSizeIterator {
        self.primary.frames.iter()
    }

    /// The frames of the video on `pid`, or of the primary video for `None` or a PID that is not
    /// an indexed video. `elapsed` is on the primary video's timeline for every track.
    pub fn frames_for_pid(
        &self,
        pid: Option<Pid>,
    ) -> impl DoubleEndedIterator<Item = &IndexEntry> + ExactSizeIterator {
        self.lane(pid).frames.iter()
    }

    pub fn anchors(&self) -> impl DoubleEndedIterator<Item = &TimeAnchor> + ExactSizeIterator {
        self.anchors.iter()
    }

    /// The latest keyframe whose PTS is at or before `pts`: where decoding must start to show `pts`.
    pub fn keyframe_at_or_before(&self, pts: Pts90k) -> Option<IndexEntry> {
        self.primary
            .frames
            .iter()
            .rev()
            .filter(|f| f.keyframe)
            .find(|f| pts.since(f.pts) >= 0)
            .copied()
    }

    /// The coded frame that shows `pts` among the frames that start before `read_before`, such
    /// as the player's read position while the frame is on screen: the nearest one walking back.
    /// PTS repeat when a source loops; the read position says which occurrence is meant.
    pub fn locate(&self, pts: Pts90k, read_before: u64) -> Option<IndexEntry> {
        self.primary.locate(pts, read_before)
    }

    /// [`locate`](Self::locate) on the video [`frames_for_pid`](Self::frames_for_pid) picks.
    pub fn locate_for_pid(
        &self,
        pid: Option<Pid>,
        target: Pts90k,
        read_before: u64,
    ) -> Option<IndexEntry> {
        self.lane(pid).locate(target, read_before)
    }

    /// `elapsed` of the oldest and newest frames: the stretch of stream the index covers. Frames
    /// are in stream order, which is not display order with B-frames, so the ends are the least
    /// and greatest `elapsed` near each end.
    pub fn elapsed_span(&self) -> Option<(i64, i64)> {
        let reach = MAX_REORDER + 1;
        let oldest = self.primary.frames.iter().take(reach).map(|f| f.elapsed).min()?;
        let newest = self.primary.frames.iter().rev().take(reach).map(|f| f.elapsed).max()?;
        Some((oldest, newest))
    }

    /// The latest keyframe at or before `elapsed`, else the oldest keyframe: where playback that
    /// should start at `elapsed` opens.
    pub fn keyframe_at_or_before_elapsed(&self, elapsed: i64) -> Option<IndexEntry> {
        let first = self.primary.frames.iter().find(|f| f.keyframe).copied();
        self.primary
            .frames
            .iter()
            .rev()
            .find(|f| f.keyframe && f.elapsed <= elapsed)
            .copied()
            .or(first)
    }

    /// The retained keyframe whose `elapsed` is closest to `target_elapsed`.
    pub fn nearest_keyframe_elapsed(&self, target_elapsed: i64) -> Option<IndexEntry> {
        self.primary.nearest_keyframe_elapsed(target_elapsed)
    }

    /// [`nearest_keyframe_elapsed`](Self::nearest_keyframe_elapsed) on the video
    /// [`frames_for_pid`](Self::frames_for_pid) picks.
    pub fn nearest_keyframe_elapsed_for_pid(
        &self,
        pid: Option<Pid>,
        target_elapsed: i64,
    ) -> Option<IndexEntry> {
        self.lane(pid).nearest_keyframe_elapsed(target_elapsed)
    }

    /// Broadcast time of `pts`: the nearest anchor at or before it (else the first anchor) plus the
    /// PTS distance. Correct across the 33-bit wrap for distances under about 13 hours.
    pub fn broadcast_time(&self, pts: Pts90k) -> Option<Timestamp> {
        let anchor = self
            .anchors
            .iter()
            .rev()
            .find(|a| pts.since(a.stc) >= 0)
            .or(self.anchors.front())?;
        let ticks = pts.since(anchor.stc);
        let nanos = ticks * 1_000_000_000 / Pts90k::HZ as i64;
        anchor
            .time
            .checked_add(SignedDuration::from_nanos(nanos))
            .ok()
    }

    /// Forgets frames that start before `offset`. Keeps the newest anchor before `offset`, since it
    /// still dates the frames after it until the next TOT arrives.
    pub fn drop_before(&mut self, offset: u64) {
        self.primary.drop_before(offset);
        for (_, lane) in &mut self.secondary {
            lane.drop_before(offset);
        }
        while self.anchors.get(1).is_some_and(|a| a.offset <= offset) {
            self.anchors.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ElementaryStream, Tot, VideoCodec};

    fn index_with(events: &[TsEvent]) -> StreamIndex {
        let mut index = StreamIndex::new();
        let pmt = Pmt {
            program: 1,
            pcr_pid: Pid::new(0x100),
            streams: vec![ElementaryStream {
                pid: Pid::new(0x100),
                stream_type: 0x02,
                component_tag: None,
                kind: StreamKind::Video(VideoCodec::Mpeg2),
            }],
        };
        index.push(&TsEvent::Pmt(pmt));
        events.iter().for_each(|e| index.push(e));
        index
    }

    fn frame(offset: u64, pts: Pts90k, keyframe: bool) -> TsEvent {
        TsEvent::Pes(Pes {
            pid: Pid::new(0x100),
            offset,
            pts: Some(pts),
            dts: None,
            random_access: keyframe,
        })
    }

    #[test]
    fn the_span_covers_b_frames_that_follow_their_keyframe_in_decode_order() {
        let i = Pts90k::new(900_000);
        let b = |back: i64| Pts90k::new((900_000 - back) as u64);
        let index = index_with(&[frame(0, i, true), frame(188, b(6006), false), frame(376, b(3003), false)]);
        assert_eq!(index.elapsed_span(), Some((-6006, 0)));
    }

    fn tot(offset: u64, stc: Pts90k, time: &str) -> TsEvent {
        TsEvent::Tot(Tot {
            offset,
            time: time.parse().unwrap(),
            stc: Some(stc),
        })
    }

    #[test]
    fn broadcast_time_crosses_the_pts_wrap() {
        let stc = Pts90k::new(Pts90k::MASK - 45_000);
        let index = index_with(&[tot(0, stc, "2026-12-05T12:00:00Z")]);
        // 1.5 s after the anchor, past the wrap.
        let pts = stc.add_ticks(135_000);
        assert!(pts.ticks() < stc.ticks());
        assert_eq!(
            index.broadcast_time(pts).unwrap().to_string(),
            "2026-12-05T12:00:01.5Z"
        );
    }

    #[test]
    fn keyframe_lookup_crosses_the_pts_wrap() {
        let k = Pts90k::new(Pts90k::MASK - 3003);
        let index = index_with(&[
            frame(0, k, true),
            frame(188, k.add_ticks(3003), false),
            frame(376, k.add_ticks(6006), false),
        ]);
        assert_eq!(
            index
                .keyframe_at_or_before(k.add_ticks(6006))
                .map(|f| f.offset),
            Some(0)
        );
        assert_eq!(index.keyframe_at_or_before(k.add_ticks(-1)), None);
    }

    #[test]
    fn elapsed_runs_on_across_a_jump_back() {
        let k = Pts90k::new(900_000);
        let index = index_with(&[
            frame(0, k, true),
            // Decode order: a B picture's PTS is lower than the P picture before it.
            frame(188, k.add_ticks(9009), false),
            frame(376, k.add_ticks(3003), false),
            frame(564, k.add_ticks(6006), false),
            // The source loops: PTS jumps back ten seconds.
            frame(752, k.add_ticks(-900_000 + 12012), true),
            frame(940, k.add_ticks(-900_000 + 15015), false),
        ]);
        let elapsed: Vec<i64> = index.frames().map(|f| f.elapsed).collect();
        assert_eq!(elapsed, [0, 9009, 3003, 6006, 9009, 12012]);
        assert_eq!(index.elapsed_span(), Some((0, 12012)));
        assert_eq!(
            index.keyframe_at_or_before_elapsed(9500).map(|f| f.offset),
            Some(752)
        );
        assert_eq!(
            index.keyframe_at_or_before_elapsed(9000).map(|f| f.offset),
            Some(0)
        );
        assert_eq!(
            index.keyframe_at_or_before_elapsed(-5).map(|f| f.offset),
            Some(0)
        );
    }

    #[test]
    fn elapsed_survives_dropping_every_frame() {
        let mut index = index_with(&[frame(0, Pts90k::new(0), true)]);
        index.drop_before(1000);
        assert_eq!(index.elapsed_span(), None);
        index.push(&frame(1000, Pts90k::new(3003), true));
        assert_eq!(index.elapsed_span(), Some((3003, 3003)));
    }

    #[test]
    fn locate_takes_the_occurrence_read_before_the_offset() {
        let k = Pts90k::new(900_000);
        let index = index_with(&[
            frame(0, k, true),
            frame(188, k.add_ticks(3003), false),
            // Looped: the same PTS again.
            frame(376, k, true),
            frame(564, k.add_ticks(3003), false),
        ]);
        // The second field of the second picture, read before offset 400 or before the end.
        let field = k.add_ticks(3003 + 1501);
        assert_eq!(index.locate(field, 400).map(|f| f.offset), Some(188));
        assert_eq!(index.locate(field, 10_000).map(|f| f.offset), Some(564));
        assert_eq!(index.locate(field, 188), None);
        assert_eq!(index.locate(k.add_ticks(-1), 10_000), None);
    }

    #[test]
    fn drop_before_keeps_the_anchor_that_still_dates_retained_frames() {
        let mut index = index_with(&[
            tot(100, Pts90k::new(0), "2026-12-05T12:00:00Z"),
            frame(200, Pts90k::new(3003), true),
            tot(300, Pts90k::new(90_000), "2026-12-05T12:00:01Z"),
            frame(400, Pts90k::new(93_003), true),
        ]);
        index.drop_before(350);
        assert_eq!(
            index.frames().map(|f| f.offset).collect::<Vec<_>>(),
            vec![400]
        );
        assert_eq!(
            index.anchors().map(|a| a.offset).collect::<Vec<_>>(),
            vec![300]
        );
        assert!(index.broadcast_time(Pts90k::new(93_003)).is_some());
    }

    #[test]
    fn nearest_keyframe_elapsed_matches_exact_minimum_across_gops_and_reorders() {
        let p0 = Pts90k::new(90_000);
        // GOPs with B-frame reorder (P before B in stream order).
        let events = [
            frame(0, p0, true),
            frame(188, p0.add_ticks(9009), false),
            frame(376, p0.add_ticks(3003), false),
            frame(564, p0.add_ticks(6006), false),
            frame(752, p0.add_ticks(45_045), true),
            frame(940, p0.add_ticks(54_054), false),
            frame(1128, p0.add_ticks(48_048), false),
            frame(1316, p0.add_ticks(90_090), true),
        ];
        let index = index_with(&events);
        for query in [-10_000, 0, 10_000, 22_000, 23_000, 45_045, 67_000, 68_000, 120_000] {
            let expected = index
                .frames()
                .filter(|f| f.keyframe)
                .min_by_key(|f| f.elapsed.abs_diff(query))
                .map(|f| f.offset);
            assert_eq!(
                index.nearest_keyframe_elapsed(query).map(|f| f.offset),
                expected,
                "mismatch at query={query}"
            );
        }
    }

    fn pmt(pids: &[u16]) -> TsEvent {
        TsEvent::Pmt(Pmt {
            program: 1,
            pcr_pid: Pid::new(pids[0]),
            streams: pids
                .iter()
                .map(|&pid| ElementaryStream {
                    pid: Pid::new(pid),
                    stream_type: 0x02,
                    component_tag: None,
                    kind: StreamKind::Video(VideoCodec::Mpeg2),
                })
                .collect(),
        })
    }

    fn frame_on(pid: u16, offset: u64, pts: u64) -> TsEvent {
        TsEvent::Pes(Pes {
            pid: Pid::new(pid),
            offset,
            pts: Some(Pts90k::new(pts)),
            dts: None,
            random_access: true,
        })
    }

    fn offsets(index: &StreamIndex, pid: Option<u16>) -> Vec<u64> {
        index
            .frames_for_pid(pid.map(Pid::new))
            .map(|f| f.offset)
            .collect()
    }

    #[test]
    fn each_video_pid_has_its_own_frames_and_the_first_stays_the_default() {
        let mut index = StreamIndex::new();
        for e in [
            pmt(&[0x100, 0x101]),
            frame_on(0x100, 0, 90_000),
            frame_on(0x101, 188, 90_500),
            frame_on(0x100, 376, 93_003),
            frame_on(0x101, 564, 93_503),
        ] {
            index.push(&e);
        }
        assert_eq!(
            index.frames().map(|f| f.offset).collect::<Vec<_>>(),
            [0, 376]
        );
        assert_eq!(offsets(&index, None), [0, 376]);
        assert_eq!(offsets(&index, Some(0x100)), [0, 376]);
        assert_eq!(offsets(&index, Some(0x101)), [188, 564]);
        assert_eq!(offsets(&index, Some(0x1AA)), [0, 376], "unknown PID");

        let target = Pts90k::new(93_600);
        let located = |pid: Option<u16>, before| {
            index
                .locate_for_pid(pid.map(Pid::new), target, before)
                .map(|f| f.offset)
        };
        assert_eq!(located(None, 1000), Some(376));
        assert_eq!(located(Some(0x101), 1000), Some(564));
        assert_eq!(located(Some(0x101), 564), Some(188));

        index.drop_before(200);
        assert_eq!(offsets(&index, None), [376]);
        assert_eq!(offsets(&index, Some(0x101)), [564]);
    }

    #[test]
    fn every_video_counts_elapsed_on_the_primary_timeline() {
        let mut index = StreamIndex::new();
        for e in [
            pmt(&[0x100, 0x101]),
            // The second video is muxed ahead of the first at the start.
            frame_on(0x101, 0, 90_900),
            frame_on(0x100, 188, 90_000),
            frame_on(0x101, 376, 93_903),
            // It pauses for more than the longest step.
            frame_on(0x100, 564, 170_000),
            frame_on(0x100, 752, 250_000),
            frame_on(0x101, 940, 250_900),
            // The source loops, and the first video jumps back before the second.
            frame_on(0x100, 1128, 90_000),
            frame_on(0x101, 1316, 253_903),
            frame_on(0x101, 1504, 90_900),
        ] {
            index.push(&e);
        }
        let elapsed = |pid: u16| {
            index
                .frames_for_pid(Some(Pid::new(pid)))
                .map(|f| f.elapsed)
                .collect::<Vec<_>>()
        };
        assert_eq!(elapsed(0x100), [0, 80_000, 160_000, 163_003]);
        assert_eq!(elapsed(0x101), [900, 3_903, 160_900, 163_903, 163_903]);

        let nearest = |pid, at| {
            index
                .nearest_keyframe_elapsed_for_pid(pid, at)
                .map(|f| f.offset)
        };
        assert_eq!(nearest(None, 150_000), Some(752));
        assert_eq!(nearest(Some(Pid::new(0x101)), 150_000), Some(940));
        assert_eq!(nearest(Some(Pid::new(0x1AA)), 150_000), Some(752));
    }

    #[test]
    fn a_video_that_left_the_pmt_is_kept_until_its_frames_are_dropped() {
        let mut index = StreamIndex::new();
        for e in [
            pmt(&[0x100, 0x101]),
            frame_on(0x101, 0, 90_000),
            pmt(&[0x100]),
            frame_on(0x100, 188, 90_000),
        ] {
            index.push(&e);
        }
        assert_eq!(offsets(&index, Some(0x101)), [0]);
        index.drop_before(100);
        index.push(&pmt(&[0x100]));
        assert_eq!(offsets(&index, Some(0x101)), [188], "falls back");
    }
}
