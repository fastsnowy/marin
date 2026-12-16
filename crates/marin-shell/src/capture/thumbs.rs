//! Asynchronous LRU keyframe thumbnail cache and wider ARIB caption timeline scanner for the
//! NLE capture timeline.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use marin_buffer::RingBuffer;
use marin_capture::CaptionSpan;
use marin_player_core::playback::ms_to_ticks;
use marin_player_core::player::CaptureRecording;
use marin_player_core::timeshift;
use marin_ts::Pid;
use marin_ts::seek::{TsProbe, TsSource};
use nsh_core::JsonValue;
use nsh_core::element::ImageSrc;

use super::model::thumbnail;
use super::scrub::RecordingReader;

const MAX_CACHE_ENTRIES: usize = 128;
const MAX_QUEUE_LEN: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThumbKey {
    Buffer { source_id: u64, offset: u64 },
    Recording { source_ptr: usize, total_bytes: u64, bucket_ms: u64 },
}

pub enum ThumbReq {
    Buffer { key: ThumbKey, buffer: RingBuffer, offset: u64 },
    Recording { key: ThumbKey, source: Arc<dyn TsSource>, probe: TsProbe, target_ms: u64 },
}

impl ThumbReq {
    fn key(&self) -> ThumbKey {
        match self {
            ThumbReq::Buffer { key, .. } => *key,
            ThumbReq::Recording { key, .. } => *key,
        }
    }
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<ThumbKey, (u64, ImageSrc)>,
    pending: HashSet<ThumbKey>,
    queue: VecDeque<ThumbReq>,
    stamp: u64,
    generation: u64,
}

struct ThumbWorker {
    state: Arc<Mutex<CacheInner>>,
    wake: Arc<Condvar>,
}

fn worker() -> &'static ThumbWorker {
    static WORKER: OnceLock<ThumbWorker> = OnceLock::new();
    WORKER.get_or_init(|| {
        let state = Arc::new(Mutex::new(CacheInner::default()));
        let wake = Arc::new(Condvar::new());
        let w_state = state.clone();
        let w_wake = wake.clone();
        std::thread::Builder::new()
            .name("marin-capture-thumbs".into())
            .spawn(move || {
                loop {
                    let (req, req_gen) = {
                        let mut guard = w_state.lock().unwrap();
                        while guard.queue.is_empty() {
                            guard = w_wake.wait(guard).unwrap();
                        }
                        let req = guard.queue.pop_back().expect("non-empty queue");
                        (req, guard.generation)
                    };
                    let key = req.key();
                    let stop = Arc::new(AtomicBool::new(false));
                    let decoded = match req {
                        ThumbReq::Buffer { buffer, offset, .. } => {
                            marin_capture::decode_keyframe_preview(&buffer, offset, stop)
                                .ok()
                                .and_then(|f| thumbnail(&f))
                        }
                        ThumbReq::Recording { source, probe, target_ms, .. } => {
                            marin_ts::seek::seek_keyframe(&*source, &probe, target_ms)
                                .ok()
                                .and_then(|seek| {
                                    let reader = RecordingReader::new(
                                        source,
                                        seek.byte_offset,
                                        seek.psi_packets,
                                        4 << 20,
                                        stop.clone(),
                                    );
                                    marin_capture::decode_keyframe_preview_reader(reader, stop).ok()
                                })
                                .and_then(|f| thumbnail(&f))
                        }
                    };
                    let mut guard = w_state.lock().unwrap();
                    guard.pending.remove(&key);
                    if guard.generation != req_gen {
                        continue;
                    }
                    if let Some((w, h, rgba)) = decoded {
                        guard.stamp += 1;
                        let stamp = guard.stamp;
                        guard.entries.insert(key, (stamp, ImageSrc::rgba(w, h, rgba)));
                        if guard.entries.len() > MAX_CACHE_ENTRIES
                            && let Some(oldest_key) = guard
                                .entries
                                .iter()
                                .min_by_key(|(_, (s, _))| *s)
                                .map(|(k, _)| *k)
                        {
                            guard.entries.remove(&oldest_key);
                        }
                        drop(guard);
                        super::send("thumbs", JsonValue::Null);
                    }
                }
            })
            .expect("spawn capture thumbs thread");
        ThumbWorker { state, wake }
    })
}

/// Looks up a cached thumbnail or schedules background decoding if not cached yet.
pub fn lookup_or_request(key: ThumbKey, make_req: impl FnOnce() -> Option<ThumbReq>) -> Option<ImageSrc> {
    let w = worker();
    let mut guard = w.state.lock().unwrap();
    if guard.entries.contains_key(&key) {
        guard.stamp += 1;
        let next_stamp = guard.stamp;
        if let Some((stamp, src)) = guard.entries.get_mut(&key) {
            *stamp = next_stamp;
            return Some(src.clone());
        }
    }
    if guard.pending.contains(&key) {
        return None;
    }
    drop(guard);
    let req = make_req()?;
    let mut guard = w.state.lock().unwrap();
    if guard.entries.contains_key(&key) {
        guard.stamp += 1;
        let s = guard.stamp;
        if let Some((stamp, src)) = guard.entries.get_mut(&key) {
            *stamp = s;
            return Some(src.clone());
        }
    }
    if !guard.pending.insert(key) {
        return None;
    }
    if guard.queue.len() >= MAX_QUEUE_LEN
        && let Some(dropped) = guard.queue.pop_front()
    {
        guard.pending.remove(&dropped.key());
    }
    guard.queue.push_back(req);
    w.wake.notify_one();
    None
}

/// Quantizes `target_ms` for recording thumbnail caching according to zoom level.
pub fn recording_bucket_ms(target_ms: u64, view_span_ms: f64) -> u64 {
    let step = if view_span_ms < 8_000.0 {
        250
    } else if view_span_ms < 40_000.0 {
        500
    } else {
        1000
    };
    (target_ms / step) * step
}

/// Clears all queued thumbnail requests, cached tiles, and active caption scans.
pub fn clear() {
    let w = worker();
    let mut guard = w.state.lock().unwrap();
    guard.generation += 1;
    guard.queue.clear();
    guard.pending.clear();
    guard.entries.clear();
    cancel_caption_scan();
}

// ---------------------------------------------------------------------------------------------
// Wider Viewport ARIB Caption Scanner
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct ScannedCaption {
    pub start_ms: f64,
    pub end_ms: f64,
    pub text: String,
}

#[derive(Clone)]
struct CaptionScanCache {
    source_id: u64,
    caption_track: (Option<Pid>, u8),
    start_ms: f64,
    end_ms: f64,
    spans: Vec<ScannedCaption>,
}

#[derive(Clone, Copy)]
struct ActiveScanRange {
    source_id: u64,
    caption_track: (Option<Pid>, u8),
    start_ms: f64,
    end_ms: f64,
}

#[derive(Default)]
struct CaptionScanState {
    seq: u64,
    active_range: Option<ActiveScanRange>,
    cancel: Option<Arc<AtomicBool>>,
    cached: Option<CaptionScanCache>,
}

static CAPTION_SCAN: OnceLock<Mutex<CaptionScanState>> = OnceLock::new();
static CAPTION_SEQ: AtomicU64 = AtomicU64::new(0);

fn caption_state() -> &'static Mutex<CaptionScanState> {
    CAPTION_SCAN.get_or_init(|| Mutex::new(CaptionScanState::default()))
}

fn cancel_caption_scan() {
    let mut state = caption_state().lock().unwrap();
    state.seq += 1;
    CAPTION_SEQ.store(state.seq, Ordering::Release);
    state.active_range = None;
    if let Some(cancel) = state.cancel.take() {
        cancel.store(true, Ordering::Release);
    }
    state.cached = None;
}

/// Returns cached wider-viewport caption spans matching `source_id` and `caption_track`.
pub fn scanned_captions(source_id: u64, caption_track: (Option<Pid>, u8)) -> Vec<ScannedCaption> {
    let state = caption_state().lock().unwrap();
    match &state.cached {
        Some(c) if c.source_id == source_id && c.caption_track == caption_track => c.spans.clone(),
        _ => Vec::new(),
    }
}

/// Requests an asynchronous ARIB caption scan covering `[view_start_ms, view_end_ms]` when not
/// already covered by the cached or active scan.
pub fn request_caption_scan(
    source_id: u64,
    buffer: &RingBuffer,
    recording: Option<&CaptureRecording>,
    caption_track: (Option<Pid>, u8),
    view_start_ms: f64,
    view_end_ms: f64,
) {
    let view_span = (view_end_ms - view_start_ms).max(0.0);
    // Pad scan slightly beyond viewport to reduce re-scans on small pans.
    let pad = (view_span * 0.25).clamp(2_000.0, 15_000.0);
    let want_start = (view_start_ms - pad).max(0.0);
    let want_end = view_end_ms + pad;

    let (seq, cancel) = {
        let mut state = caption_state().lock().unwrap();
        let covered_cached = state.cached.as_ref().is_some_and(|c| {
            c.source_id == source_id
                && c.caption_track == caption_track
                && c.start_ms <= view_start_ms + 1.0
                && c.end_ms >= view_end_ms - 1.0
        });
        if covered_cached {
            return;
        }
        let covered_active = state.active_range.is_some_and(|r| {
            r.source_id == source_id
                && r.caption_track == caption_track
                && r.start_ms <= view_start_ms + 1.0
                && r.end_ms >= view_end_ms - 1.0
        });
        if covered_active {
            return;
        }
        if let Some(old) = state.cancel.take() {
            old.store(true, Ordering::Release);
        }
        state.seq += 1;
        let seq = state.seq;
        CAPTION_SEQ.store(seq, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        state.cancel = Some(cancel.clone());
        state.active_range = Some(ActiveScanRange {
            source_id,
            caption_track,
            start_ms: want_start,
            end_ms: want_end,
        });
        (seq, cancel)
    };

    let buffer = buffer.clone();
    let rec = recording.cloned();
    std::thread::Builder::new()
        .name("marin-capture-captions-scan".into())
        .spawn(move || {
            let spans = if let Some(rec) = rec {
                scan_recording_captions(&rec, caption_track, want_start, want_end, &cancel)
            } else {
                scan_buffer_captions(&buffer, caption_track, want_start, want_end, &cancel)
            };
            if cancel.load(Ordering::Acquire) || CAPTION_SEQ.load(Ordering::Acquire) != seq {
                return;
            }
            let mut state = caption_state().lock().unwrap();
            if state.seq != seq {
                return;
            }
            state.active_range = None;
            state.cached = Some(CaptionScanCache {
                source_id,
                caption_track,
                start_ms: want_start,
                end_ms: want_end,
                spans,
            });
            drop(state);
            super::send("captions", JsonValue::Null);
        })
        .expect("spawn capture caption scan thread");
}

fn scan_buffer_captions(
    buffer: &RingBuffer,
    caption_track: (Option<Pid>, u8),
    start_ms: f64,
    end_ms: f64,
    cancel: &Arc<AtomicBool>,
) -> Vec<ScannedCaption> {
    let mid_ms = ((start_ms + end_ms) * 0.5).max(0.0);
    let mid_ticks = ms_to_ticks(mid_ms.round() as u64);
    let Some(target) = timeshift::resolve_capture_target(buffer, mid_ticks) else {
        return Vec::new();
    };
    let target_elapsed_ms = buffer
        .with_index(|i| i.locate(target.pts, target.read_before).map(|e| (e.elapsed + target.pts.since(e.pts)) as f64 / 90.0))
        .unwrap_or(mid_ms);
    let half_secs = ((end_ms - start_ms) * 0.5 / 1000.0).max(5.0);
    let timeline = marin_capture::extract_caption_timeline_cancelable(
        buffer,
        target,
        Duration::from_secs_f64(half_secs),
        caption_track.0,
        caption_track.1,
        cancel,
    );
    spans_relative_to_target(&timeline.spans(), target.pts, target_elapsed_ms)
}

fn scan_recording_captions(
    rec: &CaptureRecording,
    caption_track: (Option<Pid>, u8),
    start_ms: f64,
    end_ms: f64,
    cancel: &Arc<AtomicBool>,
) -> Vec<ScannedCaption> {
    let duration = rec.probe.duration_ms.max(1);
    let from_ms = (start_ms.max(0.0) as u64).min(duration).saturating_sub(5_000);
    let to_ms = (end_ms.max(start_ms) as u64).min(duration).saturating_add(2_000);
    let Ok(seek) = marin_ts::seek::seek_keyframe(&*rec.source, &rec.probe, from_ms) else {
        return Vec::new();
    };
    if cancel.load(Ordering::Acquire) {
        return Vec::new();
    }
    let span_ms = to_ms.saturating_sub(seek.actual_ms).max(5_000);
    let estimated = rec
        .probe
        .total_bytes
        .saturating_mul(span_ms)
        .checked_div(duration)
        .unwrap_or(4 << 20);
    let max_bytes = estimated.saturating_mul(2).saturating_add(4 << 20).min(64 << 20);
    let reader = RecordingReader::new(
        rec.source.clone(),
        seek.byte_offset,
        seek.psi_packets,
        max_bytes,
        cancel.clone(),
    );
    let timeline = marin_capture::extract_caption_timeline_reader(
        reader,
        caption_track.0,
        caption_track.1,
        cancel,
    );
    timeline
        .spans()
        .into_iter()
        .map(|s| {
            let s_ms = marin_ts::seek::elapsed_ms(&rec.probe, s.start_pts) as f64;
            let e_ms = s_ms + (s.end_pts.since(s.start_pts).max(0) as f64 / 90.0);
            ScannedCaption { start_ms: s_ms, end_ms: e_ms, text: s.text }
        })
        .collect()
}

pub fn spans_relative_to_target(
    spans: &[CaptionSpan],
    anchor_pts: marin_core::Pts90k,
    anchor_ms: f64,
) -> Vec<ScannedCaption> {
    spans
        .iter()
        .map(|s| {
            let start_ms = anchor_ms + (s.start_pts.since(anchor_pts) as f64 / 90.0);
            let end_ms = anchor_ms + (s.end_pts.since(anchor_pts) as f64 / 90.0);
            ScannedCaption { start_ms, end_ms: end_ms.max(start_ms), text: s.text.clone() }
        })
        .collect()
}
