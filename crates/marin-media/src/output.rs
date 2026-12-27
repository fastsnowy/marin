//! Audio output through cpal, with a silent wall-clock fallback when no output device is
//! available and automatic stream recovery when a device disconnects mid-playback.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use marin_core::Pts90k;

use crate::startup::{Mark, Startup};
use crate::sync::{Anchor, Clock, Stamp};
use crate::{Error, Shared};

/// Audio needed before playback starts, so the first callbacks do not underrun.
const PREROLL_MS: u32 = 100;

/// Format used when no audio output device is present at startup.
pub(crate) const FALLBACK_FORMAT: AudioFormat = AudioFormat { rate: 48_000, channels: 2 };

/// Wall-clock quantum for consuming queued audio while no hardware output stream is active.
const SILENT_TICK: Duration = Duration::from_millis(10);
/// Cap wall-clock catch-up per silent tick (e.g. after system sleep) so queued audio is not
/// flushed all at once.
const SILENT_MAX_CATCHUP: Duration = Duration::from_millis(200);
/// How often the audio supervisor checks an active stream when no error callback has fired.
const HEALTH_CHECK_INTERVAL: Duration = Duration::from_millis(200);
/// If a running cpal stream delivers no data callback for this long, treat it as lost even if
/// the backend did not fire the error callback.
const CALLBACK_STALL_TIMEOUT: Duration = Duration::from_millis(1500);
/// Backoff delays between attempts to reopen the default audio output device.
const RECONNECT_BACKOFFS: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AudioFormat {
    pub rate: u32,
    pub channels: usize,
}

/// Decoded samples, already resampled to the active output rate and channel count (interleaved f32).
pub(crate) struct AudioQueue {
    inner: Mutex<QueueInner>,
    queued_frames: AtomicUsize,
    rate: AtomicU32,
}

struct QueueInner {
    chunks: VecDeque<Chunk>,
    format: AudioFormat,
}

struct Chunk {
    start: Stamp,
    samples: Vec<f32>,
    read: usize,
}

fn frames_to_ticks(frames: usize, rate: u32) -> i64 {
    frames as i64 * Pts90k::HZ as i64 / rate.max(1) as i64
}

impl AudioQueue {
    pub fn new(format: AudioFormat) -> Self {
        Self {
            inner: Mutex::new(QueueInner { chunks: VecDeque::new(), format }),
            queued_frames: AtomicUsize::new(0),
            rate: AtomicU32::new(format.rate.max(1)),
        }
    }

    pub fn format(&self) -> AudioFormat {
        self.inner.lock().unwrap().format
    }

    /// Switches the target format for queued samples. Drops any buffered chunks encoded for the
    /// old format so mismatched sample rates or channel layouts never play.
    pub fn reconfigure(&self, format: AudioFormat) {
        let mut inner = self.inner.lock().unwrap();
        if inner.format == format {
            return;
        }
        inner.chunks.clear();
        inner.format = format;
        self.rate.store(format.rate.max(1), Ordering::Release);
        self.queued_frames.store(0, Ordering::Release);
    }

    pub fn push(&self, start: Stamp, format: AudioFormat, samples: Vec<f32>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.format != format || format.channels == 0 {
            return;
        }
        let frames = samples.len() / format.channels;
        inner.chunks.push_back(Chunk { start, samples, read: 0 });
        self.queued_frames.fetch_add(frames, Ordering::Release);
    }

    pub fn queued_ms(&self) -> u32 {
        let rate = self.rate.load(Ordering::Acquire).max(1) as u64;
        (self.queued_frames.load(Ordering::Acquire) as u64 * 1000 / rate) as u32
    }

    /// Copies queued samples into `out`, zero-filling what the queue cannot cover. Returns the
    /// timeline point of the first copied sample and the number of frames copied, or `None` if it
    /// copied none (or if the queue has moved to another format).
    fn fill(&self, format: AudioFormat, out: &mut [f32]) -> Option<(Stamp, usize)> {
        let mut inner = self.inner.lock().unwrap();
        if inner.format != format || format.channels == 0 {
            drop(inner);
            out.fill(0.0);
            return None;
        }
        let channels = inner.format.channels;
        let rate = inner.format.rate;
        let mut first = None;
        let mut written = 0;
        while written < out.len() {
            let Some(chunk) = inner.chunks.front_mut() else { break };
            first.get_or_insert_with(|| Stamp {
                pts: chunk.start.pts.add_ticks(frames_to_ticks(chunk.read / channels, rate)),
                ..chunk.start
            });
            let n = (out.len() - written).min(chunk.samples.len() - chunk.read);
            out[written..written + n].copy_from_slice(&chunk.samples[chunk.read..chunk.read + n]);
            chunk.read += n;
            written += n;
            if chunk.read == chunk.samples.len() {
                inner.chunks.pop_front();
            }
        }
        let frames = written / channels;
        self.queued_frames.fetch_sub(frames, Ordering::Release);
        drop(inner);
        out[written..].fill(0.0);
        first.map(|start| (start, frames))
    }

    /// Drops up to `max_frames` queued frames without copying sample data, for the silent
    /// wall-clock fallback. Returns the timeline point of the first dropped frame, the frames
    /// dropped, and the sample rate they belonged to.
    fn consume_frames(&self, max_frames: usize) -> Option<(Stamp, usize, u32)> {
        if max_frames == 0 {
            return None;
        }
        let mut inner = self.inner.lock().unwrap();
        let channels = inner.format.channels.max(1);
        let rate = inner.format.rate.max(1);
        let max_samples = max_frames.saturating_mul(channels);
        let mut first = None;
        let mut consumed = 0;
        while consumed < max_samples {
            let Some(chunk) = inner.chunks.front_mut() else { break };
            first.get_or_insert_with(|| Stamp {
                pts: chunk.start.pts.add_ticks(frames_to_ticks(chunk.read / channels, rate)),
                ..chunk.start
            });
            let n = (max_samples - consumed).min(chunk.samples.len() - chunk.read);
            chunk.read += n;
            consumed += n;
            if chunk.read == chunk.samples.len() {
                inner.chunks.pop_front();
            }
        }
        let frames = consumed / channels;
        self.queued_frames.fetch_sub(frames, Ordering::Release);
        drop(inner);
        first.map(|start| (start, frames, rate))
    }
}

/// Shared lock-free health state for one `cpal::Stream` instance.
#[derive(Clone)]
struct StreamHealth {
    lost: Arc<AtomicBool>,
    opened_at: Instant,
    last_callback_ms: Arc<AtomicU64>,
}

impl StreamHealth {
    fn new(opened_at: Instant) -> Self {
        Self {
            lost: Arc::new(AtomicBool::new(false)),
            opened_at,
            last_callback_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    fn mark_lost(&self) {
        self.lost.store(true, Ordering::Release);
    }

    fn record_callback(&self, now: Instant) {
        let elapsed_ms = now.saturating_duration_since(self.opened_at).as_millis() as u64;
        self.last_callback_ms.store(elapsed_ms, Ordering::Relaxed);
    }

    fn is_lost(&self, now: Instant) -> bool {
        if self.lost.load(Ordering::Acquire) {
            return true;
        }
        let elapsed_ms = now.saturating_duration_since(self.opened_at).as_millis() as u64;
        let last_ms = self.last_callback_ms.load(Ordering::Relaxed);
        elapsed_ms.saturating_sub(last_ms) >= CALLBACK_STALL_TIMEOUT.as_millis() as u64
    }
}

struct ActiveStream {
    _stream: cpal::Stream,
    health: StreamHealth,
}

/// Drives [`Clock`] by consuming queued audio against wall-clock time when no hardware audio
/// output stream is active.
struct SilentClock {
    next_tick: Option<Instant>,
    /// Remainder in 1/1000-frame units (`0..1000`), keeping non-10ms-divisible sample rates exact.
    rem_milliframes: u64,
}

impl SilentClock {
    fn new() -> Self {
        Self { next_tick: None, rem_milliframes: 0 }
    }

    fn reset(&mut self) {
        self.next_tick = None;
        self.rem_milliframes = 0;
    }

    /// Consumes queued audio for every elapsed [`SILENT_TICK`] up to `now` while `active`
    /// (`primed && !paused`), returning how long until the next tick is due.
    fn tick(&mut self, now: Instant, active: bool, audio: &AudioQueue, clock: &Clock, startup: &Startup) -> Duration {
        if !active {
            self.reset();
            return SILENT_TICK;
        }

        let mut tick_at = match self.next_tick {
            Some(next) if now < next => return next - now,
            Some(next) => {
                if now.saturating_duration_since(next) > SILENT_MAX_CATCHUP {
                    self.rem_milliframes = 0;
                    now
                } else {
                    next
                }
            }
            None => now,
        };

        let tick_ms = SILENT_TICK.as_millis() as u64;
        while tick_at <= now {
            let rate = audio.format().rate.max(1);
            let total = u64::from(rate) * tick_ms + self.rem_milliframes;
            let want_frames = (total / 1000) as usize;
            self.rem_milliframes = total % 1000;
            if let Some((start, frames, consumed_rate)) = audio.consume_frames(want_frames) {
                startup.mark_with(Mark::ClockStarted, format_args!("pts={}", start.pts.ticks()));
                let end = start.pts.add_ticks(frames_to_ticks(frames, consumed_rate));
                clock.set(Anchor { start, at: tick_at, end });
            }
            tick_at += SILENT_TICK;
        }
        self.next_tick = Some(tick_at);
        tick_at.saturating_duration_since(now)
    }
}

struct ReconnectSchedule {
    attempt: usize,
    next_at: Instant,
}

impl ReconnectSchedule {
    fn after_initial_failure(now: Instant) -> Self {
        let last = RECONNECT_BACKOFFS.len() - 1;
        Self { attempt: last, next_at: now + RECONNECT_BACKOFFS[last] }
    }

    fn after_disconnect(now: Instant) -> Self {
        Self { attempt: 0, next_at: now + RECONNECT_BACKOFFS[0] }
    }

    fn due(&self, now: Instant) -> bool {
        now >= self.next_at
    }

    fn record_failure(&mut self, now: Instant) {
        self.attempt = (self.attempt + 1).min(RECONNECT_BACKOFFS.len() - 1);
        self.next_at = now + RECONNECT_BACKOFFS[self.attempt];
    }

    fn time_until(&self, now: Instant) -> Duration {
        self.next_at.saturating_duration_since(now)
    }
}

fn update_primed<T>(shared: &Shared<T>) -> bool {
    if shared.audio_primed.load(Ordering::Acquire) {
        return true;
    }
    let ready = shared.viewer_ready.load(Ordering::Acquire) && shared.audio.queued_ms() >= PREROLL_MS;
    if ready {
        shared.audio_primed.store(true, Ordering::Release);
    }
    ready
}

fn open_active_stream<T: Send + 'static>(shared: &Arc<Shared<T>>, supervisor: &std::thread::Thread) -> Result<ActiveStream, Error> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| Error::Audio("no output device".into()))?;
    let config = device.default_output_config().map_err(|e| Error::Audio(e.to_string()))?.config();
    if config.sample_rate == 0 || config.channels == 0 {
        return Err(Error::Audio(format!("invalid output config: {} Hz, {} ch", config.sample_rate, config.channels)));
    }
    let format = AudioFormat { rate: config.sample_rate, channels: config.channels as usize };
    let health = StreamHealth::new(Instant::now());

    let shared_cb = shared.clone();
    let health_cb = health.clone();
    let health_err = health.clone();
    let notify_err = supervisor.clone();

    let stream = device
        .build_output_stream::<f32, _, _>(
            config,
            move |out, info| {
                health_cb.record_callback(Instant::now());
                shared_cb.startup.mark(Mark::AudioDevice);
                let ts = info.timestamp();
                let latency = ts.playback.duration_since(ts.callback);
                shared_cb.stats.latency_us.store(latency.as_micros() as u64, Ordering::Relaxed);
                if !update_primed(&shared_cb) || shared_cb.paused.load(Ordering::Acquire) {
                    out.fill(0.0);
                    return;
                }
                // Keep the previous anchor when nothing played, so the clock holds at its end.
                let gain = f32::from_bits(shared_cb.volume.load(Ordering::Relaxed));
                let filled = shared_cb.audio.fill(format, out);
                if gain < 1.0 {
                    out.iter_mut().for_each(|s| *s *= gain);
                }
                if let Some((start, frames)) = filled {
                    shared_cb.startup.mark_with(Mark::ClockStarted, format_args!("pts={}", start.pts.ticks()));
                    let end = start.pts.add_ticks(frames_to_ticks(frames, format.rate));
                    shared_cb.clock.set(Anchor { start, at: Instant::now() + latency, end });
                }
            },
            move |e| {
                eprintln!("marin-media: audio output: {e}");
                health_err.mark_lost();
                notify_err.unpark();
            },
            None,
        )
        .map_err(|e| Error::Audio(e.to_string()))?;

    shared.audio.reconfigure(format);
    stream.play().map_err(|e| Error::Audio(e.to_string()))?;
    Ok(ActiveStream { _stream: stream, health })
}

/// Spawns the audio output supervisor thread. Opens the default cpal stream on that thread (or
/// falls back to the silent wall-clock sink if unavailable) before returning, so `shared.audio`
/// already reflects the active output format when the demux thread starts. Without audio in the
/// stream it runs the clock from the video instead, and opens the device once audio joins.
pub(crate) fn spawn_output<T: Send + 'static>(shared: Arc<Shared<T>>) -> Result<JoinHandle<()>, Error> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let handle = std::thread::Builder::new()
        .name("marin-audio".into())
        .spawn(move || run_audio_loop(shared, ready_tx))?;
    let _ = ready_rx.recv();
    Ok(handle)
}

fn run_audio_loop<T: Send + 'static>(shared: Arc<Shared<T>>, ready: mpsc::SyncSender<()>) {
    let thread = std::thread::current();
    if !shared.has_audio.load(Ordering::Acquire) {
        let _ = ready.send(());
        run_video_clock(&shared);
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
    }
    let mut active = match open_active_stream(&shared, &thread) {
        Ok(stream) => Some(stream),
        Err(e) => {
            eprintln!("marin-media: audio output unavailable ({e}); using silent clock");
            None
        }
    };
    let _ = ready.try_send(());

    let mut silent = SilentClock::new();
    let mut reconnect = active.is_none().then(|| ReconnectSchedule::after_initial_failure(Instant::now()));

    while !shared.stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if let Some(stream) = active.as_ref() {
            if stream.health.is_lost(now) {
                eprintln!("marin-media: audio output lost; falling back to silent clock");
                active = None;
                silent.reset();
                reconnect = Some(ReconnectSchedule::after_disconnect(now));
            } else {
                std::thread::park_timeout(HEALTH_CHECK_INTERVAL);
                continue;
            }
        }

        if let Some(sched) = reconnect.as_mut()
            && sched.due(now)
        {
            match open_active_stream(&shared, &thread) {
                Ok(stream) => {
                    eprintln!("marin-media: audio output recovered");
                    active = Some(stream);
                    silent.reset();
                    reconnect = None;
                    continue;
                }
                Err(_) => {
                    sched.record_failure(Instant::now());
                }
            }
        }

        shared.stats.latency_us.store(0, Ordering::Relaxed);
        let running = update_primed(&shared) && !shared.paused.load(Ordering::Acquire);
        let wait = silent.tick(Instant::now(), running, &shared.audio, &shared.clock, &shared.startup);
        let wait = match &reconnect {
            Some(sched) => wait.min(sched.time_until(Instant::now())),
            None => wait,
        };
        if !shared.stop.load(Ordering::Acquire) && !wait.is_zero() {
            std::thread::park_timeout(wait);
        }
    }
    drop(active);
}

/// Runs the clock from the video while the stream has no audio.
fn run_video_clock<T>(shared: &Shared<T>) {
    while !shared.stop.load(Ordering::Acquire) && !shared.has_audio.load(Ordering::Acquire) {
        if !shared.paused.load(Ordering::Acquire)
            && let Some(at) = shared.video_timeline.tick(Instant::now(), &shared.clock)
        {
            shared.startup.mark_with(Mark::ClockStarted, format_args!("pts={}", at.pts.ticks()));
        }
        std::thread::park_timeout(SILENT_TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(epoch: u32, pts: u64) -> Stamp {
        Stamp { epoch, pts: Pts90k::new(pts) }
    }

    #[test]
    fn silent_clock_advances_smoothly_and_pauses_without_jumping() {
        let t0 = Instant::now();
        let queue = AudioQueue::new(FALLBACK_FORMAT);
        let clock = Clock::default();
        let startup = Startup::new(t0);
        let mut silent = SilentClock::new();

        // 100 ms of 48 kHz stereo audio.
        let total_frames = 4_800usize;
        queue.push(stamp(0, 90_000), FALLBACK_FORMAT, vec![0.0; total_frames * FALLBACK_FORMAT.channels]);
        assert_eq!(queue.queued_ms(), 100);

        // Inactive (unprimed): does not consume samples or start the clock.
        silent.tick(t0, false, &queue, &clock, &startup);
        assert_eq!(clock.at(t0), None);
        assert_eq!(queue.queued_ms(), 100);

        // Active: consumes 10 ms at t0 and sets anchor [90_000 .. 90_900].
        silent.tick(t0, true, &queue, &clock, &startup);
        assert_eq!(clock.at(t0), Some(stamp(0, 90_000)));
        assert_eq!(clock.at(t0 + Duration::from_millis(5)), Some(stamp(0, 90_450)));
        assert_eq!(clock.at(t0 + Duration::from_millis(10)), Some(stamp(0, 90_900)));
        assert_eq!(queue.queued_ms(), 90);

        // Advance 40 ms more (4 ticks).
        for step in 1..=4u64 {
            silent.tick(t0 + Duration::from_millis(step * 10), true, &queue, &clock, &startup);
        }
        assert_eq!(clock.at(t0 + Duration::from_millis(50)), Some(stamp(0, 94_500)));
        assert_eq!(queue.queued_ms(), 50);

        // Pause for 2 seconds: clock holds at 94_500 and queued audio stays at 50 ms.
        silent.tick(t0 + Duration::from_millis(60), false, &queue, &clock, &startup);
        let resume = t0 + Duration::from_secs(2);
        silent.tick(resume, false, &queue, &clock, &startup);
        assert_eq!(clock.at(resume), Some(stamp(0, 94_500)));
        assert_eq!(queue.queued_ms(), 50);

        // Resume at `resume`: advances only one 10 ms quantum from 94_500 (no 2 s jump).
        silent.tick(resume, true, &queue, &clock, &startup);
        assert_eq!(clock.at(resume), Some(stamp(0, 94_500)));
        assert_eq!(clock.at(resume + Duration::from_millis(10)), Some(stamp(0, 95_400)));
        assert_eq!(queue.queued_ms(), 40);
    }

    #[test]
    fn silent_clock_preserves_fractional_rates_and_crosses_epochs() {
        let t0 = Instant::now();
        let format = AudioFormat { rate: 22_050, channels: 2 };
        let queue = AudioQueue::new(format);
        let clock = Clock::default();
        let startup = Startup::new(t0);
        let mut silent = SilentClock::new();

        // 220.5 frames per 10 ms: two 10 ms ticks should consume 220 + 221 = 441 frames exactly.
        queue.push(stamp(0, 900_000), format, vec![0.0; 220 * format.channels]);
        queue.push(stamp(1, 90_000), format, vec![0.0; 221 * format.channels]);

        silent.tick(t0, true, &queue, &clock, &startup);
        assert_eq!(clock.at(t0).map(|s| s.epoch), Some(0));

        silent.tick(t0 + Duration::from_millis(10), true, &queue, &clock, &startup);
        assert_eq!(clock.at(t0 + Duration::from_millis(10)).map(|s| s.epoch), Some(1));
        assert_eq!(queue.queued_ms(), 0);
    }

    #[test]
    fn audio_queue_reconfigure_clears_stale_format_and_rejects_mismatched_pushes() {
        let fmt_48k = AudioFormat { rate: 48_000, channels: 2 };
        let fmt_44k = AudioFormat { rate: 44_100, channels: 2 };
        let queue = AudioQueue::new(fmt_48k);
        queue.push(stamp(0, 90_000), fmt_48k, vec![0.5; 480 * 2]);
        assert_eq!(queue.queued_ms(), 10);

        queue.reconfigure(fmt_44k);
        assert_eq!(queue.format(), fmt_44k);
        assert_eq!(queue.queued_ms(), 0);

        // Stale-format push is ignored.
        queue.push(stamp(0, 90_900), fmt_48k, vec![0.5; 480 * 2]);
        assert_eq!(queue.queued_ms(), 0);

        // New-format push succeeds and fills only for the matching format.
        queue.push(stamp(0, 91_800), fmt_44k, vec![0.25; 441 * 2]);
        assert_eq!(queue.queued_ms(), 10);

        let mut buf = vec![1.0; 882];
        assert!(queue.fill(fmt_48k, &mut buf).is_none());
        assert!(buf.iter().all(|&s| s == 0.0));
        assert_eq!(queue.queued_ms(), 10);

        let filled = queue.fill(fmt_44k, &mut buf).expect("matching format fills");
        assert_eq!(filled, (stamp(0, 91_800), 441));
        assert!(buf.iter().all(|&s| s == 0.25));
        assert_eq!(queue.queued_ms(), 0);
    }

    #[test]
    fn stream_health_detects_device_lost_flag_and_callback_stall() {
        let t0 = Instant::now();
        let health = StreamHealth::new(t0);
        assert!(!health.is_lost(t0));
        assert!(!health.is_lost(t0 + Duration::from_millis(500)));

        // Active callbacks keep the stream healthy.
        health.record_callback(t0 + Duration::from_secs(1));
        assert!(!health.is_lost(t0 + Duration::from_millis(2_000)));

        // Stall beyond CALLBACK_STALL_TIMEOUT marks the stream lost.
        assert!(health.is_lost(t0 + Duration::from_secs(1) + CALLBACK_STALL_TIMEOUT));

        // Explicit error callback flag marks lost immediately.
        let flagged = StreamHealth::new(t0);
        flagged.mark_lost();
        assert!(flagged.is_lost(t0));
    }

    #[test]
    fn reconnect_schedule_backs_off_and_caps() {
        let t0 = Instant::now();
        let mut sched = ReconnectSchedule::after_disconnect(t0);
        assert!(!sched.due(t0));
        assert!(sched.due(t0 + RECONNECT_BACKOFFS[0]));

        let t1 = t0 + RECONNECT_BACKOFFS[0];
        sched.record_failure(t1);
        assert!(!sched.due(t1 + Duration::from_millis(400)));
        assert!(sched.due(t1 + RECONNECT_BACKOFFS[1]));

        let t2 = t1 + RECONNECT_BACKOFFS[1];
        sched.record_failure(t2);
        assert!(sched.due(t2 + RECONNECT_BACKOFFS[2]));

        let t3 = t2 + RECONNECT_BACKOFFS[2];
        sched.record_failure(t3);
        assert!(sched.due(t3 + RECONNECT_BACKOFFS[3]));

        // Subsequent failures remain capped at the maximum backoff.
        let t4 = t3 + RECONNECT_BACKOFFS[3];
        sched.record_failure(t4);
        assert_eq!(sched.time_until(t4), *RECONNECT_BACKOFFS.last().unwrap());
    }
}
