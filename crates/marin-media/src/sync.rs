//! The two pieces of state the UI thread reads: the audio clock and the queue of frames waiting
//! for their presentation time.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use marin_core::Pts90k;

/// Where audio playback stood at the last device callback that played queued samples.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Anchor {
    /// PTS of the first sample written in that callback.
    pub pts: Pts90k,
    /// When that sample reaches the speaker (callback time plus output latency).
    pub at: Instant,
    /// PTS just past the last sample written. The clock never runs beyond it, so it stops
    /// during pause and underrun instead of running ahead of the sound.
    pub end: Pts90k,
}

/// Audio playback position, written by the audio callback and read by the UI.
#[derive(Default)]
pub(crate) struct Clock {
    anchor: Mutex<Option<Anchor>>,
}

impl Clock {
    pub fn set(&self, anchor: Anchor) {
        *self.anchor.lock().unwrap() = Some(anchor);
    }

    /// The PTS being heard at `now`, or `None` before the first sample played.
    pub fn at(&self, now: Instant) -> Option<Pts90k> {
        let a = (*self.anchor.lock().unwrap())?;
        let elapsed = if now >= a.at {
            secs_to_ticks((now - a.at).as_secs_f64())
        } else {
            -secs_to_ticks((a.at - now).as_secs_f64())
        };
        let pts = a.pts.add_ticks(elapsed);
        Some(if pts.since(a.end) > 0 { a.end } else { pts })
    }
}

fn secs_to_ticks(secs: f64) -> i64 {
    (secs * Pts90k::HZ as f64).round() as i64
}

/// A frame whose PTS has come due.
pub struct Due<T> {
    pub pts: Pts90k,
    /// The clock reading the frame was picked against; `pts.since(clock)` is the A/V offset.
    pub clock: Pts90k,
    pub frame: T,
    /// Frames that also came due but were skipped because a newer one was due.
    pub dropped: u32,
}

/// Bounded queue of presentation-ordered frames. The decoder blocks while it is full.
pub(crate) struct FrameQueue<T> {
    frames: Mutex<VecDeque<(Pts90k, T)>>,
    space: Condvar,
    cap: usize,
}

impl<T> FrameQueue<T> {
    pub fn new(cap: usize) -> Self {
        Self { frames: Mutex::new(VecDeque::with_capacity(cap)), space: Condvar::new(), cap }
    }

    /// Blocks while the queue is full. Returns `false` if `stop` was set while waiting.
    pub fn push(&self, pts: Pts90k, frame: T, stop: &AtomicBool) -> bool {
        let mut q = self.frames.lock().unwrap();
        while q.len() >= self.cap {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            q = self.space.wait(q).unwrap();
        }
        q.push_back((pts, frame));
        true
    }

    /// Removes every frame due at `clock` and returns the newest; older due frames count as dropped.
    pub fn take_due(&self, clock: Pts90k) -> Option<Due<T>> {
        let mut q = self.frames.lock().unwrap();
        let mut newest = None;
        let mut taken = 0u32;
        while q.front().is_some_and(|(pts, _)| pts.since(clock) <= 0) {
            newest = q.pop_front();
            taken += 1;
        }
        drop(q);
        let (pts, frame) = newest?;
        self.space.notify_one();
        Some(Due { pts, clock, frame, dropped: taken - 1 })
    }

    pub fn len(&self) -> usize {
        self.frames.lock().unwrap().len()
    }

    pub fn wake(&self) {
        let _q = self.frames.lock().unwrap();
        self.space.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn clock_extrapolates_and_stops_at_the_last_written_sample() {
        let clock = Clock::default();
        let t0 = Instant::now();
        assert_eq!(clock.at(t0), None);
        clock.set(Anchor { pts: Pts90k::new(90_000), at: t0, end: Pts90k::new(90_000 + 900) });
        assert_eq!(clock.at(t0 + Duration::from_millis(5)), Some(Pts90k::new(90_450)));
        assert_eq!(clock.at(t0 - Duration::from_millis(5)), Some(Pts90k::new(89_550)));
        assert_eq!(clock.at(t0 + Duration::from_secs(3)), Some(Pts90k::new(90_900)));
    }

    #[test]
    fn take_due_returns_the_newest_due_frame_and_counts_the_rest_as_dropped() {
        let q = FrameQueue::new(8);
        let stop = AtomicBool::new(false);
        for (i, pts) in [1000u64, 2500, 4000, 5500].into_iter().enumerate() {
            assert!(q.push(Pts90k::new(pts), i, &stop));
        }
        assert!(q.take_due(Pts90k::new(999)).is_none());
        let due = q.take_due(Pts90k::new(4000)).unwrap();
        assert_eq!((due.pts.ticks(), due.frame, due.dropped), (4000, 2, 2));
        assert_eq!(q.len(), 1);
    }
}
