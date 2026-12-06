//! The capture window and picker: a separate GPUI window with a large preview of the selected
//! field, a video-editor style filmstrip timeline scrubber with time ruler and draggable playhead,
//! mouse-wheel frame nudging, keyboard shortcuts, and plugin pipeline execution on a background
//! thread.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use gpui::{
    App, Bounds, Context, Corners, FocusHandle, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, ScrollDelta,
    ScrollEvent, SharedString, Subscription, Task, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions, canvas, div, point, prelude::*,
    px, size,
};
use marin_buffer::RingBuffer;
use marin_capture::{CaptionBurnMode, CaptionBurnOptions, Format, Meta, Session, Target};
use marin_core::{Plane, VideoFrame};
use marin_plugin_host::types::{CaptureMeta, PluginEvent, ProgramInfo};
use marin_plugin_host::{Host, Pipeline, PipelineConfig, StepRef, World};

use crate::Marin;
use crate::captions::{self, CaptionCache};
use crate::enrich::EnrichTracker;
use crate::icons::Icon;
use crate::plugin_ui::{self, PluginForms};
use crate::plugins::{self, Plugins};
use crate::prefs::{self, Prefs};
use crate::prefs_ui::{self, CaptureFields};
use crate::settings::{Category, SettingsWindow};
use crate::state::{CaptureCaptionMode, Settings};
use crate::theme::{
    self, ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, LIVE, R_MD, R_SM, SMALL, SURFACE, TEXT, TEXT_2, TEXT_3, WARN,
};
use crate::timeshift::{self, Timeline};
use crate::video::{Picture, fit, picture_of};
use crate::{BackSecond, CloseCapture, CopyFrame, ForwardSecond, NextFrame, PrevFrame, SaveFrame, SendToSink, TogglePluginStep};

/// Number of evenly spaced thumbnails rendered in the filmstrip track.
const FILMSTRIP_COUNT: usize = 10;
/// Target thumbnail width for the filmstrip strip; step adapts to preview or full-res frames.
const THUMB_TARGET_WIDTH: usize = 360;
/// One second at 59.94 fields per second, in 90 kHz ticks.
const SECOND_TICKS: i64 = 90_000;
/// Pixel threshold for smooth trackpad scroll to nudge by one frame.
const SCROLL_STEP_PX: f32 = 18.0;
/// The capture caption modes offered by the quick toggle in the bottom bar.
const CAPTION_MODE_TOGGLE: &[(CaptureCaptionMode, &str)] =
    &[(CaptureCaptionMode::None, "字幕なし"), (CaptureCaptionMode::Burned, "字幕あり"), (CaptureCaptionMode::Both, "両方")];

/// What the player knew when the capture opened. The folder, format and plugins come from the
/// globals when a frame is saved.
pub struct CaptureConfig {
    pub meta: Meta,
    pub buffer: Option<RingBuffer>,
    pub read_before: u64,
    /// The caption stream the player showed; `None` reads the first caption stream.
    pub caption_pid: Option<marin_ts::Pid>,
    /// The caption `language_tag` the player showed; 0 is the first language.
    pub caption_language: u8,
    pub marin: WeakEntity<Marin>,
}

pub enum Move {
    Frame(isize),
    Second(i64),
}

pub struct Picker {
    session: Session,
    selected: usize,
    /// The GPU images on screen. Every image replaced or left behind must go through
    /// `Window::drop_image`, or the atlas keeps it.
    preview: Option<(usize, Picture)>,
    /// Filmstrip thumbnails built once per session across `0..frames.len()`, released on close.
    thumbs: Vec<(usize, Picture)>,
    saving: Option<mpsc::Receiver<Result<String, String>>>,
    note: Option<String>,
}

impl Picker {
    pub fn new(session: Session) -> Self {
        let selected = session.selected;
        Self { session, selected, preview: None, thumbs: Vec::new(), saving: None, note: None }
    }

    fn from_loaded(loaded: LoadedSession) -> Self {
        let selected = loaded.session.selected;
        Self {
            session: loaded.session,
            selected,
            preview: Some((selected, loaded.preview)),
            thumbs: loaded.thumbs,
            saving: None,
            note: None,
        }
    }

    pub fn step(&mut self, by: Move) {
        let last = self.session.frames.len().saturating_sub(1);
        self.selected = match by {
            Move::Frame(n) => self.selected.saturating_add_signed(n).min(last),
            Move::Second(n) => self.session.step_by_time(self.selected, n * SECOND_TICKS),
        };
        println!("capture: select index={} pts={}", self.selected, self.session.frames[self.selected].pts.ticks());
    }

    /// Moves selection to `index` if it differs from the current selection. Returns `true` when
    /// the selection changed.
    pub fn scrub_to(&mut self, index: usize) -> bool {
        let last = self.session.frames.len().saturating_sub(1);
        let next = index.min(last);
        if next == self.selected {
            return false;
        }
        self.selected = next;
        println!("capture: select index={} pts={}", self.selected, self.session.frames[self.selected].pts.ticks());
        true
    }

    pub fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    /// The caption shown with the selected frame, for a save, send or copy on another thread.
    fn selected_caption(&self) -> Option<Arc<marin_capture::Screen>> {
        let pts = self.session.frames[self.selected].pts;
        self.session.captions().shared_at(pts).cloned()
    }

    /// Renders, runs enrichers & processors, saves locally, and optionally copies to clipboard.
    /// The caption on screen is burned in by `capture_caption_mode`. Sink plugins are skipped here
    /// to avoid duplicate saves; use [`Self::send_to_sink`] from the dedicated sink button instead.
    pub fn save(&mut self, config: &CaptureConfig, cx: &App) {
        if self.saving.is_some() {
            return;
        }
        let preview = self.session.frames[self.selected].clone();
        let caption = self.selected_caption();
        let mut meta = config.meta.clone();
        meta.broadcast_time = self.session.broadcast_time(self.selected).or(meta.broadcast_time);
        let dir = prefs::capture_dir(cx);
        let settings = prefs::get(cx);
        let options = settings.save_options();
        let burn = build_burn_options(settings.capture_caption_mode, settings);
        let copy_on_save = settings.copy_on_save;
        let host = plugins::host(cx);
        let mut pipeline_cfg = settings.pipeline.clone();
        pipeline_cfg.sinks.clear();
        let buffer = config.buffer.clone();
        let read_before = config.read_before;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let frame = decode_full_res(preview, buffer.as_ref(), read_before);
            let pipeline = resolve_pipeline(host.as_deref(), &pipeline_cfg);
            let caption = caption.as_deref();
            let result = marin_capture::save_with_caption(&frame, &meta, &dir, &options, &pipeline, caption, &burn).and_then(|saved| {
                let mut failures = 0;
                for s in &saved {
                    println!("capture: saved path={} pts={}", s.path.display(), frame.pts.ticks());
                    crate::plugin_bridge::emit(PluginEvent::CaptureSaved { path: s.path.display().to_string(), meta: saved_capture_meta(s, frame.pts.ticks()) });
                    for f in &s.plugin_failures {
                        eprintln!("marin: plugin step {} failed: {}", f.step, f.error);
                    }
                    failures += s.plugin_failures.len();
                }
                if copy_on_save && let Some(last) = saved.last() {
                    marin_capture::copy_to_clipboard(&last.image)?;
                    println!("capture: copied to clipboard");
                }
                let names: Vec<String> = saved.iter().map(|s| s.path.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
                Ok(save_note(&names, copy_on_save, burns_caption(burn.mode, caption), failures))
            });
            let _ = tx.send(result.map_err(|e| e.to_string()));
        });
        self.saving = Some(rx);
        self.note = Some("保存中...".into());
    }

    /// Renders with enrichers & processors and sends to a single sink via a temporary file,
    /// without writing to the local capture directory, so the image is not saved twice. The
    /// caption on screen is burned in by `Settings::effective_sink_caption_mode`.
    pub fn send_to_sink(&mut self, step: StepRef, label: String, config: &CaptureConfig, cx: &App) {
        if self.saving.is_some() {
            return;
        }
        let preview = self.session.frames[self.selected].clone();
        let caption = self.selected_caption();
        let mut meta = config.meta.clone();
        meta.broadcast_time = self.session.broadcast_time(self.selected).or(meta.broadcast_time);
        let settings = prefs::get(cx);
        let options = settings.save_options();
        let burn = build_burn_options(settings.effective_sink_caption_mode(), settings);
        let host = plugins::host(cx);
        let sink_step = step.clone();
        let pipeline_cfg = PipelineConfig {
            processors: settings.pipeline.processors.clone(),
            enrichers: settings.pipeline.enrichers.clone(),
            sinks: vec![step],
            ..PipelineConfig::default()
        };
        let buffer = config.buffer.clone();
        let read_before = config.read_before;
        let (tx, rx) = mpsc::channel();
        let note = format!("{label}中...");
        std::thread::spawn(move || {
            let Some(host) = host else {
                let _ = tx.send(Ok(format!("{label} 失敗: プラグインを読み込み中です")));
                return;
            };
            let frame = decode_full_res(preview, buffer.as_ref(), read_before);
            let (pipeline, resolve_errors) = host.pipeline(&pipeline_cfg);
            for e in &resolve_errors {
                eprintln!("marin: plugin pipeline resolve failed: {e}");
            }
            if !pipeline.has_sinks() {
                let reason = resolve_errors
                    .iter()
                    .find(|e| e.to_string().starts_with(&sink_step.to_string()))
                    .or_else(|| resolve_errors.first())
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "送信先プラグインが見つかりません".into());
                let _ = tx.send(Ok(format!("{label} 失敗: {reason}")));
                return;
            }
            let caption = caption.as_deref();
            let result = marin_capture::send_with_caption(&frame, &meta, &options, &pipeline, caption, &burn).map(|sent| {
                let failures: Vec<_> = sent.iter().flat_map(|s| &s.plugin_failures).collect();
                for f in &failures {
                    eprintln!("marin: plugin step {} failed: {}", f.step, f.error);
                }
                if let Some(first) = failures.first() {
                    return format!("{label} 失敗: {}", first.error);
                }
                println!("capture: sent via {label} count={} pts={}", sent.len(), frame.pts.ticks());
                sink_note(&label, sent.len(), burns_caption(burn.mode, caption))
            });
            let _ = tx.send(result.map_err(|e| e.to_string()));
        });
        self.saving = Some(rx);
        self.note = Some(note);
    }

    /// Renders with plugins and copies to clipboard without saving a file, with the caption on
    /// screen burned in unless `capture_caption_mode` is off.
    pub fn copy_only(&mut self, config: &CaptureConfig, cx: &App) {
        if self.saving.is_some() {
            return;
        }
        let preview = self.session.frames[self.selected].clone();
        let settings = prefs::get(cx);
        let caption = self.selected_caption().filter(|s| burns_caption(settings.capture_caption_mode.into(), Some(s)));
        let font_family = prefs::effective_caption_font(settings).map(str::to_owned);
        let options = settings.save_options();
        let host = plugins::host(cx);
        let pipeline_cfg = settings.pipeline.clone();
        let buffer = config.buffer.clone();
        let read_before = config.read_before;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let frame = decode_full_res(preview, buffer.as_ref(), read_before);
            let pipeline = resolve_pipeline(host.as_deref(), &pipeline_cfg);
            let rendered = match caption.as_deref() {
                Some(screen) => marin_capture::render_with_caption(&frame, &options, &pipeline, Some(screen), font_family.as_deref()),
                None => marin_capture::render_with(&frame, &options, &pipeline),
            };
            let result = rendered.and_then(|(image, failures)| {
                for f in &failures {
                    eprintln!("marin: plugin step {} failed: {}", f.step, f.error);
                }
                marin_capture::copy_to_clipboard(&image)?;
                println!("capture: copied to clipboard");
                Ok(copy_note(caption.is_some()))
            });
            let _ = tx.send(result.map_err(|e| e.to_string()));
        });
        self.saving = Some(rx);
        self.note = Some("コピー中...".into());
    }

    /// Releases every GPU image the picker holds.
    pub fn close(self, window: &mut Window) {
        let images = self.preview.into_iter().map(|(_, p)| p).chain(self.thumbs.into_iter().map(|(_, p)| p));
        for picture in images {
            let _ = window.drop_image(picture.image);
        }
    }

    /// Brings the GPU images in line with the selection and picks up a finished save.
    fn sync(&mut self, window: &mut Window) {
        if self.preview.as_ref().is_none_or(|(i, _)| *i != self.selected) {
            let picture = picture_of(&self.session.frames[self.selected]);
            if let Some((_, old)) = self.preview.replace((self.selected, picture)) {
                let _ = window.drop_image(old.image);
            }
        }
        if self.thumbs.is_empty() {
            let indices = sample_indices(self.session.frames.len(), FILMSTRIP_COUNT);
            self.thumbs = indices
                .into_iter()
                .map(|i| (i, picture_of(&thumbnail(&self.session.frames[i]))))
                .collect();
        }
        if let Some(rx) = &self.saving {
            match rx.try_recv() {
                Ok(result) => {
                    self.note = Some(match result {
                        Ok(msg) => msg,
                        Err(e) => {
                            eprintln!("marin: capture: {e}");
                            format!("保存失敗: {e}")
                        }
                    });
                    self.saving = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.note = Some("保存失敗: 処理スレッドが予期せず終了しました".into());
                    self.saving = None;
                }
            }
        }
    }
}

struct LoadedSession {
    session: Session,
    preview: Picture,
    thumbs: Vec<(usize, Picture)>,
}

struct PendingReload {
    meta: Meta,
    buffer: RingBuffer,
    caption_pid: Option<marin_ts::Pid>,
    caption_language: u8,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<LoadedSession, marin_capture::Error>>,
}

struct ScrubReq {
    generation: u64,
    buffer: RingBuffer,
    offset: u64,
    cancel: Arc<AtomicBool>,
}

struct ScrubResult {
    generation: u64,
    picture: Picture,
}

#[derive(Default)]
struct ScrubState {
    pending: Option<ScrubReq>,
    active_cancel: Option<Arc<AtomicBool>>,
    closed: bool,
}

/// Single persistent background worker that decodes the latest requested keyframe into a
/// ready-to-paint [`Picture`] for real-time timeshift bar scrubbing.
struct ScrubWorker {
    shared: Arc<(Mutex<ScrubState>, Condvar)>,
    rx: mpsc::Receiver<ScrubResult>,
    next_gen: u64,
    min_valid_gen: u64,
    in_flight_gen: u64,
    last_offset: Option<u64>,
}

impl ScrubWorker {
    fn spawn() -> Self {
        let shared = Arc::new((Mutex::new(ScrubState::default()), Condvar::new()));
        let (tx, rx) = mpsc::channel();
        let bg = shared.clone();
        std::thread::Builder::new()
            .name("marin-capture-scrub".into())
            .spawn(move || {
                let (lock, cv) = &*bg;
                loop {
                    let req = {
                        let mut st = lock.lock().unwrap();
                        while st.pending.is_none() && !st.closed {
                            st = cv.wait(st).unwrap();
                        }
                        if st.closed {
                            break;
                        }
                        let req = st.pending.take().expect("checked above");
                        st.active_cancel = Some(req.cancel.clone());
                        req
                    };
                    if let Ok(frame) = marin_capture::decode_keyframe_preview(&req.buffer, req.offset, req.cancel.clone())
                        && !req.cancel.load(Ordering::Acquire)
                    {
                        let picture = picture_of(&frame);
                        if !req.cancel.load(Ordering::Acquire) {
                            let _ = tx.send(ScrubResult { generation: req.generation, picture });
                        }
                    }
                    let mut st = lock.lock().unwrap();
                    st.active_cancel = None;
                }
            })
            .expect("spawn capture scrub worker");
        Self { shared, rx, next_gen: 0, min_valid_gen: 1, in_flight_gen: 0, last_offset: None }
    }

    fn request(&mut self, buffer: RingBuffer, offset: u64) {
        if self.last_offset == Some(offset) {
            return;
        }
        self.last_offset = Some(offset);
        self.next_gen += 1;
        let generation = self.next_gen;
        self.in_flight_gen = generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap();
        if let Some(prev) = st.pending.take() {
            prev.cancel.store(true, Ordering::Release);
        }
        if let Some(active) = &st.active_cancel {
            active.store(true, Ordering::Release);
        }
        st.pending = Some(ScrubReq { generation, buffer, offset, cancel });
        drop(st);
        cv.notify_one();
    }

    fn cancel_and_reset(&mut self) {
        self.last_offset = None;
        self.next_gen += 1;
        self.min_valid_gen = self.next_gen;
        self.in_flight_gen = 0;
        let (lock, _) = &*self.shared;
        let mut st = lock.lock().unwrap();
        if let Some(prev) = st.pending.take() {
            prev.cancel.store(true, Ordering::Release);
        }
        if let Some(active) = &st.active_cancel {
            active.store(true, Ordering::Release);
        }
    }

    fn poll(&mut self) -> Option<Picture> {
        let mut latest: Option<Picture> = None;
        for res in self.rx.try_iter() {
            if res.generation >= self.in_flight_gen {
                self.in_flight_gen = 0;
            }
            if res.generation >= self.min_valid_gen {
                latest = Some(res.picture);
            }
        }
        latest
    }

    fn is_busy(&self) -> bool {
        self.in_flight_gen > 0
    }

    fn shutdown(&self) {
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap();
        st.closed = true;
        if let Some(prev) = st.pending.take() {
            prev.cancel.store(true, Ordering::Release);
        }
        if let Some(active) = &st.active_cancel {
            active.store(true, Ordering::Release);
        }
        drop(st);
        cv.notify_all();
    }
}

impl Drop for ScrubWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Separate GPUI window hosting the capture picker so live TV playback continues uninterrupted.
/// Reused when capture is triggered again, with timeshift navigation over the ring buffer and an
/// inline capture-settings drawer.
pub struct CaptureWindow {
    picker: Option<Picker>,
    config: CaptureConfig,
    focus: FocusHandle,
    dragging_timeline: bool,
    timeline_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dragging_buffer: bool,
    buffer_scrub_fraction: Option<f32>,
    buffer_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pending_elapsed: Option<i64>,
    scrub_worker: ScrubWorker,
    scrub_preview: Option<Picture>,
    /// GPU images retired outside `render()` that must be dropped on the next paint.
    retired_images: Vec<Arc<gpui::RenderImage>>,
    loading: Option<PendingReload>,
    settings_open: bool,
    capture_fields: CaptureFields,
    plugin_forms: PluginForms,
    enrich: EnrichTracker,
    scroll_accum: f32,
    /// DRCS images of the caption drawn over the preview, dropped on close.
    caption_cache: CaptionCache,
    /// Where the preview canvas painted last, for laying the caption over the picture.
    preview_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Redraws when settings or installed plugins change from any window.
    _observers: [Subscription; 2],
    /// Refreshes the timeshift buffer bar once a second as broadcast data arrives.
    _ticker: Task<()>,
}

impl CaptureWindow {
    /// Opens the capture window, or updates and focuses the existing one with the new scene.
    pub fn open(session: Session, config: CaptureConfig, cx: &mut App) {
        if let Some(open) = cx.windows().into_iter().find_map(|w| w.downcast::<CaptureWindow>()) {
            let _ = open.update(cx, |this, window, cx| {
                this.replace_session(session, config, window, cx);
                window.activate_window();
                window.focus(&this.focus, cx);
            });
            cx.activate(true);
            return;
        }
        let bounds = Bounds::centered(None, size(px(1140.), px(740.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("キャプチャ".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(16.))),
            }),
            window_min_size: Some(size(px(760.), px(520.))),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            let entity = cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                let ticker = cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let alive = this.update(cx, |_, cx| cx.notify());
                        if alive.is_err() {
                            break;
                        }
                    }
                });
                CaptureWindow {
                    picker: Some(Picker::new(session)),
                    config,
                    focus,
                    dragging_timeline: false,
                    timeline_bounds: Rc::default(),
                    dragging_buffer: false,
                    buffer_scrub_fraction: None,
                    buffer_bounds: Rc::default(),
                    pending_elapsed: None,
                    scrub_worker: ScrubWorker::spawn(),
                    scrub_preview: None,
                    retired_images: Vec::new(),
                    loading: None,
                    settings_open: false,
                    capture_fields: CaptureFields::new(cx),
                    plugin_forms: PluginForms::new(),
                    enrich: EnrichTracker::new(),
                    scroll_accum: 0.0,
                    caption_cache: CaptionCache::default(),
                    preview_bounds: Rc::default(),
                    _observers: [
                        cx.observe_global::<Prefs>(|_, cx| cx.notify()),
                        cx.observe_global::<Plugins>(|this: &mut Self, cx| {
                            this.plugin_forms.clear();
                            cx.notify();
                        }),
                    ],
                    _ticker: ticker,
                }
            });
            let weak = entity.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let _ = weak.update(cx, |this, _| {
                    this.release(window);
                });
                true
            });
            entity
        });
        match opened {
            Ok(_) => cx.activate(true),
            Err(e) => eprintln!("marin: open capture window failed: {e}"),
        }
    }

    fn replace_session(&mut self, session: Session, config: CaptureConfig, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_picker(Picker::new(session), config, window, cx);
    }

    fn replace_picker(&mut self, picker: Picker, config: CaptureConfig, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.picker.take() {
            old.close(window);
        }
        self.cancel_loading();
        self.scrub_worker.cancel_and_reset();
        if let Some(old) = self.scrub_preview.take() {
            let _ = window.drop_image(old.image);
        }
        self.drain_retired_images(window);
        self.dragging_timeline = false;
        self.dragging_buffer = false;
        self.buffer_scrub_fraction = None;
        self.pending_elapsed = None;
        self.config = config;
        self.picker = Some(picker);
        cx.notify();
    }

    fn drain_retired_images(&mut self, window: &mut Window) {
        for image in self.retired_images.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    fn clear_scrub_preview(&mut self) {
        if let Some(old) = self.scrub_preview.take() {
            self.retired_images.push(old.image);
        }
    }

    fn cancel_loading(&mut self) {
        if let Some(old) = self.loading.take() {
            old.cancel.store(true, Ordering::Release);
        }
    }

    fn release(&mut self, window: &mut Window) {
        self.cancel_loading();
        self.scrub_worker.shutdown();
        if let Some(old) = self.scrub_preview.take() {
            let _ = window.drop_image(old.image);
        }
        self.drain_retired_images(window);
        self.caption_cache.clear(window);
        if let Some(picker) = self.picker.take() {
            picker.close(window);
            println!("capture: closed");
        }
    }

    fn close(&mut self, window: &mut Window) {
        self.release(window);
        window.remove_window();
    }

    fn current_buffer_timeline(&self) -> Option<Timeline> {
        let buffer = self.config.buffer.as_ref()?;
        let shown = self.picker.as_ref().map(|p| (p.session.frames[p.selected].pts, self.config.read_before));
        Timeline::read(buffer, shown)
    }

    fn request_scrub_preview_for_elapsed(&mut self, buffer: &RingBuffer, target_elapsed: i64) {
        if let Some((offset, _, _)) = timeshift::resolve_scrub_keyframe(buffer, target_elapsed) {
            self.scrub_worker.request(buffer.clone(), offset);
        }
    }

    fn load_target(&mut self, buffer: RingBuffer, meta: Meta, caption: (Option<marin_ts::Pid>, u8), target: Target, target_elapsed: Option<i64>, cx: &mut Context<Self>) {
        let (caption_pid, caption_language) = caption;
        self.cancel_loading();
        self.pending_elapsed = target_elapsed;
        if let Some(elapsed) = target_elapsed {
            self.request_scrub_preview_for_elapsed(&buffer, elapsed);
        }
        let capture_window = Duration::from_millis(u64::from(prefs::get(cx).clamped_capture_window_ms()));
        let bg_buffer = buffer.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let bg_cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = marin_capture::open_preview_session_immediate_with_caption(
                &bg_buffer,
                target,
                capture_window,
                bg_cancel.clone(),
                caption_pid,
                caption_language,
            )
            .map(|session| {
                let preview = picture_of(&session.frames[session.selected]);
                let thumbs = sample_indices(session.frames.len(), FILMSTRIP_COUNT)
                    .into_iter()
                    .map(|i| (i, picture_of(&thumbnail(&session.frames[i]))))
                    .collect();
                LoadedSession { session, preview, thumbs }
            });
            if !bg_cancel.load(Ordering::Acquire) {
                let _ = tx.send(result);
            }
        });
        self.loading = Some(PendingReload { meta, buffer, caption_pid, caption_language, cancel, rx });
        cx.notify();
    }

    fn jump_elapsed(&mut self, target_elapsed: i64, cx: &mut Context<Self>) {
        let Some(buffer) = self.config.buffer.clone() else { return };
        let Some(target) = timeshift::resolve_capture_target(&buffer, target_elapsed) else { return };
        let meta = self.config.meta.clone();
        let caption = (self.config.caption_pid, self.config.caption_language);
        self.load_target(buffer, meta, caption, target, Some(target_elapsed), cx);
    }

    fn jump_relative_ticks(&mut self, delta_ticks: i64, cx: &mut Context<Self>) {
        let Some(t) = self.current_buffer_timeline() else { return };
        let base = self.pending_elapsed.unwrap_or(t.at);
        let target_elapsed = (base + delta_ticks).clamp(t.oldest, t.live);
        self.jump_elapsed(target_elapsed, cx);
    }

    fn jump_to_player(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.config.marin.upgrade().and_then(|m| {
            let marin = m.read(cx);
            marin.current_capture_snapshot().map(|s| (s, marin.capture_caption_track()))
        });
        let Some(((meta, buffer, target), caption)) = snapshot else { return };
        let elapsed = Timeline::read(&buffer, Some((target.pts, target.read_before))).map(|t| t.at);
        self.load_target(buffer, meta, caption, target, elapsed, cx);
    }

    fn poll_scrub_preview(&mut self, window: &mut Window) {
        if let Some(picture) = self.scrub_worker.poll()
            && let Some(old) = self.scrub_preview.replace(picture)
        {
            let _ = window.drop_image(old.image);
        }
    }

    fn poll_loading(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = &self.loading else { return };
        let result = match pending.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.loading = None;
                self.pending_elapsed = None;
                return;
            }
        };
        let PendingReload { meta, buffer, caption_pid, caption_language, .. } = self.loading.take().expect("checked above");
        match result {
            Ok(loaded) => {
                let f = &loaded.session.frames;
                println!(
                    "capture: session frames={} first={} last={} selected={} pts={}",
                    f.len(),
                    f[0].pts.ticks(),
                    f[f.len() - 1].pts.ticks(),
                    loaded.session.selected,
                    f[loaded.session.selected].pts.ticks()
                );
                let config = CaptureConfig {
                    meta,
                    buffer: Some(buffer),
                    read_before: loaded.session.read_before(),
                    caption_pid,
                    caption_language,
                    marin: self.config.marin.clone(),
                };
                self.replace_picker(Picker::from_loaded(loaded), config, window, cx);
            }
            Err(marin_capture::Error::Cancelled) => {}
            Err(e) => {
                eprintln!("marin: capture timeshift: {e}");
                self.pending_elapsed = None;
                self.scrub_worker.cancel_and_reset();
                self.clear_scrub_preview();
                if let Some(picker) = &mut self.picker {
                    picker.note = Some(format!("シーン移動失敗: {e}"));
                }
                cx.notify();
            }
        }
    }

    fn update_buffer_scrub_from_x(&mut self, x: Pixels) {
        let Some(bounds) = self.buffer_bounds.get() else { return };
        let frac = x_to_fraction(f32::from(x), f32::from(bounds.origin.x), f32::from(bounds.size.width));
        self.buffer_scrub_fraction = Some(frac);
        if let (Some(buffer), Some(t)) = (self.config.buffer.clone(), self.current_buffer_timeline()) {
            let target_elapsed = t.at_fraction(frac);
            self.request_scrub_preview_for_elapsed(&buffer, target_elapsed);
        }
    }

    fn commit_buffer_scrub(&mut self, cx: &mut Context<Self>) {
        let Some(frac) = self.buffer_scrub_fraction.take() else { return };
        let Some(t) = self.current_buffer_timeline() else { return };
        let target_elapsed = t.at_fraction(frac);
        self.jump_elapsed(target_elapsed, cx);
    }

    fn step(&mut self, by: Move, cx: &mut Context<Self>) {
        self.cancel_loading();
        self.pending_elapsed = None;
        self.scrub_worker.cancel_and_reset();
        self.clear_scrub_preview();
        if let Some(picker) = &mut self.picker {
            picker.step(by);
            cx.notify();
        }
    }

    fn scrub_from_x(&mut self, x: Pixels, cx: &mut Context<Self>) {
        self.cancel_loading();
        self.pending_elapsed = None;
        self.scrub_worker.cancel_and_reset();
        self.clear_scrub_preview();
        let Some(bounds) = self.timeline_bounds.get() else { return };
        let Some(picker) = &mut self.picker else { return };
        let frac = x_to_fraction(f32::from(x), f32::from(bounds.origin.x), f32::from(bounds.size.width));
        let index = fraction_to_index(frac, picker.session.frames.len());
        if picker.scrub_to(index) {
            cx.notify();
        }
    }

    fn handle_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let step: isize = match ev.delta {
            ScrollDelta::Lines(delta) => {
                let primary = if delta.x.abs() > delta.y.abs() { -delta.x } else { -delta.y };
                if primary > 0.0 {
                    1
                } else if primary < 0.0 {
                    -1
                } else {
                    0
                }
            }
            ScrollDelta::Pixels(delta) => {
                let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                let primary = if dx.abs() > dy.abs() { -dx } else { -dy };
                self.scroll_accum += primary;
                let n = (self.scroll_accum / SCROLL_STEP_PX).trunc() as isize;
                self.scroll_accum -= n as f32 * SCROLL_STEP_PX;
                n.clamp(-1, 1)
            }
        };
        if step != 0 {
            self.cancel_loading();
            self.pending_elapsed = None;
            self.scrub_worker.cancel_and_reset();
            self.clear_scrub_preview();
            if let Some(picker) = &mut self.picker {
                let last = picker.session.frames.len().saturating_sub(1);
                let next = picker.selected.saturating_add_signed(step).min(last);
                if picker.scrub_to(next) {
                    cx.notify();
                }
            }
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.picker {
            picker.save(&self.config, cx);
            cx.notify();
        }
    }

    fn copy_only(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.picker {
            picker.copy_only(&self.config, cx);
            cx.notify();
        }
    }

    fn send_to_sink(&mut self, step: StepRef, label: String, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.picker {
            picker.send_to_sink(step, label, &self.config, cx);
            cx.notify();
        }
    }

    fn handle_send_to_sink(&mut self, step: &StepRef, cx: &mut Context<Self>) {
        let label = plugins::host(cx)
            .and_then(|h| h.manifest(&step.plugin).and_then(|m| m.extension(&step.extension)).map(|e| e.label.clone()))
            .unwrap_or_else(|| step.to_string());
        self.send_to_sink(step.clone(), label, cx);
    }

    fn handle_toggle_plugin_step(&mut self, step: &StepRef, cx: &mut Context<Self>) {
        let Some((manifest, ext_label)) = plugins::host(cx).and_then(|h| {
            let m = h.manifest(&step.plugin)?;
            let label = m.extension(&step.extension)?.label.clone();
            Some((m.clone(), label))
        }) else {
            return;
        };
        if !manifest.extension(&step.extension).is_some_and(|e| matches!(e.world, World::Processor | World::Enricher)) {
            return;
        }
        let enabled_after = plugins::toggle_saved(cx, &manifest, step);
        if let Some(picker) = &mut self.picker {
            picker.note = Some(format!("{ext_label}: {}", if enabled_after { "ON" } else { "OFF" }));
        }
        cx.notify();
    }

    fn current_program_info(&self) -> ProgramInfo {
        let broadcast_time = self
            .picker
            .as_ref()
            .and_then(|p| p.session.broadcast_time(p.selected))
            .or(self.config.meta.broadcast_time)
            .map(|t| crate::jst::rfc3339(t.as_millisecond()));
        ProgramInfo {
            name: self.config.meta.program.clone(),
            service: self.config.meta.service.clone(),
            broadcast_time,
            ..ProgramInfo::default()
        }
    }
    fn render_timeshift_bar(&self, timeline: Timeline, cx: &mut Context<Self>) -> gpui::Div {
        let settings = prefs::get(cx);
        let seek_step_secs = i64::from(settings.clamped_seek_step_secs());
        let window_step_ticks = i64::from(settings.clamped_capture_window_ms()) * (timeshift::SECOND / 1000) * 2;
        let oldest_frac = timeline.fraction(timeline.oldest);
        let at_frac = self
            .buffer_scrub_fraction
            .or_else(|| self.pending_elapsed.map(|e| timeline.fraction(e)))
            .unwrap_or_else(|| timeline.fraction(timeline.at));
        let behind = match (self.buffer_scrub_fraction, self.pending_elapsed) {
            (Some(frac), _) => timeline.live - timeline.at_fraction(frac),
            (None, Some(elapsed)) => (timeline.live - elapsed).max(0),
            (None, None) => timeline.behind(),
        };
        let behind_text: SharedString = if behind < 2 * timeshift::SECOND {
            "LIVE付近".into()
        } else {
            timeshift::behind_label(behind).into()
        };
        let buffer_bounds = self.buffer_bounds.clone();
        let loading = self.loading.is_some();

        let jump_btn = |id: &'static str, glyph: Icon, delta_ticks: i64| {
            theme::icon_button(id, glyph, 26.)
                .when(loading, |d| d.opacity(0.4))
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.jump_relative_ticks(delta_ticks, cx);
                }))
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .child(jump_btn("ts-cap-back-step", Icon::ChevronsLeft, -seek_step_secs * timeshift::SECOND))
                    .child(jump_btn("ts-cap-back-win", Icon::ChevronLeft, -window_step_ticks)),
            )
            .child(
                div()
                    .id("capture-buffer-bar")
                    .flex_1()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.cancel_loading();
                        this.pending_elapsed = None;
                        this.dragging_buffer = true;
                        this.update_buffer_scrub_from_x(ev.position.x);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(5.))
                            .rounded_full()
                            .bg(theme::c(0xFFFFFF18))
                            // Retained buffer portion
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(gpui::relative(oldest_frac))
                                    .right_0()
                                    .rounded_full()
                                    .bg(theme::c(0xFFFFFF2E)),
                            )
                            // Filled up to current capture position
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left(gpui::relative(oldest_frac))
                                    .w(gpui::relative((at_frac - oldest_frac).max(0.0)))
                                    .rounded_full()
                                    .bg(theme::c(ACCENT)),
                            )
                            // Thumb
                            .child(
                                div()
                                    .absolute()
                                    .top(px(-4.))
                                    .left(gpui::relative(at_frac))
                                    .ml(px(-6.))
                                    .size(px(13.))
                                    .rounded_full()
                                    .bg(theme::c(TEXT))
                                    .border_2()
                                    .border_color(theme::c(ACCENT)),
                            )
                            .child(
                                canvas(
                                    |_, _, _| {},
                                    move |bounds, (), _, _| {
                                        buffer_bounds.set(Some(bounds));
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .min_w(px(54.))
                    .text_right()
                    .text_size(px(CAPTION))
                    .text_color(theme::c(TEXT_2))
                    .child(behind_text),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .child(jump_btn("ts-cap-fwd-win", Icon::ChevronRight, window_step_ticks))
                    .child(jump_btn("ts-cap-fwd-step", Icon::ChevronsRight, seek_step_secs * timeshift::SECOND)),
            )
            .child(
                div()
                    .id("ts-cap-now")
                    .flex_none()
                    .h(px(26.))
                    .px(px(10.))
                    .rounded_full()
                    .bg(theme::c(FILL))
                    .border_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_size(px(CAPTION))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::c(TEXT))
                    .hover(|d| d.bg(theme::c(FILL_HOVER)))
                    .when(loading, |d| d.opacity(0.5))
                    .on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus, cx);
                        this.jump_to_player(cx);
                    }))
                    .child(div().size(px(6.)).rounded_full().bg(theme::c(LIVE)))
                    .child("現在の再生位置"),
            )
    }

    fn render_settings_drawer(&self, program: &ProgramInfo, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let marin = self.config.marin.clone();
        let processors = plugin_ui::render_world_cards_if_any(
            "cap-proc",
            World::Processor,
            |this: &Self| &this.plugin_forms,
            |this: &mut Self| &mut this.plugin_forms,
            self,
            cx,
        );
        let sinks = plugin_ui::render_world_cards_if_any(
            "cap-sink",
            World::Sink,
            |this: &Self| &this.plugin_forms,
            |this: &mut Self| &mut this.plugin_forms,
            self,
            cx,
        );
        let enrichers = plugin_ui::render_world_cards_if_any(
            "cap-enrich",
            World::Enricher,
            |this: &Self| &this.plugin_forms,
            |this: &mut Self| &mut this.plugin_forms,
            self,
            cx,
        );
        let enrich_card = self.enrich.render_card_if_installed(
            enrichers.is_some(),
            "cap-enrich-refresh",
            program,
            cx.listener(|this, _, _, cx| {
                this.enrich.invalidate();
                cx.notify();
            }),
        );
        let section = |label: &'static str| div().pt(px(12.)).border_t_1().border_color(theme::c(BORDER)).flex().flex_col().gap(px(8.)).child(theme::section_label(label));
        let processors = processors.map(|cards| section("画像処理").child(cards));
        let sinks = sinks.map(|cards| {
            section("送信先")
                .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("有効にすると下部に送信ボタンが表示されます。一時ファイル経由で送るため、ローカルの保存先と二重に保存されません。"))
                .child(cards)
        });
        let enrichers = enrichers.map(|cards| section("番組情報").children(enrich_card).child(cards));

        div()
            .id("capture-settings-drawer")
            .w(px(420.))
            .flex_none()
            .h_full()
            .bg(theme::c(SURFACE))
            .border_l_1()
            .border_color(theme::c(BORDER))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(16.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT)).child("キャプチャ設定"))
                    .child(theme::icon_button("capture-settings-close", Icon::Close, 26.).on_click(cx.listener(|this, _, window, cx| {
                        this.settings_open = false;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .id("capture-settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(prefs_ui::capture_section(&self.capture_fields, cx))
                    .children(processors)
                    .children(sinks)
                    .children(enrichers)
                    .child(
                        div().pt(px(8.)).border_t_1().border_color(theme::c(BORDER)).child(
                            theme::button("capture-open-full-settings", "ファイル名・プラグイン管理を開く", Some(Icon::Settings), false)
                                .w_full()
                                .on_click(move |_, _, cx: &mut App| {
                                    SettingsWindow::open_category(marin.clone(), Category::FileName, cx);
                                }),
                        ),
                    ),
            )
    }
}

impl Render for CaptureWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_retired_images(window);
        self.poll_scrub_preview(window);
        self.poll_loading(window, cx);
        let loading = self.loading.is_some();
        if loading || self.scrub_worker.is_busy() {
            window.request_animation_frame();
        }
        let buffer_timeline = self.current_buffer_timeline();
        let program_info = self.current_program_info();
        self.enrich.poll(
            plugins::host(cx).as_ref(),
            &prefs::get(cx).pipeline.enrichers,
            &program_info,
            plugins::settings_generation(),
        );
        if self.enrich.is_loading() {
            window.request_animation_frame();
        }
        let enrich_pill = self.enrich.render_pill();

        let Some(picker) = &mut self.picker else {
            return div().size_full().bg(theme::c(0x090A0EFF)).into_any_element();
        };

        picker.sync(window);
        if picker.is_saving() {
            window.request_animation_frame();
        }

        let preview = self
            .scrub_preview
            .as_ref()
            .or_else(|| picker.preview.as_ref().map(|(_, p)| p))
            .map(|p| (p.image.clone(), p.aspect));
        let selected = picker.selected;
        let settings = prefs::get(cx);
        let caption_mode = settings.capture_caption_mode;
        let has_captions = picker.session.has_any_captions();
        // The keyframe shown while scrubbing the buffer is another frame than the selected one.
        let shown_caption =
            if self.scrub_preview.is_none() { picker.session.caption_at(selected).filter(|s| !s.runs.is_empty()) } else { None };
        let selected_has_caption = shown_caption.is_some();
        let caption_layer = match (shown_caption, &preview, self.preview_bounds.get()) {
            (Some(screen), Some((_, aspect)), Some(bounds)) if caption_mode != CaptureCaptionMode::None => {
                let target = fit(Bounds { origin: point(px(0.), px(0.)), size: bounds.size }, *aspect);
                let font = prefs::effective_caption_font(settings);
                captions::render_caption_with_font(screen, target, &mut self.caption_cache, font, window)
            }
            _ => None,
        };
        let origin_index = picker.session.selected;
        let total = picker.session.frames.len();
        let pts = picker.session.frames[selected].pts.ticks();
        let origin_pts = picker.session.frames[origin_index].pts;
        let rel_ticks = picker.session.frames[selected].pts.since(origin_pts);
        let first_ticks = picker.session.frames[0].pts.since(origin_pts);
        let last_ticks = picker.session.frames[total - 1].pts.since(origin_pts);

        let playhead_frac = index_to_fraction(selected, total);
        let origin_frac = index_to_fraction(origin_index, total);
        let busy = picker.saving.is_some();
        let note = picker.note.clone();
        let format: Format = settings.format.into();
        let save_label = if settings.copy_on_save { "保存してコピー" } else { "保存" };
        let subtitle: Option<String> = match (&self.config.meta.service, &self.config.meta.program) {
            (Some(s), Some(p)) => Some(format!("{s}  ·  {p}")),
            (Some(s), None) => Some(s.clone()),
            (None, Some(p)) => Some(p.clone()),
            (None, None) => None,
        };

        let thumb_count = picker.thumbs.len();
        let filmstrip_tiles = picker.thumbs.iter().enumerate().map(|(slot, (_, picture))| {
            let image = picture.image.clone();
            div()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .when(slot + 1 < thumb_count, |d| d.border_r_1().border_color(theme::c(0x00000044)))
                .child(fill_image_canvas(image))
        });

        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(theme::icon(Icon::Camera, 16., ACCENT))
            .child(div().flex_none().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT)).child("キャプチャ"))
            .when_some(subtitle, |d, sub| d.child(div().flex_1().min_w_0().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).truncate().child(sub)));
        // Windows has its own close caption button at the end of the bar.
        let trailing = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .when(loading, |d| {
                d.child(
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded_full()
                        .bg(theme::c(ACCENT_SOFT))
                        .text_size(px(CAPTION))
                        .text_color(theme::c(ACCENT))
                        .child("読み込み中..."),
                )
            })
            .children(enrich_pill)
            .children(note.map(|n| {
                let color = if n.contains("失敗") { WARN } else { ACCENT };
                div().text_size(px(SMALL)).text_color(theme::c(color)).child(SharedString::from(n))
            }))
            .child(
                theme::icon_button("picker-settings", Icon::Settings, 28.)
                    .when(self.settings_open, |b| b.bg(theme::c(FILL_ACTIVE)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.settings_open = !this.settings_open;
                        if !this.settings_open {
                            window.focus(&this.focus, cx);
                        }
                        cx.notify();
                    })),
            )
            .when(!cfg!(windows), |d| {
                d.child(theme::icon_button("picker-close", Icon::Close, 28.).on_click(cx.listener(|this, _, window, _| {
                    this.close(window);
                })))
            });
        let top_bar = theme::title_bar("capture-top-bar", window, None, title, Some(trailing.into_any_element()))
            .h(px(44.))
            .bg(theme::c(0x0B0C10E6))
            .border_b_1()
            .border_color(theme::c(BORDER));

        let show_origin_label = origin_frac > 0.12 && origin_frac < 0.88;
        let time_ruler = div()
            .relative()
            .w_full()
            .h(px(18.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_size(px(CAPTION))
            .text_color(theme::c(TEXT_3))
            .child(div().child(format_ruler_time(first_ticks)))
            .when(show_origin_label, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(gpui::relative(origin_frac))
                        .ml(px(-16.))
                        .w(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme::c(TEXT_2))
                        .child("0.0s"),
                )
            })
            .child(div().child(format_ruler_time(last_ticks)));

        let timeline_bounds = self.timeline_bounds.clone();
        let filmstrip_track = div()
            .id("timeline-track")
            .relative()
            .w_full()
            .h(px(64.))
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.dragging_timeline = true;
                this.scrub_from_x(ev.position.x, cx);
            }))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                this.handle_scroll(ev, cx);
            }))
            // Filmstrip thumbnail strip
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(R_SM))
                    .overflow_hidden()
                    .bg(theme::c(0x12131AFF))
                    .border_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_row()
                    .children(filmstrip_tiles),
            )
            // Subtle marker at original captured frame (session.selected)
            .child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .bottom(px(-2.))
                    .left(gpui::relative(origin_frac))
                    .ml(px(-0.75))
                    .w(px(1.5))
                    .bg(theme::c(0xFFFFFF66)),
            )
            // Draggable playhead: vertical accent line + top handle
            .child(
                div()
                    .absolute()
                    .top(px(-5.))
                    .bottom(px(-4.))
                    .left(gpui::relative(playhead_frac))
                    .ml(px(-1.))
                    .w(px(2.))
                    .bg(theme::c(ACCENT))
                    .shadow(vec![theme::shadow(0x00000099, 0., 4.)])
                    .child(
                        div()
                            .absolute()
                            .top(px(-2.))
                            .left(px(-5.))
                            .w(px(12.))
                            .h(px(10.))
                            .rounded(px(3.))
                            .bg(theme::c(ACCENT))
                            .shadow(vec![theme::shadow(0x00000080, 1., 4.)]),
                    ),
            )
            // Capture bounds for pointer scrubbing
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), _, _| {
                        timeline_bounds.set(Some(bounds));
                    },
                )
                .absolute()
                .inset_0(),
            );

        let host = plugins::host(cx);
        let os = cx.platform_info().os;
        let sink_buttons: Vec<_> = settings
            .pipeline
            .sinks
            .iter()
            .enumerate()
            .filter_map(|(i, step)| {
                let label = host
                    .as_ref()
                    .and_then(|h| h.manifest(&step.plugin))
                    .and_then(|m| m.extension(&step.extension))
                    .map(|e| e.label.clone())?;
                let shortcut = crate::keymap::effective_plugin_keys(settings, step)
                    .first()
                    .map(|k| crate::keymap::format_key(k, os));
                let step_clone = step.clone();
                let label_clone = label.clone();
                Some(
                    theme::button(("picker-sink", i), label, Some(Icon::Sink), false)
                        .when_some(shortcut, |d, key| {
                            d.child(
                                div()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(theme::c(0xFFFFFF18))
                                    .text_size(px(CAPTION))
                                    .text_color(theme::c(TEXT_2))
                                    .child(SharedString::from(key)),
                            )
                        })
                        .when(busy, |d| d.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send_to_sink(step_clone.clone(), label_clone.clone(), cx);
                        })),
                )
            })
            .collect();

        let rel_label = format_rel_time(rel_ticks);
        let rel_color = if rel_ticks == 0 { TEXT_2 } else { ACCENT };
        let bottom_bar = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT))
                            .child(format!("{} / {}", selected + 1, total)),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::c(rel_color))
                            .child(rel_label),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_2))
                            .child(format!("PTS {pts}")),
                    )
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_2))
                            .child(format.extension().to_uppercase()),
                    )
                    .when(selected_has_caption, |d| {
                        d.child(
                            div()
                                .px(px(8.))
                                .py(px(3.))
                                .rounded_full()
                                .bg(theme::c(ACCENT_SOFT))
                                .text_size(px(CAPTION))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::c(ACCENT))
                                .child("字幕あり"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .when(has_captions || caption_mode != CaptureCaptionMode::None, |d| d.child(caption_mode_toggle(caption_mode)))
                    .child(
                        theme::button("picker-copy", "コピーのみ", Some(Icon::Copy), false)
                            .when(busy, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.copy_only(cx))),
                    )
                    .children(sink_buttons)
                    .child(
                        theme::button("picker-save", save_label, Some(Icon::Save), true)
                            .when(busy, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            );

        let timeshift_bar = buffer_timeline.map(|t| self.render_timeshift_bar(t, cx));
        let settings_drawer = self.settings_open.then(|| self.render_settings_drawer(&program_info, cx));

        let controls = div()
            .flex_none()
            .px(px(16.))
            .pt(px(8.))
            .pb(px(12.))
            .bg(theme::c(0x0B0C10F2))
            .border_t_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(timeshift_bar)
            .child(div().flex().flex_col().gap(px(4.)).child(time_ruler).child(filmstrip_track))
            .child(bottom_bar);

        theme::apply_ui_font(div(), prefs::get(cx))
            .id("capture-root")
            .size_full()
            .bg(theme::c(0x090A0EFF))
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context("Capture")
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.dragging_timeline {
                    this.scrub_from_x(ev.position.x, cx);
                }
                if this.dragging_buffer {
                    this.update_buffer_scrub_from_x(ev.position.x);
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                this.dragging_timeline = false;
                if this.dragging_buffer {
                    this.dragging_buffer = false;
                    this.commit_buffer_scrub(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &PrevFrame, _, cx| this.step(Move::Frame(-1), cx)))
            .on_action(cx.listener(|this, _: &NextFrame, _, cx| this.step(Move::Frame(1), cx)))
            .on_action(cx.listener(|this, _: &BackSecond, _, cx| this.step(Move::Second(-1), cx)))
            .on_action(cx.listener(|this, _: &ForwardSecond, _, cx| this.step(Move::Second(1), cx)))
            .on_action(cx.listener(|this, _: &SaveFrame, _, cx| this.save(cx)))
            .on_action(cx.listener(|this, _: &CopyFrame, _, cx| this.copy_only(cx)))
            .on_action(cx.listener(|this, ev: &SendToSink, _, cx| this.handle_send_to_sink(&ev.step, cx)))
            .on_action(cx.listener(|this, ev: &TogglePluginStep, _, cx| this.handle_toggle_plugin_step(&ev.step, cx)))
            .on_action(cx.listener(|this, _: &CloseCapture, window, _| this.close(window)))
            .child(top_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .id("capture-preview")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .p(px(10.))
                            .rounded(px(R_MD))
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus, cx);
                            }))
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                this.handle_scroll(ev, cx);
                            }))
                            .child(
                                div()
                                    .relative()
                                    .size_full()
                                    .child(image_canvas(preview, self.preview_bounds.clone()))
                                    .children(caption_layer),
                            ),
                    )
                    .children(settings_drawer),
            )
            .child(controls)
            .into_any_element()
    }
}

/// Maps a normalised timeline position (`0.0..=1.0`) to a frame index in `0..len`.
pub fn fraction_to_index(frac: f32, len: usize) -> usize {
    if len <= 1 || frac.is_nan() {
        return 0;
    }
    let clamped = frac.clamp(0.0, 1.0);
    (clamped * (len - 1) as f32).round() as usize
}

/// Maps a frame index in `0..len` to a normalised timeline position (`0.0..=1.0`).
pub fn index_to_fraction(index: usize, len: usize) -> f32 {
    if len <= 1 {
        return 0.0;
    }
    index.min(len - 1) as f32 / (len - 1) as f32
}

/// Converts a pointer X coordinate inside a track `[origin_x, origin_x + width]` to `0.0..=1.0`.
pub fn x_to_fraction(x: f32, origin_x: f32, width: f32) -> f32 {
    if width <= 0.0 || !width.is_finite() {
        return 0.0;
    }
    ((x - origin_x) / width).clamp(0.0, 1.0)
}

/// Evenly spaced sample frame indices spanning `0..len` for the filmstrip.
pub fn sample_indices(len: usize, count: usize) -> Vec<usize> {
    if len == 0 || count == 0 {
        return Vec::new();
    }
    if len == 1 || count == 1 {
        return vec![0];
    }
    if len <= count {
        return (0..len).collect();
    }
    (0..count)
        .map(|i| ((i * (len - 1)) as f64 / (count - 1) as f64).round() as usize)
        .collect()
}

/// Formats a PTS delta (in 90 kHz ticks) relative to the original capture frame (e.g. `+0.03s`,
/// `-0.12s`, `0.00s`).
pub fn format_rel_time(delta_ticks: i64) -> String {
    let secs = delta_ticks as f64 / SECOND_TICKS as f64;
    if secs.abs() < 0.005 {
        "0.00s".to_owned()
    } else if secs > 0.0 {
        format!("+{secs:.2}s")
    } else {
        format!("{secs:.2}s")
    }
}

/// Formats a PTS delta for the time ruler (e.g. `-1.0s`, `0.0s`, `+1.0s`).
pub fn format_ruler_time(delta_ticks: i64) -> String {
    let secs = delta_ticks as f64 / SECOND_TICKS as f64;
    if secs.abs() < 0.05 {
        "0.0s".to_owned()
    } else if secs > 0.0 {
        format!("+{secs:.1}s")
    } else {
        format!("{secs:.1}s")
    }
}

/// How a save or send burns the caption in `mode`, in the caption font the player uses.
pub fn build_burn_options(mode: CaptureCaptionMode, settings: &Settings) -> CaptionBurnOptions {
    CaptionBurnOptions {
        mode: mode.into(),
        font_family: prefs::effective_caption_font(settings).map(str::to_owned),
        suffix: marin_capture::DEFAULT_CAPTION_SUFFIX.to_owned(),
    }
}

/// Whether `mode` writes a captioned image for `caption`: only a caption with text is burned.
fn burns_caption(mode: CaptionBurnMode, caption: Option<&marin_capture::Screen>) -> bool {
    mode != CaptionBurnMode::None && caption.is_some_and(|s| !s.runs.is_empty())
}

/// The status line after a save of `names` (the clean file first, then the captioned one).
/// What hooks are told about a saved capture.
fn saved_capture_meta(s: &marin_capture::Saved, pts90k: u64) -> CaptureMeta {
    let m = &s.meta;
    CaptureMeta {
        work: m.work.clone(),
        episode: m.episode.clone(),
        subtitle: m.subtitle.clone(),
        tags: m.tags.clone(),
        extra: m.extra.clone(),
        program: m.program.clone(),
        service: m.service.clone(),
        source: m.source.clone(),
        pts90k,
        broadcast_time: m.broadcast_time.map(|t| crate::jst::rfc3339(t.as_millisecond())),
        captured_at: crate::jst::rfc3339(crate::jst::now_ms()),
        width: s.image.width,
        height: s.image.height,
    }
}

fn save_note(names: &[String], copied: bool, captioned: bool, plugin_failures: usize) -> String {
    let prefix = if copied { "保存＆コピー完了" } else { "保存完了" };
    let files = names.join(" + ");
    let tag = if captioned && names.len() == 1 { " (字幕付き)" } else { "" };
    let warn = if plugin_failures == 0 { String::new() } else { format!(" (プラグイン失敗 {plugin_failures}件)") };
    format!("{prefix}: {files}{tag}{warn}")
}

/// The status line after `count` images went to the sink `label` without failures.
fn sink_note(label: &str, count: usize, captioned: bool) -> String {
    match (count, captioned) {
        (2.., _) => format!("{label} 完了 (字幕あり＋なし {count}枚)"),
        (_, true) => format!("{label} 完了 (字幕あり)"),
        _ => format!("{label} 完了"),
    }
}

/// The status line after a copy.
fn copy_note(captioned: bool) -> String {
    if captioned { "クリップボードにコピーしました (字幕あり)" } else { "クリップボードにコピーしました" }.to_owned()
}

fn decode_full_res(preview: VideoFrame, buffer: Option<&RingBuffer>, read_before: u64) -> VideoFrame {
    let Some(buffer) = buffer else {
        return preview;
    };
    match marin_capture::decode_frame(buffer, Target { pts: preview.pts, read_before }) {
        Ok(frame) => frame,
        Err(e) => {
            eprintln!("marin: capture: full-res re-decode failed ({e}); falling back to preview frame");
            preview
        }
    }
}

fn resolve_pipeline(host: Option<&Host>, cfg: &PipelineConfig) -> Pipeline {
    let Some(host) = host else { return Pipeline::default() };
    if cfg.processors.is_empty() && cfg.enrichers.is_empty() && cfg.sinks.is_empty() {
        return Pipeline::default();
    }
    let (pipeline, errors) = host.pipeline(cfg);
    for e in errors {
        eprintln!("marin: plugin pipeline resolve failed: {e}");
    }
    pipeline
}

/// The compact segmented control for `capture_caption_mode`.
fn caption_mode_toggle(current: CaptureCaptionMode) -> gpui::Div {
    div().flex_none().flex().flex_row().p(px(2.)).gap(px(2.)).rounded(px(R_SM)).bg(theme::c(FILL)).children(CAPTION_MODE_TOGGLE.iter().map(|&(mode, label)| {
        let selected = mode == current;
        div()
            .id(("picker-caption-mode", mode as usize))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(R_SM - 2.))
            .text_size(px(CAPTION))
            .cursor_pointer()
            .when(selected, |d| d.bg(theme::c(FILL_ACTIVE)).text_color(theme::c(TEXT)).font_weight(FontWeight::MEDIUM))
            .when(!selected, |d| d.text_color(theme::c(TEXT_2)).hover(|d| d.text_color(theme::c(TEXT))))
            .on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.capture_caption_mode = mode))
            .child(label)
    }))
}

/// Paints the picture fitted into the canvas, and records the canvas bounds in `painted` so the
/// caption layer can follow the picture; a change redraws once more to place it.
fn image_canvas(image: Option<(Arc<gpui::RenderImage>, f32)>, painted: Rc<Cell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            if painted.replace(Some(bounds)) != Some(bounds) {
                window.on_next_frame(|window, _| window.refresh());
            }
            if let Some((image, aspect)) = image {
                let target = fit(bounds, aspect);
                let _ = window.paint_image(target, target, Corners::default(), image, 0, false);
            }
        },
    )
    .size_full()
}

fn fill_image_canvas(image: Arc<gpui::RenderImage>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
        },
    )
    .size_full()
}

/// Subsamples each plane down to ~`THUMB_TARGET_WIDTH` px wide with even YUV420p dimensions.
/// Aliasing is fine at strip size.
fn thumbnail(frame: &VideoFrame) -> VideoFrame {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let step = (w / THUMB_TARGET_WIDTH).max(1);
    let (tw, th) = ((w / step) & !1, (h / step) & !1);
    if tw == 0 || th == 0 {
        return frame.clone();
    }
    let sample = |plane: &Plane, out_w: usize, out_h: usize| {
        let data = (0..out_h).flat_map(|y| (0..out_w).map(move |x| (x, y))).map(|(x, y)| plane.data[y * step * plane.stride + x * step]).collect();
        Plane { data, stride: out_w }
    };
    let [y, u, v] = &frame.planes;
    VideoFrame {
        pts: frame.pts,
        width: tw as u32,
        height: th as u32,
        sar: frame.sar,
        color: frame.color,
        planes: [sample(y, tw, th), sample(u, tw / 2, th / 2), sample(v, tw / 2, th / 2)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_index_round_trip() {
        let len = 132;
        for i in [0, 1, 33, 65, 66, 130, 131] {
            let f = index_to_fraction(i, len);
            assert_eq!(fraction_to_index(f, len), i);
        }
    }

    #[test]
    fn fraction_index_clamping_and_edges() {
        assert_eq!(fraction_to_index(-0.5, 100), 0);
        assert_eq!(fraction_to_index(0.0, 100), 0);
        assert_eq!(fraction_to_index(1.0, 100), 99);
        assert_eq!(fraction_to_index(1.5, 100), 99);
        assert_eq!(fraction_to_index(f32::NAN, 100), 0);

        assert_eq!(index_to_fraction(0, 100), 0.0);
        assert_eq!(index_to_fraction(99, 100), 1.0);
        assert_eq!(index_to_fraction(500, 100), 1.0);
    }

    #[test]
    fn single_and_empty_frame_edge_cases() {
        assert_eq!(fraction_to_index(0.0, 1), 0);
        assert_eq!(fraction_to_index(0.5, 1), 0);
        assert_eq!(fraction_to_index(1.0, 1), 0);
        assert_eq!(index_to_fraction(0, 1), 0.0);

        assert_eq!(fraction_to_index(0.5, 0), 0);
        assert_eq!(index_to_fraction(0, 0), 0.0);

        assert_eq!(sample_indices(0, 10), Vec::<usize>::new());
        assert_eq!(sample_indices(1, 10), vec![0]);
        assert_eq!(sample_indices(5, 10), vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn sample_indices_spans_session() {
        let s = sample_indices(120, 10);
        assert_eq!(s.len(), 10);
        assert_eq!(*s.first().unwrap(), 0);
        assert_eq!(*s.last().unwrap(), 119);
        assert!(s.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn x_to_fraction_clamps() {
        assert_eq!(x_to_fraction(50.0, 100.0, 200.0), 0.0);
        assert_eq!(x_to_fraction(100.0, 100.0, 200.0), 0.0);
        assert_eq!(x_to_fraction(200.0, 100.0, 200.0), 0.5);
        assert_eq!(x_to_fraction(300.0, 100.0, 200.0), 1.0);
        assert_eq!(x_to_fraction(450.0, 100.0, 200.0), 1.0);
        assert_eq!(x_to_fraction(150.0, 100.0, 0.0), 0.0);
        assert_eq!(x_to_fraction(150.0, 100.0, -10.0), 0.0);
    }

    #[test]
    fn relative_time_formatting() {
        assert_eq!(format_rel_time(0), "0.00s");
        assert_eq!(format_rel_time(-100), "0.00s");
        assert_eq!(format_rel_time(100), "0.00s");
        assert_eq!(format_rel_time(3003), "+0.03s");
        assert_eq!(format_rel_time(-10800), "-0.12s");
        assert_eq!(format_rel_time(SECOND_TICKS), "+1.00s");
        assert_eq!(format_rel_time(-SECOND_TICKS), "-1.00s");

        assert_eq!(format_ruler_time(0), "0.0s");
        assert_eq!(format_ruler_time(-1000), "0.0s");
        assert_eq!(format_ruler_time(SECOND_TICKS), "+1.0s");
        assert_eq!(format_ruler_time(-SECOND_TICKS), "-1.0s");
        assert_eq!(format_ruler_time(-45_000), "-0.5s");
    }

    #[test]
    fn capture_caption_modes_map_to_burn_modes() {
        assert_eq!(CaptionBurnMode::from(CaptureCaptionMode::None), CaptionBurnMode::None);
        assert_eq!(CaptionBurnMode::from(CaptureCaptionMode::Burned), CaptionBurnMode::Burned);
        assert_eq!(CaptionBurnMode::from(CaptureCaptionMode::Both), CaptionBurnMode::Both);
    }

    #[test]
    fn burn_options_carry_the_mode_caption_font_and_default_suffix() {
        let settings = Settings { caption_font: Some("Picked".into()), ..Settings::default() };
        let burn = build_burn_options(CaptureCaptionMode::Both, &settings);
        assert_eq!(burn.mode, CaptionBurnMode::Both);
        assert_eq!(burn.font_family.as_deref(), Some("Picked"));
        assert_eq!(burn.suffix, marin_capture::DEFAULT_CAPTION_SUFFIX);

        let defaults = build_burn_options(CaptureCaptionMode::None, &Settings::default());
        assert_eq!(defaults.font_family.as_deref(), prefs::effective_caption_font(&Settings::default()));
    }

    #[test]
    fn only_a_caption_with_text_is_burned() {
        let empty = marin_capture::Screen::default();
        assert!(!burns_caption(CaptionBurnMode::Burned, None));
        assert!(!burns_caption(CaptionBurnMode::Both, Some(&empty)));

        let white = marin_media::Rgba { r: 255, g: 255, b: 255, a: 255 };
        let run = marin_media::Run {
            x: 0,
            y: 0,
            cell: Default::default(),
            glyph: Default::default(),
            fg: white,
            bg: marin_media::Rgba { a: 0, ..white },
            glyphs: vec![marin_media::Glyph::Char('字')],
        };
        let shown = marin_capture::Screen { plane: Default::default(), runs: vec![run] };
        assert!(!burns_caption(CaptionBurnMode::None, Some(&shown)));
        assert!(burns_caption(CaptionBurnMode::Burned, Some(&shown)));
        assert!(burns_caption(CaptionBurnMode::Both, Some(&shown)));
    }

    #[test]
    fn save_notes_name_every_file_written() {
        let one = ["a.png".to_owned()];
        let both = ["a.png".to_owned(), "a_sub.png".to_owned()];
        assert_eq!(save_note(&one, false, false, 0), "保存完了: a.png");
        assert_eq!(save_note(&one, true, false, 0), "保存＆コピー完了: a.png");
        assert_eq!(save_note(&one, false, true, 0), "保存完了: a.png (字幕付き)");
        assert_eq!(save_note(&both, true, true, 0), "保存＆コピー完了: a.png + a_sub.png");
        assert_eq!(save_note(&both, false, true, 2), "保存完了: a.png + a_sub.png (プラグイン失敗 2件)");
    }

    #[test]
    fn sink_notes_say_what_was_sent() {
        assert_eq!(sink_note("Eagle", 1, false), "Eagle 完了");
        assert_eq!(sink_note("Eagle", 1, true), "Eagle 完了 (字幕あり)");
        assert_eq!(sink_note("Eagle", 2, true), "Eagle 完了 (字幕あり＋なし 2枚)");
    }

    #[test]
    fn copy_notes_mark_a_captioned_copy() {
        assert_eq!(copy_note(false), "クリップボードにコピーしました");
        assert_eq!(copy_note(true), "クリップボードにコピーしました (字幕あり)");
    }
}
