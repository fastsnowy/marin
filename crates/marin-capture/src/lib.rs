//! Frame capture from the ring buffer: decode the frames around one PTS exactly as playback
//! showed them, then save one as a 1920x1080 PNG with metadata and copy it to the clipboard.
//! ARIB captions around the target are read from the same buffer, and can be burned into the
//! saved image with the system fonts.
//! No UI here, so all of it runs headless in tests.

mod caption;
mod save;
mod template;

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use jiff::SignedDuration;
use marin_buffer::{AtEnd, ReadError, RingBuffer};
use marin_core::{Plane, Pts90k, VideoFrame};
use marin_ts::{IndexEntry, StreamIndex};

pub use caption::{
    CaptionSpan, CaptionTimeline, burn_caption, extract_caption_at,
    extract_caption_at_with_video, extract_caption_timeline,
    extract_caption_timeline_cancelable, extract_caption_timeline_reader, render_caption,
};
pub use jiff::Timestamp;
pub use marin_caption::Screen;
pub use save::{
    CAPTION_TAG, CaptionBurnMode, CaptionBurnOptions, DEFAULT_CAPTION_SUFFIX, DEFAULT_JPEG_QUALITY, Encoded, Format,
    MAX_JPEG_QUALITY, MIN_JPEG_QUALITY, Meta, OutputSize, SaveOptions, Saved, copy_to_clipboard, default_dir,
    encode_all_with_caption, encode_with_caption, file_name, render_with, render_with_caption, sanitize, save, save_with,
    save_with_caption,
};
pub use template::{DEFAULT_TEMPLATE, DEFAULT_TIME_FMT, NameTemplate, TemplateError};

/// Changes each frame a session or a save decodes the way playback changed it before showing it:
/// the native filters plugins turned on.
pub type FrameFilter = Arc<dyn Fn(&mut VideoFrame) + Send + Sync>;

/// The frame to capture.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub pts: Pts90k,
    /// A buffer offset the frame was read before, such as the player's read position while the
    /// frame was on screen. PTS repeat when a source loops or restarts; the occurrence nearest
    /// before this offset is the one meant.
    pub read_before: u64,
}

/// The frames around a target, one per field, decoded through the same path as playback.
pub struct Session {
    /// Presentation order, all from one stretch of the stream without a timestamp jump.
    pub frames: Vec<VideoFrame>,
    /// Index of the target in `frames`.
    pub selected: usize,
    /// Broadcast time of the target, when the stream carries a TOT.
    target_time: Option<Timestamp>,
    /// Upper buffer offset bound covering every frame in `frames`, suitable as `Target::read_before`
    /// when re-decoding a selected frame at full resolution via [`decode_frame`].
    read_before: u64,
    /// The caption language chosen when the session opened, around the whole session.
    captions: CaptionTimeline,
}

impl Session {
    /// The caption shown with `frames[index]`, if any.
    pub fn caption_at(&self, index: usize) -> Option<&Screen> {
        self.captions.at(self.frames.get(index)?.pts)
    }

    /// Whether any caption text appears around this session.
    pub fn has_any_captions(&self) -> bool {
        self.captions.has_any_captions()
    }

    /// The caption timeline the session read.
    pub fn captions(&self) -> &CaptionTimeline {
        &self.captions
    }

    /// Replaces the session's caption timeline (for example when captions were extracted from a
    /// wider lookback slice of a recording than the decoded video buffer).
    pub fn with_captions(mut self, captions: CaptionTimeline) -> Self {
        self.captions = captions;
        self
    }

    /// Upper buffer offset bound covering every frame in this session, for [`decode_frame`].
    pub fn read_before(&self) -> u64 {
        self.read_before
    }

    /// Broadcast time of `frames[i]`, from the stream's TOT.
    pub fn broadcast_time(&self, i: usize) -> Option<Timestamp> {
        let ticks = self.frames[i].pts.since(self.frames[self.selected].pts);
        self.target_time?
            .checked_add(SignedDuration::from_nanos(
                ticks * 1_000_000_000 / Pts90k::HZ as i64,
            ))
            .ok()
    }

    /// The frame about `ticks` away from `frames[from]` (negative is earlier), clamped to the
    /// session.
    pub fn step_by_time(&self, from: usize, ticks: i64) -> usize {
        let goal = self.frames[from].pts.add_ticks(ticks);
        let distance = |i: &usize| goal.since(self.frames[*i].pts).unsigned_abs();
        (0..self.frames.len()).min_by_key(distance).unwrap_or(from)
    }
}

#[derive(Debug)]
pub enum Error {
    /// No frame in the buffer before the read position covers the PTS.
    NotInBuffer(Pts90k),
    /// The frame is in the buffer but no keyframe before it is, so it cannot be decoded.
    NoKeyframe(Pts90k),
    /// Decoding ran but produced no frame with the PTS.
    FrameMissing(Pts90k),
    /// The operation was cancelled because a newer request superseded it.
    Cancelled,
    Read(ReadError),
    Decode(marin_media::Error),
    Image(marin_image::Error),
    Io(std::io::Error),
    Clipboard(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotInBuffer(pts) => write!(f, "PTS {} is not in the buffer", pts.ticks()),
            Error::NoKeyframe(pts) => write!(
                f,
                "no keyframe before PTS {} is left in the buffer",
                pts.ticks()
            ),
            Error::FrameMissing(pts) => {
                write!(f, "decoding produced no frame at PTS {}", pts.ticks())
            }
            Error::Cancelled => write!(f, "cancelled"),
            Error::Read(e) => write!(f, "buffer: {e}"),
            Error::Decode(e) => write!(f, "decode: {e}"),
            Error::Image(e) => write!(f, "image: {e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Clipboard(e) => write!(f, "clipboard: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<ReadError> for Error {
    fn from(e: ReadError) -> Self {
        Error::Read(e)
    }
}

impl From<marin_media::Error> for Error {
    fn from(e: marin_media::Error) -> Self {
        Error::Decode(e)
    }
}

/// A field's PTS is at most one coded frame (25 fps, the longest in use) after its picture's.
const MAX_FRAME_TICKS: i64 = 3600;
/// Neighbouring timestamps further apart than this are a jump, not a step.
const MAX_STEP_TICKS: i64 = Pts90k::HZ as i64;
/// Fields per second at 59.94p, rounded up, to bound a session's memory.
const MAX_FIELDS_PER_SEC: f64 = 60.0;
/// Matches `marin_ts::index::MAX_REORDER`: frames further apart than this in stream order are in
/// display order, even with H.264 B-frame reordering.
const MAX_REORDER: usize = 16;

/// Decodes from the keyframe at or before `target.pts - window` to `target.pts + window`, or as
/// far as the buffer and the stretch without a timestamp jump allow, through
/// [`marin_media::decode_video`]: the same decoder and bwdif as playback, so the frame that was
/// on screen is in the session. The session's captions are the first caption stream's first
/// language; see [`open_preview_session_with_caption`] to pick another.
pub fn open_session(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
) -> Result<Session, Error> {
    open_session_with(
        buffer,
        target,
        window,
        Mode::FULL,
        CaptionPick::default(),
        Arc::default(),
        |frame| frame,
    )
}

/// Like [`open_session`], but downsamples each decoded frame to half width and half height as it
/// arrives, reducing session memory by ~75% for interactive scrubbing. Use [`decode_frame`] to
/// decode the chosen field at full resolution when saving or copying.
pub fn open_preview_session(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
) -> Result<Session, Error> {
    open_preview_session_with_caption(buffer, target, window, None, 0, None)
}

/// Like [`open_preview_session`], with the captions of `caption_pid` (`None`: the first caption
/// stream) in `caption_language` (the `language_tag`; 0 is the first language), and each frame
/// through `filter` before it is downsampled.
pub fn open_preview_session_with_caption(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    caption_pid: Option<marin_ts::Pid>,
    caption_language: u8,
    filter: Option<&FrameFilter>,
) -> Result<Session, Error> {
    open_preview_session_cancelable_with_caption(
        buffer,
        target,
        window,
        Arc::default(),
        caption_pid,
        caption_language,
        filter,
    )
}

/// Like [`open_preview_session_with_caption`], aborting early when `stop` is set.
pub fn open_preview_session_cancelable_with_caption(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    stop: Arc<AtomicBool>,
    caption_pid: Option<marin_ts::Pid>,
    caption_language: u8,
    filter: Option<&FrameFilter>,
) -> Result<Session, Error> {
    open_preview_session_cancelable_with_tracks(
        buffer,
        target,
        window,
        stop,
        None,
        caption_pid,
        caption_language,
        filter,
    )
}

/// Like [`open_preview_session_cancelable_with_caption`], with the pictures of the video on
/// `video_pid` (`None`: the first video stream). `target` is a frame of that video.
#[allow(clippy::too_many_arguments)]
pub fn open_preview_session_cancelable_with_tracks(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    stop: Arc<AtomicBool>,
    video_pid: Option<marin_ts::Pid>,
    caption_pid: Option<marin_ts::Pid>,
    caption_language: u8,
    filter: Option<&FrameFilter>,
) -> Result<Session, Error> {
    let pick = CaptionPick {
        pid: caption_pid,
        language: caption_language,
    };
    open_session_with(
        buffer,
        target,
        window,
        Mode {
            video_pid,
            ..Mode::FULL
        },
        pick,
        stop,
        filtered(filter, downsample_half),
    )
}

/// Decodes a single-frame preview session at `target` from its enclosing GOP without waiting for
/// frames after `target`, applying `filter`, half-size downsampling, and caption extraction at
/// that frame.
pub fn open_target_preview_with_caption(
    buffer: &RingBuffer,
    target: Target,
    stop: Arc<AtomicBool>,
    caption_pid: Option<marin_ts::Pid>,
    caption_language: u8,
    filter: Option<&FrameFilter>,
) -> Result<Session, Error> {
    open_target_preview_with_tracks(
        buffer,
        target,
        stop,
        None,
        caption_pid,
        caption_language,
        filter,
    )
}

/// Like [`open_target_preview_with_caption`], from the video on `video_pid` (`None`: the first
/// video stream). `target` is a frame of that video.
pub fn open_target_preview_with_tracks(
    buffer: &RingBuffer,
    target: Target,
    stop: Arc<AtomicBool>,
    video_pid: Option<marin_ts::Pid>,
    caption_pid: Option<marin_ts::Pid>,
    caption_language: u8,
    filter: Option<&FrameFilter>,
) -> Result<Session, Error> {
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let (video_pid, start) = buffer.with_index(|index| {
        let pid = video_with(index, video_pid, &target);
        start_point(index, pid, &target, MAX_FRAME_TICKS).map(|start| (pid, start))
    })?;
    let mut best: Option<VideoFrame> = None;
    let mut prev_pts: Option<Pts90k> = None;
    let decode_stop = stop.clone();
    if let Err(e) = marin_media::decode_video_for_pid_cancelable(
        buffer.stream(start.offset, AtEnd::Stop)?,
        video_pid,
        decode_stop,
        |frame| {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            if frame.pts.since(start.pts) < 0 {
                return true;
            }
            if prev_pts.is_some_and(|last| frame.pts.since(last).abs() > MAX_STEP_TICKS) {
                return false;
            }
            prev_pts = Some(frame.pts);
            let frame_pts = frame.pts;
            if frame_pts == target.pts {
                best = Some(frame);
                return false;
            }
            if best.as_ref().is_none_or(|b| {
                target.pts.since(frame_pts).unsigned_abs() < target.pts.since(b.pts).unsigned_abs()
            }) {
                best = Some(frame);
            }
            frame_pts.since(target.pts) <= MAX_FRAME_TICKS
        },
    ) {
        if stop.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        return Err(Error::Decode(e));
    }
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let mut frame = best
        .filter(|f| target.pts.since(f.pts).abs() <= MAX_FRAME_TICKS)
        .ok_or(Error::FrameMissing(target.pts))?;
    if let Some(filter) = filter {
        filter(&mut frame);
    }
    let frame = downsample_half(frame);
    let read_before = end_offset_for(buffer, video_pid, start.offset, start.pts, frame.pts);
    let target_time = buffer.with_index(|index| index.broadcast_time(frame.pts));
    let caption_target = Target {
        pts: frame.pts,
        read_before,
    };
    let captions = caption::extract(
        buffer,
        video_pid,
        caption_target,
        Duration::ZERO,
        caption_pid,
        caption_language,
        &stop,
    );
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    Ok(Session {
        frames: vec![frame],
        selected: 0,
        target_time,
        read_before,
        captions,
    })
}

/// Like [`open_preview_session`], but never waits for future live frames to arrive and aborts
/// immediately when `stop` is set. Used for responsive timeshift seeking inside the capture window.
pub fn open_preview_session_immediate(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    stop: Arc<AtomicBool>,
) -> Result<Session, Error> {
    open_preview_session_immediate_with_caption(buffer, target, window, stop, None, 0, None)
}

/// Like [`open_preview_session_immediate`], with the captions of `caption_pid` in
/// `caption_language` and `filter`, as in [`open_preview_session_with_caption`].
pub fn open_preview_session_immediate_with_caption(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    stop: Arc<AtomicBool>,
    caption_pid: Option<marin_ts::Pid>,
    caption_language: u8,
    filter: Option<&FrameFilter>,
) -> Result<Session, Error> {
    open_preview_session_immediate_with_tracks(
        buffer,
        target,
        window,
        stop,
        None,
        caption_pid,
        caption_language,
        filter,
    )
}

/// Like [`open_preview_session_immediate_with_caption`], with the pictures of the video on
/// `video_pid` (`None`: the first video stream). `target` is a frame of that video.
#[allow(clippy::too_many_arguments)]
pub fn open_preview_session_immediate_with_tracks(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    stop: Arc<AtomicBool>,
    video_pid: Option<marin_ts::Pid>,
    caption_pid: Option<marin_ts::Pid>,
    caption_language: u8,
    filter: Option<&FrameFilter>,
) -> Result<Session, Error> {
    let pick = CaptionPick {
        pid: caption_pid,
        language: caption_language,
    };
    open_session_with(
        buffer,
        target,
        window,
        Mode {
            video_pid,
            ..Mode::IMMEDIATE
        },
        pick,
        stop,
        filtered(filter, downsample_half),
    )
}

/// How a session waits for live data and resolves its target.
#[derive(Clone, Copy)]
struct Mode {
    /// The video the target is a frame of; `None` is the first one.
    video_pid: Option<marin_ts::Pid>,
    wait_after: bool,
    allow_nearest_target: bool,
}

impl Mode {
    const FULL: Mode = Mode {
        video_pid: None,
        wait_after: true,
        allow_nearest_target: false,
    };
    const IMMEDIATE: Mode = Mode {
        video_pid: None,
        wait_after: false,
        allow_nearest_target: true,
    };
}

/// Which caption stream and language a session reads.
#[derive(Clone, Copy, Default)]
struct CaptionPick {
    pid: Option<marin_ts::Pid>,
    language: u8,
}

/// Decodes a single half-resolution progressive preview directly from `keyframe_offset` without
/// running bwdif, for real-time scrubbing over the ring buffer.
pub fn decode_keyframe_preview(
    buffer: &RingBuffer,
    keyframe_offset: u64,
    stop: Arc<AtomicBool>,
) -> Result<VideoFrame, Error> {
    decode_keyframe_preview_with_video(buffer, keyframe_offset, None, stop)
}

/// Like [`decode_keyframe_preview`], from the video on `video_pid` (`None`: the first video
/// stream). `keyframe_offset` is a keyframe of that video.
pub fn decode_keyframe_preview_with_video(
    buffer: &RingBuffer,
    keyframe_offset: u64,
    video_pid: Option<marin_ts::Pid>,
    stop: Arc<AtomicBool>,
) -> Result<VideoFrame, Error> {
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let stream = buffer.stream(keyframe_offset, AtEnd::Stop)?;
    decode_keyframe_preview_reader_with_video(stream, video_pid, stop)
}

/// Like [`decode_keyframe_preview`], from a reader of the stream at a keyframe (its PAT and PMT
/// first), for scrub previews of a recording outside any buffer.
pub fn decode_keyframe_preview_reader<R: std::io::Read + Send + 'static>(
    reader: R,
    stop: Arc<AtomicBool>,
) -> Result<VideoFrame, Error> {
    decode_keyframe_preview_reader_with_video(reader, None, stop)
}

/// Like [`decode_keyframe_preview_reader`], from the video on `video_pid` (`None`: the first video
/// stream).
pub fn decode_keyframe_preview_reader_with_video<R: std::io::Read + Send + 'static>(
    reader: R,
    video_pid: Option<marin_ts::Pid>,
    stop: Arc<AtomicBool>,
) -> Result<VideoFrame, Error> {
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let frame = match marin_media::decode_first_frame_for_pid(reader, video_pid, stop.clone()) {
        Ok(frame) => frame,
        Err(_) if stop.load(Ordering::Acquire) => return Err(Error::Cancelled),
        Err(e) => return Err(Error::Decode(e)),
    };
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let frame = frame.ok_or(Error::FrameMissing(Pts90k::new(0)))?;
    Ok(downsample_half_field(frame))
}

/// Decodes only the GOP containing `target.pts` at full resolution, returning the exact
/// [`VideoFrame`] for `target.pts`.
pub fn decode_frame(buffer: &RingBuffer, target: Target) -> Result<VideoFrame, Error> {
    decode_frame_with(buffer, target, None)
}

/// [`decode_frame`], with the frame through `filter`.
pub fn decode_frame_with(buffer: &RingBuffer, target: Target, filter: Option<&FrameFilter>) -> Result<VideoFrame, Error> {
    decode_frame_with_video(buffer, target, None, filter)
}

/// [`decode_frame_with`], from the video on `video_pid` (`None`: the first video stream). `target`
/// is a frame of that video.
pub fn decode_frame_with_video(
    buffer: &RingBuffer,
    target: Target,
    video_pid: Option<marin_ts::Pid>,
    filter: Option<&FrameFilter>,
) -> Result<VideoFrame, Error> {
    // Step back at least one coded frame so bwdif has temporal context even when `target.pts`
    // sits directly on a keyframe boundary.
    let (video_pid, start) = buffer.with_index(|index| {
        let pid = video_with(index, video_pid, &target);
        start_point(index, pid, &target, MAX_FRAME_TICKS).map(|start| (pid, start))
    })?;
    let mut found: Option<VideoFrame> = None;
    let mut prev_pts: Option<Pts90k> = None;
    let stream = buffer.stream(start.offset, AtEnd::Stop)?;
    marin_media::decode_video_for_pid_cancelable(stream, video_pid, Arc::default(), |frame| {
        if frame.pts.since(start.pts) < 0 {
            return true;
        }
        if prev_pts.is_some_and(|last| frame.pts.since(last).abs() > MAX_STEP_TICKS) {
            return false;
        }
        prev_pts = Some(frame.pts);
        if frame.pts == target.pts {
            found = Some(frame);
            return false;
        }
        frame.pts.since(target.pts) <= MAX_FRAME_TICKS
    })?;
    let mut frame = found.ok_or(Error::FrameMissing(target.pts))?;
    if let Some(filter) = filter {
        filter(&mut frame);
    }
    Ok(frame)
}

fn open_session_with(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    mode: Mode,
    caption: CaptionPick,
    stop: Arc<AtomicBool>,
    mut transform: impl FnMut(VideoFrame) -> VideoFrame,
) -> Result<Session, Error> {
    let Mode {
        video_pid,
        wait_after,
        allow_nearest_target,
    } = mode;
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let window_ticks = (window.as_secs_f64() * Pts90k::HZ as f64) as i64;
    if wait_after {
        wait_for_window(buffer, video_pid, target.pts, window_ticks, window * 2, &stop);
    }
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let (video_pid, start, target_time) = buffer.with_index(|index| {
        let pid = video_with(index, video_pid, &target);
        Ok::<_, Error>((
            pid,
            start_point(index, pid, &target, window_ticks)?,
            index.broadcast_time(target.pts),
        ))
    })?;
    let cap = (window.as_secs_f64() * 2.0 * MAX_FIELDS_PER_SEC) as usize
        + 2 * MAX_FIELDS_PER_SEC as usize;
    let mut frames: Vec<VideoFrame> = Vec::new();
    let mut span = Span::new(start.pts, target.pts, window_ticks);
    let decode_stop = stop.clone();
    if let Err(e) = marin_media::decode_video_for_pid_cancelable(
        buffer.stream(start.offset, AtEnd::Stop)?,
        video_pid,
        decode_stop,
        |frame| {
            if stop.load(Ordering::Acquire) {
                return false;
            }
            match span.take(frame.pts) {
                Take::Skip => true,
                Take::Stop => false,
                Take::Keep => {
                    frames.push(transform(frame));
                    frames.len() < cap
                }
            }
        },
    ) {
        if stop.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        return Err(Error::Decode(e));
    }
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let selected = match frames.iter().position(|f| f.pts == target.pts) {
        Some(idx) => idx,
        None if allow_nearest_target && !frames.is_empty() => (0..frames.len())
            .min_by_key(|&i| target.pts.since(frames[i].pts).unsigned_abs())
            .expect("non-empty"),
        None => return Err(Error::FrameMissing(target.pts)),
    };
    let last_pts = frames.last().expect("selected is in bounds").pts;
    let read_before = end_offset_for(buffer, video_pid, start.offset, start.pts, last_pts);
    let caption_target = Target {
        pts: frames[selected].pts,
        read_before,
    };
    let captions = caption::extract(
        buffer,
        video_pid,
        caption_target,
        window,
        caption.pid,
        caption.language,
        &stop,
    );
    if stop.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    Ok(Session {
        frames,
        selected,
        target_time,
        read_before,
        captions,
    })
}

/// What a session does with a decoded picture.
#[derive(Debug, PartialEq, Eq)]
enum Take {
    Skip,
    Keep,
    Stop,
}

/// The pictures a session keeps, in display order: from one frame before `target - window` to one
/// frame past `target + window`, ending at a timestamp jump. The keyframe may sit well before the
/// window in a long GOP; its pictures are decoded but not kept, so they never fill the cap before
/// the target arrives.
struct Span {
    start: Pts90k,
    target: Pts90k,
    window: i64,
    prev: Option<Pts90k>,
}

impl Span {
    fn new(start: Pts90k, target: Pts90k, window: i64) -> Self {
        Span { start, target, window, prev: None }
    }

    fn take(&mut self, pts: Pts90k) -> Take {
        // Pictures before the keyframe (an open GOP's leading B pictures) cannot be decoded.
        if pts.since(self.start) < 0 {
            return Take::Skip;
        }
        // One frame past the window, so a step of `window` from the target stays inside.
        if pts.since(self.target) > self.window + MAX_FRAME_TICKS
            || self.prev.is_some_and(|prev| pts.since(prev).abs() > MAX_STEP_TICKS)
        {
            return Take::Stop;
        }
        self.prev = Some(pts);
        if self.target.since(pts) > self.window + MAX_FRAME_TICKS {
            return Take::Skip;
        }
        Take::Keep
    }
}

/// `then` after `filter`.
fn filtered(filter: Option<&FrameFilter>, then: fn(VideoFrame) -> VideoFrame) -> impl FnMut(VideoFrame) -> VideoFrame + '_ {
    move |mut frame| {
        if let Some(filter) = filter {
            filter(&mut frame);
        }
        then(frame)
    }
}

fn downsample_half(frame: VideoFrame) -> VideoFrame {
    let out_w = (frame.width as usize / 2) & !1;
    let out_h = (frame.height as usize / 2) & !1;
    if out_w == 0 || out_h == 0 {
        return frame;
    }
    let [y, u, v] = &frame.planes;
    VideoFrame {
        pts: frame.pts,
        width: out_w as u32,
        height: out_h as u32,
        sar: frame.sar,
        color: frame.color,
        planes: [
            downsample_plane_half(y, out_w, out_h),
            downsample_plane_half(u, out_w / 2, out_h / 2),
            downsample_plane_half(v, out_w / 2, out_h / 2),
        ],
    }
}

fn downsample_plane_half(plane: &Plane, out_w: usize, out_h: usize) -> Plane {
    let mut data = Vec::with_capacity(out_w * out_h);
    let stride = plane.stride;
    let src = &plane.data;
    for y in 0..out_h {
        let row0 = &src[(y * 2) * stride..];
        let row1 = &src[(y * 2 + 1) * stride..];
        for x in 0..out_w {
            let sx = x * 2;
            let sum = row0[sx] as u16
                + row0[sx + 1] as u16
                + row1[sx] as u16
                + row1[sx + 1] as u16;
            data.push(((sum + 2) >> 2) as u8);
        }
    }
    Plane {
        data,
        stride: out_w,
    }
}

/// Downsamples a raw (possibly interlaced) video frame to half resolution by taking only even rows
/// (top field) and averaging horizontal pairs. Produces a sharp progressive preview without bwdif
/// or interlacing comb artifacts.
fn downsample_half_field(frame: VideoFrame) -> VideoFrame {
    let out_w = (frame.width as usize / 2) & !1;
    let out_h = (frame.height as usize / 2) & !1;
    if out_w == 0 || out_h == 0 {
        return frame;
    }
    let [y, u, v] = &frame.planes;
    VideoFrame {
        pts: frame.pts,
        width: out_w as u32,
        height: out_h as u32,
        sar: frame.sar,
        color: frame.color,
        planes: [
            downsample_plane_even_rows(y, out_w, out_h),
            downsample_plane_even_rows(u, out_w / 2, out_h / 2),
            downsample_plane_even_rows(v, out_w / 2, out_h / 2),
        ],
    }
}

fn downsample_plane_even_rows(plane: &Plane, out_w: usize, out_h: usize) -> Plane {
    let mut data = Vec::with_capacity(out_w * out_h);
    let stride = plane.stride;
    let src = &plane.data;
    for y in 0..out_h {
        let row = &src[(y * 2) * stride..];
        for x in 0..out_w {
            let sx = x * 2;
            let avg = (row[sx] as u16 + row[sx + 1] as u16 + 1) >> 1;
            data.push(avg as u8);
        }
    }
    Plane {
        data,
        stride: out_w,
    }
}

/// Live playback shows pictures soon after they arrive, so the window after the target may still be
/// on its way. Waits until the buffer holds a picture past it, the buffer closes (the end of a file
/// or a dropped stream), or `timeout` runs out, as it does when the buffer has stopped growing or
/// jumped back after the target.
fn wait_for_window(buffer: &RingBuffer, video_pid: Option<marin_ts::Pid>, target: Pts90k, window: i64, timeout: Duration, stop: &AtomicBool) {
    let deadline = Instant::now() + timeout;
    let held = || buffer.with_index(|index| index.frames_for_pid(video_pid).next_back().is_some_and(|f| f.pts.since(target) > window + MAX_FRAME_TICKS));
    while !stop.load(Ordering::Acquire) && !held() && !buffer.is_closed() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `pid` if the index holds the target's picture on it, else the first video: a picked track that
/// left the programme plays as the main one.
fn video_with(index: &StreamIndex, pid: Option<marin_ts::Pid>, target: &Target) -> Option<marin_ts::Pid> {
    pid.filter(|_| index.locate_for_pid(pid, target.pts, target.read_before).is_some())
}

fn end_offset_for(
    buffer: &RingBuffer,
    video_pid: Option<marin_ts::Pid>,
    start_offset: u64,
    start_pts: Pts90k,
    last_pts: Pts90k,
) -> u64 {
    buffer.with_index(|index| end_offset_in_index(index.frames_for_pid(video_pid), start_offset, start_pts, last_pts))
}

fn end_offset_in_index<'a>(frames: impl Iterator<Item = &'a IndexEntry>, start_offset: u64, start_pts: Pts90k, last_pts: Pts90k) -> u64 {
    let mut prev_pts = start_pts;
    let mut end_offset = start_offset.saturating_add(1);
    let mut past = 0usize;
    for f in frames.skip_while(|f| f.offset < start_offset) {
        if f.pts.since(prev_pts).abs() > MAX_STEP_TICKS {
            break;
        }
        prev_pts = f.pts;
        if f.pts.since(last_pts) > MAX_FRAME_TICKS {
            past += 1;
            if past > MAX_REORDER {
                break;
            }
            continue;
        }
        past = 0;
        end_offset = end_offset.max(f.offset.saturating_add(1));
    }
    end_offset
}

/// Where to start decoding: walking back from the read position, find the coded frame that shows
/// the target, then the latest keyframe at or before `target - window`. If the walk reaches a
/// timestamp jump or the start of the buffer first, the earliest keyframe it passed.
fn start_point(index: &StreamIndex, video_pid: Option<marin_ts::Pid>, target: &Target, window: i64) -> Result<IndexEntry, Error> {
    let mut back = index
        .frames_for_pid(video_pid)
        .rev()
        .skip_while(|f| f.offset >= target.read_before)
        .skip_while(|f| !(0..MAX_FRAME_TICKS).contains(&target.pts.since(f.pts)));
    let found = *back.next().ok_or(Error::NotInBuffer(target.pts))?;
    let wanted = target.pts.add_ticks(-window);
    let (mut earliest, mut newer) = (None, found.pts);
    for f in std::iter::once(&found).chain(back) {
        if f.pts.since(newer).abs() > MAX_STEP_TICKS {
            break;
        }
        newer = f.pts;
        if f.keyframe && target.pts.since(f.pts) >= 0 {
            earliest = Some(*f);
            if wanted.since(f.pts) >= 0 {
                break;
            }
        }
    }
    earliest.ok_or(Error::NoKeyframe(target.pts))
}

#[cfg(test)]
mod tests {
    use marin_ts::{ElementaryStream, Pes, Pid, Pmt, StreamKind, TsEvent, VideoCodec};

    use super::*;

    fn build_index(frames: &[(u64, u64, bool)]) -> StreamIndex {
        let video_pid = Pid::new(0x100);
        let mut idx = StreamIndex::new();
        idx.push(&TsEvent::Pmt(Pmt {
            program: 1,
            pcr_pid: video_pid,
            streams: vec![ElementaryStream {
                pid: video_pid,
                stream_type: 0x1B,
                component_tag: Some(0),
                kind: StreamKind::Video(VideoCodec::H264),
            }],
        }));
        for &(offset, pts, keyframe) in frames {
            idx.push(&TsEvent::Pes(Pes {
                pid: video_pid,
                offset,
                pts: Some(Pts90k::new(pts)),
                dts: None,
                random_access: keyframe,
            }));
        }
        idx
    }

    #[test]
    fn end_offset_covers_ibbpbbp_b_frames_past_reference_picture() {
        // Stream order: I0=0, P3=9009, B1=3003, B2=6006, P6=18018, B4=12012, B5=15015, P9=27027.
        let idx = build_index(&[
            (100, 0, true),
            (200, 9009, false),
            (300, 3003, false),
            (400, 6006, false),
            (500, 18018, false),
            (600, 12012, false),
            (700, 15015, false),
            (800, 27027, false),
            (900, 21021, false),
            (1000, 24024, false),
        ]);
        // Target is B4 (12012): P6 (18018) appears before B4 in stream order and exceeds
        // last_pts + MAX_FRAME_TICKS, so end_offset must scan past P6 and include B4 (offset 600).
        let read_before = end_offset_in_index(idx.frames(), 100, Pts90k::new(0), Pts90k::new(12012));
        assert!(read_before > 600, "read_before={read_before} must cover B4 at offset 600");
        assert!(read_before <= 800, "read_before={read_before} must not include P9 at offset 800");
        let located = idx.locate(Pts90k::new(12012), read_before).unwrap();
        assert_eq!(located.offset, 600);
    }

    #[test]
    fn end_offset_covers_three_b_frame_reorder_and_stops_after_max_reorder() {
        // 3-B-frame pyramid: I0, P4, B1, B2, B3, P8, B5, B6, B7, then > MAX_REORDER later frames.
        let mut frames = vec![
            (100, 0, true),
            (200, 12012, false),
            (300, 3003, false),
            (400, 6006, false),
            (500, 9009, false),
            (600, 24024, false),
            (700, 15015, false),
            (800, 18018, false),
            (900, 21021, false),
        ];
        for i in 0..(MAX_REORDER + 5) {
            frames.push((1000 + i as u64 * 100, 27027 + i as u64 * 3003, false));
        }
        // A frame way after MAX_REORDER consecutive future frames that happens to have low PTS
        // shouldn't be reached because the scan stopped after MAX_REORDER.
        frames.push((99_000, 15015, false));
        let idx = build_index(&frames);

        // Target is B5 (15015): P8 (24024) precedes B5 in decode order.
        let read_before = end_offset_in_index(idx.frames(), 100, Pts90k::new(0), Pts90k::new(15015));
        assert_eq!(read_before, 801);
        assert_eq!(idx.locate(Pts90k::new(15015), read_before).unwrap().offset, 700);
    }

    #[test]
    fn a_session_skips_long_gop_pictures_before_its_window_and_stops_after_it() {
        let field = 1501;
        let target = Pts90k::new(900_000);
        let window = Pts90k::HZ as i64;
        let mut span = Span::new(Pts90k::new(0), target, window);
        // Five seconds of pictures from the keyframe to the window are decoded, not kept.
        let pre_roll = (0..).map(|i| Pts90k::new(i * field)).take_while(|p| target.since(*p) > window + MAX_FRAME_TICKS);
        assert!(pre_roll.map(|p| span.take(p)).all(|t| t == Take::Skip));
        assert_eq!(span.take(target.add_ticks(-window)), Take::Keep);
        assert_eq!(span.take(target), Take::Keep);
        assert_eq!(span.take(target.add_ticks(window)), Take::Keep);
        assert_eq!(span.take(target.add_ticks(window + MAX_FRAME_TICKS + 1)), Take::Stop);
    }

    #[test]
    fn a_session_stops_at_a_timestamp_jump_even_among_skipped_pictures() {
        let target = Pts90k::new(900_000);
        let mut span = Span::new(Pts90k::new(0), target, Pts90k::HZ as i64);
        assert_eq!(span.take(Pts90k::new(0)), Take::Skip);
        assert_eq!(span.take(Pts90k::new(2 * Pts90k::HZ)), Take::Stop);
    }

    #[test]
    fn waiting_for_the_window_ends_at_once_when_the_buffer_is_closed() {
        let path = std::env::temp_dir().join(format!("marin-capture-wait-{}.buf", std::process::id()));
        let (writer, buffer) = marin_buffer::create(&path, std::num::NonZeroU64::new(16).unwrap()).unwrap();
        let stop = AtomicBool::new(false);
        let open_wait = Instant::now();
        wait_for_window(&buffer, None, Pts90k::new(0), 0, Duration::from_millis(100), &stop);
        assert!(open_wait.elapsed() >= Duration::from_millis(100));

        drop(writer);
        let closed_wait = Instant::now();
        wait_for_window(&buffer, None, Pts90k::new(0), 0, Duration::from_secs(10), &stop);
        assert!(closed_wait.elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn end_offset_stops_immediately_at_pts_jump() {
        // Lap 1 ends at 900_000 (10 s) after P6; lap 2 immediately jumps back to 0.
        let idx = build_index(&[
            (100, 891_000, true),
            (200, 900_009, false),
            (300, 894_003, false),
            (400, 897_006, false),
            // Next lap: PTS jumps backward by > MAX_STEP_TICKS.
            (500, 0, true),
            (600, 3003, false),
        ]);
        let read_before = end_offset_in_index(idx.frames(), 100, Pts90k::new(891_000), Pts90k::new(894_003));
        assert_eq!(read_before, 401, "must not cross PTS jump into lap 2 at offset 500");
    }
}
