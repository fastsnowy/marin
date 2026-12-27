//! The two pieces of state the UI thread reads: the audio clock and the queue of frames waiting
//! for their presentation time, plus the timeline both are measured on.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use marin_core::Pts90k;

/// A point on the playback timeline. `epoch` counts the PTS jumps back the stream has made
/// before this point (a looping source, a splice), so PTS compare only within one epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub epoch: u32,
    pub pts: Pts90k,
}

impl Stamp {
    /// How far `self` is behind `clock` in 90 kHz ticks:
    /// - `None` if `self` is in a later epoch than `clock` (ahead).
    /// - `Some(i64::MAX)` if `self` is in an earlier epoch than `clock`.
    /// - `Some(clock.pts.since(self.pts))` in the same epoch (positive means behind `clock`).
    pub fn lag_behind(self, clock: Stamp) -> Option<i64> {
        match self.epoch.cmp(&clock.epoch) {
            std::cmp::Ordering::Less => Some(i64::MAX),
            std::cmp::Ordering::Equal => Some(clock.pts.since(self.pts)),
            std::cmp::Ordering::Greater => None,
        }
    }
}

/// A jump back further than this between two timestamps of one stream starts a new epoch.
/// Decode timestamps never go back, so anything beyond jitter is a discontinuity. Jumps forward
/// need no epoch: the clock passes over the gap and the frames before it come due.
const MAX_STEP_BACK_TICKS: i64 = 45_000;

/// Watches one stream's packet timestamps for jumps back.
#[derive(Default)]
pub(crate) struct Continuity {
    last: Option<Pts90k>,
}

impl Continuity {
    /// Records `ts` and says whether the stream jumped back to reach it.
    pub fn jumped_back(&mut self, ts: Pts90k) -> bool {
        let jumped = self.last.is_some_and(|last| ts.since(last) < -MAX_STEP_BACK_TICKS);
        self.last = Some(ts);
        jumped
    }

    pub fn last(&self) -> Option<Pts90k> {
        self.last
    }
}

/// Where audio playback stood at the last device callback that played queued samples.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Anchor {
    /// The first sample written in that callback.
    pub start: Stamp,
    /// When that sample reaches the speaker (callback time plus output latency).
    pub at: Instant,
    /// PTS just past the last sample written. The clock never runs beyond it, so it stops
    /// during pause and underrun instead of running ahead of the sound.
    pub end: Pts90k,
}

impl Anchor {
    fn at(&self, now: Instant) -> Stamp {
        let elapsed = if now >= self.at {
            secs_to_ticks((now - self.at).as_secs_f64())
        } else {
            -secs_to_ticks((self.at - now).as_secs_f64())
        };
        let pts = self.start.pts.add_ticks(elapsed);
        let pts = if pts.since(self.end) > 0 { self.end } else { pts };
        Stamp { epoch: self.start.epoch, pts }
    }
}

/// Audio playback position, written by the audio callback and read by the UI.
#[derive(Default)]
pub(crate) struct Clock {
    state: Mutex<ClockState>,
}

#[derive(Default)]
struct ClockState {
    anchor: Option<Anchor>,
    paused: bool,
    /// The reading at the last pause. After the pause it holds until playback passes it: the
    /// device needs its output latency before the first resumed sample is heard, and the anchor
    /// extrapolates to earlier points until then.
    held: Option<Stamp>,
    /// `anchor` is from before the last pause, so it says nothing about the time since.
    stale: bool,
}

impl Clock {
    pub fn set(&self, anchor: Anchor) {
        let mut s = self.state.lock().unwrap();
        s.anchor = Some(anchor);
        if s.paused {
            // A callback that was already running when the pause came.
            s.held.get_or_insert(anchor.start);
        } else {
            s.stale = false;
        }
    }

    /// Stops the clock at its reading at `now`, or lets it run on from there with the next anchor.
    pub fn set_paused(&self, paused: bool, now: Instant) {
        let mut s = self.state.lock().unwrap();
        if paused && !s.paused {
            s.held = s.at(now);
            s.stale = true;
        }
        s.paused = paused;
    }

    /// The point being heard at `now`, or `None` before the first sample played.
    pub fn at(&self, now: Instant) -> Option<Stamp> {
        self.state.lock().unwrap().at(now)
    }
}

impl ClockState {
    fn at(&mut self, now: Instant) -> Option<Stamp> {
        if (self.paused || self.stale) && self.held.is_some() {
            return self.held;
        }
        let at = self.anchor?.at(now);
        if let Some(held) = self.held {
            if at.epoch == held.epoch && at.pts.since(held.pts) < 0 {
                return Some(held);
            }
            self.held = None;
        }
        Some(at)
    }
}

/// Neighbouring video timestamps further apart than this (1 s) are a gap to skip, not to wait out.
const MAX_GAP_TICKS: i64 = Pts90k::HZ as i64;
/// How long the last picture before a gap or the end stays up: one coded frame at 29.97 fps.
const LAST_PICTURE_TICKS: i64 = 3003;

/// The stretches of video read so far, which drive [`Clock`] at real time in a stream without
/// audio. Like the queue of audio samples, they bound the clock: it waits at the end of what has
/// been read instead of running ahead of a stalled input.
#[derive(Default)]
pub(crate) struct VideoTimeline {
    state: Mutex<Timeline>,
}

#[derive(Default)]
struct Timeline {
    spans: VecDeque<Span>,
    /// The first frame shown, where the clock starts.
    start: Option<Stamp>,
}

/// Video without a jump in its timestamps.
struct Span {
    start: Stamp,
    end: Pts90k,
}

impl VideoTimeline {
    /// Records a packet's PTS, in stream order.
    pub fn extend(&self, at: Stamp) {
        let mut s = self.state.lock().unwrap();
        let end = at.pts.add_ticks(LAST_PICTURE_TICKS);
        match s.spans.back_mut() {
            Some(span) if span.start.epoch == at.epoch && at.pts.since(span.end) <= MAX_GAP_TICKS => {
                if end.since(span.end) > 0 {
                    span.end = end;
                }
            }
            _ => s.spans.push_back(Span { start: at, end }),
        }
    }

    /// Starts the clock at `at`, the first frame shown, from the next [`tick`](Self::tick).
    pub fn start(&self, at: Stamp) {
        self.state.lock().unwrap().start = Some(at);
    }

    /// Milliseconds of video read past the clock.
    pub fn ahead_ms(&self, clock: Option<Stamp>) -> u32 {
        let s = self.state.lock().unwrap();
        let ticks: i64 = s
            .spans
            .iter()
            .map(|span| {
                let from = match clock {
                    Some(c) if c.epoch == span.start.epoch && c.pts.since(span.start.pts) > 0 => c.pts,
                    _ => span.start.pts,
                };
                span.end.since(from).max(0)
            })
            .sum();
        (ticks / (Pts90k::HZ as i64 / 1000)) as u32
    }

    /// Carries `clock` on at `now`, over the gap to the next stretch once it has reached the end
    /// of one. Returns where it stands, or `None` before the first frame was shown.
    pub fn tick(&self, now: Instant, clock: &Clock) -> Option<Stamp> {
        let mut s = self.state.lock().unwrap();
        let mut at = clock.at(now).or(s.start)?;
        while let [span, next, ..] = s.spans.make_contiguous() {
            let passed = at.epoch > span.start.epoch || (at.epoch == span.start.epoch && at.pts.since(span.end) >= 0);
            if !passed {
                break;
            }
            if at.epoch < next.start.epoch || (at.epoch == next.start.epoch && at.pts.since(next.start.pts) < 0) {
                at = next.start;
            }
            s.spans.pop_front();
        }
        let end = s.spans.front().filter(|span| span.start.epoch == at.epoch && span.end.since(at.pts) > 0).map_or(at.pts, |span| span.end);
        clock.set(Anchor { start: at, at: now, end });
        Some(at)
    }
}

fn secs_to_ticks(secs: f64) -> i64 {
    (secs * Pts90k::HZ as f64).round() as i64
}

/// How far past due the next frame must be before the current one is dropped (4 ms).
const DROP_SLACK_TICKS: i64 = 360;

/// A frame whose PTS has come due.
pub struct Due<T> {
    pub pts: Pts90k,
    /// The clock reading the frame was picked against; `pts.since(clock)` is the A/V offset.
    /// `None` for the first frame, which is shown before the clock starts.
    pub clock: Option<Pts90k>,
    /// PTS jumps back the stream made before this frame. The A/V offset is measured within one.
    pub epoch: u32,
    pub frame: T,
    /// Older frames skipped because a later one was already past due, or because the clock had
    /// moved on to a later epoch.
    pub dropped: u32,
}

struct Frames<T> {
    queue: VecDeque<(Stamp, T)>,
    /// Frames dropped as late while nothing was due yet, reported with the next due frame.
    late: u32,
}

/// Result of pushing a decoded frame into [`FrameQueue`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PushStatus {
    Pushed,
    /// The producer blocked on a full queue (e.g. minimized/occluded window) and the audio clock
    /// moved far ahead before space opened up, so the stale frame was dropped instead of queued.
    DroppedStale,
    Stopped,
}

/// Bounded queue of presentation-ordered frames. The decoder blocks while it is full.
pub(crate) struct FrameQueue<T> {
    frames: Mutex<Frames<T>>,
    space: Condvar,
    cap: usize,
}

impl<T> FrameQueue<T> {
    pub fn new(cap: usize) -> Self {
        Self { frames: Mutex::new(Frames { queue: VecDeque::with_capacity(cap), late: 0 }), space: Condvar::new(), cap }
    }

    /// Blocks while the queue is full. Returns `false` if `stop` was set while waiting.
    #[cfg(test)]
    pub fn push(&self, at: Stamp, frame: T, stop: &AtomicBool) -> bool {
        let mut f = self.frames.lock().unwrap();
        while f.queue.len() >= self.cap {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            f = self.space.wait(f).unwrap();
        }
        f.queue.push_back((at, frame));
        true
    }

    /// Blocks while the queue is full. If the call waited for space and the audio clock advanced
    /// at least `stale_lag_ticks` past `at` meanwhile, drops `frame` instead of queuing a stale
    /// picture and returns [`PushStatus::DroppedStale`].
    pub fn push_checked(&self, at: Stamp, frame: T, stop: &AtomicBool, clock: &Clock, stale_lag_ticks: i64) -> PushStatus {
        let mut f = self.frames.lock().unwrap();
        let mut waited = false;
        while f.queue.len() >= self.cap {
            if stop.load(Ordering::Acquire) {
                return PushStatus::Stopped;
            }
            waited = true;
            f = self.space.wait(f).unwrap();
        }
        if waited
            && let Some(now_clock) = clock.at(Instant::now())
            && at.lag_behind(now_clock).is_some_and(|lag| lag >= stale_lag_ticks)
        {
            f.late += 1;
            return PushStatus::DroppedStale;
        }
        f.queue.push_back((at, frame));
        PushStatus::Pushed
    }

    /// Removes and returns the oldest frame due at `clock`, dropping it in favour of the next one
    /// only when that one is already `DROP_SLACK_TICKS` past due. Without the slack, clock and
    /// render-tick jitter drops a frame whenever a PTS lands next to a display refresh. Frames of
    /// an epoch the clock has left are dropped; frames of a later epoch wait for the clock.
    pub fn take_due(&self, clock: Stamp) -> Option<Due<T>> {
        let mut guard = self.frames.lock().unwrap();
        let f = &mut *guard;
        let before = f.queue.len();
        while f.queue.front().is_some_and(|(at, _)| at.epoch < clock.epoch) {
            f.queue.pop_front();
            f.late += 1;
        }
        let due = |at: &Stamp, ticks: i64| at.epoch == clock.epoch && clock.pts.since(at.pts) >= ticks;
        let result = if f.queue.front().is_some_and(|(at, _)| due(at, 0)) {
            let mut dropped = std::mem::take(&mut f.late);
            while f.queue.get(1).is_some_and(|(next, _)| due(next, DROP_SLACK_TICKS)) {
                f.queue.pop_front();
                dropped += 1;
            }
            let (at, frame) = f.queue.pop_front().expect("front checked above");
            Some(Due { pts: at.pts, clock: Some(clock.pts), epoch: at.epoch, frame, dropped })
        } else {
            None
        };
        let freed = f.queue.len() < before;
        drop(guard);
        if freed {
            self.space.notify_one();
        }
        result
    }

    /// Removes and returns the oldest frame whether or not it is due.
    pub fn take_first(&self) -> Option<(Stamp, T)> {
        let first = self.frames.lock().unwrap().queue.pop_front();
        if first.is_some() {
            self.space.notify_one();
        }
        first
    }

    pub fn len(&self) -> usize {
        self.frames.lock().unwrap().queue.len()
    }

    pub fn wake(&self) {
        let _f = self.frames.lock().unwrap();
        self.space.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(epoch: u32, pts: u64) -> Stamp {
        Stamp { epoch, pts: Pts90k::new(pts) }
    }

    #[test]
    fn clock_extrapolates_and_stops_at_the_last_written_sample() {
        let clock = Clock::default();
        let t0 = Instant::now();
        assert_eq!(clock.at(t0), None);
        clock.set(Anchor { start: at(2, 90_000), at: t0, end: Pts90k::new(90_000 + 900) });
        assert_eq!(clock.at(t0 + Duration::from_millis(5)), Some(at(2, 90_450)));
        assert_eq!(clock.at(t0 - Duration::from_millis(5)), Some(at(2, 89_550)));
        assert_eq!(clock.at(t0 + Duration::from_secs(3)), Some(at(2, 90_900)));
    }

    #[test]
    fn take_due_drops_frames_only_when_a_later_one_is_past_due_by_the_slack() {
        let q = FrameQueue::new(8);
        let stop = AtomicBool::new(false);
        for (i, pts) in [1000u64, 2500, 4000, 5500].into_iter().enumerate() {
            assert!(q.push(at(0, pts), i, &stop));
        }
        assert!(q.take_due(at(0, 999)).is_none());
        // 4000 has only just come due, so 2500 is shown late rather than dropped.
        let due = q.take_due(at(0, 4000)).unwrap();
        assert_eq!((due.pts.ticks(), due.frame, due.dropped), (2500, 1, 1));
        let due = q.take_due(at(0, 5500 + 360)).unwrap();
        assert_eq!((due.pts.ticks(), due.frame, due.dropped), (5500, 3, 1));
        assert_eq!(q.len(), 0);
    }

    /// The fake Mirakurun loops a 10 s file: PTS run up to ~11.4 s, then start again at 1.4 s.
    #[test]
    fn frames_after_a_jump_back_wait_for_the_clock_to_cross_it() {
        let q = FrameQueue::new(8);
        let stop = AtomicBool::new(false);
        let (end, start) = (1_026_000u64, 126_000u64);
        assert!(q.push(at(0, end - 3003), 'a', &stop));
        assert!(q.push(at(0, end), 'b', &stop));
        assert!(q.push(at(1, start), 'c', &stop));
        assert!(q.push(at(1, start + 1502), 'd', &stop));

        // Before the jump the new epoch's small PTS are not due, though they compare lower.
        let due = q.take_due(at(0, end - 3003)).unwrap();
        assert_eq!((due.frame, due.dropped), ('a', 0));
        assert!(q.take_due(at(0, end - 1000)).is_none());
        // The clock crosses before 'b' was shown: 'b' is late for good, 'c' is due.
        let due = q.take_due(at(1, start + 100)).unwrap();
        assert_eq!((due.frame, due.epoch, due.dropped), ('c', 1, 1));
        assert!(q.take_due(at(1, start + 200)).is_none());
    }

    #[test]
    fn the_first_frame_can_be_taken_before_it_is_due_and_the_rest_wait_for_the_clock() {
        let q = FrameQueue::new(8);
        let stop = AtomicBool::new(false);
        assert!(q.take_first().is_none());
        assert!(q.push(at(0, 90_000), 'a', &stop));
        assert!(q.push(at(0, 91_502), 'b', &stop));
        assert_eq!(q.take_first(), Some((at(0, 90_000), 'a')));
        assert!(q.take_due(at(0, 60_000)).is_none());
        assert_eq!(q.take_due(at(0, 91_502)).unwrap().frame, 'b');
    }

    #[test]
    fn late_frames_dropped_while_nothing_is_due_are_reported_with_the_next_frame() {
        let q = FrameQueue::new(8);
        let stop = AtomicBool::new(false);
        assert!(q.push(at(0, 500_000), 'x', &stop));
        assert!(q.push(at(1, 200_000), 'y', &stop));
        assert!(q.take_due(at(1, 100_000)).is_none());
        let due = q.take_due(at(1, 200_000)).unwrap();
        assert_eq!((due.frame, due.dropped), ('y', 1));
    }

    #[test]
    fn continuity_flags_only_jumps_back() {
        let mut c = Continuity::default();
        assert!(!c.jumped_back(Pts90k::new(1_000_000)));
        assert!(!c.jumped_back(Pts90k::new(1_003_003)));
        // Reordering jitter and forward gaps are not discontinuities.
        assert!(!c.jumped_back(Pts90k::new(1_000_000)));
        assert!(!c.jumped_back(Pts90k::new(9_000_000)));
        assert!(c.jumped_back(Pts90k::new(126_000)));
        // Across the 33-bit wrap the PTS is continuous.
        let mut c = Continuity::default();
        assert!(!c.jumped_back(Pts90k::new(Pts90k::MASK - 1000)));
        assert!(!c.jumped_back(Pts90k::new(2003)));
    }

    #[test]
    fn stamp_lag_behind_orders_same_earlier_and_later_epochs() {
        let clock = at(1, 90_000);
        assert_eq!(at(1, 45_000).lag_behind(clock), Some(45_000));
        assert_eq!(at(1, 100_000).lag_behind(clock), Some(-10_000));
        assert_eq!(at(0, 999_000).lag_behind(clock), Some(i64::MAX));
        assert_eq!(at(2, 0).lag_behind(clock), None);
    }

    #[test]
    fn push_checked_drops_stale_frame_only_after_blocking_on_full_queue() {
        use std::sync::Arc;

        let q = Arc::new(FrameQueue::new(1));
        let stop = Arc::new(AtomicBool::new(false));
        let clock = Arc::new(Clock::default());
        let now = Instant::now();
        clock.set(Anchor { start: at(0, 180_000), at: now, end: Pts90k::new(270_000) });

        // Without blocking (queue has space), a late frame is still pushed so a slow CPU is never starved.
        assert_eq!(q.push_checked(at(0, 10_000), 'a', &stop, &clock, 45_000), PushStatus::Pushed);

        // With the queue full, the producer blocks until the consumer drains it; once awakened,
        // a frame far behind the clock is dropped instead of queued.
        let (q2, stop2, clock2) = (q.clone(), stop.clone(), clock.clone());
        let handle = std::thread::spawn(move || q2.push_checked(at(0, 11_500), 'b', &stop2, &clock2, 45_000));
        std::thread::sleep(Duration::from_millis(20));
        let due = q.take_due(at(0, 180_000)).expect("first frame due");
        assert_eq!(due.frame, 'a');
        assert_eq!(handle.join().unwrap(), PushStatus::DroppedStale);
        assert_eq!(q.len(), 0);
    }

    const MS: u64 = 90;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// What the hardware callback writes at `now`: `len` ms of samples from `pts` heard after
    /// `latency` ms.
    fn callback(clock: &Clock, now: Instant, latency: u64, start: Stamp, len: u64) {
        clock.set(Anchor { start, at: now + ms(latency), end: start.pts.add_ticks((len * MS) as i64) });
    }

    #[test]
    fn pausing_freezes_the_clock_at_its_reading() {
        let clock = Clock::default();
        let t0 = Instant::now();
        callback(&clock, t0, 0, at(0, 90_000), 100);
        clock.set_paused(true, t0 + ms(20));
        let frozen = Some(at(0, 90_000 + 20 * MS));
        assert_eq!(clock.at(t0 + ms(20)), frozen);
        assert_eq!(clock.at(t0 + ms(90)), frozen);
        // Pausing again, or a callback that raced with the pause, changes nothing.
        clock.set_paused(true, t0 + ms(95));
        callback(&clock, t0 + ms(95), 0, at(0, 90_000 + 100 * MS), 100);
        assert_eq!(clock.at(t0 + ms(5_000)), frozen);
    }

    #[test]
    fn the_clock_never_goes_back_when_playback_resumes_behind_the_output_latency() {
        let clock = Clock::default();
        let t0 = Instant::now();
        callback(&clock, t0, 0, at(0, 90_000), 100);
        clock.set_paused(true, t0 + ms(30));
        let frozen = at(0, 90_000 + 30 * MS);

        let resume = t0 + ms(1_000);
        clock.set_paused(false, resume);
        // Before the first resumed callback the old anchor would read its end, 70 ms ahead.
        assert_eq!(clock.at(resume + ms(5)), Some(frozen));

        // 10 ms callbacks that are heard 80 ms later carry on from the old end.
        let end = 90_000 + 100 * MS;
        let mut last = frozen;
        for step in 0..200u64 {
            let now = resume + ms(10 + step);
            if step % 10 == 0 {
                callback(&clock, now, 80, at(0, end + step * MS), 10);
            }
            let read = clock.at(now).unwrap();
            assert!(read.pts.since(last.pts) >= 0, "went back at {step} ms: {last:?} to {read:?}");
            // Never ahead of the sound: `end` is heard 80 ms after the first callback.
            let heard = end as i64 + (step as i64 - 80) * MS as i64;
            assert!(read.pts.ticks() as i64 <= heard.max(frozen.pts.ticks() as i64));
            last = read;
        }
        assert_eq!(last.pts.ticks(), end + (199 - 80) * MS, "running with the sound again");
    }

    #[test]
    fn pausing_again_before_playback_resumed_keeps_the_reading() {
        let clock = Clock::default();
        let t0 = Instant::now();
        callback(&clock, t0, 0, at(0, 90_000), 100);
        clock.set_paused(true, t0 + ms(10));
        clock.set_paused(false, t0 + ms(500));
        clock.set_paused(true, t0 + ms(505));
        clock.set_paused(false, t0 + ms(900));
        assert_eq!(clock.at(t0 + ms(901)), Some(at(0, 90_000 + 10 * MS)));
    }

    #[test]
    fn a_new_epoch_after_a_pause_is_not_held_back() {
        let clock = Clock::default();
        let t0 = Instant::now();
        callback(&clock, t0, 0, at(0, 900_000), 100);
        clock.set_paused(true, t0 + ms(10));
        clock.set_paused(false, t0 + ms(500));
        callback(&clock, t0 + ms(510), 0, at(1, 90_000), 100);
        assert_eq!(clock.at(t0 + ms(510)), Some(at(1, 90_000)));
    }

    #[test]
    fn a_pause_before_the_first_sample_leaves_the_clock_unstarted() {
        let clock = Clock::default();
        let t0 = Instant::now();
        clock.set_paused(true, t0);
        assert_eq!(clock.at(t0), None);
        clock.set_paused(false, t0 + ms(10));
        assert_eq!(clock.at(t0 + ms(10)), None);
        callback(&clock, t0 + ms(20), 0, at(0, 90_000), 100);
        assert_eq!(clock.at(t0 + ms(30)), Some(at(0, 90_000 + 10 * MS)));
    }

    #[test]
    fn video_alone_runs_the_clock_from_the_first_shown_frame_to_what_was_read() {
        let (clock, video) = (Clock::default(), VideoTimeline::default());
        let t0 = Instant::now();
        // Decode order: the B picture's PTS is below the P picture's.
        for pts in [90_000, 99_009, 93_003, 96_006] {
            video.extend(at(0, pts));
        }
        assert_eq!(video.tick(t0, &clock), None, "nothing shown yet");
        assert_eq!(video.ahead_ms(clock.at(t0)), 133);
        video.start(at(0, 90_000));
        assert_eq!(video.tick(t0, &clock), Some(at(0, 90_000)));
        assert_eq!(clock.at(t0 + ms(50)), Some(at(0, 90_000 + 50 * MS)));
        assert_eq!(video.ahead_ms(clock.at(t0 + ms(50))), 83);

        // The input stalls: the clock waits where the video ends, and goes on from there.
        assert_eq!(video.tick(t0 + ms(900), &clock), Some(at(0, 102_012)));
        video.extend(at(0, 105_015));
        assert_eq!(video.tick(t0 + ms(1_000), &clock), Some(at(0, 102_012)));
        assert_eq!(clock.at(t0 + ms(1_020)), Some(at(0, 102_012 + 20 * MS)));

        // A pause holds it, however long.
        clock.set_paused(true, t0 + ms(1_020));
        clock.set_paused(false, t0 + ms(9_000));
        assert_eq!(video.tick(t0 + ms(9_000), &clock), Some(at(0, 102_012 + 20 * MS)));
        assert_eq!(clock.at(t0 + ms(9_010)), Some(at(0, 102_012 + 30 * MS)));
    }

    #[test]
    fn video_alone_crosses_jumps_back_and_forward_without_waiting_them_out() {
        let (clock, video) = (Clock::default(), VideoTimeline::default());
        let t0 = Instant::now();
        // A loop to the start, then a splice an hour ahead.
        for (epoch, pts) in [(0, 900_000), (1, 90_000), (1, 90_000 + 3600 * 90_000)] {
            video.extend(at(epoch, pts));
        }
        video.start(at(0, 900_000));
        assert_eq!(video.tick(t0, &clock), Some(at(0, 900_000)));
        assert_eq!(video.tick(t0 + ms(40), &clock), Some(at(1, 90_000)));
        assert_eq!(video.tick(t0 + ms(80), &clock), Some(at(1, 90_000 + 3600 * 90_000)));
    }
}
