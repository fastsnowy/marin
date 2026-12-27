//! Playback engine for MPEG-TS.
//!
//! A demux thread reads the byte stream, decodes and resamples AAC into the audio queue, and hands
//! video packets to a video thread. The video thread decodes MPEG-2, deinterlaces with bwdif
//! (one frame per field, 29.97i to 59.94p), and passes each `VideoFrame` through the caller's
//! `present` function, which turns it into whatever the display needs. Audio plays through cpal,
//! and the position of the sample being heard is the master clock: the UI asks for the frame due
//! against it, and frames that came due behind a newer one are dropped. A stream without audio runs
//! the clock at real time from its video, and one without video plays its audio and captions.
//!
//! When the stream's timestamps jump back (a looping source, a splice), the demux thread starts a
//! new epoch for each stream: the video thread finishes the frames before the jump and restarts
//! its decoder and deinterlacer, and frames after it wait until the audio clock crosses too.
//!
//! [`decode_video`] decodes a byte stream to the same frames without playing it, for capture.

mod captions;
mod output;
mod pipeline;
mod startup;
mod sync;
mod tracks;

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use ffmpeg_next as ffmpeg;
pub use marin_caption::{Drcs, Glyph, Language, Rgba, Run, Screen};
pub use marin_core::{Pts90k, VideoFrame};
pub use marin_ts::Pid;
use marin_ts::{Pmt, StreamKind, TsEvent, TsParser};
pub use startup::{Mark, Startup};
pub use sync::Due;
pub use tracks::{AudioTrack, CaptionTrack, DualMono, Selection, Tracks, VideoTrack};

use captions::CaptionQueue;
use output::{AudioQueue, FALLBACK_FORMAT};
use pipeline::{FieldDecoder, PacketQueue, Prefetched, VideoThread};
use sync::{Clock, FrameQueue, VideoTimeline};
use tracks::Known;

/// Maximum packets read while waiting for a late PAT/PMT to declare video and audio streams on
/// live non-seekable inputs (e.g. right after Mirakurun locks a tuner).
const MAX_INITIAL_TRACK_PACKETS: usize = 4096;
/// Maximum bytes kept from initial track discovery to replay into the demux thread so the first
/// keyframe and accompanying audio are never lost: several seconds of the fastest broadcast.
const MAX_PREFETCHED_BYTES: usize = 32 << 20;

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

/// Latest PMT seen in the byte stream read by FFmpeg, with a monotonic version counter.
#[derive(Default)]
pub(crate) struct PmtWatch {
    version: AtomicU64,
    pmt: Mutex<Option<Pmt>>,
}

impl PmtWatch {
    fn update(&self, pmt: Pmt) {
        *self.pmt.lock().unwrap() = Some(pmt);
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn latest(&self) -> Option<Pmt> {
        self.pmt.lock().unwrap().clone()
    }
}

/// State the threads share. Each field has its own lock or is atomic, so no thread waits on
/// another's unrelated work.
pub(crate) struct Shared<T> {
    stop: Arc<AtomicBool>,
    paused: AtomicBool,
    /// Output gain as `f32` bits: 0 is silent, 1 plays the samples as decoded.
    volume: AtomicU32,
    /// Set once the UI has taken the first frame, so the clock starts when the window shows it
    /// rather than while the window is still opening. Set from the start without video.
    viewer_ready: AtomicBool,
    /// Whether audio drives the clock. Without it `video_timeline` does, until audio joins.
    has_audio: AtomicBool,
    /// Set once initial audio preroll has been satisfied, shared across hardware and silent sinks.
    audio_primed: AtomicBool,
    startup: Startup,
    packets: PacketQueue,
    frames: FrameQueue<T>,
    audio: AudioQueue,
    clock: Clock,
    video_timeline: VideoTimeline,
    stats: Counters,
    tracks: Mutex<Tracks>,
    selection: Mutex<Selection>,
    selection_gen: AtomicU64,
    captions: CaptionQueue,
}

pub struct Player<T> {
    tap: FrameTap<T>,
    threads: Vec<JoinHandle<()>>,
}

impl<T: Send + 'static> Player<T> {
    /// Starts playing an MPEG-TS byte stream with `selection` applied from the start. `present`
    /// runs on the video thread for every deinterlaced frame, in presentation order. Blocks until
    /// the PMT has been read.
    pub fn open(
        input: impl Read + Send + 'static,
        startup: Startup,
        selection: Selection,
        present: impl FnMut(VideoFrame) -> T + Send + 'static,
    ) -> Result<Self, Error> {
        ffmpeg::init()?;
        let stop = Arc::new(AtomicBool::new(false));
        let pmt = Arc::new(PmtWatch::default());
        let mut input = open_input(input, stop.clone(), Some(&startup), Some(pmt.clone()))?;
        let (tracks, prefetched) = discover_initial_tracks(&mut input, &pmt, selection, &stop)?;
        let video = tracks.video_for(selection.video).map(|t| pipeline::open_video(&input, t.index)).transpose()?;
        let audio = tracks.audio_for(selection.audio).map(|t| pipeline::open_audio(&input, t.index, selection.dual_mono)).transpose()?;
        if video.is_none() && audio.is_none() {
            return Err(ffmpeg::Error::StreamNotFound.into());
        }
        let shared = Arc::new(Shared {
            stop,
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
            viewer_ready: AtomicBool::new(video.is_none()),
            has_audio: AtomicBool::new(audio.is_some()),
            audio_primed: AtomicBool::new(false),
            startup,
            packets: PacketQueue::default(),
            frames: FrameQueue::new(FRAME_QUEUE),
            audio: AudioQueue::new(FALLBACK_FORMAT),
            clock: Clock::default(),
            video_timeline: VideoTimeline::default(),
            stats: Counters::default(),
            tracks: Mutex::new(tracks.clone()),
            selection: Mutex::new(selection),
            selection_gen: AtomicU64::new(0),
            captions: CaptionQueue::default(),
        });
        let audio_thread = output::spawn_output(shared.clone())?;
        let video_stream = video.as_ref().map(|v| (v.index, v.time_base));
        let demux = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("marin-demux".into())
                .spawn(move || pipeline::run_demux(input, pmt, tracks, selection, video_stream, audio, prefetched, shared))?
        };
        let mut threads = vec![audio_thread, demux];
        if let Some(video) = video {
            let thread = VideoThread { fields: FieldDecoder::new(video), present, shared: shared.clone() };
            threads.push(std::thread::Builder::new().name("marin-video".into()).spawn(move || thread.run())?);
        }
        Ok(Self { tap: FrameTap { shared }, threads })
    }
}

impl<T> Player<T> {
    pub fn set_paused(&self, paused: bool) {
        // The clock resumes before the audio callback can write its first resumed anchor.
        self.tap.shared.clock.set_paused(paused, Instant::now());
        self.tap.shared.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.tap.shared.paused.load(Ordering::Relaxed)
    }

    /// Output gain, clamped to 0..=1. Takes effect on the next audio callback.
    pub fn set_volume(&self, volume: f32) {
        self.tap.shared.volume.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// Tracks currently listed by the stream's PMT (plus dual-mono and caption-language discoveries).
    pub fn tracks(&self) -> Tracks {
        self.tap.shared.tracks.lock().unwrap().clone()
    }

    pub fn selection(&self) -> Selection {
        *self.tap.shared.selection.lock().unwrap()
    }

    /// Updates the active track selection. Takes effect on the demux thread without restarting
    /// playback: video switches at the next keyframe, audio switches immediately, captions switch
    /// lanes on the next display read.
    pub fn select(&self, selection: Selection) {
        *self.tap.shared.selection.lock().unwrap() = selection;
        self.tap.shared.selection_gen.fetch_add(1, Ordering::Release);
    }

    /// A handle that reads frames, captions, the clock and stats from any thread.
    pub fn tap(&self) -> FrameTap<T> {
        self.tap.clone()
    }

    /// See [`FrameTap::caption`].
    pub fn caption(&self) -> Option<Arc<Screen>> {
        self.tap.caption()
    }

    /// See [`FrameTap::clock`].
    pub fn clock(&self) -> Option<Pts90k> {
        self.tap.clock()
    }

    /// See [`FrameTap::frame_for_display`].
    pub fn frame_for_display(&self) -> Option<Due<T>> {
        self.tap.frame_for_display()
    }

    pub fn stats(&self) -> Stats {
        self.tap.stats()
    }
}

/// Read side of a [`Player`]: `Send + Sync` and cheap to clone, so display callbacks on other
/// threads can pull frames without owning the player. After the player drops, it yields only the
/// frames already queued.
pub struct FrameTap<T> {
    shared: Arc<Shared<T>>,
}

impl<T> Clone for FrameTap<T> {
    fn clone(&self) -> Self {
        Self { shared: self.shared.clone() }
    }
}

impl<T> FrameTap<T> {
    /// Caption screen due now for the selected caption track and language, or `None` when none is
    /// showing or playback has not started.
    pub fn caption(&self) -> Option<Arc<Screen>> {
        let clock = self.shared.clock.at(Instant::now())?;
        let selection = *self.shared.selection.lock().unwrap();
        let (pid, lang) = {
            let tracks = self.shared.tracks.lock().unwrap();
            let track = tracks.caption_for(selection.caption)?;
            (track.pid, track.language_for(selection.caption_language))
        };
        self.shared.captions.at(clock, pid, lang)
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
            self.shared.video_timeline.start(at);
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

/// Ensures FFmpeg's MPEG-TS demuxer has registered a video and an audio stream, or the one kind the
/// PMT lists when it lists only one.
///
/// On non-seekable live streams (such as Mirakurun right after tuner lock), `avformat_open_input`
/// may identify MPEG-TS from sync bytes before the first PAT/PMT has arrived or been processed
/// into `AVStream` entries. Reading ahead until the tracks appear avoids an immediate
/// `StreamNotFound` failure while keeping the packets read so no initial keyframe is dropped.
fn discover_initial_tracks(
    input: &mut ffmpeg::format::context::Input,
    pmt: &PmtWatch,
    selection: Selection,
    stop: &AtomicBool,
) -> Result<(Tracks, VecDeque<ffmpeg::Packet>), ffmpeg::Error> {
    let known = Known::default();
    // FFmpeg registers the streams of a PMT together, so once a declared kind is there, any audio
    // or video of a type only FFmpeg knows is too.
    let complete = |tracks: &Tracks, pmt: Option<&Pmt>| {
        let (video, audio) = (tracks.video_for(selection.video).is_some(), tracks.audio_for(selection.audio).is_some());
        let declares = |kind: fn(StreamKind) -> bool| pmt.is_none_or(|p| p.streams.iter().any(|s| kind(s.kind)));
        (video || audio)
            && (video || !declares(|k| matches!(k, StreamKind::Video(_))))
            && (audio || !declares(|k| k == StreamKind::Audio))
    };

    let latest = pmt.latest();
    let mut tracks = Tracks::read(input, latest.as_ref(), &known);
    let mut prefetched = Prefetched::default();
    if complete(&tracks, latest.as_ref()) {
        return Ok((tracks, prefetched.into_packets()));
    }

    for _ in 0..MAX_INITIAL_TRACK_PACKETS {
        if stop.load(Ordering::Acquire) {
            return Err(ffmpeg::Error::Exit);
        }
        let Some(packet) = pipeline::read_packet(input) else { break };
        prefetched.push(packet);
        let latest = pmt.latest();
        tracks = Tracks::read(input, latest.as_ref(), &known);
        if complete(&tracks, latest.as_ref()) {
            return Ok((tracks, prefetched.into_packets()));
        }
    }

    // If `Counted::read` observed a newer PMT in AVIO lookahead before FFmpeg materialized all
    // streams for it, fall back to unfiltered streams already present in `input`.
    let fallback = Tracks::read(input, None, &known);
    if complete(&fallback, None) {
        tracks = fallback;
    }
    Ok((tracks, prefetched.into_packets()))
}

/// Decodes the video of an MPEG-TS byte stream to the frames playback would show: the same
/// decoder and bwdif setup, one frame per field, a restart at each jump back. `each` gets every
/// frame in presentation order and returns `false` to stop. Plays nothing and decodes no audio.
pub fn decode_video(input: impl Read + Send + 'static, each: impl FnMut(VideoFrame) -> bool) -> Result<(), Error> {
    decode_video_cancelable(input, Arc::default(), each)
}

/// Like [`decode_video`], but stops reading and decoding as soon as `stop` becomes `true`.
pub fn decode_video_cancelable(
    input: impl Read + Send + 'static,
    stop: Arc<AtomicBool>,
    each: impl FnMut(VideoFrame) -> bool,
) -> Result<(), Error> {
    decode_video_for_pid_cancelable(input, None, stop, each)
}

/// Like [`decode_video_cancelable`], for the video on `video_pid`. `None`, or a PID the stream does
/// not carry as video, is the first video stream, as in [`Selection::video`].
pub fn decode_video_for_pid_cancelable(
    input: impl Read + Send + 'static,
    video_pid: Option<Pid>,
    stop: Arc<AtomicBool>,
    each: impl FnMut(VideoFrame) -> bool,
) -> Result<(), Error> {
    ffmpeg::init()?;
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let input = open_input(input, stop.clone(), None, None)?;
    Ok(pipeline::decode_video(input, video_pid, &stop, each)?)
}

/// Decodes only the first complete video picture from `input` without running bwdif deinterlacing.
/// Intended for instant scrubbing previews starting from a keyframe offset.
pub fn decode_first_frame(input: impl Read + Send + 'static, stop: Arc<AtomicBool>) -> Result<Option<VideoFrame>, Error> {
    decode_first_frame_for_pid(input, None, stop)
}

/// Like [`decode_first_frame`], for the video [`decode_video_for_pid_cancelable`] picks.
pub fn decode_first_frame_for_pid(
    input: impl Read + Send + 'static,
    video_pid: Option<Pid>,
    stop: Arc<AtomicBool>,
) -> Result<Option<VideoFrame>, Error> {
    ffmpeg::init()?;
    if stop.load(Ordering::Acquire) {
        return Ok(None);
    }
    let input = open_input(input, stop.clone(), None, None)?;
    Ok(pipeline::decode_first_frame(input, video_pid, &stop)?)
}

/// Opens the container, which reads up to the PMT. Reads end once `stop` is set.
///
/// There is no `avformat_find_stream_info`: the PMT already gives each stream's codec, the
/// decoders take sizes and sample rates from the bitstream, and on ISDB the probe never finishes
/// early because the DSM-CC data streams (type 0x0D) have no codec. It read 5 MB of payload,
/// about three seconds of broadcast, before every tune.
fn open_input(
    input: impl Read + Send + 'static,
    stop: Arc<AtomicBool>,
    startup: Option<&Startup>,
    pmt: Option<Arc<PmtWatch>>,
) -> Result<ffmpeg::format::context::Input, ffmpeg::Error> {
    let read = Arc::new(AtomicU64::new(0));
    let counted = Counted {
        input,
        stop,
        read: read.clone(),
        parser: pmt.map(|watch| (TsParser::new(), Vec::new(), watch)),
    };
    let mut io = ffmpeg::format::context::StreamIo::from_read(counted)?;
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

/// The player's input: counts the bytes read, watches the PMT through `marin-ts`, and ends once
/// `stop` is set, so a demuxer waiting on a live stream returns.
struct Counted<R> {
    input: R,
    stop: Arc<AtomicBool>,
    read: Arc<AtomicU64>,
    parser: Option<(TsParser, Vec<TsEvent>, Arc<PmtWatch>)>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) {
            return Ok(0);
        }
        let n = self.input.read(buf)?;
        self.read.fetch_add(n as u64, Ordering::Relaxed);
        if n > 0
            && let Some((parser, events, watch)) = &mut self.parser
        {
            parser.feed(&buf[..n], events);
            for ev in events.drain(..) {
                if let TsEvent::Pmt(pmt) = ev {
                    watch.update(pmt);
                }
            }
        }
        Ok(n)
    }
}

impl<T> Drop for Player<T> {
    fn drop(&mut self) {
        let shared = &self.tap.shared;
        shared.stop.store(true, Ordering::Release);
        shared.packets.wake();
        shared.frames.wake();
        for t in &self.threads {
            t.thread().unpark();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
