//! Asynchronous LRU keyframe thumbnail cache and ARIB caption scanner for the capture timeline.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use marin_buffer::RingBuffer;
use marin_capture::CaptionSpan;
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
/// Progressive step duration when scanning recording captions across a wide viewport.
const RECORDING_SCAN_STEP_MS: f64 = 120_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThumbKey {
    Buffer { buffer_id: u64, offset: u64, video_pid: Option<Pid> },
    Recording { source_ptr: usize, total_bytes: u64, bucket_ms: u64, video_pid: Option<Pid> },
}

pub enum ThumbReq {
    Buffer { key: ThumbKey, buffer: RingBuffer, offset: u64 },
    Recording { key: ThumbKey, source: Arc<dyn TsSource>, probe: TsProbe, target_ms: u64 },
}

impl ThumbKey {
    fn video_pid(&self) -> Option<Pid> {
        match self {
            ThumbKey::Buffer { video_pid, .. } | ThumbKey::Recording { video_pid, .. } => *video_pid,
        }
    }
}

impl ThumbReq {
    fn key(&self) -> ThumbKey {
        match self {
            ThumbReq::Buffer { key, .. } => *key,
            ThumbReq::Recording { key, .. } => *key,
        }
    }
}

/// The thumbnail `req` asks for.
fn decode(req: ThumbReq, stop: Arc<AtomicBool>) -> Option<(u32, u32, Vec<u8>)> {
    let video_pid = req.key().video_pid();
    let frame = match req {
        ThumbReq::Buffer { buffer, offset, .. } => {
            marin_capture::decode_keyframe_preview_with_video(&buffer, offset, video_pid, stop)
        }
        ThumbReq::Recording { source, probe, target_ms, .. } => {
            let seek = marin_ts::seek::seek_keyframe(&*source, &probe, target_ms).ok()?;
            let reader = RecordingReader::new(source, seek.byte_offset, seek.psi_packets, 4 << 20, stop.clone());
            marin_capture::decode_keyframe_preview_reader_with_video(reader, video_pid, stop)
        }
    };
    thumbnail(&frame.ok()?)
}

struct CacheInner {
    entries: HashMap<ThumbKey, (u64, ImageSrc)>,
    pending: HashSet<ThumbKey>,
    queue: VecDeque<ThumbReq>,
    stamp: u64,
    generation: u64,
    cancel: Arc<AtomicBool>,
}

impl Default for CacheInner {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            pending: HashSet::new(),
            queue: VecDeque::new(),
            stamp: 0,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

struct ThumbWorker {
    state: Arc<Mutex<CacheInner>>,
    wake: Arc<Condvar>,
}

static WORKER: OnceLock<ThumbWorker> = OnceLock::new();

fn worker() -> &'static ThumbWorker {
    WORKER.get_or_init(|| {
        let state = Arc::new(Mutex::new(CacheInner::default()));
        let wake = Arc::new(Condvar::new());
        let w_state = state.clone();
        let w_wake = wake.clone();
        std::thread::Builder::new()
            .name("marin-capture-thumbs".into())
            .spawn(move || {
                loop {
                    let (req, req_gen, stop) = {
                        let mut guard = w_state.lock().unwrap();
                        while guard.queue.is_empty() {
                            guard = w_wake.wait(guard).unwrap();
                        }
                        let req = guard.queue.pop_back().expect("non-empty queue");
                        (req, guard.generation, guard.cancel.clone())
                    };
                    let key = req.key();
                    let decoded = decode(req, stop);
                    let mut guard = w_state.lock().unwrap();
                    if guard.generation != req_gen {
                        continue;
                    }
                    guard.pending.remove(&key);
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
    if let Some(w) = WORKER.get() {
        let mut guard = w.state.lock().unwrap();
        guard.generation += 1;
        guard.queue.clear();
        guard.pending.clear();
        guard.entries.clear();
        let old_cancel = std::mem::replace(&mut guard.cancel, Arc::new(AtomicBool::new(false)));
        old_cancel.store(true, Ordering::Release);
    }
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
    pub resolved_end: bool,
}

#[derive(Clone, Default)]
struct CaptionScanCache {
    source_id: u64,
    caption_track: (Option<Pid>, u8),
    /// Sorted, merged `[start_ms, end_ms]` intervals that completed scanning without error.
    covered: Vec<(f64, f64)>,
    spans: Vec<ScannedCaption>,
}

#[derive(Clone, Copy)]
struct ActiveScanRange {
    source_id: u64,
    caption_track: (Option<Pid>, u8),
    start_ms: f64,
    end_ms: f64,
}

struct CaptionScanJob {
    seq: u64,
    source_id: u64,
    buffer: RingBuffer,
    recording: Option<CaptureRecording>,
    caption_track: (Option<Pid>, u8),
    subranges: Vec<(f64, f64)>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct CaptionScanState {
    seq: u64,
    active_range: Option<ActiveScanRange>,
    cancel: Option<Arc<AtomicBool>>,
    cached: Option<CaptionScanCache>,
    pending_job: Option<CaptionScanJob>,
}

struct CaptionWorker {
    state: Mutex<CaptionScanState>,
    wake: Condvar,
}

static CAPTION_SCAN: OnceLock<CaptionWorker> = OnceLock::new();
static CAPTION_WORKER_STARTED: std::sync::Once = std::sync::Once::new();
static CAPTION_SEQ: AtomicU64 = AtomicU64::new(0);

fn caption_worker() -> &'static CaptionWorker {
    CAPTION_SCAN.get_or_init(|| CaptionWorker {
        state: Mutex::new(CaptionScanState::default()),
        wake: Condvar::new(),
    })
}

fn caption_state() -> &'static Mutex<CaptionScanState> {
    &caption_worker().state
}

fn ensure_caption_worker() {
    CAPTION_WORKER_STARTED.call_once(|| {
        let w = caption_worker();
        std::thread::Builder::new()
            .name("marin-capture-captions-scan".into())
            .spawn(move || {
                loop {
                    let job = {
                        let mut guard = w.state.lock().unwrap();
                        while guard.pending_job.is_none() {
                            guard = w.wake.wait(guard).unwrap();
                        }
                        guard.pending_job.take().expect("non-empty pending_job")
                    };
                    run_caption_scan_job(
                        job.seq,
                        job.source_id,
                        &job.buffer,
                        job.recording.as_ref(),
                        job.caption_track,
                        &job.subranges,
                        &job.cancel,
                    );
                }
            })
            .expect("spawn capture caption scan thread");
    });
}

fn cancel_caption_scan() {
    let mut state = caption_state().lock().unwrap();
    state.seq += 1;
    CAPTION_SEQ.store(state.seq, Ordering::Release);
    state.active_range = None;
    state.pending_job = None;
    if let Some(cancel) = state.cancel.take() {
        cancel.store(true, Ordering::Release);
    }
    state.cached = None;
}

fn merge_interval(covered: &mut Vec<(f64, f64)>, start: f64, end: f64) {
    if !start.is_finite() || !end.is_finite() {
        return;
    }
    let (s, e) = (start.min(end), end.max(start));
    covered.push((s, e));
    covered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(covered.len());
    for (cs, ce) in covered.drain(..) {
        if let Some(last) = merged.last_mut()
            && cs <= last.1 + 1.0
        {
            last.1 = last.1.max(ce);
        } else {
            merged.push((cs, ce));
        }
    }
    *covered = merged;
}

#[cfg(test)]
fn is_covered(covered: &[(f64, f64)], start: f64, end: f64) -> bool {
    let e = end.max(start);
    covered
        .iter()
        .any(|&(cs, ce)| cs <= start + 1.0 && ce >= e - 1.0)
}

fn uncovered_subranges(covered: &[(f64, f64)], want_start: f64, want_end: f64) -> Vec<(f64, f64)> {
    let mut cursor = want_start;
    let target_end = want_end.max(want_start);
    let mut out = Vec::new();
    for &(cs, ce) in covered {
        if ce <= cursor + 1.0 {
            continue;
        }
        if cs > target_end - 1.0 {
            break;
        }
        if cs > cursor + 1.0 {
            out.push((cursor, cs.min(target_end)));
        }
        cursor = cursor.max(ce);
        if cursor >= target_end - 1.0 {
            return out;
        }
    }
    if cursor < target_end - 1.0 || out.is_empty() && covered.is_empty() {
        out.push((cursor, target_end));
    }
    out
}

fn merge_spans(existing: &mut Vec<ScannedCaption>, incoming: Vec<ScannedCaption>) {
    for span in incoming {
        if let Some(prev) = existing
            .iter_mut()
            .find(|c| c.text == span.text && (c.start_ms - span.start_ms).abs() < 250.0)
        {
            if span.resolved_end && !prev.resolved_end {
                *prev = span;
            }
        } else {
            existing.push(span);
        }
    }
    existing.sort_by(|a, b| a.start_ms.total_cmp(&b.start_ms));
}

/// Returns cached wider-viewport caption spans matching `source_id` and `caption_track`.
pub fn scanned_captions(source_id: u64, caption_track: (Option<Pid>, u8)) -> Vec<ScannedCaption> {
    let state = caption_state().lock().unwrap();
    match &state.cached {
        Some(c) if c.source_id == source_id && c.caption_track == caption_track => c.spans.clone(),
        _ => Vec::new(),
    }
}

/// Plans `(query_start, query_end, want_start, want_end)` for `[view_start_ms, view_end_ms]`.
/// Keeps signed negative timestamps intact for live buffers with leading B-frames, and clamps the
/// live upper bound to `live_end_ms` so unbroadcast future time is never marked covered.
fn plan_scan_bounds(
    recording: Option<&CaptureRecording>,
    live_end_ms: Option<f64>,
    view_start_ms: f64,
    view_end_ms: f64,
) -> (f64, f64, f64, f64) {
    if let Some(rec) = recording {
        let dur = rec.probe.duration_ms.max(1) as f64;
        let q_start = view_start_ms.clamp(0.0, dur);
        let q_end = view_end_ms.clamp(q_start, dur);
        let pad = ((q_end - q_start) * 0.25).clamp(2_000.0, 15_000.0);
        let w_start = (q_start - pad).max(0.0);
        let w_end = (q_end + pad).min(dur);
        (q_start, q_end, w_start, w_end)
    } else {
        let q_start = match live_end_ms {
            Some(live) => view_start_ms.min(live),
            None => view_start_ms,
        };
        let raw_end = view_end_ms.max(q_start);
        let q_end = match live_end_ms {
            Some(live) => raw_end.min(live).max(q_start),
            None => raw_end,
        };
        let pad = ((q_end - q_start) * 0.25).clamp(2_000.0, 15_000.0);
        let w_start = q_start - pad;
        let w_end = match live_end_ms {
            Some(live) => (q_end + pad).min(live).max(q_end),
            None => q_end + pad,
        };
        (q_start, q_end, w_start, w_end)
    }
}

fn is_query_covered_or_active(
    covered: &[(f64, f64)],
    active: Option<ActiveScanRange>,
    source_id: u64,
    caption_track: (Option<Pid>, u8),
    query_start: f64,
    query_end: f64,
) -> bool {
    let query_missing = uncovered_subranges(covered, query_start, query_end);
    if query_missing.is_empty() {
        return true;
    }
    active.is_some_and(|r| {
        r.source_id == source_id
            && r.caption_track == caption_track
            && query_missing
                .iter()
                .all(|&(a, b)| r.start_ms <= a + 1.0 && r.end_ms >= b - 1.0)
    })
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
    if !view_start_ms.is_finite() || !view_end_ms.is_finite() {
        return;
    }
    let live_end_ms = if recording.is_none() {
        buffer.with_index(|i| i.elapsed_span().map(|(_, live)| live as f64 / 90.0))
    } else {
        None
    };
    let (query_start, query_end, want_start, want_end) =
        plan_scan_bounds(recording, live_end_ms, view_start_ms, view_end_ms);

    let w = caption_worker();
    let enqueued = {
        let mut state = w.state.lock().unwrap();
        let same_cache = state
            .cached
            .as_ref()
            .is_some_and(|c| c.source_id == source_id && c.caption_track == caption_track);
        if !same_cache {
            state.cached = Some(CaptionScanCache {
                source_id,
                caption_track,
                covered: Vec::new(),
                spans: Vec::new(),
            });
        }
        let covered_or_active = state.cached.as_ref().is_some_and(|c| {
            is_query_covered_or_active(
                &c.covered,
                state.active_range,
                source_id,
                caption_track,
                query_start,
                query_end,
            )
        });
        if covered_or_active {
            return;
        }
        let subranges = state
            .cached
            .as_ref()
            .map(|c| uncovered_subranges(&c.covered, want_start, want_end))
            .unwrap_or_else(|| vec![(want_start, want_end)]);
        if subranges.is_empty() {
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
        state.pending_job = Some(CaptionScanJob {
            seq,
            source_id,
            buffer: buffer.clone(),
            recording: recording.cloned(),
            caption_track,
            subranges,
            cancel,
        });
        w.wake.notify_one();
        true
    };
    if enqueued {
        ensure_caption_worker();
    }
}

fn run_caption_scan_job(
    seq: u64,
    source_id: u64,
    buffer: &RingBuffer,
    recording: Option<&CaptureRecording>,
    caption_track: (Option<Pid>, u8),
    subranges: &[(f64, f64)],
    cancel: &Arc<AtomicBool>,
) {
    if let Some(rec) = recording {
        for &(sub_start, sub_end) in subranges {
            let mut cursor = sub_start;
            while cursor < sub_end - 0.5 || (sub_end - sub_start).abs() <= 0.5 {
                if cancel.load(Ordering::Acquire) || CAPTION_SEQ.load(Ordering::Acquire) != seq {
                    clear_active_if_seq(seq);
                    return;
                }
                let step_end = (cursor + RECORDING_SCAN_STEP_MS).min(sub_end).max(cursor);
                let Some(spans) =
                    scan_recording_captions(rec, caption_track, cursor, step_end, cancel)
                else {
                    clear_active_if_seq(seq);
                    return;
                };
                if cancel.load(Ordering::Acquire) {
                    clear_active_if_seq(seq);
                    return;
                }
                let notify = commit_scanned_window(seq, cancel, source_id, caption_track, cursor, step_end, spans);
                if notify {
                    super::send("captions", JsonValue::Null);
                }
                if step_end >= sub_end - 0.5 {
                    break;
                }
                cursor = step_end;
            }
        }
        clear_active_if_seq(seq);
    } else {
        for &(sub_start, sub_end) in subranges {
            if cancel.load(Ordering::Acquire) || CAPTION_SEQ.load(Ordering::Acquire) != seq {
                clear_active_if_seq(seq);
                return;
            }
            let Some(spans) =
                scan_buffer_captions(buffer, caption_track, sub_start, sub_end, cancel)
            else {
                clear_active_if_seq(seq);
                return;
            };
            if cancel.load(Ordering::Acquire) {
                clear_active_if_seq(seq);
                return;
            }
            let notify = commit_scanned_window(seq, cancel, source_id, caption_track, sub_start, sub_end, spans);
            if notify {
                super::send("captions", JsonValue::Null);
            }
        }
        clear_active_if_seq(seq);
    }
}

fn clear_active_if_seq(seq: u64) {
    let mut state = caption_state().lock().unwrap();
    if state.seq == seq {
        state.active_range = None;
    }
}

fn commit_scanned_window(
    seq: u64,
    cancel: &AtomicBool,
    source_id: u64,
    caption_track: (Option<Pid>, u8),
    start_ms: f64,
    end_ms: f64,
    spans: Vec<ScannedCaption>,
) -> bool {
    let mut state = caption_state().lock().unwrap();
    if state.seq != seq || cancel.load(Ordering::Acquire) {
        return false;
    }
    let Some(cache) = state.cached.as_mut() else {
        return false;
    };
    if cache.source_id != source_id || cache.caption_track != caption_track {
        return false;
    }
    merge_interval(&mut cache.covered, start_ms, end_ms);
    merge_spans(&mut cache.spans, spans);
    true
}

fn scan_buffer_captions(
    buffer: &RingBuffer,
    caption_track: (Option<Pid>, u8),
    start_ms: f64,
    end_ms: f64,
    cancel: &Arc<AtomicBool>,
) -> Option<Vec<ScannedCaption>> {
    let mid_ms = (start_ms + end_ms) * 0.5;
    let mid_ticks = (mid_ms * 90.0).round() as i64;
    let target = timeshift::resolve_capture_target(buffer, mid_ticks)?;
    let target_elapsed_ms = buffer
        .with_index(|i| {
            i.locate(target.pts, target.read_before)
                .map(|e| (e.elapsed + target.pts.since(e.pts)) as f64 / 90.0)
        })
        .unwrap_or(mid_ms);
    let half_secs = ((target_elapsed_ms - start_ms)
        .abs()
        .max((end_ms - target_elapsed_ms).abs())
        / 1000.0)
        .max(5.0);
    let timeline = marin_capture::extract_caption_timeline_cancelable(
        buffer,
        target,
        Duration::from_secs_f64(half_secs),
        caption_track.0,
        caption_track.1,
        cancel,
    );
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    Some(spans_relative_to_target(&timeline.spans(), target.pts, target_elapsed_ms))
}

pub(super) fn recording_end_byte(
    rec: &CaptureRecording,
    start_byte: u64,
    actual_start_ms: u64,
    to_ms: u64,
) -> u64 {
    let duration = rec.probe.duration_ms.max(1);
    if to_ms >= duration {
        return rec.probe.total_bytes;
    }
    let probe_ms = to_ms.saturating_add(5_000);
    if probe_ms >= duration {
        return rec.probe.total_bytes;
    }
    if let Ok(end_seek) = marin_ts::seek::seek_keyframe(&*rec.source, &rec.probe, probe_ms)
        && end_seek.actual_ms >= to_ms
    {
        // Include 2 MiB past the keyframe at `>= to_ms` so multiplexed caption PES packets
        // trailing video PTS near `to_ms` are not clipped.
        return end_seek
            .byte_offset
            .saturating_add(2 << 20)
            .min(rec.probe.total_bytes)
            .max(start_byte);
    }
    let span_ms = to_ms.saturating_sub(actual_start_ms).max(5_000);
    let estimated = rec
        .probe
        .total_bytes
        .saturating_mul(span_ms)
        .checked_div(duration)
        .unwrap_or(8 << 20);
    start_byte
        .saturating_add(estimated.saturating_mul(2).saturating_add(8 << 20))
        .min(rec.probe.total_bytes)
}

fn scan_recording_captions(
    rec: &CaptureRecording,
    caption_track: (Option<Pid>, u8),
    start_ms: f64,
    end_ms: f64,
    cancel: &Arc<AtomicBool>,
) -> Option<Vec<ScannedCaption>> {
    let duration = rec.probe.duration_ms.max(1);
    let from_ms = (start_ms.max(0.0).floor() as u64)
        .min(duration)
        .saturating_sub(5_000);
    let to_ms = (end_ms.max(start_ms).ceil() as u64)
        .min(duration)
        .saturating_add(2_000)
        .min(duration);
    let seek = marin_ts::seek::seek_keyframe(&*rec.source, &rec.probe, from_ms).ok()?;
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let end_byte = recording_end_byte(rec, seek.byte_offset, seek.actual_ms, to_ms);
    let max_bytes = end_byte.saturating_sub(seek.byte_offset);
    let mut reader = RecordingReader::new(
        rec.source.clone(),
        seek.byte_offset,
        seek.psi_packets,
        max_bytes,
        cancel.clone(),
    );
    let timeline = marin_capture::extract_caption_timeline_reader(
        &mut reader,
        caption_track.0,
        caption_track.1,
        cancel,
    );
    if cancel.load(Ordering::Acquire) || reader.had_error() {
        return None;
    }
    Some(
        timeline
            .spans()
            .into_iter()
            .map(|s| {
                let s_ms = marin_ts::seek::elapsed_ms(&rec.probe, s.start_pts) as f64;
                let e_ms = s_ms + (s.end_pts.since(s.start_pts).max(0) as f64 / 90.0);
                ScannedCaption {
                    start_ms: s_ms,
                    end_ms: e_ms,
                    text: s.text,
                    resolved_end: s.resolved_end,
                }
            })
            .collect(),
    )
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
            ScannedCaption {
                start_ms,
                end_ms: end_ms.max(start_ms),
                text: s.text.clone(),
                resolved_end: s.resolved_end,
            }
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::num::NonZeroU64;
    use std::path::PathBuf;

    use marin_core::Pts90k;
    use marin_ts::fixture::{arib_pmt, first_pmt, insert_pes, private_pes, replace_pmt};
    use marin_ts::{PACKET_LEN, TsEvent, TsParser};

    use super::*;

    fn crc16_ccitt(data: &[u8]) -> u16 {
        data.iter().fold(0u16, |crc, &b| {
            (0..8).fold(crc ^ u16::from(b) << 8, |c, _| {
                if c & 0x8000 != 0 { c << 1 ^ 0x1021 } else { c << 1 }
            })
        })
    }

    fn arib_data_group(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut group = vec![id << 2, 0x00, 0x00];
        group.extend((payload.len() as u16).to_be_bytes());
        group.extend_from_slice(payload);
        group.extend(crc16_ccitt(&group).to_be_bytes());
        [&[0x80, 0xFF, 0xF0][..], &group].concat()
    }

    fn arib_with_units(prefix: &[u8], units: &[u8]) -> Vec<u8> {
        let mut data = vec![0x3F];
        data.extend_from_slice(prefix);
        data.extend_from_slice(&(units.len() as u32).to_be_bytes()[1..]);
        data.extend_from_slice(units);
        data
    }

    fn arib_data_unit(param: u8, body: &[u8]) -> Vec<u8> {
        let mut unit = vec![0x1F, param];
        unit.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        unit.extend_from_slice(body);
        unit
    }

    fn arib_ascii_statement(ascii: &str) -> Vec<u8> {
        const CS: u8 = 0x0C;
        const LS1: u8 = 0x0E;
        const APS: u8 = 0x1C;
        const MSZ: u8 = 0x89;
        const CSI: u8 = 0x9B;
        if ascii.is_empty() {
            return arib_data_group(1, &arib_with_units(&[], &arib_data_unit(0x20, &[CS])));
        }
        let mut body = vec![CS];
        for (params, f) in [
            ("7", b'S'),
            ("960;540", b'V'),
            ("0;0", b'_'),
            ("36;36", b'W'),
            ("4", b'X'),
            ("24", b'Y'),
        ] {
            body.push(CSI);
            body.extend(params.bytes());
            body.extend([0x20, f]);
        }
        body.extend([APS, 0x47, 0x42, MSZ, LS1]);
        for b in ascii.bytes() {
            assert!(b == b' ' || (b'!'..=b'~').contains(&b));
            body.push(b);
        }
        arib_data_group(1, &arib_with_units(&[], &arib_data_unit(0x20, &body)))
    }

    pub(crate) fn captioned_sample_ts_with(statements: &[(f64, &str)]) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
        let ts = std::fs::read(&path).unwrap_or_else(|e| {
            panic!("{}: {e}. Run scripts/make-fixture.sh first.", path.display())
        });
        let mut events = Vec::new();
        TsParser::new().feed(&ts, &mut events);
        let video = events
            .iter()
            .find_map(|e| if let TsEvent::Pmt(pmt) = e { pmt.video_pid() } else { None })
            .expect("video stream in sample.ts PMT");
        let video_pts: Vec<Pts90k> = events
            .iter()
            .filter_map(|e| match e {
                TsEvent::Pes(p) if p.pid == video => p.pts,
                _ => None,
            })
            .collect();
        let first = *video_pts.first().expect("video PTS in sample.ts");
        let span = video_pts.iter().map(|p| p.since(first)).max().unwrap_or(0);
        let at = |secs: f64| first.add_ticks((secs * Pts90k::HZ as f64) as i64);

        let caption_pid = Pid::new(0x130);
        let (pmt_pid, section) = first_pmt(&ts).expect("PMT in sample.ts");
        let version = (section[5] >> 1) & 0x1F;
        let pmt = arib_pmt(&section, caption_pid, &[], version).expect("ARIB PMT");
        let mgmt = arib_data_group(
            0x00,
            &arib_with_units(&[0x01, 0x10, b'j', b'p', b'n', 0x80], &[]),
        );
        let mut pes = Vec::new();
        for &(secs, label) in statements {
            let pts = at(secs);
            if pts.since(first) > span {
                break;
            }
            pes.push((pts, private_pes(pts, &mgmt)));
            pes.push((pts, private_pes(pts, &arib_ascii_statement(label))));
        }
        let with_pmt = replace_pmt(&ts, pmt_pid, &[(first, pmt)]).expect("replace_pmt");
        insert_pes(&with_pmt, caption_pid, &pes).expect("insert_pes")
    }

    /// Builds a captioned MPEG-TS in memory from `fixtures/sample.ts` (available on Linux, macOS,
    /// and Windows CI runners) by rewriting its PMT and injecting ARIB STD-B24 caption PES packets
    /// on PID `0x130`.
    pub(crate) fn captioned_sample_ts() -> Vec<u8> {
        captioned_sample_ts_with(&[
            (0.5, "Caption test ABC 123"),
            (2.5, "Caption second line"),
            (4.5, "Caption middle 456"),
            (6.5, ""),
            (8.5, "Caption tail 789"),
        ])
    }

    /// Virtual >64 MiB TS source that inserts 66 MiB of MPEG-TS null packets (`0x1FFF`) between
    /// the head and tail of a captioned TS without allocating 66 MiB on the heap.
    struct PaddedLargeTsSource {
        head: Vec<u8>,
        null_bytes: u64,
        tail: Vec<u8>,
    }

    impl TsSource for PaddedLargeTsSource {
        fn len(&self) -> u64 {
            self.head.len() as u64 + self.null_bytes + self.tail.len() as u64
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
            let total = self.len();
            if offset >= total || buf.is_empty() {
                return Ok(0);
            }
            let head_end = self.head.len() as u64;
            let null_end = head_end + self.null_bytes;
            let n = buf.len().min((total - offset) as usize);
            for (i, slot) in buf[..n].iter_mut().enumerate() {
                let pos = offset + i as u64;
                if pos < head_end {
                    *slot = self.head[pos as usize];
                } else if pos < null_end {
                    let pkt_off = ((pos - head_end) % PACKET_LEN as u64) as usize;
                    *slot = match pkt_off {
                        0 => 0x47,
                        1 => 0x1F,
                        2 => 0xFF,
                        3 => 0x10,
                        _ => 0xFF,
                    };
                } else {
                    *slot = self.tail[(pos - null_end) as usize];
                }
            }
            Ok(n)
        }
    }

    #[test]
    fn filmstrip_tiles_show_the_picked_second_video() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tracks.ts");
        let ts = std::fs::read(&path).expect("fixtures/tracks.ts missing; run scripts/make-tracks-fixture.sh");
        let buf_path = std::env::temp_dir().join(format!("marin-thumbs-sub-{}", std::process::id()));
        let packets = NonZeroU64::new((ts.len() / PACKET_LEN + 1) as u64).unwrap();
        let (mut writer, buffer) = marin_buffer::create(&buf_path, packets).unwrap();
        ts.chunks(50_000).for_each(|c| writer.append(c).unwrap());
        let source: Arc<dyn TsSource> = Arc::new(marin_ts::seek::SliceTsSource(ts));
        let probe = marin_ts::seek::probe_ts(&*source).unwrap();

        // smptebars' left bar is grey from the top; testsrc is black in that corner.
        for (video_pid, size, luma) in [(None, (360, 270), 0..60), (Some(Pid::new(0x101)), (360, 240), 150..230)] {
            let (offset, _, _) = timeshift::resolve_scrub_keyframe(&buffer, video_pid, 5 * timeshift::SECOND).unwrap();
            let key = ThumbKey::Buffer { buffer_id: 1, offset, video_pid };
            let from_buffer = ThumbReq::Buffer { key, buffer: buffer.clone(), offset };
            let key = ThumbKey::Recording { source_ptr: 0, total_bytes: probe.total_bytes, bucket_ms: 5_000, video_pid };
            let from_recording = ThumbReq::Recording { key, source: source.clone(), probe: probe.clone(), target_ms: 5_000 };
            for req in [from_buffer, from_recording] {
                let (w, h, rgba) = decode(req, Arc::default()).expect("a thumbnail");
                assert_eq!((w, h), size, "{video_pid:?}");
                let at = 4 * (10 * w as usize + 10);
                assert!(rgba[at..at + 3].iter().all(|c| luma.contains(c)), "{video_pid:?} {:?}", &rgba[at..at + 3]);
            }
        }
        let _ = std::fs::remove_file(&buf_path);
    }

    #[test]
    fn negative_b_frame_view_start_is_covered_after_one_live_scan() {
        clear();
        let ts = captioned_sample_ts();
        let path = std::env::temp_dir().join(format!("marin-thumbs-neg-{}", std::process::id()));
        let packets = NonZeroU64::new((ts.len() / PACKET_LEN + 1) as u64).unwrap();
        let (mut writer, buffer) = marin_buffer::create(&path, packets).unwrap();
        writer.append(&ts).unwrap();

        let source_id = 9001;
        let track = (None, 0);
        let live_end = buffer
            .with_index(|i| i.elapsed_span().map(|(_, live)| live as f64 / 90.0))
            .unwrap();
        let (q_start, q_end, w_start, w_end) =
            plan_scan_bounds(None, Some(live_end), -66.73333333333333, 9_500.0);
        assert!(w_start < q_start, "w_start {w_start} must be below negative q_start {q_start}");
        assert!(
            w_end <= live_end + 1e-6,
            "live scan w_end {w_end} must never mark future time past live_end {live_end} covered"
        );

        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut st = caption_state().lock().unwrap();
            st.seq += 1;
            let seq = st.seq;
            CAPTION_SEQ.store(seq, Ordering::Release);
            st.cached = Some(CaptionScanCache {
                source_id,
                caption_track: track,
                covered: Vec::new(),
                spans: Vec::new(),
            });
            drop(st);
            run_caption_scan_job(seq, source_id, &buffer, None, track, &[(w_start, w_end)], &cancel);
        }

        let seq_after_first = CAPTION_SEQ.load(Ordering::Acquire);
        // A second request with the same negative B-frame start must hit cache without spawning.
        request_caption_scan(source_id, &buffer, None, track, -66.73333333333333, 9_500.0);
        assert_eq!(
            CAPTION_SEQ.load(Ordering::Acquire),
            seq_after_first,
            "negative view_start_ms must hit cached coverage instead of re-spawning"
        );
        let spans = scanned_captions(source_id, track);
        assert!(
            spans.iter().any(|s| s.text.contains("Caption test ABC 123")),
            "expected live buffer captions, got {spans:?}"
        );
        assert!(is_covered(
            &caption_state().lock().unwrap().cached.as_ref().unwrap().covered,
            q_start,
            q_end
        ));
    }

    #[test]
    fn recording_caption_scan_reads_past_64_mib_and_merges_zoom_out_intervals() {
        clear();
        let ts = captioned_sample_ts();
        let total_packets = ts.len() / PACKET_LEN;
        let split_byte = (total_packets / 2) * PACKET_LEN;
        let null_packets = ((66 << 20) / PACKET_LEN) + 1;
        let source: Arc<dyn TsSource> = Arc::new(PaddedLargeTsSource {
            head: ts[..split_byte].to_vec(),
            null_bytes: (null_packets * PACKET_LEN) as u64,
            tail: ts[split_byte..total_packets * PACKET_LEN].to_vec(),
        });
        assert!(source.len() > (66 << 20));
        let probe = marin_ts::seek::probe_ts(&*source).unwrap();
        let rec = CaptureRecording {
            source,
            probe: probe.clone(),
            chapters: Vec::new(),
            base_elapsed_ms: 0,
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let spans =
            scan_recording_captions(&rec, (None, 0), 0.0, probe.duration_ms as f64, &cancel)
                .expect("recording scan succeeds");
        // Head caption (0.5 s) is near byte 0; tail caption (8.5 s) sits past offset 66 MiB.
        assert!(
            spans.iter().any(|s| s.start_ms < 2_000.0 && s.text.contains("Caption test ABC 123")),
            "missing head caption in {spans:?}"
        );
        assert!(
            spans.iter().any(|s| s.start_ms > 7_500.0 && s.text.contains("Caption tail 789")),
            "missing tail caption past 64 MiB in {spans:?}"
        );

        // Verify interval coverage tracking only marks scanned ranges and fills remaining ranges on zoom-out.
        let mut covered = Vec::new();
        merge_interval(&mut covered, 0.0, 3_000.0);
        assert!(!is_covered(&covered, 0.0, probe.duration_ms as f64));
        let missing = uncovered_subranges(&covered, 0.0, 10_000.0);
        assert_eq!(missing, vec![(3_000.0, 10_000.0)]);
        merge_interval(&mut covered, 3_000.0, 10_000.0);
        assert!(is_covered(&covered, 0.0, 10_000.0));
    }

    #[test]
    fn live_scan_does_not_cover_past_live_edge_and_merge_spans_upgrades_unresolved_tail() {
        // 1. Live bounds clamp w_end to live_end_ms so captions arriving later in [live, live + pad]
        // trigger an uncovered subrange scan once live_end_ms advances.
        let (_, _, w_start, w_end) = plan_scan_bounds(None, Some(30_000.0), 10_000.0, 30_000.0);
        assert_eq!(w_end, 30_000.0);
        let mut covered = Vec::new();
        merge_interval(&mut covered, w_start, w_end);
        assert!(is_covered(&covered, 10_000.0, 30_000.0));
        assert!(
            !is_covered(&covered, 10_000.0, 35_000.0),
            "future live range 30s..35s must remain uncovered until scanned after arrival"
        );
        assert_eq!(
            uncovered_subranges(&covered, 10_000.0, 35_000.0),
            vec![(30_000.0, 35_000.0)]
        );

        // 2. merge_spans replaces an unresolved 5 s fallback tail with the resolved clear end.
        let mut spans = vec![ScannedCaption {
            start_ms: 119_000.0,
            end_ms: 124_000.0,
            text: "Boundary line".into(),
            resolved_end: false,
        }];
        merge_spans(
            &mut spans,
            vec![ScannedCaption {
                start_ms: 119_002.0,
                end_ms: 120_400.0,
                text: "Boundary line".into(),
                resolved_end: true,
            }],
        );
        assert_eq!(spans.len(), 1);
        assert!(spans[0].resolved_end);
        assert!((spans[0].end_ms - 120_400.0).abs() < 1e-6);
    }

    #[test]
    fn commit_scanned_window_rejects_stale_seq_and_cancelled_scans() {
        clear();
        let source_id = 77_001;
        let track = (None, 0);
        let seq = {
            let mut st = caption_state().lock().unwrap();
            st.seq += 1;
            let s = st.seq;
            CAPTION_SEQ.store(s, Ordering::Release);
            st.cached = Some(CaptionScanCache {
                source_id,
                caption_track: track,
                covered: Vec::new(),
                spans: Vec::new(),
            });
            s
        };
        let active_cancel = Arc::new(AtomicBool::new(false));
        let stale_span = || {
            vec![ScannedCaption {
                start_ms: 1_000.0,
                end_ms: 2_000.0,
                text: "stale".into(),
                resolved_end: true,
            }]
        };
        // Wrong seq is rejected even if source_id and track match.
        assert!(!commit_scanned_window(
            seq - 1,
            &active_cancel,
            source_id,
            track,
            0.0,
            5_000.0,
            stale_span(),
        ));
        // Cancelled flag is rejected even if seq matches.
        let cancelled = Arc::new(AtomicBool::new(true));
        assert!(!commit_scanned_window(
            seq,
            &cancelled,
            source_id,
            track,
            0.0,
            5_000.0,
            stale_span(),
        ));
        assert!(scanned_captions(source_id, track).is_empty());

        // Matching seq and uncancelled commits cleanly.
        assert!(commit_scanned_window(
            seq,
            &active_cancel,
            source_id,
            track,
            0.0,
            5_000.0,
            stale_span(),
        ));
        assert_eq!(scanned_captions(source_id, track).len(), 1);
    }

    #[test]
    fn union_coverage_deduplicates_queries_split_across_covered_and_active_ranges() {
        let source_id = 42;
        let track = (None, 0);
        let covered = vec![(0.0, 10_000.0)];
        let active = Some(ActiveScanRange {
            source_id,
            caption_track: track,
            start_ms: 10_000.0,
            end_ms: 25_000.0,
        });
        // Spans both covered [0..10s] and active [10s..25s]: already handled, must not restart.
        assert!(is_query_covered_or_active(&covered, active, source_id, track, 5_000.0, 20_000.0));
        // Extends past active [25s..30s]: must trigger a new scan.
        assert!(!is_query_covered_or_active(&covered, active, source_id, track, 5_000.0, 30_000.0));
        // Different source_id: active scan does not cover it.
        assert!(!is_query_covered_or_active(&covered, active, source_id + 1, track, 5_000.0, 20_000.0));
        // Fully covered by cache alone without active scan.
        assert!(is_query_covered_or_active(&covered, None, source_id, track, 1_000.0, 9_000.0));
    }
}
