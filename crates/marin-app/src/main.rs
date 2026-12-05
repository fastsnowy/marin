#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! marin: plays an MPEG-TS file or a Mirakurun service in a frameless GPUI window.
//!
//! Usage: `marin [--out DIR] [FILE.ts]` or
//! `marin [--out DIR] --mirakurun http://host:40772 [--service NAME_OR_ID]`. With neither, it plays
//! the saved Mirakurun, or opens the setup window when there is none or it does not answer.
//!
//! Mouse-first controls appear on hover; keyboard shortcuts remain available: Space pauses,
//! Up/Down switch channels, C opens the capture picker, R starts or stops recording, G opens the
//! programme guide, Esc closes panels or the picker.

mod captions;
mod chrome;
mod cursor;
mod enrich;
mod feed;
mod grid;
mod guide_window;
mod icons;
mod jst;
mod keymap;
mod library;
mod logos;
mod meter;
mod model;
mod picker;
mod plugin_install;
mod plugin_ui;
mod plugins;
mod prefs;
mod prefs_ui;
mod record;
mod search;
mod settings;
mod setup;
mod state;
mod theme;
mod timeshift;
mod topmost;
mod tracks;
mod tune;
mod ui_plugins;
mod video;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Corners, ExternalPaths, FocusHandle, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Render, Subscription,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, canvas, div, point, prelude::*, px, size,
};
use marin_buffer::RingBuffer;
use marin_capture::{Meta, Session, Target};
use marin_guide::{Band, Filter, Guide};
use marin_media::{Selection, Startup};
use marin_source::{BaseUrl, Client, Service};

use captions::CaptionCache;
use enrich::EnrichTracker;
use feed::Feed;
use grid::{GuideView, Scroll};
use jst::now_ms;
use logos::Logos;
use meter::Meter;
use model::{Chrome, HoverZones, Playback};
use picker::{CaptureConfig, CaptureWindow};
use plugin_ui::PluginForms;
use plugins::Plugins;
use prefs::Prefs;
use record::Recording;
use settings::SettingsWindow;
use setup::SetupWindow;
use state::Settings;
use timeshift::{Goal, Timeline};
use tune::{Playhead, Source, Tuned};
use ui_plugins::UiPlugins;
use video::{Picture, fit};

actions!(marin, [TogglePause, PrevChannel, NextChannel, Capture, ToggleRecording, ToggleAlwaysOnTop, ClosePanel, PrevFrame, NextFrame, BackSecond, ForwardSecond, SaveFrame, CopyFrame, CloseCapture]);
actions!(guide, [OpenGuide, CloseGuide, GuideUp, GuideDown, GuidePageUp, GuidePageDown, GuideLeft, GuideRight, GuideNow, NextBand, ToggleAnime, OpenSearch, SearchNext, CloseSearch]);

/// Dispatched by a user-assigned shortcut in the capture window to send the selected frame to a
/// specific sink plugin (e.g. Send to Eagle) without writing a duplicate local file.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = marin, no_json)]
pub struct SendToSink {
    pub step: marin_plugin_host::StepRef,
}

/// Dispatched by a user-assigned shortcut to toggle a plugin extension (processor, enricher,
/// overlay, or panel) on or off in the active pipeline.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = marin, no_json)]
pub struct TogglePluginStep {
    pub step: marin_plugin_host::StepRef,
}

/// How long a notice stays over the video.
const NOTICE_FOR: Duration = Duration::from_secs(6);

/// What the window plays from. Only a Mirakurun has channels to switch between.
pub enum Origin {
    File(PathBuf),
    Mirakurun(Box<Live>),
}

/// A Mirakurun: the service playing and the guide, which fills in on a background thread.
pub struct Live {
    pub client: Client,
    /// Starts with services only; programmes arrive from `feed`.
    pub guide: Guide,
    pub guide_state: GuideState,
    feed: mpsc::Receiver<Feed>,
    /// The service tuned. Kept by value, so a reloaded guide cannot leave it dangling.
    pub service: Service,
}

pub enum GuideState {
    Loading,
    Ready,
    Failed(String),
}

impl Live {
    /// Takes in what the feed thread sent since the last frame.
    fn poll_feed(&mut self) {
        let mut events = Vec::new();
        for feed in self.feed.try_iter() {
            match feed {
                Feed::Loaded(guide) => {
                    self.guide = guide;
                    self.guide_state = GuideState::Ready;
                    events.clear();
                }
                Feed::Event(event) => events.push(event),
                Feed::Failed(e) => self.guide_state = GuideState::Failed(e),
            }
        }
        if self.guide.apply(&events) {
            println!("guide: applied {} events", events.len());
        }
    }

    fn on_air_program(&self, service: &Service) -> Option<&marin_source::Program> {
        self.guide.now_next(service.id, now_ms()).now
    }
}

impl Origin {
    /// Service, program, and EPG broadcast start time (used as fallback when a stream has no TOT)
    /// for capture metadata. A file has none of these; its name stands in for the program.
    fn capture_meta(&self) -> Meta {
        let (service, program, broadcast_time) = match self {
            Origin::File(path) => (None, path.file_stem().map(|s| s.to_string_lossy().into_owned()), None),
            Origin::Mirakurun(live) => {
                let on = live.on_air_program(&live.service);
                let prog = on.and_then(|p| p.name.clone());
                let time = on.and_then(|p| marin_capture::Timestamp::from_millisecond(p.start_at).ok());
                (Some(live.service.name.clone()), prog, time)
            }
        };
        Meta {
            service,
            program,
            broadcast_time,
            source: self.source().describe(),
            ..Meta::default()
        }
    }

    fn source(&self) -> Source {
        match self {
            Origin::File(path) => Source::File(path.clone()),
            Origin::Mirakurun(live) => Source::Mirakurun { client: live.client.clone(), service: live.service.clone() },
        }
    }

    /// Title shown by the OS window switcher / taskbar for the main player window.
    fn window_title(&self) -> String {
        match self {
            Origin::File(path) => match path.file_name().map(|n| n.to_string_lossy()) {
                Some(name) if !name.is_empty() => format!("{name} - marin"),
                _ => "marin".into(),
            },
            Origin::Mirakurun(live) => match live.on_air_program(&live.service).and_then(|p| p.name.as_deref()).filter(|s| !s.is_empty()) {
                Some(prog) => format!("{prog} · {} - marin", live.service.name),
                None if !live.service.name.is_empty() => format!("{} - marin", live.service.name),
                None => "marin".into(),
            },
        }
    }
}

/// What the video area is doing.
pub enum Mode {
    Watching,
    /// The programme guide fills the window; playback goes on behind it.
    Guide(GuideView),
}

/// A capture session currently decoding on a background thread.
struct PendingCapture {
    meta: Meta,
    buffer: RingBuffer,
    rx: mpsc::Receiver<Result<Session, marin_capture::Error>>,
}

pub struct Marin {
    pub origin: Origin,
    pub ui_plugins: UiPlugins,
    pub enrich: EnrichTracker,
    pub plugin_panel_open: bool,
    pub overlay_menu_open: bool,
    pub overlay_forms: PluginForms,
    pub logos: Logos,
    pub mode: Mode,
    pub tuned: Option<Tuned>,
    /// A Mirakurun reconnect in progress on a background thread.
    reconnecting: Option<mpsc::Receiver<Result<(Live, Logos), String>>>,
    /// A tune in progress on a background thread.
    tuning: Option<mpsc::Receiver<Result<Tuned, String>>>,
    /// A timeshift seek opening a new playhead on the existing buffer.
    seeking: Option<mpsc::Receiver<Result<Playhead, String>>>,
    /// A capture session decoding on a background thread; playback continues uninterrupted.
    opening_capture: Option<PendingCapture>,
    /// Copies the tuned buffer to a file. It outlives a tune and ends when the buffer closes.
    pub recording: Option<Recording>,
    pub status: Option<String>,
    /// A short message shown over the video for `NOTICE_FOR`, such as a saved recording.
    notice: Option<(String, Instant)>,
    current: Option<Picture>,
    pub focus: FocusHandle,
    meter: Meter,
    launched: Instant,
    first_shown: bool,
    pub guide_filter: Filter,
    pub chrome: Chrome,
    pub hover: HoverZones,
    pub unhovered_since: Option<Instant>,
    pub channels_open: bool,
    pub tracks_open: bool,
    pub selection: Selection,
    caption_cache: CaptionCache,
    pub channel_band: Band,
    pub dragging_seek: bool,
    pub scrub_fraction: Option<f32>,
    pub seek_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub dragging_volume: bool,
    pub volume_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The saved Mirakurun as last seen, so only a change to it reconnects.
    seen_mirakurun: Option<String>,
    /// Last window title sent to the OS, to avoid redundant native calls every frame.
    window_title: String,
    /// Tracks fullscreen transitions so macOS re-applies `always_on_top` after exiting fullscreen.
    was_fullscreen: bool,
    _observers: [Subscription; 2],
}

impl Marin {
    pub fn retry_tune(&mut self, window: &mut Window, cx: &App) {
        if self.tuning.is_some() || self.reconnecting.is_some() {
            return;
        }
        self.tune(window, cx);
    }

    pub fn is_busy_tuning(&self) -> bool {
        self.tuning.is_some() || self.reconnecting.is_some()
    }

    fn tune(&mut self, window: &mut Window, cx: &App) {
        let requested = Instant::now();
        self.opening_capture = None;
        self.tuned = None;
        self.seeking = None;
        self.tracks_open = false;
        self.selection = Selection::default();
        self.caption_cache.clear(window);
        if let Some(old) = self.current.take() {
            let _ = window.drop_image(old.image);
        }
        if let Origin::Mirakurun(live) = &self.origin {
            state::save_last_service(live.client.base(), live.service.id);
        }
        let source = self.origin.source();
        let settings = prefs::get(cx);
        let buffer_bytes = u64::from(settings.clamped_timeshift_buffer_mb()) * (1 << 20);
        let buffer_dir = settings.resolved_buffer_dir();
        let selection = self.selection;
        println!("tune: start {} at {} ms after launch, {} ms after the request", source.describe(), self.launched.elapsed().as_millis(), requested.elapsed().as_millis());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Tuned::start(source, buffer_bytes, buffer_dir, selection));
        });
        self.tuning = Some(rx);
        self.status = Some("選局中...".into());
    }

    fn start_reconnect_mirakurun(&mut self, url: String, window: &mut Window) {
        self.opening_capture = None;
        self.tuned = None;
        self.tuning = None;
        self.seeking = None;
        self.tracks_open = false;
        self.caption_cache.clear(window);
        if let Some(old) = self.current.take() {
            let _ = window.drop_image(old.image);
        }
        let launched = self.launched;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("marin-reconnect".into())
            .spawn(move || {
                let _ = tx.send(connect_mirakurun(&url, None, launched));
            })
            .expect("spawn reconnect thread");
        self.reconnecting = Some(rx);
        self.status = Some("接続中...".into());
    }

    fn poll_reconnecting(&mut self, window: &mut Window, cx: &App) {
        let Some(rx) = &self.reconnecting else { return };
        match rx.try_recv() {
            Ok(Ok((live, logos))) => {
                self.reconnecting = None;
                self.channel_band = Band::of(&live.service);
                self.origin = Origin::Mirakurun(Box::new(live));
                self.logos = logos;
                self.tune(window, cx);
            }
            Ok(Err(e)) => {
                self.reconnecting = None;
                eprintln!("marin: {e}");
                self.status = Some(format!("接続エラー: {e}"));
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.reconnecting = None;
            }
        }
    }

    /// Follows a change to the settings from any window: the volume, and the saved Mirakurun,
    /// which the player switches to when it differs from the one playing.
    fn prefs_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_volume(cx);
        topmost::set_always_on_top(window, prefs::get(cx).always_on_top);
        self.chrome.set_idle_hide(Duration::from_millis(u64::from(prefs::get(cx).clamped_controls_hide_ms())));
        let saved = prefs::get(cx).mirakurun.clone();
        if saved == self.seen_mirakurun {
            return;
        }
        self.seen_mirakurun = saved.clone();
        let Some(url) = saved else { return };
        let Ok(base) = BaseUrl::parse(&url) else { return };
        if !should_reconnect(&base, self.live().map(|l| l.client.base())) {
            return;
        }
        self.start_reconnect_mirakurun(url, window);
    }

    fn apply_volume(&self, cx: &App) {
        if let Some(t) = &self.tuned {
            let settings = prefs::get(cx);
            let gain = if settings.muted { 0.0 } else { settings.volume };
            t.head.player.set_volume(gain);
        }
    }

    pub fn toggle_pause(&mut self) {
        if let (Mode::Watching, Some(t)) = (&self.mode, &mut self.tuned) {
            let paused = !t.head.player.is_paused();
            t.head.player.set_paused(paused);
            if paused && t.live {
                t.head.mode = Playback::Shifted;
            }
        }
    }

    pub fn toggle_mute(&mut self, cx: &mut App) {
        prefs::edit(cx, |s| s.muted = !s.muted);
    }

    pub fn toggle_always_on_top(&mut self, cx: &mut App) {
        prefs::edit(cx, |s| s.always_on_top = !s.always_on_top);
    }

    /// Saved when the drag ends.
    pub fn set_volume_from_x(&mut self, x: Pixels, cx: &mut App) {
        let Some(bounds) = self.volume_bounds.get() else { return };
        let w = f32::from(bounds.size.width).max(1.0);
        let frac = ((f32::from(x) - f32::from(bounds.origin.x)) / w).clamp(0.0, 1.0);
        prefs::edit_unsaved(cx, |s| {
            s.volume = frac;
            s.muted = frac <= 0.001;
        });
    }

    pub fn handle_toggle_plugin_step(&mut self, step: &marin_plugin_host::StepRef, cx: &mut Context<Self>) {
        let Some(manifest) = plugins::host(cx).and_then(|h| h.manifest(&step.plugin).cloned()) else {
            return;
        };
        if !matches!(manifest.world, marin_plugin_host::World::Overlay | marin_plugin_host::World::Panel) {
            return;
        }
        let mut enabled_after = false;
        prefs::edit(cx, |s| {
            plugins::toggle(&mut s.pipeline, &manifest, step.clone());
            enabled_after = plugins::steps(&s.pipeline, manifest.world).contains(step);
        });
        if manifest.world == marin_plugin_host::World::Panel {
            self.plugin_panel_open = enabled_after;
            if self.plugin_panel_open {
                self.tracks_open = false;
                self.channels_open = false;
                self.overlay_menu_open = false;
            }
        }
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        let marin = cx.weak_entity();
        cx.defer(move |cx| {
            SettingsWindow::open(marin, cx);
        });
    }

    pub fn update_scrub_from_x(&mut self, x: Pixels) {
        let Some(bounds) = self.seek_bounds.get() else { return };
        let w = f32::from(bounds.size.width).max(1.0);
        let frac = ((f32::from(x) - f32::from(bounds.origin.x)) / w).clamp(0.0, 1.0);
        self.scrub_fraction = Some(frac);
    }

    pub fn current_program_info(&self) -> marin_plugin_host::types::ProgramInfo {
        let meta = self.origin.capture_meta();
        marin_plugin_host::types::ProgramInfo {
            name: meta.program,
            service: meta.service,
            broadcast_time: meta.broadcast_time.map(|t| jst::rfc3339(t.as_millisecond())),
        }
    }

    /// The PTS on screen and a buffer offset its frame was read before.
    fn shown(&self, tuned: &Tuned) -> Option<(marin_core::Pts90k, u64)> {
        self.current.as_ref().map(|p| (p.pts, tuned.head.read_position.load(Ordering::Acquire)))
    }

    fn current_timeline(&self) -> Option<Timeline> {
        let tuned = self.tuned.as_ref()?;
        Timeline::read(&tuned.buffer, self.shown(tuned))
    }

    /// Starts recording a live channel from the frame on screen, or stops the recording.
    pub fn toggle_recording(&mut self, cx: &App) {
        if let Some(recording) = &self.recording {
            recording.stop();
            return;
        }
        let Some(tuned) = self.tuned.as_ref().filter(|t| t.live) else { return };
        let start = record::start_point(&tuned.buffer, self.shown(tuned));
        let meta = self.origin.capture_meta();
        let program = self.live().and_then(|live| live.on_air_program(&live.service)).map(|p| p.id);
        let name = record::file_name(start.broadcast_ms.unwrap_or_else(now_ms), meta.service.as_deref(), meta.program.as_deref());
        match Recording::start(&tuned.buffer, start.offset, prefs::record_dir(cx).join(name)) {
            Ok(mut recording) => {
                recording.program = program;
                self.recording = Some(recording);
            }
            Err(e) => {
                eprintln!("marin: record: {e}");
                self.status = Some(format!("録画を開始できません: {e}"));
            }
        }
    }

    /// The end of the programme being recorded, per the guide as it is now: SSE updates can move it.
    pub fn recording_program_end(&self) -> Option<marin_guide::Millis> {
        let id = self.recording.as_ref()?.program?;
        self.live()?.guide.find(id).and_then(record::program_end)
    }

    /// Stops the recording at the programme's end and reaps a finished one. Rendering calls it every
    /// frame. A minimized or hidden window gets no frames, so a one-second timer started in
    /// `open_player` calls it too. The timer alone is not enough: its wake-ups on the main thread
    /// were seen to lag by over ten seconds while the window renders every frame.
    fn poll_recording(&mut self, cx: &mut Context<Self>) {
        let (end, enabled) = (self.recording_program_end(), prefs::get(cx).record_stop_at_program_end);
        if let Some(recording) = self.recording.as_mut().filter(|r| !r.is_stopping())
            && record::should_stop(now_ms(), end, enabled)
        {
            recording.stop_at_program_end();
        }
        if !self.recording.as_ref().is_some_and(Recording::is_finished) {
            return;
        }
        match self.recording.take().expect("checked above").finish() {
            Ok(summary) => {
                let name = summary.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let mut size = record::format_size(summary.bytes);
                if summary.skipped > 0 {
                    size = format!("{size}、欠落 {}", record::format_size(summary.skipped));
                }
                self.notice = Some((format!("録画を保存しました: {name} ({size})"), Instant::now()));
            }
            Err(e) => self.status = Some(format!("録画エラー: {e}")),
        }
        cx.notify();
    }

    pub fn seek_relative(&mut self, delta: i64) {
        let Some(t) = self.current_timeline() else { return };
        let target = (t.at + delta).clamp(t.oldest, t.live);
        self.seek_timeshift(Goal::At(target));
    }

    pub fn seek_timeshift(&mut self, goal: Goal) {
        let Some(tuned) = &self.tuned else { return };
        let Some((offset, _, mode)) = timeshift::resolve(&tuned.buffer, goal) else { return };
        let buffer = tuned.buffer.clone();
        let selection = self.selection;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Playhead::open(&buffer, offset, mode, Startup::new(Instant::now()), selection));
        });
        self.seeking = Some(rx);
        self.status = Some("シーク中...".into());
    }

    fn poll_seeking(&mut self, cx: &App) {
        let Some(rx) = &self.seeking else { return };
        match rx.try_recv() {
            Ok(Ok(head)) => {
                if let Some(tuned) = &mut self.tuned {
                    tuned.replace_head(head);
                    self.apply_volume(cx);
                    self.apply_selection();
                }
                self.status = None;
            }
            Ok(Err(e)) => {
                eprintln!("marin: seek: {e}");
                self.status = Some(format!("シーク失敗: {e}"));
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        self.seeking = None;
    }

    fn step_channel(&mut self, delta: isize, window: &mut Window, cx: &App) {
        let Origin::Mirakurun(live) = &self.origin else { return };
        let services = live.guide.services();
        if services.is_empty() {
            return;
        }
        let at = services.iter().position(|s| s.id == live.service.id).unwrap_or(0);
        let next = services[(at as isize + delta).rem_euclid(services.len() as isize) as usize].clone();
        self.select_service(next, window, cx);
    }

    pub fn select_service(&mut self, service: Service, window: &mut Window, cx: &App) {
        let Origin::Mirakurun(live) = &mut self.origin else { return };
        live.service = service;
        self.channel_band = Band::of(&live.service);
        self.tune(window, cx);
    }

    /// Snapshot of the player's current source, buffer, and displayed frame for opening or
    /// updating the capture window.
    pub fn current_capture_snapshot(&self) -> Option<(Meta, RingBuffer, Target)> {
        let (Some(tuned), Some(current)) = (&self.tuned, &self.current) else { return None };
        let meta = self.origin.capture_meta();
        let target = Target { pts: current.pts, read_before: tuned.head.read_position.load(Ordering::Acquire) };
        Some((meta, tuned.buffer.clone(), target))
    }

    /// Decodes the session around the frame on screen on a background thread without pausing
    /// playback, then opens or updates the capture window when ready.
    pub fn capture(&mut self, cx: &App) {
        if self.opening_capture.is_some() {
            return;
        }
        if !matches!(self.mode, Mode::Watching) {
            return;
        }
        let Some((meta, buffer, target)) = self.current_capture_snapshot() else { return };
        println!("capture: shown pts={} read_before={}", target.pts.ticks(), target.read_before);
        let capture_window = Duration::from_millis(u64::from(prefs::get(cx).clamped_capture_window_ms()));
        let bg_buffer = buffer.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(marin_capture::open_preview_session(&bg_buffer, target, capture_window));
        });
        self.opening_capture = Some(PendingCapture { meta, buffer, rx });
    }

    fn poll_capture(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.opening_capture else { return };
        let result = match pending.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.opening_capture = None;
                return;
            }
        };
        let PendingCapture { meta, buffer, .. } = self.opening_capture.take().expect("checked above");
        match result {
            Ok(session) => {
                let f = &session.frames;
                println!(
                    "capture: session frames={} first={} last={} selected={} pts={}",
                    f.len(),
                    f[0].pts.ticks(),
                    f[f.len() - 1].pts.ticks(),
                    session.selected,
                    f[session.selected].pts.ticks()
                );
                let config = CaptureConfig {
                    meta,
                    buffer: Some(buffer),
                    read_before: session.read_before(),
                    marin: cx.weak_entity(),
                };
                cx.defer(move |cx| {
                    CaptureWindow::open(session, config, cx);
                });
            }
            Err(e) => {
                eprintln!("marin: capture: {e}");
                self.status = Some(format!("capture failed: {e}"));
            }
        }
    }

    fn poll_tuning(&mut self, cx: &App) {
        let Some(rx) = &self.tuning else { return };
        match rx.try_recv() {
            Ok(Ok(tuned)) => {
                self.tuned = Some(tuned);
                self.apply_volume(cx);
                self.apply_selection();
                self.status = None;
            }
            Ok(Err(e)) => {
                eprintln!("marin: {e}");
                self.status = Some(e);
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        self.tuning = None;
    }
}

impl Render for Marin {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame_start = Instant::now();
        self.poll_reconnecting(window, cx);
        self.poll_tuning(cx);
        self.poll_seeking(cx);
        self.poll_capture(cx);
        self.poll_recording(cx);
        plugins::poll(cx);
        self.logos.poll();
        if let Origin::Mirakurun(live) = &mut self.origin {
            live.poll_feed();
        }
        let title = self.origin.window_title();
        if title != self.window_title {
            self.window_title = title;
            window.set_window_title(&self.window_title);
        }
        let is_fullscreen = window.is_fullscreen();
        if self.was_fullscreen && !is_fullscreen && prefs::get(cx).always_on_top {
            topmost::set_always_on_top(window, true);
        }
        self.was_fullscreen = is_fullscreen;
        let mut fresh = false;
        if let Some(tuned) = &self.tuned {
            if let Some(due) = tuned.head.player.frame_for_display() {
                fresh = true;
                if !self.first_shown {
                    self.first_shown = true;
                    println!("frame: first shown {} ms after launch", self.launched.elapsed().as_millis());
                }
                if let Some(clock) = due.clock {
                    self.meter.frame(due.pts, clock, due.epoch, due.dropped);
                }
                if let Some(old) = self.current.replace(due.frame) {
                    let _ = window.drop_image(old.image);
                }
            }
            self.meter.tick(&tuned.head.player);
        }
        window.request_animation_frame();

        let paused = self.tuned.as_ref().is_some_and(|t| t.head.player.is_paused());
        if !self.chrome.shown() {
            self.hover.top = false;
            self.hover.bottom = false;
        }
        if !self.channels_open {
            self.hover.channels = false;
        }
        if !self.tracks_open {
            self.hover.tracks = false;
        }
        if !self.overlay_menu_open {
            self.hover.overlay_menu = false;
        }
        if !self.plugin_panel_open {
            self.hover.plugin_panel = false;
        }
        // On Windows and Linux, GPUI updates `is_window_hovered()` on WM_MOUSELEAVE / pointer
        // leave without dispatching a MouseExitEvent, so element `on_hover` callbacks never
        // observe `false` when the cursor exits the window directly from a hover bar.
        if cfg!(any(target_os = "windows", target_os = "linux", target_os = "freebsd")) {
            if !window.is_window_hovered() {
                self.hover.clear();
                self.unhovered_since.get_or_insert(frame_start);
            } else {
                self.unhovered_since = None;
            }
        }
        let modal_held = self.dragging_seek
            || self.dragging_volume
            || self.channels_open
            || self.tracks_open
            || self.overlay_menu_open
            || self.plugin_panel_open
            || paused;
        let held = self.hover.any() || modal_held;
        if !self.chrome.tick_leave(frame_start, self.unhovered_since, modal_held)
            && self.chrome.tick(frame_start, held)
            && matches!(self.mode, Mode::Watching)
            && self.unhovered_since.is_none()
            && window.is_window_hovered()
        {
            cursor::hide_until_mouse_moves();
        }

        let program_info = self.current_program_info();
        let elapsed_ms = self.launched.elapsed().as_millis() as u64;
        let host = plugins::host(cx);
        let settings_gen = plugins::settings_generation();
        let pipeline_cfg = &prefs::get(cx).pipeline;
        self.ui_plugins
            .poll(host.as_ref(), pipeline_cfg, &program_info, elapsed_ms, settings_gen);
        self.enrich
            .poll(host.as_ref(), &pipeline_cfg.enrichers, &program_info, settings_gen);

        self.tick_guide_meter();
        let guide = self.render_guide(frame_start, window, cx);
        let in_guide = guide.is_some();

        let picture = self.current.as_ref().map(|p| (p.image.clone(), p.aspect));
        let upload = self.meter.upload.clone();
        let watching = !in_guide;
        let caption_layer = if watching && prefs::get(cx).captions {
            let aspect = picture.as_ref().map(|(_, a)| *a).unwrap_or(16.0 / 9.0);
            let viewport = Bounds { origin: point(px(0.), px(0.)), size: window.viewport_size() };
            let target = fit(viewport, aspect);
            self.tuned
                .as_ref()
                .and_then(|t| t.head.player.caption())
                .and_then(|screen| captions::render_caption(&screen, target, &mut self.caption_cache, window))
        } else {
            None
        };
        let timeline = watching.then(|| self.current_timeline()).flatten();
        let overlay_layer = watching.then(|| self.ui_plugins.render_overlays()).flatten();
        let chrome_overlay = watching.then(|| self.render_chrome(frame_start, timeline, window, cx)).flatten();
        let track_menu = watching.then(|| self.render_track_menu(cx)).flatten();
        let overlay_menu = watching.then(|| self.render_overlay_menu(cx)).flatten();
        let drawer = watching.then(|| self.render_channel_drawer(cx)).flatten();
        let plugin_drawer = (watching && self.plugin_panel_open)
            .then(|| {
                self.ui_plugins.render_plugin_panel(
                    cx.listener(|this, _, _, _| this.plugin_panel_open = false),
                    cx.listener(|this, hovered, _, _| this.hover.plugin_panel = *hovered),
                )
            })
            .flatten();
        if self.notice.as_ref().is_some_and(|(_, at)| at.elapsed() > NOTICE_FOR) {
            self.notice = None;
        }
        let empty_status = (watching && self.current.is_none()).then(|| self.render_empty_status(cx)).flatten();
        let corner = watching.then(|| self.render_corner()).flatten();

        let key_ctx = if in_guide { "Guide" } else { "Player" };

        div()
            .id("marin-root")
            .size_full()
            .relative()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .key_context(key_ctx)
            .on_drop(cx.listener(|_, paths: &ExternalPaths, _, cx| {
                if paths.paths().first().is_some_and(|p| marin_plugin_host::install::looks_like_plugin(p)) {
                    let (marin, paths) = (cx.weak_entity(), paths.paths().to_vec());
                    cx.defer(move |cx| {
                        if let Some(settings) = SettingsWindow::open(marin, cx) {
                            let _ = settings.update(cx, |settings, _, cx| settings.install_dropped(&paths, cx));
                        }
                    });
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                this.unhovered_since = None;
                this.chrome.pointer_moved(Instant::now());
                if this.dragging_seek {
                    this.update_scrub_from_x(ev.position.x);
                }
                if this.dragging_volume {
                    this.set_volume_from_x(ev.position.x, cx);
                }
            }))
            .on_mouse_exit(cx.listener(|this, _, _, _| {
                this.hover.clear();
                this.unhovered_since.get_or_insert_with(Instant::now);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                if this.dragging_seek {
                    this.dragging_seek = false;
                    if let (Some(frac), Some(t)) = (this.scrub_fraction.take(), this.current_timeline()) {
                        this.seek_timeshift(Goal::At(t.at_fraction(frac)));
                    }
                }
                if this.dragging_volume {
                    this.dragging_volume = false;
                    prefs::save(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TogglePause, _, _| this.toggle_pause()))
            .on_action(cx.listener(|this, _: &PrevChannel, window, cx| this.step_channel(-1, window, cx)))
            .on_action(cx.listener(|this, _: &NextChannel, window, cx| this.step_channel(1, window, cx)))
            .on_action(cx.listener(|this, _: &Capture, _, cx| this.capture(cx)))
            .on_action(cx.listener(|this, _: &ToggleRecording, _, cx| this.toggle_recording(cx)))
            .on_action(cx.listener(|this, _: &ToggleAlwaysOnTop, _, cx| this.toggle_always_on_top(cx)))
            .on_action(cx.listener(|this, ev: &TogglePluginStep, _, cx| this.handle_toggle_plugin_step(&ev.step, cx)))
            .on_action(cx.listener(|this, _: &ClosePanel, _, _| {
                if this.tracks_open {
                    this.tracks_open = false;
                } else if this.overlay_menu_open {
                    this.overlay_menu_open = false;
                } else if this.channels_open {
                    this.channels_open = false;
                } else if this.plugin_panel_open {
                    this.plugin_panel_open = false;
                }
            }))
            .on_action(cx.listener(|this, _: &OpenGuide, window, _| this.open_guide(window)))
            .on_action(cx.listener(|this, _: &CloseGuide, _, _| this.close_guide()))
            .on_action(cx.listener(|this, _: &GuideUp, window, _| this.guide_scroll(Scroll::Minutes(-30.), window)))
            .on_action(cx.listener(|this, _: &GuideDown, window, _| this.guide_scroll(Scroll::Minutes(30.), window)))
            .on_action(cx.listener(|this, _: &GuidePageUp, window, _| this.guide_scroll(Scroll::Page(-1.), window)))
            .on_action(cx.listener(|this, _: &GuidePageDown, window, _| this.guide_scroll(Scroll::Page(1.), window)))
            .on_action(cx.listener(|this, _: &GuideLeft, window, _| this.guide_scroll(Scroll::Columns(-1.), window)))
            .on_action(cx.listener(|this, _: &GuideRight, window, _| this.guide_scroll(Scroll::Columns(1.), window)))
            .on_action(cx.listener(|this, _: &GuideNow, window, _| this.guide_scroll(Scroll::Now, window)))
            .on_action(cx.listener(|this, _: &NextBand, _, _| this.next_band()))
            .on_action(cx.listener(|this, _: &ToggleAnime, _, _| this.toggle_anime()))
            .on_action(cx.listener(|this, _: &OpenSearch, window, cx| this.open_search(window, cx)))
            .on_action(cx.listener(|this, _: &SearchNext, window, cx| this.search_next(window, cx)))
            .on_action(cx.listener(|this, _: &CloseSearch, window, cx| this.close_search(window, cx)))
            .children(guide)
            .when(watching, |d| {
                d.child(
                    div()
                        .id("video-surface")
                        .relative()
                        .size_full()
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &gpui::MouseDownEvent, window, _| {
                            if ev.click_count >= 2 {
                                window.toggle_fullscreen();
                            } else if this.tracks_open {
                                this.tracks_open = false;
                            } else if this.overlay_menu_open {
                                this.overlay_menu_open = false;
                            } else if this.channels_open {
                                this.channels_open = false;
                            } else if this.plugin_panel_open {
                                this.plugin_panel_open = false;
                            }
                        }))
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, (), window, _| {
                                    if let Some((image, aspect)) = picture {
                                        let target = fit(bounds, aspect);
                                        let start = Instant::now();
                                        let _ = window.paint_image(target, target, Corners::default(), image, 0, false);
                                        if fresh {
                                            upload.set(upload.get() + start.elapsed());
                                        }
                                    }
                                },
                            )
                            .size_full(),
                        )
                        .children(caption_layer),
                )
                .children(overlay_layer)
                .children(empty_status)
                .children(chrome_overlay)
                .children(corner)
                .children(track_menu)
                .children(overlay_menu)
                .children(drawer)
                .children(plugin_drawer)
            })
    }
}

#[derive(Default)]
struct Args {
    mirakurun: Option<String>,
    service: Option<String>,
    out: Option<PathBuf>,
    file: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--mirakurun" => args.mirakurun = Some(value()?),
            "--service" => args.service = Some(value()?),
            "--out" => args.out = Some(value()?.into()),
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => args.file = Some(arg.into()),
        }
    }
    Ok(args)
}

pub fn watch_service_in_player(service: Service, cx: &mut App) {
    if let Some(handle) = cx.windows().into_iter().find_map(|w| w.downcast::<Marin>()) {
        let _ = handle.update(cx, |marin, window, cx| {
            marin.select_service(service, window, cx);
            window.activate_window();
        });
    }
}

pub fn open_local_ts_in_player(path: PathBuf, cx: &mut App) {
    if let Some(handle) = cx.windows().into_iter().find_map(|w| w.downcast::<Marin>()) {
        let _ = handle.update(cx, |marin, window, cx| {
            marin.origin = Origin::File(path);
            marin.tune(window, cx);
            window.activate_window();
        });
    }
}

pub fn open_recorded_in_player(program: marin_source::RecordedProgram, cx: &mut App) {
    if let Some(handle) = cx.windows().into_iter().find_map(|w| w.downcast::<Marin>()) {
        let _ = handle.update(cx, |marin, window, _cx| {
            marin.notice = Some((format!("録画再生を準備中: {}", program.title), Instant::now()));
            window.activate_window();
        });
    }
}

/// Process-wide Tokio runtime shared by Mirakurun REST, logo, guide feed, and stream tasks.
///
/// Keeping one long-lived runtime avoids dropping a temporary `current_thread` runtime while
/// `reqwest::Client`'s connection pool still holds idle keep-alive connections tied to that
/// runtime's I/O reactor (which caused intermittent first-launch stream failures and hangs).
pub fn tokio_runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("marin-tokio")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

pub fn connect_mirakurun(url: &str, want_service: Option<&str>, launched: Instant) -> Result<(Live, Logos), String> {
    let client = Client::new(BaseUrl::parse(url).map_err(|e| e.to_string())?);
    let services = tokio_runtime().block_on(client.services()).map_err(|e| e.to_string())?;
    let logos = Logos::fetch(client.clone(), &services);
    let guide = Guide::new(services, Vec::new());
    let services = guide.services();
    let found = |want: &str| services.iter().find(|s| s.name == want || s.id.to_string() == want);
    let service = match want_service {
        Some(want) => found(want).ok_or(format!("no service {want}"))?,
        None => state::last_service(client.base())
            .and_then(|id| services.iter().find(|s| s.id == id))
            .or(services.first())
            .ok_or(format!("{url} lists no TV services"))?,
    }
    .clone();
    let feed = feed::spawn(client.clone(), launched);
    Ok((Live { client, guide, guide_state: GuideState::Loading, feed, service }, logos))
}

/// Asks a Mirakurun for its services, to test a connection. Returns how many TV services it lists.
pub fn probe_mirakurun(url: &str) -> Result<usize, String> {
    let client = Client::new(BaseUrl::parse(url).map_err(|e| e.to_string())?);
    let services = tokio_runtime().block_on(client.services()).map_err(|e| e.to_string())?;
    Ok(Guide::new(services, Vec::new()).services().len())
}

/// Whether switching to `wanted` opens a different server than the one playing.
fn should_reconnect(wanted: &BaseUrl, playing: Option<&BaseUrl>) -> bool {
    playing != Some(wanted)
}

/// What the app opens first.
enum Start {
    Play(Origin, Logos),
    /// No source on the command line and none saved, or the saved Mirakurun did not answer
    /// (the error).
    Setup(Option<String>),
}

/// A source given on the command line must open; a failure there ends the run, so check scripts
/// fail fast. A saved Mirakurun that fails opens the setup window instead.
fn start(args: &Args, settings: &Settings, launched: Instant) -> Result<Start, String> {
    if let Some(url) = &args.mirakurun {
        let (live, logos) = connect_mirakurun(url, args.service.as_deref(), launched)?;
        return Ok(Start::Play(Origin::Mirakurun(Box::new(live)), logos));
    }
    if let Some(file) = &args.file {
        return Ok(Start::Play(Origin::File(file.clone()), Logos::none()));
    }
    let Some(url) = &settings.mirakurun else { return Ok(Start::Setup(None)) };
    Ok(match connect_mirakurun(url, args.service.as_deref(), launched) {
        Ok((live, logos)) => Start::Play(Origin::Mirakurun(Box::new(live)), logos),
        Err(e) => {
            eprintln!("marin: {url}: {e}");
            Start::Setup(Some(format!("保存されている {url} に接続できませんでした: {e}")))
        }
    })
}

/// Opens the player window on `origin` and starts tuning.
pub fn open_player(origin: Origin, logos: Logos, launched: Instant, cx: &mut App) {
    let channel_band = match &origin {
        Origin::Mirakurun(live) => Band::of(&live.service),
        Origin::File(_) => Band::GR,
    };
    let initial_title = origin.window_title();
    let bounds = Bounds::centered(None, size(px(1120.), px(630.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(initial_title.clone().into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px(20.))),
        }),
        // Video keeps its frame rate while the settings, a capture or another app has focus.
        inactive_frame_interval: None,
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            window.set_window_title(&initial_title);
            let always_on_top = prefs::get(cx).always_on_top;
            if always_on_top {
                topmost::set_always_on_top(window, true);
            }
            let now = Instant::now();
            let mut marin = Marin {
                origin,
                ui_plugins: UiPlugins::new(),
                enrich: EnrichTracker::new(),
                plugin_panel_open: false,
                overlay_menu_open: false,
                overlay_forms: PluginForms::new(),
                logos,
                mode: Mode::Watching,
                tuned: None,
                reconnecting: None,
                tuning: None,
                seeking: None,
                opening_capture: None,
                recording: None,
                status: None,
                notice: None,
                current: None,
                focus,
                meter: Meter::new(),
                launched,
                first_shown: false,
                guide_filter: Filter::default(),
                chrome: Chrome::hidden_with(now, Duration::from_millis(u64::from(prefs::get(cx).clamped_controls_hide_ms()))),
                hover: HoverZones::default(),
                unhovered_since: None,
                channels_open: false,
                tracks_open: false,
                selection: Selection::default(),
                caption_cache: CaptionCache::default(),
                channel_band,
                dragging_seek: false,
                scrub_fraction: None,
                seek_bounds: Rc::default(),
                dragging_volume: false,
                volume_bounds: Rc::default(),
                seen_mirakurun: prefs::get(cx).mirakurun.clone(),
                window_title: initial_title,
                was_fullscreen: window.is_fullscreen(),
                _observers: [
                    cx.observe_global_in::<Prefs>(window, |this: &mut Marin, window, cx| this.prefs_changed(window, cx)),
                    cx.observe_global::<Plugins>(|this, cx| {
                        this.overlay_forms.clear();
                        this.enrich.invalidate();
                        cx.notify();
                    }),
                ],
            };
            marin.tune(window, cx);
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |this, cx| this.poll_recording(cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
            marin
        })
    });
    if let Err(e) = opened {
        eprintln!("marin: open player window failed: {e}");
        cx.quit();
        return;
    }
    cx.activate(true);
}

fn main() {
    let launched = Instant::now();
    marin_capture::cleanup_stale_sink_files(marin_capture::DEFAULT_SINK_TEMP_TTL);
    let settings = state::load_settings();
    let (start, out_override) = parse_args()
        .and_then(|args| Ok((start(&args, &settings, launched)?, args.out)))
        .unwrap_or_else(|e| {
            eprintln!("marin: {e}");
            std::process::exit(1);
        });
    let plugins = Plugins::load();
    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        prefs::init(settings, out_override, cx);
        cx.set_global(plugins);
        keymap::install(cx);
        // The run ends with the player, or with the setup window when it closes without one.
        cx.on_window_closed(|cx, _| {
            let running = cx.windows().iter().any(|w| w.downcast::<Marin>().is_some() || w.downcast::<SetupWindow>().is_some());
            if !running {
                cx.quit();
            }
        })
        .detach();
        match start {
            Start::Play(origin, logos) => open_player(origin, logos, launched, cx),
            Start::Setup(error) => SetupWindow::open(error, launched, cx),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_opens_setup_when_no_source_is_configured() {
        let args = Args::default();
        let settings = Settings::default();
        assert!(matches!(start(&args, &settings, Instant::now()), Ok(Start::Setup(None))));
    }

    #[test]
    fn should_reconnect_compares_against_the_server_playing() {
        let a = BaseUrl::parse("http://localhost:40772").unwrap();
        let a_slash = BaseUrl::parse("http://localhost:40772/api/").unwrap();
        let b = BaseUrl::parse("http://192.168.0.10:40772").unwrap();
        assert!(!should_reconnect(&a, Some(&a_slash)));
        assert!(should_reconnect(&b, Some(&a)));
        assert!(should_reconnect(&a, None));
    }

    #[test]
    fn origin_window_title_includes_source_and_app_name() {
        let file = Origin::File(PathBuf::from("/tmp/recording.ts"));
        assert_eq!(file.window_title(), "recording.ts - marin");
        let empty = Origin::File(PathBuf::from(""));
        assert_eq!(empty.window_title(), "marin");
    }
}
