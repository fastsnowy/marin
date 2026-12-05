//! Playback engine for MPEG-TS.
//!
//! A demux thread reads the byte stream, decodes and resamples AAC into the audio queue, and hands
//! video packets to a video thread. The video thread decodes MPEG-2, deinterlaces with bwdif
//! (one frame per field, 29.97i to 59.94p), and passes each `VideoFrame` through the caller's
//! `present` function, which turns it into whatever the display needs. Audio plays through cpal,
//! and the position of the sample being heard is the master clock: the UI asks for the frame due
//! against it, and frames that came due behind a newer one are dropped.
//!
//! When the stream's timestamps jump back (a looping source, a splice), the demux thread starts a
//! new epoch for each stream: the video thread finishes the frames before the jump and restarts
//! its decoder and deinterlacer, and frames after it wait until the audio clock crosses too.
//!
//! [`decode_video`] decodes a byte stream to the same frames without playing it, for capture.

mod output;
mod pipeline;
mod sync;

use std::fmt;
use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;

use ffmpeg_next as ffmpeg;
pub use marin_core::{Pts90k, VideoFrame};
pub use sync::Due;

use output::{AudioQueue, Output};
use pipeline::{FieldDecoder, PacketQueue, VideoThread};
use sync::{Clock, FrameQueue};

/// Deinterlaced frames held ahead of the clock (133 ms at 59.94p).
const FRAME_QUEUE: usize = 8;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Ffmpeg(ffmpeg::Error),
    Audio(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "input: {e}"),
            Error::Ffmpeg(e) => write!(f, "ffmpeg: {e}"),
            Error::Audio(e) => write!(f, "audio output: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<ffmpeg::Error> for Error {
    fn from(e: ffmpeg::Error) -> Self {
        Error::Ffmpeg(e)
    }
}

/// Cumulative counters. Callers diff two snapshots to get rates.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Deinterlaced frames produced.
    pub frames: u64,
    /// Time spent decoding, deinterlacing and copying into `VideoFrame`.
    pub decode_ns: u64,
    /// Time spent in the caller's `present` function.
    pub present_ns: u64,
    pub queued_frames: usize,
    pub queued_audio_ms: u32,
    /// Output latency the audio device reported on its last callback.
    pub output_latency_us: u64,
}

#[derive(Default)]
struct Counters {
    frames: AtomicU64,
    decode_ns: AtomicU64,
    present_ns: AtomicU64,
    latency_us: AtomicU64,
}

/// State the threads share. Each field has its own lock or is atomic, so no thread waits on
/// another's unrelated work.
pub(crate) struct Shared<T> {
    stop: Arc<AtomicBool>,
    paused: AtomicBool,
    /// Set once a frame is queued and the UI has asked for one, so the clock starts when the
    /// window can show the first frame rather than while it is still opening.
    viewer_ready: AtomicBool,
    packets: PacketQueue,
    frames: FrameQueue<T>,
    audio: AudioQueue,
    clock: Clock,
    stats: Counters,
}

pub struct Player<T> {
    shared: Arc<Shared<T>>,
    _stream: cpal::Stream,
    threads: Vec<JoinHandle<()>>,
}

impl<T: Send + 'static> Player<T> {
    /// Starts playing an MPEG-TS byte stream. `present` runs on the video thread for every
    /// deinterlaced frame, in presentation order. Probing the stream blocks until enough of it
    /// has been read.
    pub fn open(input: impl Read + Send + 'static, present: impl FnMut(VideoFrame) -> T + Send + 'static) -> Result<Self, Error> {
        ffmpeg::init()?;
        let stop = Arc::new(AtomicBool::new(false));
        let io = ffmpeg::format::context::StreamIo::from_read(input)?;
        let interrupt = stop.clone();
        let input = ffmpeg::format::input_from_stream_with_interrupt(io, None, None, move || interrupt.load(Ordering::Relaxed))?;
        let video = pipeline::select_video(&input)?;
        let audio = pipeline::select_audio(&input)?;
        let out = Output::open_default()?;
        let shared = Arc::new(Shared {
            stop,
            paused: AtomicBool::new(false),
            viewer_ready: AtomicBool::new(false),
            packets: PacketQueue::default(),
            frames: FrameQueue::new(FRAME_QUEUE),
            audio: out.queue(),
            clock: Clock::default(),
            stats: Counters::default(),
        });
        let stream = out.start(shared.clone())?;
        let video_stream = (video.index, video.time_base);
        let demux = {
            let shared = shared.clone();
            std::thread::Builder::new().name("marin-demux".into()).spawn(move || pipeline::run_demux(input, video_stream, audio, shared))?
        };
        let decode = {
            let thread = VideoThread { fields: FieldDecoder::new(video), present, shared: shared.clone() };
            std::thread::Builder::new().name("marin-video".into()).spawn(move || thread.run())?
        };
        Ok(Self { shared, _stream: stream, threads: vec![demux, decode] })
    }
}

impl<T> Player<T> {
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Relaxed)
    }

    /// PTS of the audio sample being heard now. `None` until playback starts.
    pub fn clock(&self) -> Option<Pts90k> {
        self.shared.clock.at(Instant::now()).map(|at| at.pts)
    }

    /// The frame to show now, if one came due since the last call.
    pub fn frame_for_display(&self) -> Option<Due<T>> {
        let Some(clock) = self.shared.clock.at(Instant::now()) else {
            if self.shared.frames.len() > 0 {
                self.shared.viewer_ready.store(true, Ordering::Release);
            }
            return None;
        };
        self.shared.frames.take_due(clock)
    }

    pub fn stats(&self) -> Stats {
        let c = &self.shared.stats;
        Stats {
            frames: c.frames.load(Ordering::Relaxed),
            decode_ns: c.decode_ns.load(Ordering::Relaxed),
            present_ns: c.present_ns.load(Ordering::Relaxed),
            queued_frames: self.shared.frames.len(),
            queued_audio_ms: self.shared.audio.queued_ms(),
            output_latency_us: c.latency_us.load(Ordering::Relaxed),
        }
    }
}

/// Decodes the video of an MPEG-TS byte stream to the frames playback would show: the same
/// decoder and bwdif setup, one frame per field, a restart at each jump back. `each` gets every
/// frame in presentation order and returns `false` to stop. Plays nothing and decodes no audio.
/// Probing the stream reads ahead before the first frame comes out.
pub fn decode_video(input: impl Read + Send + 'static, each: impl FnMut(VideoFrame) -> bool) -> Result<(), Error> {
    ffmpeg::init()?;
    let io = ffmpeg::format::context::StreamIo::from_read(input)?;
    let input = ffmpeg::format::input_from_stream(io, None, None)?;
    Ok(pipeline::decode_video(input, each)?)
}

impl<T> Drop for Player<T> {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.packets.wake();
        self.shared.frames.wake();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
