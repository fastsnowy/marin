//! What the capture window works on: the decoded session and where it came from, what the bars
//! show of it, and the saves and copies, which run on their own threads.

use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use marin_buffer::RingBuffer;
use marin_capture::{FrameFilter, Meta, Screen as Caption, Session, Target};
use marin_core::Pts90k;
#[cfg(feature = "js")]
use marin_player_core::state::CaptureCaptionMode;
#[cfg(feature = "js")]
use marin_plugins::api::{CaptureCaption, CaptureImage, Enrichment, Program};

/// How long a capture image's file is kept for the app it was handed to.
#[cfg(feature = "js")]
const ACTION_FILE_TTL: std::time::Duration = std::time::Duration::from_secs(600);
/// The most capture image files kept at once: full-size images add up when pressed often.
#[cfg(feature = "js")]
const ACTION_FILES_KEPT: usize = 8;
use marin_core::{Plane, VideoFrame};
use marin_player_core::keymap::{self, COMMANDS, Command as Key};
use marin_player_core::picker::{SECOND_TICKS, build_burn_options, burns_caption, copy_note, save_note};
use marin_player_core::playback::{clock_label, ms_to_ticks};
use marin_player_core::player::{CaptureReady, CaptureRecording};
use marin_player_core::prefs::{Prefs, effective_caption_font};
use marin_player_core::state::Settings;
use marin_player_core::timeshift::{SECOND, Timeline, elapsed_of, resolve_capture_target_for_pid};
use marin_ts::Pid;
use yuvutils_rs::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

pub const FILMSTRIP_COUNT: usize = 12;
const THUMB_TARGET_WIDTH: usize = 360;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneKind {
    Fresh,
    Jump,
    Expansion,
    Slide,
}

#[derive(Clone)]
pub enum PendingTarget {
    Buffer {
        buffer: RingBuffer,
        target: Target,
        meta: Meta,
        video_pid: Option<Pid>,
        caption_track: (Option<Pid>, u8),
        recording: Option<CaptureRecording>,
    },
    Recording {
        rec: CaptureRecording,
        target_ms: u64,
        buffer_dir: PathBuf,
        meta: Meta,
        video_pid: Option<Pid>,
        caption_track: (Option<Pid>, u8),
    },
}

pub struct Scene {
    pub session: Session,
    pub meta: Meta,
    pub buffer: RingBuffer,
    /// A buffer offset every frame of the session was read before.
    pub read_before: u64,
    /// The video the session is of; `None` is the main one.
    pub video_pid: Option<Pid>,
    pub caption_track: (Option<Pid>, u8),
    /// The filters' generation (`CoreHandle::filter_generation`) its frames were decoded through.
    pub filters: u64,
    /// The whole recording behind `buffer`, when the player plays one with a known duration.
    pub recording: Option<CaptureRecording>,
    pub kind: SceneKind,
    /// Generation from `LOADS` that produced this scene, used to discard superseded deliveries.
    pub load_id: u64,
    /// Half-window (ms) of an in-flight background expansion for `load_id` while this scene holds
    /// only the initial target frame.
    pub expanding_window_ms: Option<f64>,
}

impl Scene {
    pub fn from_ready(ready: CaptureReady, filters: u64, kind: SceneKind, load_id: u64) -> Self {
        let expanding_window_ms = ready.expand.as_ref().map(|e| e.window.as_secs_f64() * 1000.0);
        let CaptureReady { session, meta, buffer, video_pid, caption_pid, caption_language, recording, .. } = ready;
        let read_before = session.read_before();
        Scene {
            session,
            meta,
            buffer,
            read_before,
            video_pid,
            caption_track: (caption_pid, caption_language),
            filters,
            recording,
            kind,
            load_id,
            expanding_window_ms,
        }
    }

    /// Finds the frame index matching `pts`, falling back to the nearest PTS in the session.
    pub fn index_for_pts(&self, pts: Pts90k) -> usize {
        if let Some(idx) = self.session.frames.iter().position(|f| f.pts == pts) {
            return idx;
        }
        (0..self.session.frames.len())
            .min_by_key(|&i| pts.since(self.session.frames[i].pts).unsigned_abs())
            .unwrap_or(self.session.selected)
    }

    /// Sub-millisecond position of every frame in `session.frames` on the scene's domain axis.
    pub fn all_frame_ms(&self) -> Vec<f64> {
        let frames = &self.session.frames;
        if frames.is_empty() {
            return Vec::new();
        }
        let anchor = self.buffer.with_index(|idx| {
            let sel = self.session.selected.min(frames.len() - 1);
            std::iter::once(sel)
                .chain(0..frames.len())
                .find_map(|i| Some((i, elapsed_of(idx, self.video_pid, self.target(i))?)))
        });
        if let Some(rec) = &self.recording {
            let duration = rec.probe.duration_ms as f64;
            return match anchor {
                Some((ai, a_elapsed)) => {
                    let a_pts = frames[ai].pts;
                    frames
                        .iter()
                        .map(|f| {
                            let elapsed = a_elapsed + f.pts.since(a_pts);
                            (rec.base_elapsed_ms as f64 + elapsed as f64 * 1000.0 / SECOND as f64)
                                .clamp(0.0, duration)
                        })
                        .collect()
                }
                None => frames
                    .iter()
                    .map(|f| (marin_ts::seek::elapsed_ms(&rec.probe, f.pts) as f64).clamp(0.0, duration))
                    .collect(),
            };
        }
        let (ai, a_elapsed) = anchor.unwrap_or_else(|| {
            let fallback = Timeline::read(&self.buffer, None).map_or(0, |t| t.at);
            (self.session.selected.min(frames.len() - 1), fallback)
        });
        let a_pts = frames[ai].pts;
        frames
            .iter()
            .map(|f| (a_elapsed + f.pts.since(a_pts)) as f64 / 90.0)
            .collect()
    }

    /// Full timeline `[domain_start_ms, domain_end_ms]` for this scene.
    pub fn domain_ms(&self, timeline: Option<Timeline>) -> (f64, f64) {
        if let Some(rec) = &self.recording {
            return (0.0, rec.probe.duration_ms.max(1) as f64);
        }
        if let Some(t) = timeline {
            let start = t.oldest as f64 / 90.0;
            let end = (t.live as f64 / 90.0).max(start + 1.0);
            return (start, end);
        }
        let ms = self.all_frame_ms();
        match (ms.first(), ms.last()) {
            (Some(&a), Some(&b)) => (a, b.max(a + 1.0)),
            _ => (0.0, 1000.0),
        }
    }

    /// Where frame `index` is in the buffer.
    pub fn target(&self, index: usize) -> Target {
        Target { pts: self.session.frames[index].pts, read_before: self.read_before }
    }

    pub fn len(&self) -> usize {
        self.session.frames.len()
    }

    /// The frame `by` away from `from`, kept inside the session.
    pub fn step(&self, from: usize, by: Move) -> usize {
        match by {
            Move::Frame(n) => step_frames(from, n, self.len()),
            Move::Second(n) => self.session.step_by_time(from, n * SECOND_TICKS),
        }
    }

    /// The caption shown with frame `index`, when it has text.
    pub fn caption(&self, index: usize) -> Option<Arc<Caption>> {
        let pts = self.session.frames.get(index)?.pts;
        self.session.captions().shared_at(pts).filter(|s| !s.runs.is_empty()).cloned()
    }

    /// The metadata a save of frame `index` writes: its own broadcast time when the stream has one.
    pub fn meta_at(&self, index: usize) -> Meta {
        let mut meta = self.meta.clone();
        meta.broadcast_time = self.session.broadcast_time(index).or(meta.broadcast_time);
        meta
    }

    /// Frame `index` and timeline viewport bounds as plugins see them (`State.capture`).
    #[cfg(feature = "js")]
    pub fn selection(
        &self,
        index: usize,
        shuttle_rate: f64,
        view_range_ms: (f64, f64),
        domain_ms: (f64, f64),
    ) -> marin_plugins::api::CaptureSelection {
        let info = self.info(index);
        let (view_start_ms, view_end_ms) = (view_range_ms.0, view_range_ms.1.max(view_range_ms.0));
        let (domain_start_ms, domain_end_ms) = (domain_ms.0, domain_ms.1.max(domain_ms.0));
        marin_plugins::api::CaptureSelection {
            index: info.index as u32,
            count: info.total as u32,
            offset_ms: info.rel as f64 / 90.0,
            position_ms: self.position_ms(index).map(|(p, _)| p as f64),
            broadcast_time_ms: self.meta_at(index).broadcast_time.map(|t| t.as_millisecond() as f64),
            shuttle_rate,
            view_start_ms,
            view_end_ms,
            domain_start_ms,
            domain_end_ms,
            zoom_span_ms: Some((view_end_ms - view_start_ms).max(0.0)),
            ..Default::default()
        }
    }

    /// Frame `index`'s position and the duration of the whole recording, in ms.
    pub fn position_ms(&self, index: usize) -> Option<(u64, u64)> {
        let rec = self.recording.as_ref()?;
        let duration = rec.probe.duration_ms;
        let frame = self.session.frames.get(index)?;
        // The frame itself, not `Timeline::read`, which falls back to the live edge once the
        // buffer has wrapped past `read_before`; then its PTS from the probe's start places it.
        let located = self.buffer.with_index(|i| elapsed_of(i, self.video_pid, self.target(index)));
        let pos = match located {
            Some(elapsed) => (rec.base_elapsed_ms as i64 + elapsed * 1000 / SECOND).max(0) as u64,
            None => marin_ts::seek::elapsed_ms(&rec.probe, frame.pts),
        };
        Some((pos.min(duration), duration))
    }

    /// The buffer around frame `index`, for the timeshift bar; `None` for a recording, whose bar
    /// shows the whole recording instead.
    pub fn timeline(&self, index: usize) -> Option<Timeline> {
        if self.recording.is_some() {
            return None;
        }
        Timeline::read_for_pid(&self.buffer, self.video_pid, Some((self.session.frames.get(index)?.pts, self.read_before)))
    }

    pub fn info(&self, index: usize) -> Info {
        let frames = &self.session.frames;
        let origin = self.session.selected;
        let origin_pts = frames[origin].pts;
        Info {
            index,
            total: frames.len(),
            origin,
            pts: frames[index].pts.ticks(),
            rel: frames[index].pts.since(origin_pts),
            first: frames[0].pts.since(origin_pts),
            last: frames[frames.len() - 1].pts.since(origin_pts),
            caption_here: self.caption(index).is_some(),
            any_captions: self.session.has_any_captions(),
        }
    }

    /// What a save or copy of frame `index` needs, with `settings` as they are now and the
    /// player's `filter`.
    pub fn job(&self, index: usize, settings: &Settings, out: Option<PathBuf>, filter: Option<FrameFilter>) -> Job {
        Job {
            source: JobSource::SessionFrame {
                frame: self.session.frames[index].clone(),
                buffer: self.buffer.clone(),
                read_before: self.read_before,
                video_pid: self.video_pid,
                caption: self.caption(index),
                meta: self.meta_at(index),
            },
            filter,
            dir: Prefs::new(settings.clone(), out).capture_dir(),
            settings: settings.clone(),
        }
    }
}

/// Finds the frame index in `frame_ms` closest to `ms`.
pub fn index_for_ms(frame_ms: &[f64], ms: f64) -> usize {
    if frame_ms.is_empty() {
        return 0;
    }
    let pos = frame_ms.partition_point(|&t| t < ms);
    if pos == 0 {
        0
    } else if pos >= frame_ms.len() {
        frame_ms.len() - 1
    } else if (frame_ms[pos] - ms).abs() < (ms - frame_ms[pos - 1]).abs() {
        pos
    } else {
        pos - 1
    }
}

/// The time in ms at fraction `frac` of a recording `duration_ms` long.
pub fn recording_ms(frac: f32, duration_ms: u64) -> u64 {
    (f64::from(frac.clamp(0., 1.)) * duration_ms as f64).round() as u64
}

/// `at_ms / duration_ms` with `at_ms` in the duration's field widths (`05:06 / 30:00`,
/// `0:05:06 / 1:30:00`), so the label keeps its width while it is dragged.
pub fn position_label(at_ms: u64, duration_ms: u64) -> String {
    let total = clock_label(duration_ms);
    let at = clock_label(at_ms.min(duration_ms));
    let at = if duration_ms >= 3_600_000 && at_ms < 3_600_000 { format!("0:{at:0>5}") } else { at };
    format!("{at:0>w$} / {total}", w = total.len())
}

/// The recording times (ms) of the earliest keyframe and the newest frame `buffer` holds.
pub fn recording_span_ms(buffer: &RingBuffer, rec: &CaptureRecording) -> Option<(u64, u64)> {
    let to_ms = |ticks: i64| (rec.base_elapsed_ms as i64 + ticks * 1000 / SECOND).max(0) as u64;
    buffer.with_index(|index| {
        let first_kf = index.frames().find(|f| f.keyframe)?;
        let (_, newest) = index.elapsed_span()?;
        Some((to_ms(first_kf.elapsed), to_ms(newest)))
    })
}

/// How far before the recording's end its last frame may be: the probe ends at the greatest PTS
/// of any picture near the end, a buffer at the newest picture it indexed.
const END_SLACK_MS: u64 = 500;

/// Whether `buffer` already holds a session around `target_ms`: a keyframe at or before the
/// before-margin (or the recording's start) and frames past the after-margin (or near the end).
pub fn recording_buffer_covers(buffer: &RingBuffer, rec: &CaptureRecording, target_ms: u64, window_ms: u64) -> bool {
    let Some((first_kf_ms, newest_ms)) = recording_span_ms(buffer, rec) else { return false };
    let before = (rec.base_elapsed_ms == 0 && buffer.retained().start == 0) || first_kf_ms <= target_ms.saturating_sub(window_ms + 1000);
    let after_ms = (target_ms + window_ms + 500).min(rec.probe.duration_ms.saturating_sub(END_SLACK_MS));
    before && newest_ms >= after_ms
}

/// A recording session loaded from its source outside any player buffer, with its scratch buffer.
pub struct LoadedRecording {
    pub session: Session,
    pub buffer: RingBuffer,
    pub recording: CaptureRecording,
}

fn load_recording_slice(
    rec: &CaptureRecording,
    seek_from_ms: u64,
    read_until_ms: u64,
    buffer_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(RingBuffer, CaptureRecording), String> {
    let cancelled = || cancel.load(Ordering::Acquire).then(|| "cancelled".to_owned());
    let duration = rec.probe.duration_ms;
    let seek = marin_ts::seek::seek_keyframe(&*rec.source, &rec.probe, seek_from_ms).map_err(|e| e.to_string())?;
    if let Some(e) = cancelled() {
        return Err(e);
    }
    let needed_ms = read_until_ms.saturating_sub(seek.actual_ms).saturating_add(4000);
    let estimated = rec.probe.total_bytes.saturating_mul(needed_ms).checked_div(duration.max(1)).unwrap_or(0);
    let capacity_bytes = estimated.saturating_mul(2).saturating_add(8 << 20);
    let packets = NonZeroU64::new((capacity_bytes / 188).max(1024)).expect("nonzero packets");
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = format!("marin-cap-{}-{}.buf", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    std::fs::create_dir_all(buffer_dir).map_err(|e| format!("buffer dir: {e}"))?;
    let path = buffer_dir.join(name);
    let created = if seek.byte_offset > 0 && !seek.psi_packets.is_empty() {
        marin_buffer::create_with_psi(&path, packets, &seek.psi_packets)
    } else {
        marin_buffer::create(&path, packets)
    };
    let (mut writer, scratch) = created.map_err(|e| format!("buffer: {e}"))?;
    let need_ticks = ms_to_ticks(read_until_ms.saturating_sub(seek.actual_ms));
    let mut chunk = vec![0u8; 512 * 1024];
    let room = scratch.capacity().saturating_sub(chunk.len() as u64);
    let (mut pos, mut written) = (seek.byte_offset, 0u64);
    loop {
        if let Some(e) = cancelled() {
            return Err(e);
        }
        match rec.source.read_at(pos, &mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                writer.append(&chunk[..n]).map_err(|e| e.to_string())?;
                pos += n as u64;
                written += n as u64;
                let newest = scratch.with_index(|i| i.elapsed_span().map(|(_, newest)| newest));
                if newest.is_some_and(|newest| newest >= need_ticks) || written >= room {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    drop(writer);
    if let Some(e) = cancelled() {
        return Err(e);
    }
    Ok((scratch, CaptureRecording { base_elapsed_ms: seek.actual_ms, ..rec.clone() }))
}

const RECORDING_CAPTION_LOOKBACK_MS: u64 = 20_000;
const RECORDING_CAPTION_LOOKAHEAD_MS: u64 = 1_500;

/// Extracts ARIB captions directly from `rec.source` across `[from_ms, to_ms]` without copying
/// video packets into a scratch ring buffer, so short video slices still find captions emitted up
/// to 20 seconds earlier.
fn extract_recording_caption_timeline(
    rec: &CaptureRecording,
    from_ms: u64,
    to_ms: u64,
    caption: (Option<Pid>, u8),
    cancel: &Arc<AtomicBool>,
) -> Option<marin_capture::CaptionTimeline> {
    let duration = rec.probe.duration_ms.max(1);
    let from_ms = from_ms.min(duration);
    let to_ms = to_ms.max(from_ms).min(duration);
    let seek = marin_ts::seek::seek_keyframe(&*rec.source, &rec.probe, from_ms).ok()?;
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let end_byte = super::thumbs::recording_end_byte(rec, seek.byte_offset, seek.actual_ms, to_ms);
    let max_bytes = end_byte.saturating_sub(seek.byte_offset);
    let mut reader = super::scrub::RecordingReader::new(
        rec.source.clone(),
        seek.byte_offset,
        seek.psi_packets,
        max_bytes,
        cancel.clone(),
    );
    let timeline = marin_capture::extract_caption_timeline_reader(
        &mut reader,
        caption.0,
        caption.1,
        cancel,
    );
    (!cancel.load(Ordering::Acquire) && !reader.had_error()).then_some(timeline)
}

/// Captions read from `rec`'s source from 20 seconds before `target`, a frame of the video on
/// `video_pid`, in `buffer` to `after_ms` past
/// it, when `buffer` holds less than those 20 seconds; `None` when its own captions reach back.
pub fn recording_caption_lookback(
    buffer: &RingBuffer,
    rec: &CaptureRecording,
    target: Target,
    video_pid: Option<Pid>,
    after_ms: u64,
    caption: (Option<Pid>, u8),
    cancel: &Arc<AtomicBool>,
) -> Option<marin_capture::CaptionTimeline> {
    let elapsed = buffer.with_index(|i| elapsed_of(i, video_pid, target))?;
    let target_ms = (rec.base_elapsed_ms as i64 + elapsed * 1000 / SECOND).max(0) as u64;
    let from_ms = target_ms.saturating_sub(RECORDING_CAPTION_LOOKBACK_MS);
    let (first_kf_ms, _) = recording_span_ms(buffer, rec)?;
    if (rec.base_elapsed_ms == 0 && buffer.retained().start == 0) || first_kf_ms <= from_ms {
        return None;
    }
    let to_ms = target_ms.saturating_add(after_ms).saturating_add(RECORDING_CAPTION_LOOKAHEAD_MS);
    extract_recording_caption_timeline(rec, from_ms, to_ms, caption, cancel)
}

/// Loads the single target frame around `target_ms` from one GOP (`target_ms - 1500 ms` to
/// `target_ms + 300 ms`) for initial target display and unresolved jump saves, pairing it with a
/// 20-second caption lookback read directly from `rec.source`.
pub fn load_recording_target_fast(
    rec: &CaptureRecording,
    target_ms: u64,
    buffer_dir: &Path,
    video_pid: Option<Pid>,
    caption: (Option<Pid>, u8),
    filter: Option<&FrameFilter>,
    cancel: &Arc<AtomicBool>,
) -> Result<LoadedRecording, String> {
    let target_ms = target_ms.min(rec.probe.duration_ms);
    let (scratch, loaded_rec) = load_recording_slice(
        rec,
        target_ms.saturating_sub(1500),
        target_ms.saturating_add(300),
        buffer_dir,
        cancel,
    )?;
    let target = resolve_capture_target_for_pid(&scratch, video_pid, ms_to_ticks(target_ms.saturating_sub(loaded_rec.base_elapsed_ms)))
        .ok_or("no frame in the loaded slice")?;
    let mut session = marin_capture::open_target_preview_with_tracks(&scratch, target, cancel.clone(), video_pid, caption.0, caption.1, filter)
        .map_err(|e| e.to_string())?;
    if let Some(tl) = extract_recording_caption_timeline(
        rec,
        target_ms.saturating_sub(RECORDING_CAPTION_LOOKBACK_MS),
        target_ms.saturating_add(RECORDING_CAPTION_LOOKAHEAD_MS),
        caption,
        cancel,
    ) {
        session = session.with_captions(tl);
    } else if cancel.load(Ordering::Acquire) {
        return Err("cancelled".to_owned());
    }
    Ok(LoadedRecording { session, buffer: scratch, recording: loaded_rec })
}

/// Loads a session around `target_ms` of `rec`'s recording into a scratch buffer holding the
/// slice from the keyframe at or before `window` (and 1 s) before it. Blocks; checks `cancel`
/// while reading.
#[allow(clippy::too_many_arguments)]
pub fn load_recording_session(
    rec: &CaptureRecording,
    target_ms: u64,
    window: Duration,
    buffer_dir: &Path,
    video_pid: Option<Pid>,
    caption: (Option<Pid>, u8),
    filter: Option<&FrameFilter>,
    cancel: &Arc<AtomicBool>,
) -> Result<LoadedRecording, String> {
    let target_ms = target_ms.min(rec.probe.duration_ms);
    let window_ms = u64::try_from(window.as_millis()).unwrap_or(u64::MAX);
    let (scratch, loaded_rec) = load_recording_slice(
        rec,
        target_ms.saturating_sub(window_ms + 1000),
        target_ms.saturating_add(window_ms + 500),
        buffer_dir,
        cancel,
    )?;
    let target = resolve_capture_target_for_pid(&scratch, video_pid, ms_to_ticks(target_ms.saturating_sub(loaded_rec.base_elapsed_ms)))
        .ok_or("no frame in the loaded slice")?;
    let mut session = marin_capture::open_preview_session_immediate_with_tracks(&scratch, target, window, cancel.clone(), video_pid, caption.0, caption.1, filter)
        .map_err(|e| e.to_string())?;
    if window_ms < RECORDING_CAPTION_LOOKBACK_MS {
        if let Some(tl) = extract_recording_caption_timeline(
            rec,
            target_ms.saturating_sub(RECORDING_CAPTION_LOOKBACK_MS),
            target_ms.saturating_add(window_ms.saturating_add(RECORDING_CAPTION_LOOKAHEAD_MS)),
            caption,
            cancel,
        ) {
            session = session.with_captions(tl);
        } else if cancel.load(Ordering::Acquire) {
            return Err("cancelled".to_owned());
        }
    }
    Ok(LoadedRecording { session, buffer: scratch, recording: loaded_rec })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub index: usize,
    pub total: usize,
    /// The frame that was on screen when the capture opened.
    pub origin: usize,
    pub pts: u64,
    /// Ticks from the origin to the selected frame, to the first and to the last.
    pub rel: i64,
    pub first: i64,
    pub last: i64,
    pub caption_here: bool,
    pub any_captions: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Frame(isize),
    Second(i64),
}

impl Move {
    /// Approximate signed time delta in milliseconds (`59.94p` field rate for frame steps).
    pub fn approx_ms(self) -> f64 {
        match self {
            Move::Frame(n) => n as f64 * (1000.0 / 59.94),
            Move::Second(n) => n as f64 * 1000.0,
        }
    }
}

/// Reports whether an in-flight `±window_ms` session expansion around `origin_ms` covers
/// `goal_ms` inside `domain`, so steps can queue without cancelling the expansion.
pub fn expansion_covers_goal(
    origin_ms: f64,
    window_ms: f64,
    goal_ms: f64,
    domain: (f64, f64),
) -> bool {
    let d_start = domain.0;
    let d_end = domain.1.max(d_start);
    let exp_start = (origin_ms - window_ms).max(d_start);
    let exp_end = (origin_ms + window_ms).min(d_end);
    let margin = 50.0;
    let after_start = exp_start <= d_start + 1.0 || goal_ms >= exp_start + margin;
    let before_end = exp_end >= d_end - 1.0 || goal_ms <= exp_end - margin;
    after_start && before_end
}

pub fn step_frames(from: usize, by: isize, len: usize) -> usize {
    from.saturating_add_signed(by).min(len.saturating_sub(1))
}

/// The capture window's shortcuts from `settings`: those of marin's `Capture && !Search` context.
pub fn bindings(settings: &Settings) -> Vec<(String, Key)> {
    COMMANDS
        .iter()
        .filter(|s| s.context.starts_with("Capture"))
        .flat_map(|s| keymap::effective_keys(settings, s.command).into_iter().filter_map(|k| crate::keys::translate(&k)).map(move |k| (k, s.command)))
        .collect()
}

enum JobSource {
    SessionFrame {
        frame: VideoFrame,
        buffer: RingBuffer,
        read_before: u64,
        video_pid: Option<Pid>,
        caption: Option<Arc<Caption>>,
        meta: Meta,
    },
    PendingBuffer {
        buffer: RingBuffer,
        target: Target,
        video_pid: Option<Pid>,
        caption_track: (Option<Pid>, u8),
        meta: Meta,
        recording: Option<CaptureRecording>,
    },
    PendingRecording {
        rec: CaptureRecording,
        target_ms: u64,
        buffer_dir: PathBuf,
        video_pid: Option<Pid>,
        caption_track: (Option<Pid>, u8),
        meta: Meta,
    },
}

/// A save or copy, taken off the engine thread.
pub struct Job {
    source: JobSource,
    filter: Option<FrameFilter>,
    dir: PathBuf,
    settings: Settings,
}

impl Job {
    /// Builds a save or copy job from an unresolved jump target before its preview session finishes
    /// decoding.
    pub fn from_pending(pending: &PendingTarget, settings: &Settings, out: Option<PathBuf>, filter: Option<FrameFilter>) -> Self {
        let source = match pending {
            PendingTarget::Buffer { buffer, target, meta, video_pid, caption_track, recording } => JobSource::PendingBuffer {
                buffer: buffer.clone(),
                target: *target,
                video_pid: *video_pid,
                caption_track: *caption_track,
                meta: meta.clone(),
                recording: recording.clone(),
            },
            PendingTarget::Recording { rec, target_ms, buffer_dir, meta, video_pid, caption_track } => JobSource::PendingRecording {
                rec: rec.clone(),
                target_ms: *target_ms,
                buffer_dir: buffer_dir.clone(),
                video_pid: *video_pid,
                caption_track: *caption_track,
                meta: meta.clone(),
            },
        };
        Job { source, filter, dir: Prefs::new(settings.clone(), out).capture_dir(), settings: settings.clone() }
    }

    /// Resolves the full-resolution frame, caption, and metadata for this job.
    fn resolve(&self) -> Result<(VideoFrame, Option<Arc<Caption>>, Meta), String> {
        match &self.source {
            JobSource::SessionFrame { frame, buffer, read_before, video_pid, caption, meta } => {
                let full = match marin_capture::decode_frame_with_video(buffer, Target { pts: frame.pts, read_before: *read_before }, *video_pid, self.filter.as_ref()) {
                    Ok(full) => full,
                    Err(e) => {
                        eprintln!("marin: capture: full-res re-decode failed ({e}); falling back to preview frame");
                        frame.clone()
                    }
                };
                Ok((full, caption.clone(), meta.clone()))
            }
            JobSource::PendingBuffer { buffer, target, video_pid, caption_track, meta, recording } => {
                let full = marin_capture::decode_frame_with_video(buffer, *target, *video_pid, self.filter.as_ref()).map_err(|e| e.to_string())?;
                let cancel = Arc::new(AtomicBool::new(false));
                let caption = match recording.as_ref().and_then(|rec| recording_caption_lookback(buffer, rec, *target, *video_pid, 0, *caption_track, &cancel)) {
                    Some(timeline) => timeline.shared_at(full.pts).cloned(),
                    None => marin_capture::extract_caption_at_with_video(buffer, *target, *video_pid, caption_track.0, caption_track.1),
                };
                let mut meta = meta.clone();
                meta.broadcast_time = buffer.with_index(|i| i.broadcast_time(full.pts)).or(meta.broadcast_time);
                Ok((full, caption, meta))
            }
            JobSource::PendingRecording { rec, target_ms, buffer_dir, video_pid, caption_track, meta } => {
                let cancel = Arc::new(AtomicBool::new(false));
                let target_ms = (*target_ms).min(rec.probe.duration_ms);
                let (scratch, loaded_rec) = load_recording_slice(
                    rec,
                    target_ms.saturating_sub(1500),
                    target_ms.saturating_add(300),
                    buffer_dir,
                    &cancel,
                )?;
                let target = resolve_capture_target_for_pid(&scratch, *video_pid, ms_to_ticks(target_ms.saturating_sub(loaded_rec.base_elapsed_ms)))
                    .ok_or("no frame in the loaded slice")?;
                let full = marin_capture::decode_frame_with_video(&scratch, target, *video_pid, self.filter.as_ref()).map_err(|e| e.to_string())?;
                let caption = extract_recording_caption_timeline(
                    rec,
                    target_ms.saturating_sub(RECORDING_CAPTION_LOOKBACK_MS),
                    target_ms.saturating_add(RECORDING_CAPTION_LOOKAHEAD_MS),
                    *caption_track,
                    &cancel,
                )
                .and_then(|tl| tl.shared_at(full.pts).cloned())
                .or_else(|| marin_capture::extract_caption_at_with_video(&scratch, target, *video_pid, caption_track.0, caption_track.1));
                let mut meta = meta.clone();
                meta.broadcast_time = scratch.with_index(|i| i.broadcast_time(full.pts)).or(meta.broadcast_time);
                Ok((full, caption, meta))
            }
        }
    }

    /// Saves to the capture folder, burning the caption as the settings say, and copies the last
    /// image when `copy_on_save` is on. Returns the status line.
    pub fn save(self) -> Result<String, String> {
        let (frame, caption, meta) = self.resolve()?;
        let s = &self.settings;
        let burn = build_burn_options(s.capture_caption_mode, s);
        let caption = caption.as_deref();
        let saved = marin_capture::save_with_caption(&frame, &meta, &self.dir, &s.save_options(), caption, &burn)
            .map_err(|e| e.to_string())?;
        for file in &saved {
            println!("capture: saved path={} pts={}", file.path.display(), frame.pts.ticks());
            #[cfg(feature = "js")]
            if let Some(plugins) = crate::plugins::host() {
                let mime = if matches!(s.format, marin_player_core::state::Format::Jpeg) { "image/jpeg" } else { "image/png" };
                plugins.capture_saved(&file.path, mime, (file.image.width, file.image.height), std::fs::read(&file.path).ok());
            }
        }
        let mut copy_error: Option<String> = None;
        if s.copy_on_save
            && let Some(last) = saved.last()
        {
            match marin_capture::copy_to_clipboard(&last.image) {
                Ok(()) => println!("capture: copied to clipboard"),
                Err(e) => {
                    eprintln!("marin: capture: clipboard copy failed after save: {e}");
                    copy_error = Some(e.to_string());
                }
            }
        }
        let names: Vec<String> = saved.iter().map(|f| f.path.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        Ok(format_save_result_note(&names, s.copy_on_save, burns_caption(burn.mode, caption), copy_error.as_deref()))
    }

    /// Copies the image a save would write, without saving it.
    pub fn copy(self) -> Result<String, String> {
        let (frame, caption, _) = self.resolve()?;
        let s = &self.settings;
        let caption = caption.as_deref().filter(|c| burns_caption(s.capture_caption_mode.into(), Some(c)));
        let image = marin_capture::render_with_caption(&frame, &s.save_options(), caption, effective_caption_font(s))
            .map_err(|e| e.to_string())?;
        marin_capture::copy_to_clipboard(&image).map_err(|e| e.to_string())?;
        println!("capture: copied to clipboard");
        Ok(copy_note(caption.is_some()))
    }
}

fn format_save_result_note(names: &[String], copy_on_save: bool, captioned: bool, copy_error: Option<&str>) -> String {
    let base = save_note(names, copy_on_save && copy_error.is_none(), captioned);
    match copy_error {
        Some(err) => format!("{base} (コピー失敗: {err})"),
        None => base,
    }
}

#[cfg(feature = "js")]
pub struct PreparedJob {
    frame: VideoFrame,
    caption: Option<Arc<Caption>>,
    meta: Meta,
    settings: Settings,
}

#[cfg(feature = "js")]
impl PreparedJob {
    pub fn images(&self, program: Option<Program>, enrichment: Option<Enrichment>, mode: CaptureCaptionMode) -> Result<Vec<CaptureImage>, String> {
        let s = &self.settings;
        let options = s.save_options();
        let burn = build_burn_options(mode, s);
        let encoded = marin_capture::encode_all_with_caption(&self.frame, &self.meta, &options, self.caption.as_deref(), &burn).map_err(|e| e.to_string())?;
        let broadcast_time_ms = self.meta.broadcast_time.map(|t| t.as_millisecond() as f64);
        encoded
            .into_iter()
            .map(|item| {
                let path = write_action_file(&item.name, &item.data)?;
                Ok(CaptureImage {
                    data: item.data,
                    mime: options.format.mime().into(),
                    name: item.name,
                    path: path.display().to_string(),
                    width: item.width,
                    height: item.height,
                    captioned: item.captioned,
                    broadcast_time_ms,
                    program: program.clone(),
                    enrichment: enrichment.clone(),
                })
            })
            .collect()
    }
}

#[cfg(feature = "js")]
pub fn resolve_caption_mode(caption: Option<CaptureCaption>, single: bool, default: CaptureCaptionMode) -> CaptureCaptionMode {
    match caption {
        Some(CaptureCaption::None) => CaptureCaptionMode::None,
        Some(CaptureCaption::Burned) => CaptureCaptionMode::Burned,
        Some(CaptureCaption::Both) => CaptureCaptionMode::Both,
        None if single && default == CaptureCaptionMode::Both => CaptureCaptionMode::Burned,
        None => default,
    }
}

#[cfg(feature = "js")]
impl Job {
    /// Decodes the full-resolution frame once so multiple image variants can be encoded from it.
    pub fn prepare(self) -> Result<PreparedJob, String> {
        let (frame, caption, meta) = self.resolve()?;
        Ok(PreparedJob { frame, caption, meta, settings: self.settings })
    }

    /// The image a copy would put on the clipboard, encoded as a save would write it, for a
    /// plugin's capture button. It is also written under `<temp>/marin-capture-actions/` for apps
    /// that import by path; that folder's files go once they are ten minutes old.
    pub fn image(self, program: Option<Program>, enrichment: Option<Enrichment>) -> Result<CaptureImage, String> {
        let mode = resolve_caption_mode(None, true, self.settings.capture_caption_mode);
        let images = self.prepare()?.images(program, enrichment, mode)?;
        images.into_iter().next().ok_or_else(|| "no capture image encoded".to_owned())
    }
}

/// Writes `data` as `<temp>/marin-capture-actions/<unique>/<name>`, removing older files first.
#[cfg(feature = "js")]
fn write_action_file(name: &str, data: &[u8]) -> Result<PathBuf, String> {
    let root = std::env::temp_dir().join("marin-capture-actions");
    let mut kept: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if modified.elapsed().is_ok_and(|age| age > ACTION_FILE_TTL) {
            let _ = std::fs::remove_dir_all(entry.path());
        } else {
            kept.push((modified, entry.path()));
        }
    }
    kept.sort();
    for (_, old) in kept.iter().rev().skip(ACTION_FILES_KEPT - 1) {
        let _ = std::fs::remove_dir_all(old);
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let dir = root.join(format!("{nanos:x}"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(marin_capture::sanitize(name));
    std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// `frame` subsampled to about [`THUMB_TARGET_WIDTH`] pixels wide, as straight RGBA converted as
/// the player converts frames: (width, height, pixels).
pub fn thumbnail(frame: &VideoFrame) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let step = (w / THUMB_TARGET_WIDTH).max(1);
    let (tw, th) = ((w / step) & !1, (h / step) & !1);
    if tw == 0 || th == 0 {
        return None;
    }
    let sample = |plane: &Plane, out_w: usize, out_h: usize| -> Vec<u8> {
        (0..out_h).flat_map(|y| (0..out_w).map(move |x| plane.data[y * step * plane.stride + x * step])).collect()
    };
    let [y, u, v] = &frame.planes;
    let (y, u, v) = (sample(y, tw, th), sample(u, tw / 2, th / 2), sample(v, tw / 2, th / 2));
    let planar = YuvPlanarImage {
        y_plane: &y,
        y_stride: tw as u32,
        u_plane: &u,
        u_stride: (tw / 2) as u32,
        v_plane: &v,
        v_stride: (tw / 2) as u32,
        width: tw as u32,
        height: th as u32,
    };
    let range = match frame.color.range {
        marin_core::ColorRange::Limited => YuvRange::Limited,
        marin_core::ColorRange::Full => YuvRange::Full,
    };
    let matrix = match frame.color.matrix {
        marin_core::ColorMatrix::Bt709 => YuvStandardMatrix::Bt709,
        marin_core::ColorMatrix::Bt601 => YuvStandardMatrix::Bt601,
    };
    let mut rgba = vec![0u8; tw * th * 4];
    yuvutils_rs::yuv420_to_rgba(&planar, &mut rgba, tw as u32 * 4, range, matrix).ok()?;
    Some((tw as u32, th as u32, rgba))
}

#[cfg(test)]
mod tests {
    use marin_core::{ColorInfo, Pts90k};

    use marin_player_core::timeshift::resolve_capture_target;

    use super::*;

    #[test]
    fn frame_steps_stay_inside_the_session() {
        assert_eq!(step_frames(5, -1, 10), 4);
        assert_eq!(step_frames(0, -1, 10), 0);
        assert_eq!(step_frames(9, 1, 10), 9);
        assert_eq!(step_frames(3, 100, 10), 9);
        assert_eq!(step_frames(0, 1, 0), 0);
    }

    #[test]
    fn the_window_binds_the_capture_shortcuts_and_follows_overrides() {
        let mut settings = Settings::default();
        let keys = bindings(&settings);
        for want in [
            ("left", Key::PrevFrame),
            ("right", Key::NextFrame),
            ("pageup", Key::BackSecond),
            ("pagedown", Key::ForwardSecond),
            ("enter", Key::SaveFrame),
            ("escape", Key::CloseCapture),
            ("space", Key::CaptureTogglePlay),
            ("j", Key::CaptureShuttleBack),
            ("k", Key::CaptureShuttleStop),
            ("l", Key::CaptureShuttleForward),
            ("=", Key::CaptureZoomIn),
            ("-", Key::CaptureZoomOut),
        ] {
            assert!(keys.contains(&(want.0.into(), want.1)), "{want:?} in {keys:?}");
        }
        assert!(!keys.iter().any(|(_, k)| *k == Key::TogglePause));
        keymap::set_keys(&mut settings, Key::CopyFrame, vec!["secondary-c".into()]);
        let copy = if cfg!(target_os = "macos") { "cmd+c" } else { "ctrl+c" };
        assert!(bindings(&settings).contains(&(copy.into(), Key::CopyFrame)));
    }

    #[test]
    fn thumbnails_are_small_and_keep_the_colours() {
        let (w, h) = (1440usize, 1080usize);
        // BT.709 limited 75% white.
        let frame = VideoFrame {
            pts: Pts90k::new(0),
            width: w as u32,
            height: h as u32,
            sar: (4, 3),
            color: ColorInfo::BROADCAST_HD,
            planes: [
                Plane { data: vec![180; w * h], stride: w },
                Plane { data: vec![128; w * h / 4], stride: w / 2 },
                Plane { data: vec![128; w * h / 4], stride: w / 2 },
            ],
        };
        let (tw, th, rgba) = thumbnail(&frame).unwrap();
        assert_eq!((tw, th), (360, 270));
        assert_eq!(rgba.len(), 360 * 270 * 4);
        for px in rgba.as_chunks::<4>().0.iter().step_by(997) {
            for c in &px[..3] {
                assert!(c.abs_diff(191) <= 2, "{px:?}");
            }
            assert_eq!(px[3], 255);
        }
    }

    #[cfg(feature = "js")]
    #[test]
    fn resolve_caption_mode_keeps_capture_image_backwards_compatible() {
        assert_eq!(resolve_caption_mode(None, true, CaptureCaptionMode::Both), CaptureCaptionMode::Burned);
        assert_eq!(resolve_caption_mode(None, false, CaptureCaptionMode::Both), CaptureCaptionMode::Both);
        assert_eq!(resolve_caption_mode(None, true, CaptureCaptionMode::None), CaptureCaptionMode::None);
        assert_eq!(resolve_caption_mode(None, true, CaptureCaptionMode::Burned), CaptureCaptionMode::Burned);
        assert_eq!(resolve_caption_mode(Some(CaptureCaption::None), true, CaptureCaptionMode::Both), CaptureCaptionMode::None);
        assert_eq!(resolve_caption_mode(Some(CaptureCaption::Burned), true, CaptureCaptionMode::None), CaptureCaptionMode::Burned);
        assert_eq!(resolve_caption_mode(Some(CaptureCaption::Both), false, CaptureCaptionMode::None), CaptureCaptionMode::Both);
    }

    fn fixture_path() -> PathBuf {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
        assert!(path.exists(), "{}: missing. Run scripts/make-fixture.sh first.", path.display());
        path
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marin-capture-model-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn recording() -> CaptureRecording {
        let source: Arc<dyn marin_ts::seek::TsSource> = Arc::new(marin_ts::seek::FileTsSource::open(&fixture_path()).unwrap());
        let probe = marin_ts::seek::probe_ts(&*source).unwrap();
        assert!(probe.duration_ms > 9_000, "{}", probe.duration_ms);
        CaptureRecording { source, probe, chapters: Vec::new(), base_elapsed_ms: 0 }
    }

    /// A buffer of `capacity` bytes the whole fixture was written through.
    fn written_buffer(dir: &Path, name: &str, capacity: u64) -> (marin_buffer::Writer, RingBuffer) {
        let packets = NonZeroU64::new(capacity / 188 + 1).unwrap();
        let (mut writer, buffer) = marin_buffer::create(&dir.join(format!("{name}.buf")), packets).unwrap();
        for chunk in std::fs::read(fixture_path()).unwrap().chunks(50_000) {
            writer.append(chunk).unwrap();
        }
        (writer, buffer)
    }

    fn session_at(buffer: &RingBuffer, ms: u64) -> Session {
        let target = resolve_capture_target(buffer, ms_to_ticks(ms)).expect("a frame at ms");
        marin_capture::open_preview_session_immediate(buffer, target, Duration::from_secs(1), Arc::new(AtomicBool::new(false))).unwrap()
    }

    fn make_scene(session: Session, buffer: RingBuffer, rec: CaptureRecording) -> Scene {
        let read_before = session.read_before();
        Scene {
            session,
            meta: Meta::default(),
            buffer,
            read_before,
            video_pid: None,
            caption_track: (None, 0),
            filters: 0,
            recording: Some(rec),
            kind: SceneKind::Fresh,
            load_id: 1,
            expanding_window_ms: None,
        }
    }

    #[test]
    fn recording_positions_and_coverage_follow_the_buffer() {
        let dir = scratch_dir("positions");
        let rec = recording();
        let whole = std::fs::metadata(fixture_path()).unwrap().len();
        let (_writer, buffer) = written_buffer(&dir, "whole", whole);

        let session = session_at(&buffer, 5_000);
        let (selected, last) = (session.selected, session.frames.len() - 1);
        let scene = make_scene(session, buffer.clone(), rec.clone());
        let (pos, duration) = scene.position_ms(selected).unwrap();
        assert_eq!(duration, rec.probe.duration_ms);
        assert!((4_000..=6_000).contains(&pos), "selected position {pos}");
        assert!(scene.position_ms(0).unwrap().0 <= pos && pos <= scene.position_ms(last).unwrap().0);
        assert!(scene.timeline(selected).is_none(), "a recording's bar is the whole recording");

        let (first_ms, newest_ms) = recording_span_ms(&buffer, &rec).unwrap();
        assert_eq!(first_ms, 0);
        assert!(newest_ms + END_SLACK_MS >= duration, "newest {newest_ms} of {duration}");
        for target in [0, 500, 5_000, duration - 500, duration] {
            assert!(recording_buffer_covers(&buffer, &rec, target, 1000), "the whole recording covers {target}");
        }

        // A buffer that wrapped past the session: the position comes from the probe, not from
        // the buffer's live edge.
        let session = session_at(&buffer, 5_000);
        let (selected, selected_pts, read_before) = (session.selected, session.frames[session.selected].pts, session.read_before());
        let (_wrapped_writer, wrapped) = written_buffer(&dir, "wrapped", 1 << 20);
        let (_, live) = wrapped.with_index(|i| i.elapsed_span()).unwrap();
        assert!(live * 1000 / SECOND > 7_000, "wrapped live {} ms", live * 1000 / SECOND);
        assert!(wrapped.with_index(|i| i.locate(selected_pts, read_before)).is_none());
        let (pos, _) = make_scene(session, wrapped, rec).position_ms(selected).unwrap();
        assert!((4_000..=6_000).contains(&pos), "fallback position {pos}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recording_slice_loads_at_its_start_middle_and_end() {
        let dir = scratch_dir("load");
        let rec = recording();
        let duration = rec.probe.duration_ms;
        let cancel = Arc::new(AtomicBool::new(false));
        for (target, base) in [(0, 0..=0), (6_000, 1..=4_000), (duration, 1..=duration - 2_000)] {
            let loaded = load_recording_session(&rec, target, Duration::from_secs(1), &dir, None, (None, 0), None, &cancel).unwrap();
            assert!(base.contains(&loaded.recording.base_elapsed_ms), "{target}: base {}", loaded.recording.base_elapsed_ms);
            assert!(recording_buffer_covers(&loaded.buffer, &loaded.recording, target, 1000), "{target}: a reload would load the same slice");

            let selected = loaded.session.selected;
            let scene = make_scene(loaded.session, loaded.buffer, loaded.recording);
            let (pos, d) = scene.position_ms(selected).unwrap();
            assert_eq!(d, duration);
            assert!(pos.abs_diff(target) <= 100, "{target}: selected position {pos}");
            let full = marin_capture::decode_frame_with(&scene.buffer, scene.target(selected), None).unwrap();
            let preview = &scene.session.frames[selected];
            assert_eq!(full.pts, preview.pts);
            assert!(full.width > preview.width, "{target}: {} vs preview {}", full.width, preview.width);
        }

        cancel.store(true, Ordering::Release);
        assert!(load_recording_session(&rec, 6_000, Duration::from_secs(1), &dir, None, (None, 0), None, &cancel).is_err());

        // Fast 1-GOP target loader decodes the single target frame without reading the full window.
        let fast_cancel = Arc::new(AtomicBool::new(false));
        let fast = load_recording_target_fast(&rec, 6_000, &dir, None, (None, 0), None, &fast_cancel).unwrap();
        assert_eq!(fast.session.frames.len(), 1);
        assert_eq!(fast.session.selected, 0);
        let fast_scene = make_scene(fast.session, fast.buffer, fast.recording);
        let (fast_pos, _) = fast_scene.position_ms(0).unwrap();
        assert!(fast_pos.abs_diff(6_000) <= 100, "fast pos {fast_pos}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picked_second_video_is_previewed_placed_and_saved_as_itself() {
        let dir = scratch_dir("sub-video");
        let ts = std::fs::read(fixture_path().with_file_name("tracks.ts")).expect("fixtures/tracks.ts missing; run scripts/make-tracks-fixture.sh");
        let source: Arc<dyn marin_ts::seek::TsSource> = Arc::new(marin_ts::seek::SliceTsSource(ts));
        let probe = marin_ts::seek::probe_ts(&*source).unwrap();
        let rec = CaptureRecording { source, probe, chapters: Vec::new(), base_elapsed_ms: 0 };
        let cancel = Arc::new(AtomicBool::new(false));
        let sub = Some(Pid::new(0x101));

        let fast = load_recording_target_fast(&rec, 5_000, &dir, sub, (None, 0), None, &cancel).unwrap();
        let wide = load_recording_session(&rec, 5_000, Duration::from_secs(1), &dir, sub, (None, 0), None, &cancel).unwrap();
        for loaded in [fast, wide] {
            assert!(loaded.session.frames.iter().all(|f| (f.width, f.height) == (360, 240)));
            let selected = loaded.session.selected;
            let scene = Scene { video_pid: sub, ..make_scene(loaded.session, loaded.buffer.clone(), loaded.recording.clone()) };
            let (pos, _) = scene.position_ms(selected).unwrap();
            assert!(pos.abs_diff(5_000) <= 100, "position {pos}");
            assert!((scene.all_frame_ms()[selected] - 5_000.0).abs() <= 100.0);

            let (full, _, _) = scene.job(selected, &Settings::default(), Some(dir.clone()), None).resolve().unwrap();
            assert_eq!((full.pts, full.width, full.height), (scene.session.frames[selected].pts, 720, 480));

            let live = Scene { recording: None, ..scene };
            let base = loaded.recording.base_elapsed_ms as i64;
            let at = live.timeline(selected).unwrap().at * 1000 / SECOND + base;
            assert!(at.abs_diff(5_000) <= 100, "timeline position {at}");

            let pending = PendingTarget::Buffer {
                buffer: live.buffer.clone(),
                target: live.target(selected),
                meta: Meta::default(),
                video_pid: sub,
                caption_track: (None, 0),
                recording: None,
            };
            let (full, _, _) = Job::from_pending(&pending, &Settings::default(), Some(dir.clone()), None).resolve().unwrap();
            assert_eq!((full.width, full.height), (720, 480));
        }

        let pending = PendingTarget::Recording { rec, target_ms: 5_000, buffer_dir: dir.clone(), meta: Meta::default(), video_pid: sub, caption_track: (None, 0) };
        let (full, _, _) = Job::from_pending(&pending, &Settings::default(), Some(dir.clone()), None).resolve().unwrap();
        assert_eq!((full.width, full.height), (720, 480));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_scrub_preview_decodes_from_the_recording_at_its_keyframe() {
        let rec = recording();
        let seek = marin_ts::seek::seek_keyframe(&*rec.source, &rec.probe, 6_000).unwrap();
        assert!(seek.byte_offset > 0);
        let reader = super::super::scrub::RecordingReader::new(rec.source.clone(), seek.byte_offset, seek.psi_packets, 4 << 20, Arc::new(AtomicBool::new(false)));
        let preview = marin_capture::decode_keyframe_preview_reader(reader, Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!((preview.width, preview.height), (720, 540));
        assert_eq!(marin_ts::seek::elapsed_ms(&rec.probe, preview.pts), seek.actual_ms);
    }

    #[test]
    fn a_position_label_keeps_the_duration_s_width() {
        assert_eq!(position_label(306_000, 1_800_000), "05:06 / 30:00");
        assert_eq!(position_label(754_000, 1_800_000), "12:34 / 30:00");
        assert_eq!(position_label(5_000, 300_000), "0:05 / 5:00");
        assert_eq!(position_label(306_000, 5_400_000), "0:05:06 / 1:30:00");
        assert_eq!(position_label(3_723_000, 5_400_000), "1:02:03 / 1:30:00");
        assert_eq!(position_label(9_000_000, 5_400_000), "1:30:00 / 1:30:00");
    }

    #[test]
    fn pending_target_jobs_resolve_full_frame_immediately_for_buffer_and_recording() {
        let dir = scratch_dir("pending-job");
        let rec = recording();
        let whole = std::fs::metadata(fixture_path()).unwrap().len();
        let (_writer, buffer) = written_buffer(&dir, "whole", whole);
        let target = resolve_capture_target(&buffer, ms_to_ticks(5_000)).unwrap();

        let pending_buf = PendingTarget::Buffer {
            buffer: buffer.clone(),
            target,
            meta: Meta::default(),
            video_pid: None,
            caption_track: (None, 0),
            recording: None,
        };
        let job_buf = Job::from_pending(&pending_buf, &Settings::default(), Some(dir.clone()), None);
        let (frame_buf, _, _) = job_buf.resolve().unwrap();
        assert_eq!(frame_buf.pts, target.pts);
        assert_eq!(frame_buf.width, 1440);

        let pending_rec = PendingTarget::Recording {
            rec: rec.clone(),
            target_ms: 6_000,
            buffer_dir: dir.clone(),
            meta: Meta::default(),
            video_pid: None,
            caption_track: (None, 0),
        };
        let job_rec = Job::from_pending(&pending_rec, &Settings::default(), Some(dir.clone()), None);
        let (frame_rec, _, _) = job_rec.resolve().unwrap();
        assert_eq!(frame_rec.width, 1440);
        let pos_ms = marin_ts::seek::elapsed_ms(&rec.probe, frame_rec.pts);
        assert!(pos_ms.abs_diff(6_000) <= 100, "pending recording resolved at {pos_ms}ms");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scene_all_frame_ms_is_monotonic_and_index_for_ms_picks_nearest() {
        let dir = scratch_dir("frame-ms");
        let rec = recording();
        let whole = std::fs::metadata(fixture_path()).unwrap().len();
        let (_writer, buffer) = written_buffer(&dir, "whole", whole);
        let session = session_at(&buffer, 5_000);
        let scene = make_scene(session, buffer, rec);
        let ms = scene.all_frame_ms();
        assert_eq!(ms.len(), scene.len());
        assert!(ms.windows(2).all(|w| w[0] <= w[1]));
        let mid = ms[ms.len() / 2];
        assert_eq!(index_for_ms(&ms, mid), ms.len() / 2);
        assert_eq!(index_for_ms(&ms, -100.0), 0);
        assert_eq!(index_for_ms(&ms, 1_000_000.0), ms.len() - 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn separate_recording_scratch_buffers_have_distinct_identities_and_expansion_bounds_hold() {
        let dir = scratch_dir("buf-id");
        let rec = recording();
        let cancel = Arc::new(AtomicBool::new(false));
        let slice_a = load_recording_target_fast(&rec, 2_000, &dir, None, (None, 0), None, &cancel).unwrap();
        let slice_b = load_recording_target_fast(&rec, 7_000, &dir, None, (None, 0), None, &cancel).unwrap();
        assert!(slice_a.buffer.same(&slice_a.buffer.clone()));
        assert!(!slice_a.buffer.same(&slice_b.buffer));

        let domain = (0.0, 60_000.0);
        assert!(expansion_covers_goal(10_000.0, 2_000.0, 10_000.0 + Move::Frame(1).approx_ms(), domain));
        assert!(expansion_covers_goal(10_000.0, 2_000.0, 10_000.0 + Move::Second(-1).approx_ms(), domain));
        assert!(!expansion_covers_goal(10_000.0, 2_000.0, 10_000.0 + Move::Second(3).approx_ms(), domain));
        assert!(expansion_covers_goal(300.0, 2_000.0, 0.0, domain));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_target_fast_and_pending_job_find_caption_emitted_seconds_before_short_slice() {
        let dir = scratch_dir("rec-caption-lookback");
        // Emit a single caption at 0.5 s with no clear; jump to 6.5 s (6.0 s later, well outside
        // the 1.5 s video scratch slice [5.0 s .. 6.8 s]).
        let ts = crate::capture::captioned_sample_ts_with(&[(0.5, "Held caption 20s lookback")]);
        let source: Arc<dyn marin_ts::seek::TsSource> =
            Arc::new(marin_ts::seek::SliceTsSource(ts));
        let probe = marin_ts::seek::probe_ts(&*source).unwrap();
        let rec = CaptureRecording {
            source,
            probe,
            chapters: Vec::new(),
            base_elapsed_ms: 0,
        };
        let cancel = Arc::new(AtomicBool::new(false));

        let fast = load_recording_target_fast(&rec, 6_500, &dir, None, (None, 0), None, &cancel).unwrap();
        assert_eq!(
            fast.session.caption_at(0).map(|s| s.text()),
            Some("Held caption 20s lookback".to_owned()),
            "fast 1-GOP recording target must preserve caption from 20 s lookback"
        );

        let full_session =
            load_recording_session(&rec, 6_500, Duration::from_secs(1), &dir, None, (None, 0), None, &cancel)
                .unwrap();
        assert_eq!(
            full_session
                .session
                .caption_at(full_session.session.selected)
                .map(|s| s.text()),
            Some("Held caption 20s lookback".to_owned()),
            "1 s window recording session must preserve caption from 20 s lookback"
        );

        let pending = PendingTarget::Recording {
            rec,
            target_ms: 6_500,
            buffer_dir: dir.clone(),
            meta: Meta::default(),
            video_pid: None,
            caption_track: (None, 0),
        };
        let job = Job::from_pending(&pending, &Settings::default(), Some(dir.clone()), None);
        let (_, cap_screen, _) = job.resolve().unwrap();
        assert_eq!(
            cap_screen.as_deref().map(|s| s.text()),
            Some("Held caption 20s lookback".to_owned()),
            "PendingRecording save/copy job must include caption from 20 s lookback"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pending_jump_in_a_short_recording_buffer_finds_a_caption_from_before_it() {
        let dir = scratch_dir("buffer-caption-lookback");
        let ts = crate::capture::captioned_sample_ts_with(&[(0.5, "Held caption before buffer")]);
        let source: Arc<dyn marin_ts::seek::TsSource> = Arc::new(marin_ts::seek::SliceTsSource(ts));
        let probe = marin_ts::seek::probe_ts(&*source).unwrap();
        let rec = CaptureRecording { source, probe, chapters: Vec::new(), base_elapsed_ms: 0 };
        let cancel = Arc::new(AtomicBool::new(false));
        // A player buffer that starts 5 s into the recording, after the caption was sent.
        let (buffer, buffer_rec) = load_recording_slice(&rec, 5_000, 7_500, &dir, &cancel).unwrap();
        assert!(buffer_rec.base_elapsed_ms > 1_000, "{}", buffer_rec.base_elapsed_ms);
        let target = resolve_capture_target(&buffer, ms_to_ticks(6_500 - buffer_rec.base_elapsed_ms)).unwrap();
        assert_eq!(marin_capture::extract_caption_at(&buffer, target, None, 0), None);

        let pending = PendingTarget::Buffer {
            buffer,
            target,
            meta: Meta::default(),
            video_pid: None,
            caption_track: (None, 0),
            recording: Some(buffer_rec),
        };
        let job = Job::from_pending(&pending, &Settings::default(), Some(dir.clone()), None);
        let (_, caption, _) = job.resolve().unwrap();
        assert_eq!(caption.as_deref().map(|s| s.text()), Some("Held caption before buffer".to_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_result_note_preserves_saved_filenames_when_clipboard_copy_fails() {
        let names = vec!["frame_001.png".to_owned()];
        let ok = format_save_result_note(&names, true, false, None);
        assert!(ok.contains("frame_001.png") && !ok.contains("失敗"), "{ok}");

        let partial = format_save_result_note(&names, true, true, Some("clipboard busy"));
        assert!(partial.contains("frame_001.png"), "{partial}");
        assert!(partial.contains("コピー失敗: clipboard busy"), "{partial}");
        assert!(!partial.contains("保存＆コピー完了"), "{partial}");
    }
}
