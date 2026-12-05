//! Audio output through cpal. The device callback plays queued samples and moves the clock.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use marin_core::Pts90k;

use crate::startup::Mark;
use crate::sync::{Anchor, Stamp};
use crate::{Error, Shared};

/// Audio needed before playback starts, so the first callbacks do not underrun.
const PREROLL_MS: u32 = 100;

/// Decoded samples, already resampled to the device rate and channel count (interleaved f32).
pub(crate) struct AudioQueue {
    chunks: Mutex<VecDeque<Chunk>>,
    queued_frames: AtomicUsize,
    pub rate: u32,
    pub channels: usize,
}

struct Chunk {
    start: Stamp,
    samples: Vec<f32>,
    read: usize,
}

impl AudioQueue {
    fn new(rate: u32, channels: usize) -> Self {
        Self { chunks: Mutex::default(), queued_frames: AtomicUsize::new(0), rate, channels }
    }

    pub fn push(&self, start: Stamp, samples: Vec<f32>) {
        let frames = samples.len() / self.channels;
        self.chunks.lock().unwrap().push_back(Chunk { start, samples, read: 0 });
        self.queued_frames.fetch_add(frames, Ordering::Release);
    }

    pub fn queued_ms(&self) -> u32 {
        (self.queued_frames.load(Ordering::Acquire) as u64 * 1000 / self.rate as u64) as u32
    }

    fn frames_to_ticks(&self, frames: usize) -> i64 {
        frames as i64 * Pts90k::HZ as i64 / self.rate as i64
    }

    /// Copies queued samples into `out`, zero-filling what the queue cannot cover. Returns the
    /// timeline point of the first copied sample and the number of frames copied, or `None` if it
    /// copied none.
    fn fill(&self, out: &mut [f32]) -> Option<(Stamp, usize)> {
        let mut chunks = self.chunks.lock().unwrap();
        let mut first = None;
        let mut written = 0;
        while written < out.len() {
            let Some(chunk) = chunks.front_mut() else { break };
            first.get_or_insert_with(|| Stamp { pts: chunk.start.pts.add_ticks(self.frames_to_ticks(chunk.read / self.channels)), ..chunk.start });
            let n = (out.len() - written).min(chunk.samples.len() - chunk.read);
            out[written..written + n].copy_from_slice(&chunk.samples[chunk.read..chunk.read + n]);
            chunk.read += n;
            written += n;
            if chunk.read == chunk.samples.len() {
                chunks.pop_front();
            }
        }
        drop(chunks);
        out[written..].fill(0.0);
        let frames = written / self.channels;
        self.queued_frames.fetch_sub(frames, Ordering::Release);
        first.map(|start| (start, frames))
    }
}

pub(crate) struct Output {
    device: cpal::Device,
    config: cpal::StreamConfig,
}

impl Output {
    pub fn open_default() -> Result<Self, Error> {
        let device = cpal::default_host().default_output_device().ok_or_else(|| Error::Audio("no output device".into()))?;
        let config = device.default_output_config().map_err(|e| Error::Audio(e.to_string()))?.config();
        Ok(Self { device, config })
    }

    pub fn queue(&self) -> AudioQueue {
        AudioQueue::new(self.config.sample_rate, self.config.channels as usize)
    }

    pub fn start<T: Send + 'static>(self, shared: Arc<Shared<T>>) -> Result<cpal::Stream, Error> {
        let primed = AtomicBool::new(false);
        let stream = self
            .device
            .build_output_stream::<f32, _, _>(
                self.config,
                move |out, info| {
                    shared.startup.mark(Mark::AudioDevice);
                    let ts = info.timestamp();
                    let latency = ts.playback.duration_since(ts.callback);
                    shared.stats.latency_us.store(latency.as_micros() as u64, Ordering::Relaxed);
                    if !primed.load(Ordering::Relaxed) {
                        let ready = shared.viewer_ready.load(Ordering::Acquire) && shared.audio.queued_ms() >= PREROLL_MS;
                        primed.store(ready, Ordering::Relaxed);
                    }
                    if !primed.load(Ordering::Relaxed) || shared.paused.load(Ordering::Relaxed) {
                        out.fill(0.0);
                        return;
                    }
                    // Keep the previous anchor when nothing played, so the clock holds at its end.
                    let gain = f32::from_bits(shared.volume.load(Ordering::Relaxed));
                    let filled = shared.audio.fill(out);
                    if gain < 1.0 {
                        out.iter_mut().for_each(|s| *s *= gain);
                    }
                    if let Some((start, frames)) = filled {
                        shared.startup.mark_with(Mark::ClockStarted, format_args!("pts={}", start.pts.ticks()));
                        let end = start.pts.add_ticks(shared.audio.frames_to_ticks(frames));
                        shared.clock.set(Anchor { start, at: Instant::now() + latency, end });
                    }
                },
                |e| eprintln!("marin-media: audio output: {e}"),
                None,
            )
            .map_err(|e| Error::Audio(e.to_string()))?;
        stream.play().map_err(|e| Error::Audio(e.to_string()))?;
        Ok(stream)
    }
}
