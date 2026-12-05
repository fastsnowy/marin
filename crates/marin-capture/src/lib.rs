//! Frame capture from the ring buffer: decode the frames around one PTS exactly as playback
//! showed them, then save one as a 1920x1080 PNG with metadata and copy it to the clipboard.
//! Plugins run during the save through a resolved [`marin_plugin_host::Pipeline`].
//! No GPUI here, so all of it runs headless in tests.

mod save;
mod template;

use std::fmt;
use std::time::{Duration, Instant};

use jiff::SignedDuration;
use marin_buffer::{AtEnd, ReadError, RingBuffer};
use marin_core::{Plane, Pts90k, VideoFrame};
use marin_ts::{IndexEntry, StreamIndex};

pub use jiff::Timestamp;
pub use save::{
    DEFAULT_JPEG_QUALITY, DEFAULT_SINK_TEMP_TTL, Format, MAX_JPEG_QUALITY, MIN_JPEG_QUALITY, Meta,
    OutputSize, SaveOptions, Saved, Sent, cleanup_stale_sink_files, copy_to_clipboard, default_dir,
    file_name, render_with, sanitize, save, save_with, send_with,
};
pub use template::{DEFAULT_TEMPLATE, DEFAULT_TIME_FMT, NameTemplate, TemplateError};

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
}

impl Session {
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

/// Decodes from the keyframe at or before `target.pts - window` to `target.pts + window`, or as
/// far as the buffer and the stretch without a timestamp jump allow, through
/// [`marin_media::decode_video`]: the same decoder and bwdif as playback, so the frame that was
/// on screen is in the session.
pub fn open_session(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
) -> Result<Session, Error> {
    open_session_with(buffer, target, window, |frame| frame)
}

/// Like [`open_session`], but downsamples each decoded frame to half width and half height as it
/// arrives, reducing session memory by ~75% for interactive scrubbing. Use [`decode_frame`] to
/// decode the chosen field at full resolution when saving or copying.
pub fn open_preview_session(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
) -> Result<Session, Error> {
    open_session_with(buffer, target, window, downsample_half)
}

/// Decodes only the GOP containing `target.pts` at full resolution, returning the exact
/// [`VideoFrame`] for `target.pts`.
pub fn decode_frame(buffer: &RingBuffer, target: Target) -> Result<VideoFrame, Error> {
    // Step back at least one coded frame so bwdif has temporal context even when `target.pts`
    // sits directly on a keyframe boundary.
    let start = buffer.with_index(|index| start_point(index, &target, MAX_FRAME_TICKS))?;
    let mut found: Option<VideoFrame> = None;
    let mut prev_pts: Option<Pts90k> = None;
    marin_media::decode_video(buffer.stream(start.offset, AtEnd::Stop)?, |frame| {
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
    found.ok_or(Error::FrameMissing(target.pts))
}

fn open_session_with(
    buffer: &RingBuffer,
    target: Target,
    window: Duration,
    mut transform: impl FnMut(VideoFrame) -> VideoFrame,
) -> Result<Session, Error> {
    let window_ticks = (window.as_secs_f64() * Pts90k::HZ as f64) as i64;
    wait_for_window(buffer, target.pts, window_ticks, window * 2);
    let (start, target_time) = buffer.with_index(|index| {
        Ok::<_, Error>((
            start_point(index, &target, window_ticks)?,
            index.broadcast_time(target.pts),
        ))
    })?;
    let cap = (window.as_secs_f64() * 2.0 * MAX_FIELDS_PER_SEC) as usize
        + 2 * MAX_FIELDS_PER_SEC as usize;
    let mut frames: Vec<VideoFrame> = Vec::new();
    marin_media::decode_video(buffer.stream(start.offset, AtEnd::Stop)?, |frame| {
        // Pictures before the keyframe (an open GOP's leading B pictures) cannot be decoded.
        if frame.pts.since(start.pts) < 0 {
            return true;
        }
        // One frame past the window, so a step of `window` from the target stays inside.
        if frame.pts.since(target.pts) > window_ticks + MAX_FRAME_TICKS
            || frames
                .last()
                .is_some_and(|last| frame.pts.since(last.pts).abs() > MAX_STEP_TICKS)
        {
            return false;
        }
        frames.push(transform(frame));
        frames.len() < cap
    })?;
    let selected = frames
        .iter()
        .position(|f| f.pts == target.pts)
        .ok_or(Error::FrameMissing(target.pts))?;
    let last_pts = frames.last().expect("selected is in bounds").pts;
    let read_before = buffer.with_index(|index| {
        let mut prev_pts = start.pts;
        let mut end_offset = start.offset.saturating_add(1);
        for f in index.frames().skip_while(|f| f.offset < start.offset) {
            if f.pts.since(prev_pts).abs() > MAX_STEP_TICKS {
                break;
            }
            prev_pts = f.pts;
            if f.pts.since(last_pts) > MAX_FRAME_TICKS {
                break;
            }
            end_offset = end_offset.max(f.offset.saturating_add(1));
        }
        end_offset
    });
    Ok(Session {
        frames,
        selected,
        target_time,
        read_before,
    })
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

/// Live playback shows pictures soon after they arrive, so the window after the target may still be
/// on its way. Waits until the buffer holds a picture past it, or `timeout` runs out, as it does
/// when the buffer has stopped growing or jumped back after the target.
fn wait_for_window(buffer: &RingBuffer, target: Pts90k, window: i64, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let held = || buffer.with_index(|index| index.frames().next_back().is_some_and(|f| f.pts.since(target) > window + MAX_FRAME_TICKS));
    while !held() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Where to start decoding: walking back from the read position, find the coded frame that shows
/// the target, then the latest keyframe at or before `target - window`. If the walk reaches a
/// timestamp jump or the start of the buffer first, the earliest keyframe it passed.
fn start_point(index: &StreamIndex, target: &Target, window: i64) -> Result<IndexEntry, Error> {
    let mut back = index
        .frames()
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
