use std::collections::VecDeque;

use jiff::{SignedDuration, Timestamp};
use marin_core::Pts90k;

use crate::{Pid, TsEvent};

/// One video PES start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub offset: u64,
    pub pts: Pts90k,
    pub keyframe: bool,
}

/// A TOT pinned to the system clock: at `stc`, the broadcaster's clock read `time`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeAnchor {
    pub offset: u64,
    pub stc: Pts90k,
    pub time: Timestamp,
}

/// Video frames and TOT anchors of one stream, in stream order. Fed from [`TsEvent`]s.
#[derive(Clone, Debug, Default)]
pub struct StreamIndex {
    video_pid: Option<Pid>,
    frames: VecDeque<IndexEntry>,
    anchors: VecDeque<TimeAnchor>,
}

impl StreamIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, event: &TsEvent) {
        match event {
            TsEvent::Pmt(pmt) => self.video_pid = pmt.video_pid(),
            TsEvent::Pes(pes) if Some(pes.pid) == self.video_pid => {
                if let Some(pts) = pes.pts {
                    self.frames.push_back(IndexEntry {
                        offset: pes.offset,
                        pts,
                        keyframe: pes.random_access,
                    });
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

    pub fn frames(&self) -> impl DoubleEndedIterator<Item = &IndexEntry> + ExactSizeIterator {
        self.frames.iter()
    }

    pub fn anchors(&self) -> impl DoubleEndedIterator<Item = &TimeAnchor> + ExactSizeIterator {
        self.anchors.iter()
    }

    /// The latest keyframe whose PTS is at or before `pts`: where decoding must start to show `pts`.
    pub fn keyframe_at_or_before(&self, pts: Pts90k) -> Option<IndexEntry> {
        self.frames
            .iter()
            .rev()
            .filter(|f| f.keyframe)
            .find(|f| pts.since(f.pts) >= 0)
            .copied()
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
        while self.frames.front().is_some_and(|f| f.offset < offset) {
            self.frames.pop_front();
        }
        while self.anchors.get(1).is_some_and(|a| a.offset <= offset) {
            self.anchors.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ElementaryStream, Pes, Pmt, StreamKind, Tot, VideoCodec};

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
}
