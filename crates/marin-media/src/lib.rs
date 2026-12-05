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
mod startup;
mod sync;

use std::fmt;
use std::io::{self, Read};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;

use ffmpeg_next as ffmpeg;
pub use marin_core::{Pts90k, VideoFrame};
pub use startup::{Mark, Startup};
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
    /// Output gain as `f32` bits: 0 is silent, 1 plays the samples as decoded.
    volume: AtomicU32,
    /// Set once the UI has taken the first frame, so the clock starts when the window shows it
    /// rather than while the window is still opening.
    viewer_ready: AtomicBool,
    startup: Startup,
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
    /// deinterlaced frame, in presentation order. Blocks until the PMT has been read.
    pub fn open(input: impl Read + Send + 'static, startup: Startup, present: impl FnMut(VideoFrame) -> T + Send + 'static) -> Result<Self, Error> {
        ffmpeg::init()?;
        let stop = Arc::new(AtomicBool::new(false));
        let input = open_input(input, stop.clone(), Some(&startup))?;
        let video = pipeline::select_video(&input)?;
        let audio = pipeline::select_audio(&input)?;
        let out = Output::open_default()?;
        let shared = Arc::new(Shared {
            stop,
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
            viewer_ready: AtomicBool::new(false),
            startup,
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

    /// Output gain, clamped to 0..=1. Takes effect on the next audio callback.
    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// PTS of the audio sample being heard now. `None` until playback starts.
    pub fn clock(&self) -> Option<Pts90k> {
        self.shared.clock.at(Instant::now()).map(|at| at.pts)
    }

    /// The frame to show now, if one came due since the last call.
    ///
    /// The first frame is shown as soon as it is decoded and held until the clock reaches it. The
    /// clock starts at the first audio sample, which on a live stream comes 0.3-0.9 s of PTS
    /// before the first keyframe, so waiting for the frame to come due left the window black.
    pub fn frame_for_display(&self) -> Option<Due<T>> {
        if !self.shared.viewer_ready.load(Ordering::Acquire) {
            let (at, frame) = self.shared.frames.take_first()?;
            self.shared.viewer_ready.store(true, Ordering::Release);
            self.shared.startup.mark_with(Mark::FirstShown, format_args!("pts={}", at.pts.ticks()));
            return Some(Due { pts: at.pts, clock: None, epoch: at.epoch, frame, dropped: 0 });
        }
        let clock = self.shared.clock.at(Instant::now())?;
        let due = self.shared.frames.take_due(clock)?;
        self.shared.startup.mark_with(Mark::FirstDue, format_args!("pts={} clock={}", due.pts.ticks(), clock.pts.ticks()));
        Some(due)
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
pub fn decode_video(input: impl Read + Send + 'static, each: impl FnMut(VideoFrame) -> bool) -> Result<(), Error> {
    ffmpeg::init()?;
    let input = open_input(input, Arc::default(), None)?;
    Ok(pipeline::decode_video(input, each)?)
}

/// Opens the container, which reads up to the PMT. Reads end once `stop` is set.
///
/// There is no `avformat_find_stream_info`: the PMT already gives each stream's codec, the
/// decoders take sizes and sample rates from the bitstream, and on ISDB the probe never finishes
/// early because the DSM-CC data streams (type 0x0D) have no codec. It read 5 MB of payload,
/// about three seconds of broadcast, before every tune.
fn open_input(input: impl Read + Send + 'static, stop: Arc<AtomicBool>, startup: Option<&Startup>) -> Result<ffmpeg::format::context::Input, ffmpeg::Error> {
    let read = Arc::new(AtomicU64::new(0));
    let mut io = ffmpeg::format::context::StreamIo::from_read(Counted { input, stop, read: read.clone() })?;
    let mark = |m| {
        if let Some(s) = startup {
            s.mark_with(m, format_args!("bytes={}", read.load(Ordering::Relaxed)));
        }
    };
    // SAFETY: the context owns no I/O of its own (AVFMT_FLAG_CUSTOM_IO), `io` outlives it inside
    // the returned `Input`, and avformat_open_input frees the context when it fails.
    unsafe {
        let mut ctx = ffmpeg::ffi::avformat_alloc_context();
        if ctx.is_null() {
            return Err(ffmpeg::Error::Other { errno: ffmpeg::ffi::ENOMEM });
        }
        (*ctx).pb = io.as_mut_ptr();
        (*ctx).flags |= ffmpeg::ffi::AVFMT_FLAG_CUSTOM_IO;
        // Streams the PMT leaves without a codec (ARIB captions, data carousels) are probed from
        // their packets, and every packet read meanwhile is held back until 5 MB have queued:
        // about three seconds of broadcast with no picture. Nothing here plays them.
        (*ctx).max_probe_packets = 0;
        let r = ffmpeg::ffi::avformat_open_input(&mut ctx, ptr::null(), ptr::null(), ptr::null_mut());
        if r < 0 {
            return Err(r.into());
        }
        mark(Mark::Opened);
        Ok(ffmpeg::format::context::Input::wrap_with_custom_io(ctx, io))
    }
}

/// The player's input: counts the bytes read and ends once `stop` is set, so a demuxer waiting on
/// a live stream returns.
struct Counted<R> {
    input: R,
    stop: Arc<AtomicBool>,
    read: Arc<AtomicU64>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) {
            return Ok(0);
        }
        let n = self.input.read(buf)?;
        self.read.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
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
