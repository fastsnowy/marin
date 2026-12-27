//! The capture window's UI on its engine thread.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use marin_capture::{Format, Target};
use marin_player_core::keymap::Command as Key;
use marin_player_core::picker::{
    MIN_TIMELINE_SPAN_MS, TimelineViewport, format_rel_time, format_smpte_timecode, x_to_fraction,
};
use marin_player_core::player::CaptureRecording;
use marin_player_core::prefs::effective_caption_font;
use marin_player_core::state::{CaptureCaptionMode, DEFAULT_CAPTURE_WINDOW_MS, Settings};
use marin_player_core::timeshift::{self, SECOND, Timeline};
#[cfg(feature = "js")]
use marin_plugins::api::Place;
use nsh_core::JsonValue;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use super::model::{
    Info, Job, Move, PendingTarget, Scene, SceneKind, bindings, expansion_covers_goal,
    index_for_ms, load_recording_session, load_recording_target_fast, recording_buffer_covers,
    recording_caption_lookback, recording_ms, recording_span_ms, thumbnail,
};
use super::scrub::ScrubSource;
use super::timeline::{nle_timeline, timeshift_bar};
use super::{ExpandGuard, INBOX, KIND, LOADS, core, deliver, out, preview, send, supersede};
use crate::core::SettingsView;
use crate::icons::{Icon, icon};
use crate::kit::{button, icon_button};
#[cfg(feature = "js")]
use crate::kit::{capped_button, estimate_item_width, fit_indices, overflow_button, popup_at_press};
use crate::settings::model::Category;
use crate::theme::{
    ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_MD, SMALL, TEXT,
    TEXT_2, WARN, c,
};
use crate::windows;

const BG: u32 = 0x090A0EFF;
/// Wheel travel, in points, that moves one frame.
const SCROLL_STEP: f32 = 18.;
/// Left padding that clears the traffic lights.
const TRAFFIC_LIGHTS: f32 = if cfg!(target_os = "macos") { 78. } else { 16. };
/// How long the filters stay unchanged before the session is decoded through them again.
const REFILTER_SETTLE: Duration = Duration::from_millis(400);
/// Pre-fetch adjacent session when shuttle playback comes within this many ms of an edge.
const SHUTTLE_SLIDE_MARGIN_MS: f64 = 350.0;
/// Cap lazily decoded session thumbnails so long capture windows stay bounded in memory.
const MAX_SESSION_THUMBS: usize = 64;
/// The timeline span shown when a source first opens, and the first zoom back from `全体`.
const INITIAL_VIEWPORT_SPAN_MS: f64 = 10_000.0;
/// A scene step: the span of a decoded session, both sides of the selected frame.
const SCENE_STEP: i64 = 2 * DEFAULT_CAPTURE_WINDOW_MS as i64 * SECOND / 1000;
/// Process-global IDs so closed/reopened capture windows never collide in caption caches or notes.
static NEXT_SOURCE_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_WORK_ID: AtomicU64 = AtomicU64::new(0);
const CAPTION_MODES: [(CaptureCaptionMode, &str); 3] = [
    (CaptureCaptionMode::None, "字幕なし"),
    (CaptureCaptionMode::Burned, "字幕あり"),
    (CaptureCaptionMode::Both, "両方"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SlideDir {
    Backward,
    Forward,
}

/// Reports `"slide_failed"` on drop unless disarmed before delivering `SceneKind::Slide`.
struct SlideGuard {
    load: u64,
    armed: bool,
}

impl Drop for SlideGuard {
    fn drop(&mut self) {
        if self.armed && LOADS.load(Ordering::Acquire) == self.load {
            let load = self.load;
            windows::on_main(move || {
                if LOADS.load(Ordering::Acquire) == load {
                    send("slide_failed", JsonValue::from(load));
                }
            });
        }
    }
}

fn shuttle_slide_margin_ms(window_ms: f64) -> f64 {
    SHUTTLE_SLIDE_MARGIN_MS.min(window_ms * 0.4)
}

fn shuttle_slide_target_ms(dir: SlideDir, edge_ms: f64, window_ms: f64, domain: (f64, f64)) -> f64 {
    match dir {
        SlideDir::Forward => (edge_ms + window_ms * 0.5).min(domain.1),
        SlideDir::Backward => (edge_ms - window_ms * 0.5).max(domain.0),
    }
}

fn shuttle_hit_edge(
    rate: f64,
    playhead_ms: f64,
    s_start: f64,
    s_end: f64,
    domain: (f64, f64),
    exhausted: Option<SlideDir>,
) -> Option<f64> {
    if rate > 0.0
        && (playhead_ms >= domain.1
            || (s_end >= domain.1 - 50.0 && playhead_ms >= s_end)
            || (exhausted == Some(SlideDir::Forward) && playhead_ms >= s_end))
    {
        return Some(s_end.min(domain.1));
    }
    if rate < 0.0
        && (playhead_ms <= domain.0
            || (s_start <= domain.0 + 50.0 && playhead_ms <= s_start)
            || (exhausted == Some(SlideDir::Backward) && playhead_ms <= s_start))
    {
        return Some(s_start.max(domain.0));
    }
    None
}

fn shuttle_page_turn_viewport(
    vp: TimelineViewport,
    clamped_ms: f64,
    rate: f64,
    domain: (f64, f64),
) -> TimelineViewport {
    let span = vp.span_ms();
    if rate > 0.0 && (clamped_ms > vp.end_ms - 0.08 * span || clamped_ms < vp.start_ms) {
        let start = clamped_ms - 0.15 * span;
        TimelineViewport::new(start, start + span).clamp_to(domain)
    } else if rate < 0.0 && (clamped_ms < vp.start_ms + 0.08 * span || clamped_ms > vp.end_ms) {
        let start = clamped_ms - 0.85 * span;
        TimelineViewport::new(start, start + span).clamp_to(domain)
    } else {
        vp
    }
}

/// Whether `vp` shows (nearly) all of `domain`, as `全体` does.
fn shows_whole(vp: TimelineViewport, domain: (f64, f64)) -> bool {
    vp.span_ms() >= (domain.1 - domain.0).max(1.0) * 0.98
}

/// `span_ms` of timeline around `center_ms`, inside `domain`.
fn viewport_around(center_ms: f64, span_ms: f64, domain: (f64, f64)) -> TimelineViewport {
    TimelineViewport::new(center_ms - span_ms * 0.5, center_ms + span_ms * 0.5).clamp_to(domain)
}

/// The viewport a `Fresh` scene opens with. On the source already shown (`prev`: its viewport and
/// domain), the zoom stays: the whole domain when it showed all of it, else the same span around
/// `center_ms`. A new source opens at `INITIAL_VIEWPORT_SPAN_MS`.
fn fresh_viewport(prev: Option<(TimelineViewport, (f64, f64))>, center_ms: f64, domain: (f64, f64)) -> TimelineViewport {
    match prev {
        Some((vp, prev_domain)) if shows_whole(vp, prev_domain) => TimelineViewport::new(domain.0, domain.1),
        Some((vp, _)) => viewport_around(center_ms, vp.span_ms(), domain),
        None => viewport_around(center_ms, INITIAL_VIEWPORT_SPAN_MS, domain),
    }
}

/// The viewport after the live buffer's domain moves from `prev_domain` to `domain`: one that
/// showed all of it follows the whole buffer, others stay where they are inside it.
fn live_viewport(vp: TimelineViewport, prev_domain: (f64, f64), domain: (f64, f64)) -> TimelineViewport {
    if shows_whole(vp, prev_domain) { TimelineViewport::new(domain.0, domain.1) } else { vp.clamp_to(domain) }
}

/// Whether `next` comes from the stream or recording `prev` shows.
fn same_source(prev: &Scene, next: &Scene) -> bool {
    match (&prev.recording, &next.recording) {
        (None, None) => prev.buffer.same(&next.buffer),
        (Some(a), Some(b)) => {
            Arc::ptr_eq(&a.source, &b.source) && a.probe.total_bytes == b.probe.total_bytes && a.probe.start_pts == b.probe.start_pts
        }
        _ => false,
    }
}

type DeferredWork = Box<dyn FnOnce(Job) -> String + Send>;

/// The capture window's state on its engine thread.
#[derive(Clone, Copy)]
pub(super) struct Cap {
    pub(super) scene: Stored<Option<Scene>>,
    /// Cached domain timestamps (ms) for every frame in `scene.session.frames`.
    pub(super) frame_ms: Stored<Vec<f64>>,
    /// Lazily cached thumbnails for frames inside the active `Session`.
    pub(super) session_thumbs: Stored<HashMap<usize, ImageSrc>>,
    /// Incremented on each `Fresh` scene so caption caches stay isolated per stream or recording.
    pub(super) source_id: Stored<u64>,
    /// Incremented whenever `scene.buffer` switches to a distinct `RingBuffer` allocation so
    /// scratch-buffer offsets from recording jumps never collide in the thumbnail cache.
    pub(super) buffer_id: Stored<u64>,
    /// Changes whenever `scene` does.
    pub(super) generation: Signal<u64>,
    pub(super) thumb_gen: Signal<u64>,
    pub(super) caption_gen: Signal<u64>,
    pub(super) selected: Signal<usize>,
    pub(super) settings: Signal<Arc<SettingsView>>,
    pub(super) note: Signal<Option<String>>,
    pub(super) busy: Signal<bool>,
    pub(super) loading: Signal<bool>,
    pub(super) timeline: Signal<Option<Timeline>>,
    pub(super) viewport: Signal<TimelineViewport>,
    /// The zoomed span `全体` replaced, restored by the next zoom toggle.
    pub(super) last_zoom_span_ms: Stored<f64>,
    pub(super) shuttle: Signal<f64>,
    pub(super) shuttle_clock: Stored<Option<(Instant, f64)>>,
    pub(super) slide_in_flight: Stored<Option<(SlideDir, u64, f64)>>,
    pub(super) exhausted_slide_edge: Stored<Option<SlideDir>>,
    pub(super) slide_retry_after: Stored<Option<Instant>>,
    pub(super) queued_steps: Stored<Vec<Move>>,
    pub(super) queued_step_gen: Signal<u64>,
    pub(super) deferred_work: Stored<Option<DeferredWork>>,
    pub(super) work_id: Stored<u64>,
    #[cfg(feature = "js")]
    pub(super) deferred_image_waiters: Stored<bool>,
    /// Where a timeshift jump is going, until its scene arrives.
    pub(super) pending: Signal<Option<i64>>,
    /// Where a recording jump is going, in ms of the whole recording, until its scene arrives.
    pub(super) pending_ms: Signal<Option<u64>>,
    pub(super) pending_target: Stored<Option<PendingTarget>>,
    /// The overview bar's fraction (`0..=1`) while it is dragged.
    pub(super) scrub: Signal<Option<f32>>,
    /// The timeline playhead position (ms) while dragging outside `Session::frames`.
    pub(super) scrub_ms: Signal<Option<f64>>,
    pub(super) track_w: Signal<f32>,
    pub(super) bar_w: Stored<f32>,
    pub(super) controls_w: Signal<f32>,
    pub(super) wheel: Stored<f32>,
    /// When a plugin last changed the filters, until the session is decoded through them again.
    pub(super) filters_changed: Stored<Option<Instant>>,
    #[cfg(feature = "js")]
    pub(super) plugins: Signal<Arc<crate::plugins::Listing>>,
    /// Whether the plugin panel drawer is open.
    #[cfg(feature = "js")]
    pub(super) drawer: Signal<bool>,
    /// The `Capture` root, so menus opened from rebuilt views outlive the rebuild.
    pub(super) owner: Owner,
}

pub(super) fn recording_span_ms_opt(buffer: &marin_buffer::RingBuffer, rec: &CaptureRecording) -> Option<(u64, u64)> {
    recording_span_ms(buffer, rec)
}

impl Cap {
    fn read<R: PartialEq + 'static>(self, f: impl Fn(&Settings) -> R + 'static) -> Memo<R> {
        computed(move || self.settings.with(|v| f(&v.settings)))
    }

    pub(super) fn with_scene<R>(self, f: impl FnOnce(&Scene) -> R) -> Option<R> {
        self.scene.with(|s| s.as_ref().map(f))
    }

    pub(super) fn frame_ms_at(self, index: usize) -> Option<f64> {
        self.frame_ms.with(|v| v.get(index).copied())
    }

    pub(super) fn session_span_ms(self) -> Option<(f64, f64)> {
        self.frame_ms.with(|v| {
            let first = *v.first()?;
            let last = *v.last()?;
            Some((first, last.max(first)))
        })
    }

    pub(super) fn domain_ms(self) -> (f64, f64) {
        let t = self.timeline.get_untracked();
        self.with_scene(|s| s.domain_ms(t)).unwrap_or((0.0, 1000.0))
    }

    pub(super) fn cti_ms(self) -> f64 {
        if let Some(ms) = self.scrub_ms.get_untracked() {
            return ms;
        }
        if let Some(frac) = self.scrub.get_untracked() {
            if let Some(duration) = self.with_scene(|s| s.recording.as_ref().map(|r| r.probe.duration_ms)).flatten() {
                return f64::from(frac.clamp(0.0, 1.0)) * duration as f64;
            }
            if let Some(t) = self.timeline.get_untracked() {
                return t.at_fraction(frac) as f64 / 90.0;
            }
        }
        if let Some(ms) = self.pending_ms.get_untracked() {
            return ms as f64;
        }
        if let Some(elapsed) = self.pending.get_untracked() {
            return elapsed as f64 / 90.0;
        }
        let selected = self.selected.get_untracked();
        let base = self.frame_ms_at(selected).unwrap_or(0.0);
        let queued: f64 = self.queued_steps.with(|q| q.iter().map(|m| m.approx_ms()).sum());
        if queued != 0.0 {
            let domain = self.domain_ms();
            (base + queued).max(domain.0).min(domain.1.max(domain.0))
        } else {
            base
        }
    }

    pub(super) fn cti_ms_tracked(self) -> f64 {
        self.generation.get();
        self.queued_step_gen.get();
        if let Some(ms) = self.scrub_ms.get() {
            return ms;
        }
        if let Some(frac) = self.scrub.get() {
            if let Some(duration) = self.with_scene(|s| s.recording.as_ref().map(|r| r.probe.duration_ms)).flatten() {
                return f64::from(frac.clamp(0.0, 1.0)) * duration as f64;
            }
            if let Some(t) = self.timeline.get() {
                return t.at_fraction(frac) as f64 / 90.0;
            }
        }
        if let Some(ms) = self.pending_ms.get() {
            return ms as f64;
        }
        if let Some(elapsed) = self.pending.get() {
            return elapsed as f64 / 90.0;
        }
        let selected = self.selected.get();
        let base = self.frame_ms_at(selected).unwrap_or(0.0);
        let queued: f64 = self.queued_steps.with(|q| q.iter().map(|m| m.approx_ms()).sum());
        if queued != 0.0 {
            let domain = self.domain_ms();
            (base + queued).max(domain.0).min(domain.1.max(domain.0))
        } else {
            base
        }
    }

    pub(super) fn origin_ms(self) -> Option<f64> {
        let origin = self.with_scene(|s| s.session.selected)?;
        self.frame_ms_at(origin)
    }

    pub(super) fn session_thumb_at_ms(self, ms: f64) -> Option<ImageSrc> {
        let idx = self.frame_ms.with(|v| (!v.is_empty()).then(|| index_for_ms(v, ms)))?;
        if let Some(cached) = self.session_thumbs.with(|m| m.get(&idx).cloned()) {
            return Some(cached);
        }
        let src = self.with_scene(|s| {
            let (w, h, rgba) = thumbnail(s.session.frames.get(idx)?)?;
            Some(ImageSrc::rgba(w, h, rgba))
        })??;
        self.session_thumbs.with(|m| {
            if m.len() >= MAX_SESSION_THUMBS {
                m.clear();
            }
            m.insert(idx, src.clone());
        });
        Some(src)
    }

    fn set_viewport_if_changed(self, next_vp: TimelineViewport) {
        if next_vp != self.viewport.get_untracked() {
            self.viewport.set(next_vp);
        }
    }

    fn has_queued_steps(self) -> bool {
        !self.queued_steps.with(|q| q.is_empty())
    }

    fn active_expanding_window_ms(self) -> Option<f64> {
        let cur_load = LOADS.load(Ordering::Acquire);
        self.with_scene(|s| (s.load_id == cur_load).then_some(s.expanding_window_ms).flatten())
            .flatten()
    }

    /// Drops a save waiting for an expansion, noting `msg`. Returns whether there was one.
    fn fail_deferred_work(self, msg: &str) -> bool {
        let failed = self.deferred_work.replace(None).is_some();
        if failed {
            self.busy.set(false);
            self.note.set(Some(msg.to_owned()));
        }
        failed
    }

    #[cfg(feature = "js")]
    fn reject_deferred_image_waiters(self, reason: &str) {
        if self.deferred_image_waiters.replace(false) {
            for waiter in super::take_waiters() {
                (waiter.reply)(Err(reason.to_owned()));
            }
        }
    }

    fn flush_deferred_after_expansion(self) {
        if let Some(work) = self.deferred_work.replace(None) {
            let settings = self.settings.with_untracked(|v| v.settings.clone());
            if let Some(job) = self.current_job(&settings) {
                let work_id = NEXT_WORK_ID.fetch_add(1, Ordering::Relaxed) + 1;
                self.work_id.replace(work_id);
                std::thread::spawn(move || {
                    let note = work(job);
                    send("note", JsonValue::Array(vec![note.into(), true.into(), work_id.into()]));
                });
            } else {
                self.busy.set(false);
            }
        }
        #[cfg(feature = "js")]
        if self.deferred_image_waiters.get() || super::images_waiting() {
            self.answer_image();
        }
    }

    /// Takes the scene waiting in the inbox.
    fn take_scene(self) {
        let Some(scene) = INBOX.lock().unwrap().take() else { return };
        if scene.load_id != LOADS.load(Ordering::Acquire) {
            return;
        }
        let kind = scene.kind;
        let first_open = self.scene.with(|s| s.is_none());
        let same_source = self.with_scene(|prev| same_source(prev, &scene)).unwrap_or(false);
        let prev_view = same_source.then(|| (self.viewport.get_untracked(), self.domain_ms()));
        let same_buffer = self
            .with_scene(|prev| prev.buffer.same(&scene.buffer))
            .unwrap_or(false);
        if !same_buffer {
            let next_buf_id = self.buffer_id.get() + 1;
            self.buffer_id.replace(next_buf_id);
        }
        let viewing_pts = self
            .with_scene(|s| s.session.frames.get(self.selected.get_untracked()).map(|f| f.pts))
            .flatten();
        let frame_ms = scene.all_frame_ms();

        let mut selected = match kind {
            SceneKind::Expansion | SceneKind::Slide => viewing_pts
                .map(|pts| scene.index_for_pts(pts))
                .unwrap_or(scene.session.selected),
            SceneKind::Fresh | SceneKind::Jump => scene.session.selected,
        };

        let mut save_aborted = false;
        let applied_queued_steps = if kind == SceneKind::Expansion {
            let queued = self.queued_steps.with(std::mem::take);
            if !queued.is_empty() {
                for mv in queued {
                    selected = scene.step(selected, mv);
                }
                self.queued_step_gen.set(self.queued_step_gen.get_untracked() + 1);
                if let Some(f) = scene.session.frames.get(selected) {
                    println!("capture: select index={selected} pts={}", f.pts.ticks());
                }
                true
            } else {
                false
            }
        } else if matches!(kind, SceneKind::Fresh | SceneKind::Jump) {
            save_aborted = self.fail_deferred_work("保存を中断しました");
            #[cfg(feature = "js")]
            self.reject_deferred_image_waiters("capture interrupted");
            let cleared = self.queued_steps.with(|q| {
                let had = !q.is_empty();
                q.clear();
                had
            });
            if cleared {
                self.queued_step_gen.set(self.queued_step_gen.get_untracked() + 1);
            }
            false
        } else {
            false
        };

        let timeline = scene.timeline(selected);
        let domain = scene.domain_ms(timeline);

        if kind == SceneKind::Fresh || first_open {
            if !same_source {
                let next_id = NEXT_SOURCE_ID.fetch_add(1, Ordering::Relaxed);
                self.source_id.replace(next_id);
                super::thumbs::clear();
            }
            super::stop_scrub();
            self.scrub.set(None);
            self.scrub_ms.set(None);
            let center_ms = frame_ms.get(selected).copied().unwrap_or((domain.0 + domain.1) * 0.5);
            self.set_viewport_if_changed(fresh_viewport(prev_view, center_ms, domain));
            self.shuttle.set(0.0);
            self.shuttle_clock.replace(None);
            if !save_aborted {
                self.note.set(None);
            }
        } else if kind == SceneKind::Jump || applied_queued_steps {
            let cti_ms = frame_ms.get(selected).copied().unwrap_or((domain.0 + domain.1) * 0.5);
            let next_vp = self.viewport.get_untracked().ensure_visible(cti_ms, 0.08, domain);
            self.set_viewport_if_changed(next_vp);
            if kind == SceneKind::Jump && !save_aborted {
                self.note.set(None);
            }
        } else {
            let next_vp = self.viewport.get_untracked().clamp_to(domain);
            self.set_viewport_if_changed(next_vp);
        }

        if kind == SceneKind::Slide {
            if let Some((dir, flight_load, prev_edge)) = self.slide_in_flight.get()
                && flight_load == scene.load_id
            {
                let gained = match dir {
                    SlideDir::Forward => frame_ms.last().copied().map_or(0.0, |new_end| new_end - prev_edge),
                    SlideDir::Backward => frame_ms.first().copied().map_or(0.0, |new_start| prev_edge - new_start),
                };
                if gained < 15.0 {
                    self.exhausted_slide_edge.replace(Some(dir));
                }
            }
        } else {
            self.exhausted_slide_edge.replace(None);
        }

        self.scene.replace(Some(scene));
        self.frame_ms.replace(frame_ms);
        self.session_thumbs.with(|m| m.clear());
        self.selected.set(selected);
        self.timeline.set(timeline);
        self.slide_in_flight.replace(None);
        self.slide_retry_after.replace(None);

        if matches!(kind, SceneKind::Fresh | SceneKind::Jump | SceneKind::Expansion) {
            self.loading.set(false);
            self.pending.set(None);
            self.pending_ms.set(None);
            self.pending_target.replace(None);
        }
        self.generation.set(self.generation.get_untracked() + 1);

        if kind == SceneKind::Expansion {
            self.flush_deferred_after_expansion();
        }
    }

    fn select_inner(self, index: usize, cancel_pending: bool) {
        if index == self.selected.get_untracked() {
            return;
        }
        let Some(pts) = self.with_scene(|s| s.session.frames.get(index).map(|f| f.pts.ticks())).flatten() else {
            return;
        };
        println!("capture: select index={index} pts={pts}");
        self.selected.set(index);
        if cancel_pending {
            self.cancel_load();
        }
    }

    fn select(self, index: usize) {
        self.exhausted_slide_edge.replace(None);
        self.select_inner(index, true);
    }

    fn clear_queued_steps(self) {
        let _ = self.fail_deferred_work("保存を中断しました");
        #[cfg(feature = "js")]
        self.reject_deferred_image_waiters("capture interrupted");
        let cleared = self.queued_steps.with(|q| {
            let had = !q.is_empty();
            q.clear();
            had
        });
        if cleared {
            self.queued_step_gen.set(self.queued_step_gen.get_untracked() + 1);
        }
    }

    fn step(self, by: Move) {
        self.shuttle_stop();
        let from = self.selected.get_untracked();
        let len = self.with_scene(|s| s.len()).unwrap_or(0);
        if len == 0 {
            return;
        }
        let at_start_back = from == 0 && matches!(by, Move::Frame(n) if n < 0)
            || from == 0 && matches!(by, Move::Second(n) if n < 0);
        let at_end_fwd = from + 1 >= len && matches!(by, Move::Frame(n) if n > 0)
            || from + 1 >= len && matches!(by, Move::Second(n) if n > 0);
        if at_start_back || at_end_fwd {
            let domain = self.domain_ms();
            if let Some(win_ms) = self.active_expanding_window_ms() {
                let origin_ms = self.origin_ms().unwrap_or_else(|| self.frame_ms_at(from).unwrap_or(domain.0));
                let queued_ms: f64 = self.queued_steps.with(|q| q.iter().map(|m| m.approx_ms()).sum());
                let raw_goal = origin_ms + queued_ms + by.approx_ms();
                let goal_ms = raw_goal.max(domain.0).min(domain.1.max(domain.0));
                if expansion_covers_goal(origin_ms, win_ms, goal_ms, domain) {
                    self.queued_steps.with(|q| q.push(by));
                    self.queued_step_gen.set(self.queued_step_gen.get_untracked() + 1);
                    let next_vp = self.viewport.get_untracked().ensure_visible(goal_ms, 0.08, domain);
                    self.set_viewport_if_changed(next_vp);
                    return;
                }
                self.clear_queued_steps();
                self.seek_to_ms(goal_ms);
                return;
            }
            self.scene.with(|slot| {
                if let Some(s) = slot.as_mut() {
                    s.expanding_window_ms = None;
                }
            });
            let current_ms = self.cti_ms();
            let can_slide = if at_start_back {
                current_ms > domain.0 + 30.0
            } else {
                current_ms < domain.1 - 30.0
            };
            if can_slide {
                let goal_ms = (current_ms + by.approx_ms()).max(domain.0).min(domain.1.max(domain.0));
                self.clear_queued_steps();
                self.seek_to_ms(goal_ms);
                return;
            }
        }
        self.clear_queued_steps();
        if let Some(to) = self.with_scene(|s| s.step(from, by)) {
            if to == from {
                let pts = self.with_scene(|s| s.session.frames[to].pts.ticks()).unwrap_or_default();
                println!("capture: select index={to} pts={pts}");
            }
            self.select(to);
            if let Some(ms) = self.frame_ms_at(to) {
                let domain = self.domain_ms();
                let next_vp = self.viewport.get_untracked().ensure_visible(ms, 0.08, domain);
                self.set_viewport_if_changed(next_vp);
            }
        }
    }

    fn cancel_load(self) {
        if self.loading.get_untracked()
            || self.pending.get_untracked().is_some()
            || self.pending_ms.get_untracked().is_some()
            || self.pending_target.with(|p| p.is_some())
        {
            supersede();
            self.loading.set(false);
            self.pending.set(None);
            self.pending_ms.set(None);
            self.pending_target.replace(None);
            self.clear_queued_steps();
        }
    }

    fn current_job(self, settings: &Settings) -> Option<Job> {
        if self.has_queued_steps() {
            return None;
        }
        let filter = core().capture_filter();
        if let Some(pending) = self.pending_target.with(|p| p.clone()) {
            return Some(Job::from_pending(&pending, settings, out(), filter));
        }
        let selected = self.selected.get_untracked();
        self.with_scene(|s| s.job(selected, settings, out(), filter))
    }

    /// Runs a save or copy on its own thread; its status line comes back as the `note` event.
    fn run(self, work: fn(Job) -> Result<String, String>, doing: &str) {
        self.run_with(doing, move |job| {
            work(job).unwrap_or_else(|e| {
                eprintln!("marin: capture: {e}");
                format!("保存失敗: {e}")
            })
        });
    }

    /// Runs `work` on the selected (or pending) frame's job on its own thread, showing `doing`
    /// until its status line comes back as the `note` event. When frame steps are queued waiting
    /// for an in-flight session expansion, defers `work` until the expanded session lands on the
    /// stepped frame so the unstepped initial frame is never saved by mistake.
    fn run_with(self, doing: &str, work: impl FnOnce(Job) -> String + Send + 'static) {
        if self.busy.get_untracked() {
            return;
        }
        self.shuttle_stop();
        if self.has_queued_steps() && self.active_expanding_window_ms().is_some() {
            self.busy.set(true);
            self.note.set(Some(doing.to_owned()));
            self.deferred_work.replace(Some(Box::new(work)));
            return;
        }
        let settings = self.settings.with_untracked(|v| v.settings.clone());
        let Some(job) = self.current_job(&settings) else { return };
        let work_id = NEXT_WORK_ID.fetch_add(1, Ordering::Relaxed) + 1;
        self.work_id.replace(work_id);
        self.busy.set(true);
        self.note.set(Some(doing.to_owned()));
        std::thread::spawn(move || {
            let note = work(job);
            send("note", JsonValue::Array(vec![note.into(), true.into(), work_id.into()]));
        });
    }

    /// Hands the selected frame to capture button `button` of plugin `plugin`.
    #[cfg(feature = "js")]
    fn press(self, plugin: String, button: marin_plugins::api::ButtonSpec) {
        let doing = format!("{}...", button.label);
        self.run_with(&doing, move |job| {
            let Some(host) = crate::plugins::host() else { return "プラグインが動いていません".into() };
            let (program, enrichment) = host.now_playing();
            match job.image(program, enrichment).and_then(|image| host.press_button(&plugin, &button.id, Some(image))) {
                Ok(()) => format!("{}: 完了", button.label),
                Err(e) => {
                    eprintln!("marin: capture button {plugin}/{}: {e}", button.id);
                    format!("{}: 失敗: {e}", button.label)
                }
            }
        });
    }

    /// Answers the plugins waiting for the selected frame (`Marin.captureImage` / `Marin.captureImages`).
    #[cfg(feature = "js")]
    fn answer_image(self) {
        if self.has_queued_steps() && self.active_expanding_window_ms().is_some() {
            if super::images_waiting() {
                self.deferred_image_waiters.replace(true);
            }
            return;
        }
        self.deferred_image_waiters.replace(false);
        let waiters = super::take_waiters();
        if waiters.is_empty() {
            return;
        }
        let settings = self.settings.with_untracked(|v| v.settings.clone());
        let Some(job) = self.current_job(&settings) else {
            for waiter in waiters {
                (waiter.reply)(Ok(Vec::new()));
            }
            return;
        };
        let default_mode = settings.capture_caption_mode;
        std::thread::spawn(move || {
            let (program, enrichment) = crate::plugins::host().map(|h| h.now_playing()).unwrap_or_default();
            let prepared = match job.prepare() {
                Ok(p) => p,
                Err(e) => {
                    for waiter in waiters {
                        (waiter.reply)(Err(e.clone()));
                    }
                    return;
                }
            };
            let mut cached: Vec<(CaptureCaptionMode, Result<Vec<marin_plugins::api::CaptureImage>, String>)> = Vec::new();
            for waiter in waiters {
                let mode = super::model::resolve_caption_mode(waiter.caption, waiter.single, default_mode);
                let result = match cached.iter().find(|(m, _)| *m == mode) {
                    Some((_, res)) => res.clone(),
                    None => {
                        let res = prepared.images(program.clone(), enrichment.clone(), mode);
                        match &res {
                            Ok(list) => println!("capture: {} image(s) for plugins ({mode:?})", list.len()),
                            Err(e) => println!("capture: image for plugins failed: {e}"),
                        }
                        cached.push((mode, res.clone()));
                        res
                    }
                };
                (waiter.reply)(result);
            }
        });
    }

    /// Opens the session around `elapsed` in the buffer, replacing this one when it is ready.
    pub(super) fn jump_to(self, elapsed: i64) {
        let Some((buffer, meta, video_pid, caption, recording)) =
            self.with_scene(|s| (s.buffer.clone(), s.meta.clone(), s.video_pid, s.caption_track, s.recording.clone()))
        else {
            return;
        };
        let Some(target) = timeshift::resolve_capture_target_for_pid(&buffer, video_pid, elapsed) else { return };
        self.shuttle_stop();
        self.exhausted_slide_edge.replace(None);
        self.clear_queued_steps();
        self.loading.set(true);
        self.pending.set(Some(elapsed));
        self.pending_ms.set(None);
        self.pending_target.replace(Some(PendingTarget::Buffer {
            buffer,
            target,
            meta,
            video_pid,
            caption_track: caption,
            recording,
        }));
        println!("capture: jump elapsed={elapsed} pts={}", target.pts.ticks());
        let _ = self.open_at(target, SceneKind::Jump);
    }

    /// Opens the session around `target_ms` of the whole recording, on the current buffer when
    /// it covers the place, else on a slice loaded from the recording's source.
    pub(super) fn jump_to_recording(self, target_ms: u64) {
        let Some((buffer, rec, meta, video_pid, caption)) =
            self.with_scene(|s| s.recording.clone().map(|r| (s.buffer.clone(), r, s.meta.clone(), s.video_pid, s.caption_track))).flatten()
        else {
            return;
        };
        self.shuttle_stop();
        self.exhausted_slide_edge.replace(None);
        let target_ms = target_ms.min(rec.probe.duration_ms);
        let window_ms = u64::from(DEFAULT_CAPTURE_WINDOW_MS);
        let buffer_dir = self.settings.with_untracked(|v| v.settings.resolved_buffer_dir());
        if recording_buffer_covers(&buffer, &rec, target_ms, window_ms) {
            let elapsed = (target_ms as i64 - rec.base_elapsed_ms as i64) * SECOND / 1000;
            let Some(target) = timeshift::resolve_capture_target_for_pid(&buffer, video_pid, elapsed) else { return };
            println!("capture: jump elapsed={elapsed} ms={target_ms} pts={}", target.pts.ticks());
            self.start_recording_jump(
                target_ms,
                PendingTarget::Buffer { buffer, target, meta, video_pid, caption_track: caption, recording: Some(rec) },
            );
            let _ = self.open_at(target, SceneKind::Jump);
        } else {
            println!("capture: jump ms={target_ms}");
            self.start_recording_jump(
                target_ms,
                PendingTarget::Recording {
                    rec: rec.clone(),
                    target_ms,
                    buffer_dir,
                    meta,
                    video_pid,
                    caption_track: caption,
                },
            );
            let _ = self.open_recording(rec, target_ms, SceneKind::Jump);
        }
    }

    fn start_recording_jump(self, target_ms: u64, pending: PendingTarget) {
        self.clear_queued_steps();
        self.loading.set(true);
        self.pending.set(None);
        self.pending_ms.set(Some(target_ms));
        self.pending_target.replace(Some(pending));
    }

    /// Background adjacent-window load during shuttle playback.
    fn slide_to_ms(self, target_ms: f64, dir: SlideDir, edge_ms: f64) {
        let Some((buffer, video_pid, rec)) = self.with_scene(|s| (s.buffer.clone(), s.video_pid, s.recording.clone())) else {
            self.slide_in_flight.replace(None);
            return;
        };
        let started_load = if let Some(rec) = rec {
            let target_ms = (target_ms.max(0.0).round() as u64).min(rec.probe.duration_ms);
            let window_ms = u64::from(DEFAULT_CAPTURE_WINDOW_MS);
            if recording_buffer_covers(&buffer, &rec, target_ms, window_ms) {
                let elapsed = (target_ms as i64 - rec.base_elapsed_ms as i64) * SECOND / 1000;
                timeshift::resolve_capture_target_for_pid(&buffer, video_pid, elapsed)
                    .and_then(|target| self.open_at(target, SceneKind::Slide))
            } else {
                self.open_recording(rec, target_ms, SceneKind::Slide)
            }
        } else {
            let elapsed = (target_ms * 90.0).round() as i64;
            timeshift::resolve_capture_target_for_pid(&buffer, video_pid, elapsed)
                .and_then(|target| self.open_at(target, SceneKind::Slide))
        };
        match started_load {
            Some(load) => {
                self.slide_in_flight.replace(Some((dir, load, edge_ms)));
            }
            None => {
                self.slide_in_flight.replace(None);
                self.slide_retry_after
                    .replace(Some(Instant::now() + Duration::from_millis(250)));
            }
        }
    }

    /// Loads the session around `target_ms` from `rec`'s source, replacing this one when ready.
    fn open_recording(self, rec: CaptureRecording, target_ms: u64, kind: SceneKind) -> Option<u64> {
        let (meta, video_pid, caption) = self.with_scene(|s| (s.meta.clone(), s.video_pid, s.caption_track))?;
        let window = Duration::from_millis(u64::from(DEFAULT_CAPTURE_WINDOW_MS));
        let buffer_dir = self.settings.with_untracked(|v| v.settings.resolved_buffer_dir());
        let (load, cancel) = supersede();
        std::thread::Builder::new()
            .name("marin-capture-rec".into())
            .spawn(move || {
                let mut slide_guard = SlideGuard { load, armed: kind == SceneKind::Slide };
                let mut expand_guard = ExpandGuard { load, armed: false, error: None };
                let filters = core().filter_generation();
                let filter = core().capture_filter();
                let window_ms = window.as_secs_f64() * 1000.0;
                if kind == SceneKind::Jump {
                    if let Ok(loaded) = load_recording_target_fast(&rec, target_ms, &buffer_dir, video_pid, caption, filter.as_ref(), &cancel) {
                        if LOADS.load(Ordering::Acquire) != load {
                            slide_guard.armed = false;
                            return;
                        }
                        expand_guard.armed = true;
                        let read_before = loaded.session.read_before();
                        deliver(Scene {
                            session: loaded.session,
                            meta: meta.clone(),
                            buffer: loaded.buffer,
                            read_before,
                            video_pid,
                            caption_track: caption,
                            filters,
                            recording: Some(loaded.recording),
                            kind: SceneKind::Jump,
                            load_id: load,
                            expanding_window_ms: Some(window_ms),
                        });
                    }
                    if LOADS.load(Ordering::Acquire) != load || cancel.load(Ordering::Acquire) {
                        if LOADS.load(Ordering::Acquire) != load {
                            slide_guard.armed = false;
                            expand_guard.armed = false;
                        }
                        return;
                    }
                }
                let result = load_recording_session(&rec, target_ms, window, &buffer_dir, video_pid, caption, filter.as_ref(), &cancel);
                if LOADS.load(Ordering::Acquire) != load {
                    slide_guard.armed = false;
                    expand_guard.armed = false;
                    return;
                }
                match result {
                    Ok(loaded) => {
                        let session = loaded.session;
                        let f = &session.frames;
                        if kind != SceneKind::Slide {
                            println!(
                                "capture: session frames={} first={} last={} selected={} pts={}",
                                f.len(),
                                f[0].pts.ticks(),
                                f[f.len() - 1].pts.ticks(),
                                session.selected,
                                f[session.selected].pts.ticks()
                            );
                        }
                        let read_before = session.read_before();
                        let deliver_kind = if kind == SceneKind::Slide {
                            SceneKind::Slide
                        } else if expand_guard.armed {
                            SceneKind::Expansion
                        } else {
                            kind
                        };
                        slide_guard.armed = false;
                        expand_guard.armed = false;
                        deliver(Scene {
                            session,
                            meta,
                            buffer: loaded.buffer,
                            read_before,
                            video_pid,
                            caption_track: caption,
                            filters,
                            recording: Some(loaded.recording),
                            kind: deliver_kind,
                            load_id: load,
                            expanding_window_ms: None,
                        });
                    }
                    Err(e) => {
                        if kind != SceneKind::Slide && e != "cancelled" {
                            eprintln!("marin: capture jump: {e}");
                            if expand_guard.armed {
                                expand_guard.error = Some(format!("シーン移動失敗: {e}"));
                            } else {
                                send("note", JsonValue::Array(vec![format!("シーン移動失敗: {e}").into(), false.into(), load.into()]));
                            }
                        }
                    }
                }
            })
            .expect("spawn capture recording thread");
        Some(load)
    }

    /// Whether no load is under way that a refilter would supersede: a jump, or the expansion of
    /// a target-first scene.
    fn can_refilter(self) -> bool {
        !self.loading.get_untracked()
            && self.pending.get_untracked().is_none()
            && self.pending_ms.get_untracked().is_none()
            && self.active_expanding_window_ms().is_none()
    }

    /// The filters changed and have settled: decodes the session around the selected frame
    /// through them again, keeping the window as it is until it arrives.
    fn refilter_session(self) {
        let selected = self.selected.get_untracked();
        let Some(target) = self.with_scene(|s| s.target(selected)) else { return };
        println!("capture: filters changed, decoding pts={} again", target.pts.ticks());
        let _ = self.open_at(target, SceneKind::Expansion);
    }

    /// Opens the session around `target`, replacing this one when it is ready.
    fn open_at(self, target: Target, kind: SceneKind) -> Option<u64> {
        let (buffer, meta, video_pid, caption, recording) =
            self.with_scene(|s| (s.buffer.clone(), s.meta.clone(), s.video_pid, s.caption_track, s.recording.clone()))?;
        let window = Duration::from_millis(u64::from(DEFAULT_CAPTURE_WINDOW_MS));
        let (load, cancel) = supersede();
        std::thread::Builder::new()
            .name("marin-capture-open".into())
            .spawn(move || {
                let mut slide_guard = SlideGuard { load, armed: kind == SceneKind::Slide };
                let mut expand_guard = ExpandGuard { load, armed: false, error: None };
                let filters = core().filter_generation();
                let filter = core().capture_filter();
                let window_ms = window.as_secs_f64() * 1000.0;
                // A slide during shuttle skips the source read so playback keeps up.
                let lookback = recording
                    .as_ref()
                    .filter(|_| kind != SceneKind::Slide)
                    .and_then(|rec| recording_caption_lookback(&buffer, rec, target, video_pid, window_ms as u64, caption, &cancel));
                let with_lookback = |session: marin_capture::Session| match &lookback {
                    Some(timeline) => session.with_captions(timeline.clone()),
                    None => session,
                };
                if kind == SceneKind::Jump {
                    if let Ok(session) =
                        marin_capture::open_target_preview_with_tracks(&buffer, target, cancel.clone(), video_pid, caption.0, caption.1, filter.as_ref())
                    {
                        if LOADS.load(Ordering::Acquire) != load {
                            slide_guard.armed = false;
                            return;
                        }
                        expand_guard.armed = true;
                        let read_before = session.read_before();
                        deliver(Scene {
                            session: with_lookback(session),
                            meta: meta.clone(),
                            buffer: buffer.clone(),
                            read_before,
                            video_pid,
                            caption_track: caption,
                            filters,
                            recording: recording.clone(),
                            kind: SceneKind::Jump,
                            load_id: load,
                            expanding_window_ms: Some(window_ms),
                        });
                    }
                    if LOADS.load(Ordering::Acquire) != load || cancel.load(Ordering::Acquire) {
                        if LOADS.load(Ordering::Acquire) != load {
                            slide_guard.armed = false;
                            expand_guard.armed = false;
                        }
                        return;
                    }
                }
                let result = marin_capture::open_preview_session_immediate_with_tracks(
                    &buffer,
                    target,
                    window,
                    cancel,
                    video_pid,
                    caption.0,
                    caption.1,
                    filter.as_ref(),
                );
                if LOADS.load(Ordering::Acquire) != load {
                    slide_guard.armed = false;
                    expand_guard.armed = false;
                    return;
                }
                match result {
                    Ok(session) => {
                        let f = &session.frames;
                        if kind != SceneKind::Slide {
                            println!(
                                "capture: session frames={} first={} last={} selected={} pts={}",
                                f.len(),
                                f[0].pts.ticks(),
                                f[f.len() - 1].pts.ticks(),
                                session.selected,
                                f[session.selected].pts.ticks()
                            );
                        }
                        let read_before = session.read_before();
                        let deliver_kind = if kind == SceneKind::Slide {
                            SceneKind::Slide
                        } else if expand_guard.armed {
                            SceneKind::Expansion
                        } else {
                            kind
                        };
                        slide_guard.armed = false;
                        expand_guard.armed = false;
                        deliver(Scene {
                            session: with_lookback(session),
                            meta,
                            buffer,
                            read_before,
                            video_pid,
                            caption_track: caption,
                            filters,
                            recording,
                            kind: deliver_kind,
                            load_id: load,
                            expanding_window_ms: None,
                        });
                    }
                    Err(e) => {
                        if kind != SceneKind::Slide && !matches!(e, marin_capture::Error::Cancelled) {
                            eprintln!("marin: capture timeshift: {e}");
                            if expand_guard.armed {
                                expand_guard.error = Some(format!("シーン移動失敗: {e}"));
                            } else {
                                send("note", JsonValue::Array(vec![format!("シーン移動失敗: {e}").into(), false.into(), load.into()]));
                            }
                        }
                    }
                }
            })
            .expect("spawn capture open thread");
        Some(load)
    }

    /// A timeshift jump of the seek step (`seek`) or of the decoded window's span, `sign` times.
    /// In a recording the step is in ms of the whole recording, from the pending jump or the
    /// selected frame's position.
    pub(super) fn jump_step(self, seek: bool, sign: i64) {
        let selected = self.selected.get_untracked();
        if let Some((pos, duration)) = self.with_scene(|s| s.position_ms(selected)).flatten() {
            let delta_ms = if seek {
                i64::from(self.settings.with_untracked(|v| v.settings.clamped_seek_step_secs())) * 1000
            } else {
                SCENE_STEP * 1000 / SECOND
            };
            let base = self.pending_ms.get_untracked().unwrap_or(pos);
            let target = (base as i64 + sign * delta_ms).clamp(0, duration as i64) as u64;
            self.jump_to_recording(target);
            return;
        }
        let ticks = if seek {
            i64::from(self.settings.with_untracked(|v| v.settings.clamped_seek_step_secs())) * SECOND
        } else {
            SCENE_STEP
        };
        self.jump_by(sign * ticks);
    }

    fn jump_by(self, ticks: i64) {
        let Some(t) = self.timeline.get_untracked() else { return };
        let base = self.pending.get_untracked().unwrap_or(t.at);
        self.jump_to((base + ticks).clamp(t.oldest, t.live.max(t.oldest)));
    }

    fn wheel(self, e: &WheelEvent) {
        let d = e.delta.points(Points(20.));
        let primary = if d.x.0.abs() > d.y.0.abs() { d.x.0 } else { d.y.0 };
        let n = self.wheel.with(|acc| {
            *acc += primary;
            let n = (*acc / SCROLL_STEP).trunc();
            *acc -= n * SCROLL_STEP;
            n as isize
        });
        if n != 0 {
            self.step(Move::Frame(n.clamp(-1, 1)));
        }
    }

    pub(super) fn timeline_wheel(self, e: &WheelEvent) {
        let d = e.delta.points(Points(20.));
        if e.modifiers.alt || e.modifiers.cmd || e.modifiers.ctrl {
            let raw_factor = 2.0_f64.powf(f64::from(d.y.0) / 120.0);
            let factor = if raw_factor.is_finite() { raw_factor.clamp(0.5, 2.0) } else { 1.0 };
            let frac = x_to_fraction(e.position.x.0, 0.0, self.track_w.get_untracked().max(1.0));
            let vp = self.viewport.get_untracked();
            let anchor_ms = vp.fraction_to_ms(frac);
            let domain = self.domain_ms();
            self.viewport.set(vp.zoom_around(anchor_ms, factor, domain));
            return;
        }
        if d.x.0.abs() > d.y.0.abs() || e.modifiers.shift {
            let pan_px = if e.modifiers.shift && d.x.0.abs() <= d.y.0.abs() { d.y.0 } else { d.x.0 };
            let w = self.track_w.get_untracked().max(1.0);
            let vp = self.viewport.get_untracked();
            let delta_ms = f64::from(pan_px / w) * vp.span_ms();
            let domain = self.domain_ms();
            self.viewport.set(vp.pan_by(delta_ms, domain));
            return;
        }
        self.wheel(e);
    }

    pub(super) fn zoom_by(self, factor: f64) {
        let anchor_ms = self.cti_ms();
        let domain = self.domain_ms();
        let next_vp = self.viewport.get_untracked().zoom_around(anchor_ms, factor, domain);
        self.viewport.set(next_vp);
    }

    pub(super) fn zoom_toggle(self) {
        let domain = self.domain_ms();
        let vp = self.viewport.get_untracked();
        if shows_whole(vp, domain) {
            self.viewport.set(viewport_around(self.cti_ms(), self.last_zoom_span_ms.get(), domain));
        } else {
            self.last_zoom_span_ms.replace(vp.span_ms());
            self.viewport.set(TimelineViewport::new(domain.0, domain.1));
        }
    }

    pub(super) fn set_viewport_ms(self, span_ms: Option<f64>, start_ms: Option<f64>) {
        let domain = self.domain_ms();
        let d_span = (domain.1 - domain.0).max(0.0);
        match (span_ms, start_ms) {
            (None, None) => self.viewport.set(TimelineViewport::new(domain.0, domain.1)),
            (None, Some(start)) if start.is_finite() => {
                let current_span = self.viewport.get_untracked().span_ms();
                self.viewport
                    .set(TimelineViewport::new(start, start + current_span).clamp_to(domain));
            }
            (Some(span), maybe_start) if span.is_finite() && span > 0.0 => {
                let clamped = if d_span <= MIN_TIMELINE_SPAN_MS {
                    d_span
                } else {
                    span.clamp(MIN_TIMELINE_SPAN_MS, d_span)
                };
                let start = match maybe_start.filter(|v| v.is_finite()) {
                    Some(s) => s,
                    None => self.cti_ms() - clamped * 0.5,
                };
                self.viewport
                    .set(TimelineViewport::new(start, start + clamped).clamp_to(domain));
            }
            _ => {}
        }
    }

    pub(super) fn pan_by_ms(self, delta_ms: f64) {
        if !delta_ms.is_finite() {
            return;
        }
        let domain = self.domain_ms();
        let next_vp = self.viewport.get_untracked().pan_by(delta_ms, domain);
        self.viewport.set(next_vp);
    }

    /// Moves the timeshift bar's handle to `frac` while it is dragged, previewing the keyframe
    /// there. In a recording `frac` is of the whole recording; outside the current buffer the
    /// preview is decoded from the recording's source at its keyframe.
    pub(super) fn scrub_to(self, frac: f32) {
        self.shuttle_stop();
        self.exhausted_slide_edge.replace(None);
        self.scrub.set(Some(frac));
        let Some((buffer, video_pid, rec)) = self.with_scene(|s| (s.buffer.clone(), s.video_pid, s.recording.clone())) else { return };
        let Some(rec) = rec else {
            let Some(t) = self.timeline.get_untracked() else { return };
            if let Some((offset, _, _)) = timeshift::resolve_scrub_keyframe(&buffer, video_pid, t.at_fraction(frac)) {
                super::scrubber().request(ScrubSource::Buffer { buffer, video_pid }, offset);
            }
            return;
        };
        let target_ms = recording_ms(frac, rec.probe.duration_ms);
        if recording_span_ms(&buffer, &rec).is_some_and(|(first, newest)| (first..=newest).contains(&target_ms)) {
            let elapsed = (target_ms as i64 - rec.base_elapsed_ms as i64) * SECOND / 1000;
            if let Some((offset, _, _)) = timeshift::resolve_scrub_keyframe(&buffer, video_pid, elapsed) {
                super::scrubber().request(ScrubSource::Buffer { buffer, video_pid }, offset);
            }
        } else {
            let key = (1 << 63) | (target_ms / 200);
            super::scrubber().request(ScrubSource::Recording { source: rec.source, probe: rec.probe, target_ms, video_pid }, key);
        }
    }

    /// The overview bar drag ended at `frac`: opens the scene there.
    pub(super) fn scrub_end(self, frac: f32) {
        super::stop_scrub();
        self.scrub.set(None);
        if let Some(duration) = self.with_scene(|s| s.recording.as_ref().map(|r| r.probe.duration_ms)).flatten() {
            self.jump_to_recording(recording_ms(frac, duration));
        } else if let Some(t) = self.timeline.get_untracked() {
            self.jump_to(t.at_fraction(frac));
        }
        if !self.loading.get_untracked() {
            self.generation.set(self.generation.get_untracked() + 1);
        }
    }

    /// Scrubs across the visible timeline `[view_start_ms, view_end_ms]`: selects decoded frames
    /// when inside `Session::frames`, or requests keyframe previews outside it.
    pub(super) fn scrub_nle(self, x: f32) {
        self.shuttle_stop();
        self.exhausted_slide_edge.replace(None);
        let frac = x_to_fraction(x, 0.0, self.track_w.get_untracked().max(1.0));
        let domain = self.domain_ms();
        let target_ms = self
            .viewport
            .get_untracked()
            .fraction_to_ms(frac)
            .max(domain.0)
            .min(domain.1.max(domain.0));

        if let Some((s_start, s_end)) = self.session_span_ms()
            && target_ms >= s_start - 8.5
            && target_ms <= s_end + 8.5
        {
            let was_scrubbing = self.scrub_ms.get_untracked().is_some();
            super::stop_scrub();
            self.scrub_ms.set(None);
            if self.has_queued_steps() {
                self.clear_queued_steps();
            }
            if let Some(idx) = self.frame_ms.with(|v| (!v.is_empty()).then(|| index_for_ms(v, target_ms))) {
                let same = idx == self.selected.get_untracked();
                self.select(idx);
                if same && was_scrubbing {
                    self.generation.set(self.generation.get_untracked() + 1);
                }
            }
            return;
        }

        self.scrub_ms.set(Some(target_ms));
        let Some((buffer, video_pid, rec)) = self.with_scene(|s| (s.buffer.clone(), s.video_pid, s.recording.clone())) else { return };
        if let Some(rec) = rec {
            let ms = target_ms.max(0.0).round() as u64;
            if recording_span_ms(&buffer, &rec).is_some_and(|(first, newest)| (first..=newest).contains(&ms)) {
                let elapsed = (ms as i64 - rec.base_elapsed_ms as i64) * SECOND / 1000;
                if let Some((offset, _, _)) = timeshift::resolve_scrub_keyframe(&buffer, video_pid, elapsed) {
                    super::scrubber().request(ScrubSource::Buffer { buffer, video_pid }, offset);
                }
            } else {
                let key = (1 << 63) | (ms / 200);
                super::scrubber().request(ScrubSource::Recording { source: rec.source, probe: rec.probe, target_ms: ms, video_pid }, key);
            }
        } else {
            let elapsed = (target_ms * 90.0).round() as i64;
            if let Some((offset, _, _)) = timeshift::resolve_scrub_keyframe(&buffer, video_pid, elapsed) {
                super::scrubber().request(ScrubSource::Buffer { buffer, video_pid }, offset);
            }
        }
    }

    pub(super) fn scrub_nle_end(self) {
        let Some(target_ms) = self.scrub_ms.get_untracked() else { return };
        super::stop_scrub();
        self.scrub_ms.set(None);
        let prev_selected = self.selected.get_untracked();
        self.seek_to_ms(target_ms);
        if self.selected.get_untracked() == prev_selected && !self.loading.get_untracked() {
            self.generation.set(self.generation.get_untracked() + 1);
        }
    }

    /// Selects frame in `Session` if `target_ms` lies inside it, else jumps there.
    pub(super) fn seek_to_ms(self, target_ms: f64) {
        self.shuttle_stop();
        self.exhausted_slide_edge.replace(None);
        let domain = self.domain_ms();
        let target_ms = if target_ms.is_finite() {
            target_ms.max(domain.0).min(domain.1.max(domain.0))
        } else {
            domain.0
        };
        if let Some((s_start, s_end)) = self.session_span_ms()
            && target_ms >= s_start - 8.5
            && target_ms <= s_end + 8.5
            && let Some(idx) = self.frame_ms.with(|v| (!v.is_empty()).then(|| index_for_ms(v, target_ms)))
        {
            if self.has_queued_steps() {
                self.clear_queued_steps();
            }
            self.select(idx);
            let next_vp = self.viewport.get_untracked().ensure_visible(target_ms, 0.08, domain);
            self.set_viewport_if_changed(next_vp);
            return;
        }
        if self.with_scene(|s| s.recording.is_some()) == Some(true) {
            self.jump_to_recording(target_ms.max(0.0).round() as u64);
        } else {
            self.jump_to((target_ms * 90.0).round() as i64);
        }
    }

    fn toggle_play(self) {
        let cur = self.shuttle.get_untracked();
        if cur == 0.0 {
            self.set_shuttle(1.0);
        } else {
            self.set_shuttle(0.0);
        }
    }

    fn shuttle_back(self) {
        let cur = self.shuttle.get_untracked();
        let next = if cur >= 0.0 {
            -1.0
        } else if (cur - (-1.0)).abs() < 0.01 {
            -2.0
        } else {
            -4.0
        };
        self.set_shuttle(next);
    }

    fn shuttle_stop(self) {
        if self.shuttle.get_untracked() != 0.0 {
            self.set_shuttle(0.0);
        }
    }

    fn shuttle_forward(self) {
        let cur = self.shuttle.get_untracked();
        let next = if cur <= 0.0 {
            1.0
        } else if (cur - 1.0).abs() < 0.01 {
            2.0
        } else {
            4.0
        };
        self.set_shuttle(next);
    }

    fn set_shuttle(self, rate: f64) {
        let rate = if !rate.is_finite() || rate.abs() < 0.01 { 0.0 } else { rate.clamp(-8.0, 8.0) };
        self.shuttle.set(rate);
        if rate == 0.0 {
            self.shuttle_clock.replace(None);
            self.slide_retry_after.replace(None);
            if let Some((_, id, _)) = self.slide_in_flight.replace(None)
                && LOADS.load(Ordering::Acquire) == id
            {
                supersede();
            }
        } else {
            self.clear_queued_steps();
            let reversing = |dir: SlideDir| (dir == SlideDir::Forward) != (rate > 0.0);
            if let Some((dir, id, _)) = self.slide_in_flight.get()
                && reversing(dir)
            {
                self.slide_in_flight.replace(None);
                if LOADS.load(Ordering::Acquire) == id {
                    supersede();
                }
            }
            let exhausted = self.exhausted_slide_edge.get();
            if (rate > 0.0 && exhausted == Some(SlideDir::Backward))
                || (rate < 0.0 && exhausted == Some(SlideDir::Forward))
            {
                self.exhausted_slide_edge.replace(None);
            }
            let ms = self.cti_ms();
            self.shuttle_clock.replace(Some((Instant::now(), ms)));
        }
    }

    fn shuttle_tick(self) {
        let rate = self.shuttle.get_untracked();
        if rate == 0.0 {
            self.shuttle_clock.replace(None);
            return;
        }
        if self.loading.get_untracked()
            || self.scrub.get_untracked().is_some()
            || self.scrub_ms.get_untracked().is_some()
            || self.active_expanding_window_ms().is_some()
        {
            let ms = self.cti_ms();
            self.shuttle_clock.replace(Some((Instant::now(), ms)));
            return;
        }
        let Some((s_start, s_end)) = self.session_span_ms() else { return };
        let domain = self.domain_ms();
        let now = Instant::now();
        if let Some((_, flight_id, _)) = self.slide_in_flight.get()
            && LOADS.load(Ordering::Acquire) != flight_id
        {
            self.slide_in_flight.replace(None);
        }
        let cur_ms = self.cti_ms();
        let playhead_ms = self.shuttle_clock.with(|clock| match *clock {
            Some((prev, ms)) => {
                let dt = now.duration_since(prev).as_secs_f64().min(0.1);
                let next = ms + dt * 1000.0 * rate;
                *clock = Some((now, next));
                next
            }
            None => {
                *clock = Some((now, cur_ms));
                cur_ms
            }
        });

        let exhausted = self.exhausted_slide_edge.get();
        if let Some(edge_ms) = shuttle_hit_edge(rate, playhead_ms, s_start, s_end, domain, exhausted) {
            if let Some(idx) = self.frame_ms.with(|v| (!v.is_empty()).then(|| index_for_ms(v, edge_ms))) {
                self.select_inner(idx, false);
            }
            let next_vp = self.viewport.get_untracked().ensure_visible(edge_ms, 0.08, domain);
            self.set_viewport_if_changed(next_vp);
            self.shuttle_stop();
            return;
        }

        let retry_ready = self.slide_retry_after.get().is_none_or(|t| now >= t);
        let active_dir = self.slide_in_flight.get().map(|(d, _, _)| d);
        let window_ms = f64::from(DEFAULT_CAPTURE_WINDOW_MS);
        let margin = shuttle_slide_margin_ms(window_ms);
        if rate > 0.0
            && s_end < domain.1 - 50.0
            && exhausted != Some(SlideDir::Forward)
            && (s_end - playhead_ms) <= margin
        {
            if retry_ready && active_dir != Some(SlideDir::Forward) {
                let target = shuttle_slide_target_ms(SlideDir::Forward, s_end, window_ms, domain);
                self.slide_to_ms(target, SlideDir::Forward, s_end);
            }
        } else if rate < 0.0
            && s_start > domain.0 + 50.0
            && exhausted != Some(SlideDir::Backward)
            && (playhead_ms - s_start) <= margin
            && retry_ready
            && active_dir != Some(SlideDir::Backward)
        {
            let target = shuttle_slide_target_ms(SlideDir::Backward, s_start, window_ms, domain);
            self.slide_to_ms(target, SlideDir::Backward, s_start);
        }

        let clamped_ms = playhead_ms.max(s_start).min(s_end.max(s_start));
        if (clamped_ms - playhead_ms).abs() > 0.5 {
            // Waiting for the adjacent session slide to land: hold at the session edge.
            self.shuttle_clock.replace(Some((now, clamped_ms)));
        }
        if let Some(idx) = self.frame_ms.with(|v| (!v.is_empty()).then(|| index_for_ms(v, clamped_ms))) {
            self.select_inner(idx, false);
        }
        let next_vp = shuttle_page_turn_viewport(self.viewport.get_untracked(), clamped_ms, rate, domain);
        self.set_viewport_if_changed(next_vp);
    }

    fn run_key(self, key: Key) {
        match key {
            Key::PrevFrame => self.step(Move::Frame(-1)),
            Key::NextFrame => self.step(Move::Frame(1)),
            Key::BackSecond => self.step(Move::Second(-1)),
            Key::ForwardSecond => self.step(Move::Second(1)),
            Key::SaveFrame => self.run(Job::save, "保存中..."),
            Key::CopyFrame => self.run(Job::copy, "コピー中..."),
            Key::CloseCapture => windows::close(KIND),
            Key::CaptureLive => core().send(crate::core::Msg::CaptureImmediate),
            Key::SceneBack => self.jump_step(false, -1),
            Key::SceneForward => self.jump_step(false, 1),
            Key::TimeshiftBack => self.jump_step(true, -1),
            Key::TimeshiftForward => self.jump_step(true, 1),
            Key::CaptureTogglePlay => self.toggle_play(),
            Key::CaptureShuttleBack => self.shuttle_back(),
            Key::CaptureShuttleStop => self.shuttle_stop(),
            Key::CaptureShuttleForward => self.shuttle_forward(),
            Key::CaptureZoomIn => self.zoom_by(0.6),
            Key::CaptureZoomOut => self.zoom_by(1.65),
            _ => {}
        }
    }
}

#[component]
pub fn Capture() -> impl IntoElement {
    let cap = Cap {
        scene: stored(None),
        frame_ms: stored(Vec::new()),
        session_thumbs: stored(HashMap::new()),
        source_id: stored(0),
        buffer_id: stored(0),
        generation: signal(0),
        thumb_gen: signal(0),
        caption_gen: signal(0),
        selected: signal(0),
        settings: signal(core().settings()),
        note: signal(None),
        busy: signal(false),
        loading: signal(false),
        timeline: signal(None),
        viewport: signal(TimelineViewport::new(0.0, 2000.0)),
        last_zoom_span_ms: stored(INITIAL_VIEWPORT_SPAN_MS),
        shuttle: signal(0.0),
        shuttle_clock: stored(None),
        slide_in_flight: stored(None),
        exhausted_slide_edge: stored(None),
        slide_retry_after: stored(None),
        queued_steps: stored(Vec::new()),
        queued_step_gen: signal(0),
        deferred_work: stored(None),
        work_id: stored(0),
        #[cfg(feature = "js")]
        deferred_image_waiters: stored(false),
        pending: signal(None),
        pending_ms: signal(None),
        pending_target: stored(None),
        scrub: signal(None),
        scrub_ms: signal(None),
        track_w: signal(1.),
        bar_w: stored(1.),
        controls_w: signal(1140.),
        wheel: stored(0.),
        filters_changed: stored(None),
        #[cfg(feature = "js")]
        plugins: signal(crate::plugins::drawer::listing()),
        #[cfg(feature = "js")]
        drawer: signal(false),
        owner: Owner::current(),
    };
    cap.take_scene();
    on_host_event("scene", move |_| cap.take_scene());
    on_host_event("thumbs", move |_| cap.thumb_gen.set(cap.thumb_gen.get_untracked() + 1));
    on_host_event("captions", move |_| cap.caption_gen.set(cap.caption_gen.get_untracked() + 1));
    on_host_event("core", move |_| {
        let next = core().settings();
        if !cap.settings.with_untracked(|v| std::sync::Arc::ptr_eq(v, &next)) {
            cap.settings.set(next);
        }
    });
    on_host_event("slide_failed", move |e| {
        let failed_load = e.as_u64();
        if cap.slide_in_flight.get().is_some_and(|(_, id, _)| Some(id) == failed_load) {
            cap.slide_in_flight.replace(None);
            cap.slide_retry_after
                .replace(Some(Instant::now() + Duration::from_millis(250)));
        }
    });
    on_host_event("expand_failed", move |e| {
        let (failed_load, err_msg) = match &e {
            JsonValue::Array(arr) => (
                arr.first().and_then(JsonValue::as_u64),
                arr.get(1).and_then(JsonValue::as_str).map(str::to_owned),
            ),
            _ => (e.as_u64(), None),
        };
        let Some(failed_load) = failed_load else { return };
        if LOADS.load(Ordering::Acquire) != failed_load {
            return;
        }
        let scene_state = cap.with_scene(|s| (s.load_id == failed_load, s.expanding_window_ms.is_some()));
        let Some((matches_load, was_expanding)) = scene_state else { return };
        if !matches_load {
            return;
        }
        if let Some(msg) = err_msg {
            cap.note.set(Some(msg));
        }
        if was_expanding {
            cap.scene.with(|slot| {
                if let Some(s) = slot.as_mut() {
                    s.expanding_window_ms = None;
                }
            });
            let _ = cap.fail_deferred_work("保存失敗: シーン展開に失敗しました");
            let queued_delta: f64 = cap.queued_steps.with(|q| {
                let sum = q.iter().map(|m| m.approx_ms()).sum();
                q.clear();
                sum
            });
            if queued_delta != 0.0 {
                cap.queued_step_gen.set(cap.queued_step_gen.get_untracked() + 1);
                let sel = cap.selected.get_untracked();
                let base = cap.frame_ms_at(sel).unwrap_or(0.0);
                cap.seek_to_ms(base + queued_delta);
            }
            #[cfg(feature = "js")]
            cap.reject_deferred_image_waiters("capture session expansion failed");
        }
    });
    on_host_event("note", move |e| {
        if e[1].as_bool() == Some(true) {
            if let Some(id) = e[2].as_u64()
                && id != cap.work_id.get()
            {
                return;
            }
            cap.note.set(e[0].as_str().map(str::to_owned));
            cap.busy.set(false);
        } else {
            if let Some(load) = e[2].as_u64()
                && load != LOADS.load(Ordering::Acquire)
            {
                return;
            }
            cap.note.set(e[0].as_str().map(str::to_owned));
            cap.loading.set(false);
            cap.pending.set(None);
            cap.pending_ms.set(None);
            cap.pending_target.replace(None);
            cap.scene.with(|slot| {
                if let Some(s) = slot.as_mut() {
                    s.expanding_window_ms = None;
                }
            });
            cap.clear_queued_steps();
            cap.generation.set(cap.generation.get_untracked() + 1);
        }
    });
    set_interval(Duration::from_millis(16), move || cap.shuttle_tick());
    set_interval(Duration::from_secs(1), move || {
        let selected = cap.selected.get_untracked();
        let t = cap.with_scene(|s| s.timeline(selected)).flatten();
        if t != cap.timeline.get_untracked() {
            let prev_domain = cap.domain_ms();
            cap.timeline.set(t);
            if cap.scrub.get_untracked().is_none() && cap.scrub_ms.get_untracked().is_none() {
                let vp = live_viewport(cap.viewport.get_untracked(), prev_domain, cap.domain_ms());
                cap.set_viewport_if_changed(vp);
            }
        }
    });
    set_interval(Duration::from_millis(200), move || {
        if let Some(p) = preview() {
            p.refresh();
        }
        let settled = cap.filters_changed.get().is_some_and(|t| t.elapsed() >= REFILTER_SETTLE);
        if settled && cap.can_refilter() && cap.with_scene(|s| s.filters != core().filter_generation()) == Some(true) {
            cap.filters_changed.replace(None);
            cap.refilter_session();
        }
    });
    #[cfg(feature = "js")]
    on_host_event("plugins", move |_| {
        let next = crate::plugins::drawer::listing();
        if *cap.plugins.get_untracked() != *next {
            cap.plugins.set(next);
        }
    });
    #[cfg(feature = "js")]
    on_host_event("image", move |_| cap.answer_image());
    #[cfg(feature = "js")]
    if super::images_waiting() {
        cap.answer_image();
    }
    #[cfg(feature = "js")]
    let drawer = {
        let open = computed(move || cap.drawer.get());
        crate::plugins::drawer::Drawer::new(Place::Capture, cap.plugins, open, move |on| cap.drawer.set(on))
    };
    on_host_event("run", move |e| {
        if let Ok(key) = serde_json::from_value::<Key>(e.clone()) {
            cap.run_key(key);
        }
    });
    on_host_event("zoom", move |e| {
        if e.is_null() {
            cap.set_viewport_ms(None, None);
        } else if let Some(span_ms) = e.as_f64() {
            cap.set_viewport_ms(Some(span_ms), None);
        } else if e.is_object() {
            let span_ms = e.get("spanMs").and_then(JsonValue::as_f64);
            let start_ms = e.get("startMs").and_then(JsonValue::as_f64);
            cap.set_viewport_ms(span_ms, start_ms);
        }
    });
    on_host_event("pan", move |e| {
        if let Some(delta_ms) = e.as_f64() {
            cap.pan_by_ms(delta_ms);
        }
    });
    on_host_event("shuttle", move |e| {
        if let Some(rate) = e.as_f64().filter(|v| v.is_finite()) {
            cap.set_shuttle(rate);
        }
    });
    on_host_event("select", move |e| {
        let count = cap.with_scene(|s| s.session.frames.len()).unwrap_or_default();
        if let Some(index) = e.as_u64().map(|i| i as usize).filter(|i| *i < count) {
            cap.shuttle_stop();
            cap.select(index);
        }
    });
    // A plugin's `seekCapture`: a recording time in ms, or a timeshift time while live.
    on_host_event("seek", move |e| {
        let Some(position_ms) = e.as_f64().filter(|v| v.is_finite()) else { return };
        if cap.with_scene(|s| s.recording.is_some()) == Some(true) {
            cap.jump_to_recording(position_ms.max(0.) as u64);
        } else if let Some(t) = cap.timeline.get_untracked() {
            cap.jump_to(((position_ms * 90.) as i64).clamp(t.oldest, t.live.max(t.oldest)));
        }
    });

    let caption_mode = cap.read(|s| s.capture_caption_mode);
    let font = cap.read(|s| effective_caption_font(s).map(str::to_owned));
    let overlay = move |s: &Scene, selected: usize| {
        let show_caption = caption_mode.get_untracked() != CaptureCaptionMode::None;
        s.caption(selected).filter(|_| show_caption).map(|c| (c, font.get_untracked()))
    };
    on_host_event("filters", move |_| {
        cap.filters_changed.replace(Some(Instant::now()));
        let selected = cap.selected.get_untracked();
        cap.with_scene(|s| super::refilter::request(s.buffer.clone(), s.target(selected), s.video_pid, overlay(s, selected)));
    });
    #[cfg(feature = "js")]
    effect(move || {
        cap.generation.get();
        let selected = cap.selected.get();
        let shuttle_rate = cap.shuttle.get();
        let vp = cap.viewport.get();
        let timeline = cap.timeline.get();
        super::set_selection(cap.with_scene(|s| {
            let domain = s.domain_ms(timeline);
            s.selection(selected, shuttle_rate, (vp.start_ms, vp.end_ms), domain)
        }));
    });
    effect(move || {
        cap.generation.get();
        let selected = cap.selected.get();
        let _ = (caption_mode.get(), font.get());
        if cap.scrub.get_untracked().is_some()
            || cap.scrub_ms.get_untracked().is_some()
            || cap.pending_target.with(|p| p.is_some())
        {
            return;
        }
        let Some(p) = preview() else { return };
        super::refilter::cancel();
        cap.with_scene(|s| p.show(&s.session.frames[selected], overlay(s, selected)));
        let t = cap.with_scene(|s| s.timeline(selected)).flatten();
        cap.timeline.set(t);
    });
    let keys = cap.read(bindings);

    crate::theme::with_ui_font(view())
        .size_full()
        .bg(c(BG))
        .on_mouse_up(move |e: &MouseEvent| {
            if let Some(key) = keys.with_untracked(|k| crate::keys::mouse_up(k, e)) {
                cap.run_key(key);
            }
        })
        .child(dynamic(move || {
            keys.with(|k| crate::keys::bind(k, move |key| cap.run_key(key)));
            view()
        }))
        .child(top_bar(cap))
        .child(
            view()
                .flex_1()
                .min_h(px(0.))
                .flex_row()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            view()
                                .flex_1()
                                .min_h(px(0.))
                                .p(px(10.))
                                .on_wheel(move |e: &WheelEvent| cap.wheel(e))
                                .child(native(super::preview::NAME).size_full()),
                        )
                        .child(controls(cap, caption_mode)),
                )
                .child(side(
                    cap,
                    #[cfg(feature = "js")]
                    drawer,
                )),
        )
}

/// The plugin panel drawer on the right, while it is open.
#[cfg(feature = "js")]
fn side(cap: Cap, drawer: crate::plugins::drawer::Drawer) -> AnyElement {
    when(
        move || cap.drawer.get(),
        move || {
            view()
                .flex_none()
                .w(px(crate::plugins::CAPTURE_BODY.width as f32))
                .bg(c(0x0B0C10F2))
                .border_l_1()
                .border_color(c(BORDER))
                .child(drawer.header(move || cap.drawer.set(false)))
                .child(drawer.body())
        },
    )
    .into_element()
}

#[cfg(not(feature = "js"))]
fn side(_cap: Cap) -> Option<View> {
    None
}

/// Opens the plugin panel drawer, while an enabled plugin has a capture panel.
#[cfg(feature = "js")]
fn drawer_button(cap: Cap) -> AnyElement {
    when(
        move || cap.plugins.with(|l| !l.panels(Place::Capture).is_empty()),
        move || icon_button(28., || Icon::Plugin, move || cap.drawer.get(), move || cap.drawer.set(!cap.drawer.get_untracked())),
    )
    .into_element()
}

#[cfg(not(feature = "js"))]
fn drawer_button(_cap: Cap) -> Option<View> {
    None
}

fn info(cap: Cap) -> Memo<Info> {
    computed(move || {
        cap.generation.get();
        let selected = cap.selected.get();
        cap.with_scene(|s| s.info(selected)).unwrap_or_default()
    })
}

fn top_bar(cap: Cap) -> View {
    let subtitle = computed(move || {
        cap.generation.get();
        cap.with_scene(|s| match (&s.meta.service, &s.meta.program) {
            (Some(s), Some(p)) => format!("{s}  ·  {p}"),
            (Some(s), None) => s.clone(),
            (None, Some(p)) => p.clone(),
            (None, None) => String::new(),
        })
        .unwrap_or_default()
    });
    windows::moves_window(view(), super::KIND)
        .flex_none()
        .flex_row()
        .h(px(44.))
        .pl(px(TRAFFIC_LIGHTS))
        .pr(px(14.))
        .gap(px(10.))
        .items_center()
        .bg(c(0x0B0C10E6))
        .border_b_1()
        .border_color(c(BORDER))
        .child(icon(Icon::Camera, 16., ACCENT))
        .child(text("キャプチャ").flex_none().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
        .child(text(move || subtitle.get()).flex_1().min_w_0().truncate().text_size(px(SMALL)).text_color(c(TEXT_2)))
        .child(when(move || cap.loading.get(), || pill("読み込み中...", ACCENT, ACCENT_SOFT, false)))
        .child(dynamic(move || {
            cap.note.get().map(|n| {
                let color = if n.contains("失敗") { WARN } else { ACCENT };
                text(n).flex_shrink(1.).min_w_0().max_w(px(360.)).truncate().text_size(px(SMALL)).text_color(c(color))
            })
        }))
        .child(windows::pin_button(KIND))
        .child(drawer_button(cap))
        .child(icon_button(28., || Icon::Settings, || false, || crate::settings::open(core().clone(), Category::Capture)))
        .child((!cfg!(windows)).then(|| icon_button(28., || Icon::Close, || false, || windows::close(KIND))))
}

fn pill(label: impl Into<SharedString>, color: u32, bg: u32, medium: bool) -> View {
    view().flex_none().px(px(8.)).py(px(3.)).rounded_full().bg(c(bg)).child(
        text(label.into())
            .text_size(px(CAPTION))
            .font_weight(if medium { FontWeight::MEDIUM } else { FontWeight::NORMAL })
            .text_color(c(color)),
    )
}

fn controls(cap: Cap, caption_mode: Memo<CaptureCaptionMode>) -> View {
    view()
        .on_layout(move |b: &Bounds<Points>| {
            let w = b.size.width.0;
            if w > 1. && (w - cap.controls_w.get_untracked()).abs() > 0.5 {
                cap.controls_w.set(w);
            }
            println!("capture: controls y={} h={}", b.origin.y.0, b.size.height.0);
        })
        .flex_none()
        .px(px(16.))
        .pt(px(8.))
        .pb(px(12.))
        .gap(px(8.))
        .bg(c(0x0B0C10F2))
        .border_t_1()
        .border_color(c(BORDER))
        .child(when(
            move || {
                cap.generation.get();
                cap.timeline.with(Option::is_some) || cap.with_scene(|s| s.recording.is_some()) == Some(true)
            },
            move || timeshift_bar(cap),
        ))
        .child(nle_timeline(cap))
        .child(bottom_bar(cap, caption_mode))
}

fn shuttle_badge_label(rate: f64) -> String {
    let mag = rate.abs();
    let mult = if (mag - mag.round()).abs() < 0.05 {
        format!("{:.0}x", mag.round())
    } else {
        format!("{mag:.1}x")
    };
    if rate >= 0.0 {
        let arrows = if mag >= 4.0 { "▶▶▶" } else if mag >= 2.0 { "▶▶" } else { "▶" };
        format!("{arrows} {mult}")
    } else {
        let arrows = if mag >= 4.0 { "◀◀◀" } else if mag >= 2.0 { "◀◀" } else { "◀" };
        format!("{arrows} -{mult}")
    }
}

fn bottom_bar(cap: Cap, caption_mode: Memo<CaptureCaptionMode>) -> View {
    let info = info(cap);
    let format = cap.read(|s| Format::from(s.format).extension().to_uppercase());
    let copy_on_save = cap.read(|s| s.copy_on_save);
    let step_btn = move |label: &'static str, delta: isize| {
        view()
            .flex_none()
            .h(px(24.))
            .px(px(6.))
            .rounded(px(5.))
            .items_center()
            .justify_center()
            .bg(c(FILL))
            .border_1()
            .border_color(c(BORDER))
            .hover(|s| s.bg(c(FILL_HOVER)))
            .cursor(Cursor::Pointer)
            .on_press(move || cap.step(Move::Frame(delta)))
            .child(text(label).text_size(px(CAPTION)).font_weight(FontWeight::MEDIUM).text_color(c(TEXT_2)))
    };
    let caption_flags = computed(move || info.with(|i| (i.any_captions, i.caption_here)));
    #[cfg(feature = "js")]
    let capture_buttons = computed(move || cap.plugins.with(|l| l.buttons(Place::Capture)));
    let shuttle_active = computed(move || cap.shuttle.get() != 0.0);
    let pills = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .child(icon_button(
            26.,
            move || if shuttle_active.get() { Icon::Pause } else { Icon::Play },
            move || shuttle_active.get(),
            move || cap.toggle_play(),
        ))
        .child(step_btn("-1F", -1))
        .child(step_btn("+1F", 1))
        .child(when(move || shuttle_active.get(), move || {
            view().flex_none().px(px(8.)).py(px(3.)).rounded_full().bg(c(ACCENT_SOFT)).child(
                text(move || shuttle_badge_label(cap.shuttle.get()))
                    .text_size(px(CAPTION))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(ACCENT)),
            )
        }))
        .child(view().flex_none().px(px(8.)).py(px(3.)).rounded_full().bg(c(FILL)).child(
            text(move || format_smpte_timecode(cap.cti_ms_tracked()))
                .tabular_nums()
                .text_size(px(CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .text_color(c(TEXT)),
        ))
        .child(view().flex_none().px(px(8.)).py(px(3.)).rounded_full().bg(c(FILL)).child(
            text(move || info.with(|i| format!("{} / {}", i.index + 1, i.total)))
                .tabular_nums()
                .text_size(px(CAPTION))
                .text_color(c(TEXT)),
        ))
        .child(view().flex_none().px(px(8.)).py(px(3.)).rounded_full().bg(c(FILL)).child(
            text(move || info.with(|i| format_rel_time(i.rel)))
                .tabular_nums()
                .text_size(px(CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || c(if info.with(|i| i.rel == 0) { TEXT_2 } else { ACCENT })),
        ))
        .child(view().flex_none().px(px(8.)).py(px(3.)).rounded_full().bg(c(FILL)).child(
            text(move || info.with(|i| format!("PTS {}", i.pts)))
                .tabular_nums()
                .text_size(px(CAPTION))
                .text_color(c(TEXT_2)),
        ))
        .child(view().flex_none().px(px(8.)).py(px(3.)).rounded_full().bg(c(FILL)).child(
            text(move || format.get())
                .text_size(px(CAPTION))
                .text_color(c(TEXT_2)),
        ))
        .child(when(move || caption_flags.get().1, || pill("字幕あり", ACCENT, ACCENT_SOFT, true)));
    let actions = dynamic(move || {
        let busy = cap.busy.get();
        let mode = caption_mode.get();
        let shuttle_on = shuttle_active.get();
        let (any_captions, caption_here) = caption_flags.get();
        let show_modes = any_captions || mode != CaptureCaptionMode::None;
        let copy_save = copy_on_save.get();
        let save_label = if copy_save { "保存してコピー" } else { "保存" };
        let inner_w = (cap.controls_w.get() - 32.).max(0.);
        let mut pills_w = if caption_here { 495. } else { 425. };
        if shuttle_on {
            pills_w += 62.;
        }
        let toggle_w = if show_modes { 172. } else { 0. };
        let pinned_w = if copy_save { 242. } else { 184. };
        let plugin_budget = capture_plugin_budget(inner_w, pills_w, toggle_w, pinned_w);
        let pinned = view()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(button("コピーのみ", Some(Icon::Copy), false, move || cap.run(Job::copy, "コピー中...")).opacity(if busy { 0.5 } else { 1.0 }))
            .child(button(save_label, Some(Icon::Save), true, move || cap.run(Job::save, "保存中...")).opacity(if busy { 0.5 } else { 1.0 }));
        view()
            .ml(nsh_core::geometry::auto())
            .flex_row()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(8.))
            .child(show_modes.then(|| caption_toggle(mode)))
            .child(plugin_buttons(
                cap,
                #[cfg(feature = "js")]
                capture_buttons.get(),
                busy,
                plugin_budget,
            ))
            .child(pinned)
    });
    view().flex_row().flex_wrap().items_center().gap(px(12.)).child(pills).child(actions)
}

const MAX_CAPTURE_PLUGIN_BTN_W: f32 = 140.;
const CAPTURE_BTN_GAP: f32 = 8.;
const CAPTURE_OVERFLOW_W: f32 = 34.;

fn capture_plugin_budget(inner_w: f32, pills_w: f32, toggle_w: f32, pinned_w: f32) -> f32 {
    let toggle_span = if toggle_w > 0. { toggle_w + CAPTURE_BTN_GAP } else { 0. };
    let one_row_fixed = pills_w + 12. + toggle_span + pinned_w;
    if inner_w >= one_row_fixed + CAPTURE_OVERFLOW_W + CAPTURE_BTN_GAP {
        return inner_w - one_row_fixed - CAPTURE_BTN_GAP;
    }
    let actions_row_fixed = toggle_span + pinned_w;
    if inner_w >= actions_row_fixed + CAPTURE_OVERFLOW_W + CAPTURE_BTN_GAP {
        return inner_w - actions_row_fixed - CAPTURE_BTN_GAP;
    }
    (inner_w - pinned_w - CAPTURE_BTN_GAP).max(CAPTURE_OVERFLOW_W)
}

/// The enabled plugins' capture buttons, kept to one row with an overflow menu when needed.
#[cfg(feature = "js")]
fn plugin_buttons(cap: Cap, buttons: Vec<(String, marin_plugins::api::ButtonSpec)>, busy: bool, budget: f32) -> Option<View> {
    if buttons.is_empty() {
        return None;
    }
    let widths: Vec<f32> = buttons
        .iter()
        .map(|(_, spec)| estimate_item_width(&spec.label, BODY, 14., MAX_CAPTURE_PLUGIN_BTN_W))
        .collect();
    let (visible, overflow) = fit_indices(&widths, budget, CAPTURE_BTN_GAP, CAPTURE_OVERFLOW_W, None);
    let mut row = view().flex_none().flex_row().items_center().gap(px(CAPTURE_BTN_GAP));
    for &idx in &visible {
        let (plugin, spec) = buttons[idx].clone();
        let label = spec.label.clone();
        row = row.child(
            capped_button(&label, MAX_CAPTURE_PLUGIN_BTN_W, move || cap.press(plugin.clone(), spec.clone()))
                .opacity(if busy { 0.5 } else { 1.0 }),
        );
    }
    if overflow {
        let hidden: Vec<_> = buttons
            .into_iter()
            .enumerate()
            .filter(|(idx, _)| !visible.contains(idx))
            .map(|(_, item)| item)
            .collect();
        row = row.child(overflow_button(CAPTURE_OVERFLOW_W, true, move |e| {
            let mut menu = Vec::new();
            let mut last_plugin: Option<&str> = None;
            for (plugin, spec) in &hidden {
                if let Some(prev) = last_plugin
                    && prev != plugin
                {
                    menu.push(nsh_core::element::desktop::MenuItem::separator());
                }
                last_plugin = Some(plugin.as_str());
                let (plugin, spec) = (plugin.clone(), spec.clone());
                menu.push(
                    nsh_core::element::desktop::MenuItem::new(&spec.label)
                        .disabled(busy)
                        .on_select(move || cap.press(plugin.clone(), spec.clone())),
                );
            }
            // Under the window's root: `actions` rebuilds while the menu is open would dispose it.
            cap.owner.run(|| popup_at_press(menu, e, CAPTURE_OVERFLOW_W));
        }));
    }
    Some(row)
}

#[cfg(not(feature = "js"))]
fn plugin_buttons(_cap: Cap, _busy: bool, _budget: f32) -> Option<View> {
    None
}

/// The compact segmented control for `capture_caption_mode`.
fn caption_toggle(current: CaptureCaptionMode) -> View {
    view().flex_none().flex_row().p(px(2.)).gap(px(2.)).rounded(px(R_MD - 2.)).bg(c(FILL)).child(
        CAPTION_MODES
            .into_iter()
            .map(|(mode, label)| {
                let selected = mode == current;
                view()
                    .h(px(22.))
                    .px(px(8.))
                    .justify_center()
                    .rounded(px(R_MD - 4.))
                    .bg(c(if selected { FILL_ACTIVE } else { 0x00000000 }))
                    .cursor(Cursor::Pointer)
                    .on_press(move || {
                        println!("capture: caption mode {mode:?}");
                        core().edit(true, move |s| s.capture_caption_mode = mode);
                    })
                    .child(
                        text(label)
                            .text_size(px(CAPTION))
                            .font_weight(if selected { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                            .text_color(c(if selected { TEXT } else { TEXT_2 })),
                    )
            })
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_plugin_budget_stays_positive_on_narrow_and_wide_windows() {
        let wide = capture_plugin_budget(1108., 495., 172., 242.);
        assert!(wide > 140., "wide capture bar leaves room for inline plugin buttons: {wide}");

        let narrow_with_drawer = capture_plugin_budget(388., 495., 172., 242.);
        assert!(narrow_with_drawer >= CAPTURE_OVERFLOW_W, "narrow bar keeps room for overflow menu button: {narrow_with_drawer}");
    }

    #[test]
    fn shuttle_badge_labels_format_forward_and_reverse() {
        assert_eq!(shuttle_badge_label(1.0), "▶ 1x");
        assert_eq!(shuttle_badge_label(2.0), "▶▶ 2x");
        assert_eq!(shuttle_badge_label(4.0), "▶▶▶ 4x");
        assert_eq!(shuttle_badge_label(-1.0), "◀ -1x");
        assert_eq!(shuttle_badge_label(-2.0), "◀◀ -2x");
        assert_eq!(shuttle_badge_label(-4.0), "◀◀◀ -4x");
    }

    #[test]
    fn shuttle_slide_margin_and_target_preserve_overlap_for_small_windows() {
        let domain = (0.0, 60_000.0);
        for window_ms in [250.0, 500.0, 2_000.0, 5_000.0] {
            let margin = shuttle_slide_margin_ms(window_ms);
            let fwd_target = shuttle_slide_target_ms(SlideDir::Forward, 10_000.0, window_ms, domain);
            let fwd_new_start = fwd_target - window_ms;
            let fwd_overlap = 10_000.0 - fwd_new_start;
            assert!(
                fwd_overlap > margin,
                "window={window_ms}: forward overlap {fwd_overlap} must exceed margin {margin}"
            );

            let back_target = shuttle_slide_target_ms(SlideDir::Backward, 10_000.0, window_ms, domain);
            let back_new_end = back_target + window_ms;
            let back_overlap = back_new_end - 10_000.0;
            assert!(
                back_overlap > margin,
                "window={window_ms}: backward overlap {back_overlap} must exceed margin {margin}"
            );
        }
    }

    #[test]
    fn shuttle_hit_edge_stops_at_dead_zone_and_exhausted_slide_edges() {
        let domain = (0.0, 10_000.0);
        // Within 50ms of EOF: reaching s_end must stop without waiting for domain.1.
        assert_eq!(shuttle_hit_edge(1.0, 9_970.0, 8_000.0, 9_965.0, domain, None), Some(9_965.0));
        // Within 50ms of BOF: reaching s_start must stop without waiting for domain.0.
        assert_eq!(shuttle_hit_edge(-1.0, 30.0, 35.0, 2_000.0, domain, None), Some(35.0));
        // Far from domain.1 without exhausted flag: keep sliding.
        assert_eq!(shuttle_hit_edge(1.0, 9_500.0, 8_000.0, 9_500.0, domain, None), None);
        // Same position with Forward exhausted: stop cleanly at s_end.
        assert_eq!(
            shuttle_hit_edge(1.0, 9_500.0, 8_000.0, 9_500.0, domain, Some(SlideDir::Forward)),
            Some(9_500.0)
        );
        // Reversing from Forward exhausted does not falsely stop.
        assert_eq!(
            shuttle_hit_edge(-1.0, 9_500.0, 8_000.0, 9_500.0, domain, Some(SlideDir::Forward)),
            None
        );
    }

    #[test]
    fn a_fresh_scene_on_the_same_source_keeps_the_zoom_around_the_new_frame() {
        let domain = (0.0, 600_000.0);
        // Zoomed to 30 s: the same 30 s around the frame now shown.
        let zoomed = TimelineViewport::new(100_000.0, 130_000.0);
        let next = fresh_viewport(Some((zoomed, domain)), 300_000.0, domain);
        assert_eq!(next, TimelineViewport::new(285_000.0, 315_000.0));
        // Near the end the span stays and the viewport moves inside the domain.
        let at_end = fresh_viewport(Some((zoomed, domain)), 599_000.0, domain);
        assert_eq!(at_end, TimelineViewport::new(570_000.0, 600_000.0));
    }

    #[test]
    fn a_fresh_scene_after_the_whole_timeline_shows_the_whole_new_domain() {
        let prev_domain = (0.0, 600_000.0);
        let domain = (5_000.0, 640_000.0);
        let whole = TimelineViewport::new(prev_domain.0, prev_domain.1);
        assert_eq!(fresh_viewport(Some((whole, prev_domain)), 300_000.0, domain), TimelineViewport::new(domain.0, domain.1));
        let nearly = TimelineViewport::new(1_000.0, 590_000.0);
        assert_eq!(fresh_viewport(Some((nearly, prev_domain)), 300_000.0, domain), TimelineViewport::new(domain.0, domain.1));
    }

    #[test]
    fn a_new_source_opens_at_the_initial_span_whatever_the_old_zoom() {
        let domain = (0.0, 600_000.0);
        let half = INITIAL_VIEWPORT_SPAN_MS * 0.5;
        assert_eq!(fresh_viewport(None, 300_000.0, domain), TimelineViewport::new(300_000.0 - half, 300_000.0 + half));
        let short = (0.0, 4_000.0);
        assert_eq!(fresh_viewport(None, 2_000.0, short), TimelineViewport::new(0.0, 4_000.0));
    }

    #[test]
    fn a_live_viewport_follows_the_whole_buffer_or_stays_inside_it() {
        let prev_domain = (10_000.0, 70_000.0);
        let domain = (11_000.0, 71_000.0);
        let whole = TimelineViewport::new(prev_domain.0, prev_domain.1);
        assert_eq!(live_viewport(whole, prev_domain, domain), TimelineViewport::new(domain.0, domain.1));
        let zoomed = TimelineViewport::new(30_000.0, 40_000.0);
        assert_eq!(live_viewport(zoomed, prev_domain, domain), zoomed);
        // The oldest part was overwritten: the viewport moves into what the buffer still holds.
        let oldest = TimelineViewport::new(10_000.0, 20_000.0);
        assert_eq!(live_viewport(oldest, prev_domain, domain), TimelineViewport::new(11_000.0, 21_000.0));
    }

    #[test]
    fn shuttle_page_turn_viewport_holds_steady_mid_window_and_pages_near_edges() {
        let domain = (0.0, 60_000.0);
        let vp = TimelineViewport::new(10_000.0, 20_000.0);
        // Mid-viewport: unchanged on both forward and reverse playback.
        assert_eq!(shuttle_page_turn_viewport(vp, 15_000.0, 1.0, domain), vp);
        assert_eq!(shuttle_page_turn_viewport(vp, 15_000.0, -1.0, domain), vp);

        // Near right edge going forward: jumps so playhead sits at 15% from start.
        let turned_fwd = shuttle_page_turn_viewport(vp, 19_500.0, 1.0, domain);
        assert!((turned_fwd.start_ms - 18_000.0).abs() < 1e-6, "{turned_fwd:?}");
        assert!((turned_fwd.end_ms - 28_000.0).abs() < 1e-6, "{turned_fwd:?}");

        // Near left edge going backward: jumps so playhead sits at 85% from start.
        let turned_back = shuttle_page_turn_viewport(vp, 10_500.0, -1.0, domain);
        assert!((turned_back.start_ms - 2_000.0).abs() < 1e-6, "{turned_back:?}");
        assert!((turned_back.end_ms - 12_000.0).abs() < 1e-6, "{turned_back:?}");
    }
}
