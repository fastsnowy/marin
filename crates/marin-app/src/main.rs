//! marin: plays an MPEG-TS file or a Mirakurun service in a frameless GPUI window.
//!
//! Usage: `marin [--out DIR] [FILE.ts]` or
//! `marin [--out DIR] --mirakurun http://host:40772 [--service NAME_OR_ID]`.
//!
//! Mouse-first controls appear on hover; keyboard shortcuts remain available: Space pauses,
//! Up/Down switch channels, C opens the capture picker, G opens the programme guide, Esc closes
//! panels or the picker.

mod captions;
mod chrome;
mod cursor;
mod feed;
mod grid;
mod icons;
mod jst;
mod logos;
mod meter;
mod model;
mod picker;
mod plugin_install;
mod plugins;
mod search;
mod settings;
mod state;
mod theme;
mod timeshift;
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
    AnyWindowHandle, App, Bounds, Context, Corners, ExternalPaths, FocusHandle, KeyBinding, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Render,
    TitlebarOptions, Window, WindowBounds, WindowOptions, actions, canvas, div, point, prelude::*, px, size,
};
use marin_buffer::RingBuffer;
use marin_capture::{Meta, Session, Target};
use marin_guide::{Band, Filter, Guide};
use marin_media::{Selection, Startup};
use marin_source::{BaseUrl, Client, Service};

use captions::CaptionCache;
use feed::Feed;
use grid::{GuideView, Scroll};
use jst::now_ms;
use logos::Logos;
use meter::Meter;
use model::{Chrome, Playback};
use picker::{CaptureConfig, CaptureWindow};
use plugins::Plugins;
use settings::SettingsPanel;
use state::Settings;
use timeshift::{Goal, Timeline};
use tune::{Playhead, Source, Tuned};
use ui_plugins::UiPlugins;
use video::{Picture, fit};

actions!(marin, [TogglePause, PrevChannel, NextChannel, Capture, PrevFrame, NextFrame, BackSecond, ForwardSecond, SaveFrame, CloseCapture]);
actions!(guide, [OpenGuide, CloseGuide, GuideUp, GuideDown, GuidePageUp, GuidePageDown, GuideLeft, GuideRight, GuideNow, NextBand, ToggleAnime, OpenSearch, SearchNext, CloseSearch]);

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

    fn on_air(&self, service: &Service) -> Option<&str> {
        self.guide.now_next(service.id, now_ms()).now.and_then(|p| p.name.as_deref())
    }
}

impl Origin {
    /// Service and program for capture metadata. A file has neither; its name stands in for the
    /// program.
    fn capture_meta(&self) -> Meta {
        let (service, program) = match self {
            Origin::File(path) => (None, path.file_stem().map(|s| s.to_string_lossy().into_owned())),
            Origin::Mirakurun(live) => (Some(live.service.name.clone()), live.on_air(&live.service).map(str::to_owned)),
        };
        Meta { service, program, source: self.source().describe(), ..Meta::default() }
    }

    fn source(&self) -> Source {
        match self {
            Origin::File(path) => Source::File(path.clone()),
            Origin::Mirakurun(live) => Source::Mirakurun { client: live.client.clone(), service: live.service.clone() },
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
    pub out_dir: PathBuf,
    pub settings: Settings,
    pub plugins: Plugins,
    pub ui_plugins: UiPlugins,
    pub plugin_panel_open: bool,
    pub logos: Logos,
    pub mode: Mode,
    pub tuned: Option<Tuned>,
    /// A tune in progress on a background thread.
    tuning: Option<mpsc::Receiver<Result<Tuned, String>>>,
    /// A timeshift seek opening a new playhead on the existing buffer.
    seeking: Option<mpsc::Receiver<Result<Playhead, String>>>,
    /// A capture session decoding on a background thread; playback continues uninterrupted.
    opening_capture: Option<PendingCapture>,
    pub status: Option<String>,
    current: Option<Picture>,
    pub focus: FocusHandle,
    meter: Meter,
    launched: Instant,
    first_shown: bool,
    pub guide_filter: Filter,
    pub chrome: Chrome,
    pub hover_controls: bool,
    pub channels_open: bool,
    pub tracks_open: bool,
    pub selection: Selection,
    caption_cache: CaptionCache,
    pub channel_band: Band,
    pub settings_panel: Option<SettingsPanel>,
    pub dragging_seek: bool,
    pub scrub_fraction: Option<f32>,
    pub seek_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub dragging_volume: bool,
    pub volume_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Marin {
    fn tune(&mut self, window: &mut Window) {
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
        let buffer_bytes = u64::from(self.settings.clamped_timeshift_buffer_mb()) * (1 << 20);
        let selection = self.selection;
        println!("tune: start {} at {} ms after launch, {} ms after the request", source.describe(), self.launched.elapsed().as_millis(), requested.elapsed().as_millis());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Tuned::start(source, buffer_bytes, selection));
        });
        self.tuning = Some(rx);
        self.status = Some("選局中...".into());
    }

    pub fn reconnect_mirakurun(&mut self, url: &str, window: &mut Window) -> Result<(), String> {
        let (live, logos) = connect_mirakurun(url, None, self.launched)?;
        self.channel_band = Band::of(&live.service);
        self.origin = Origin::Mirakurun(Box::new(live));
        self.logos = logos;
        self.tune(window);
        Ok(())
    }

    fn apply_volume(&self) {
        if let Some(t) = &self.tuned {
            let gain = if self.settings.muted { 0.0 } else { self.settings.volume };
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

    pub fn toggle_mute(&mut self) {
        self.settings.muted = !self.settings.muted;
        self.apply_volume();
        state::save_settings(&self.settings);
    }

    pub fn set_volume_from_x(&mut self, x: Pixels) {
        let Some(bounds) = self.volume_bounds.get() else { return };
        let w = f32::from(bounds.size.width).max(1.0);
        let frac = ((f32::from(x) - f32::from(bounds.origin.x)) / w).clamp(0.0, 1.0);
        self.settings.volume = frac;
        self.settings.muted = frac <= 0.001;
        self.apply_volume();
    }

    pub fn update_scrub_from_x(&mut self, x: Pixels) {
        let Some(bounds) = self.seek_bounds.get() else { return };
        let w = f32::from(bounds.size.width).max(1.0);
        let frac = ((f32::from(x) - f32::from(bounds.origin.x)) / w).clamp(0.0, 1.0);
        self.scrub_fraction = Some(frac);
    }

    fn current_program_info(&self) -> marin_plugin_host::types::ProgramInfo {
        let meta = self.origin.capture_meta();
        marin_plugin_host::types::ProgramInfo {
            name: meta.program,
            service: meta.service,
            broadcast_time: None,
        }
    }

    fn current_timeline(&self) -> Option<Timeline> {
        let tuned = self.tuned.as_ref()?;
        let shown = self.current.as_ref().map(|p| (p.pts, tuned.head.read_position.load(Ordering::Acquire)));
        Timeline::read(&tuned.buffer, shown)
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

    fn poll_seeking(&mut self) {
        let Some(rx) = &self.seeking else { return };
        match rx.try_recv() {
            Ok(Ok(head)) => {
                if let Some(tuned) = &mut self.tuned {
                    tuned.replace_head(head);
                    self.apply_volume();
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

    fn step_channel(&mut self, delta: isize, window: &mut Window) {
        let Origin::Mirakurun(live) = &self.origin else { return };
        let services = live.guide.services();
        if services.is_empty() {
            return;
        }
        let at = services.iter().position(|s| s.id == live.service.id).unwrap_or(0);
        let next = services[(at as isize + delta).rem_euclid(services.len() as isize) as usize].clone();
        self.select_service(next, window);
    }

    pub fn select_service(&mut self, service: Service, window: &mut Window) {
        let Origin::Mirakurun(live) = &mut self.origin else { return };
        live.service = service;
        self.channel_band = Band::of(&live.service);
        self.tune(window);
    }

    /// Decodes the session around the frame on screen on a background thread without pausing
    /// playback, then opens a separate capture window when ready.
    pub fn capture(&mut self) {
        if self.opening_capture.is_some() {
            return;
        }
        let (Mode::Watching, Some(tuned), Some(current)) = (&self.mode, &self.tuned, &self.current) else { return };
        let meta = self.origin.capture_meta();
        let target = Target { pts: current.pts, read_before: tuned.head.read_position.load(Ordering::Acquire) };
        println!("capture: shown pts={} read_before={}", target.pts.ticks(), target.read_before);
        let buffer = tuned.buffer.clone();
        let capture_window = Duration::from_millis(u64::from(self.settings.clamped_capture_window_ms()));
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
                    out_dir: self.out_dir.clone(),
                    format: self.settings.format.into(),
                    host: self.plugins.host(),
                    pipeline: self.settings.pipeline.clone(),
                    buffer: Some(buffer),
                    read_before: session.read_before(),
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

    fn poll_tuning(&mut self) {
        let Some(rx) = &self.tuning else { return };
        match rx.try_recv() {
            Ok(Ok(tuned)) => {
                self.tuned = Some(tuned);
                self.apply_volume();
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
        self.poll_tuning();
        self.poll_seeking();
        self.poll_capture(cx);
        self.plugins.poll();
        self.logos.poll();
        if let Origin::Mirakurun(live) = &mut self.origin {
            live.poll_feed();
        }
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
        let held = self.hover_controls
            || self.dragging_seek
            || self.dragging_volume
            || self.channels_open
            || self.tracks_open
            || self.plugin_panel_open
            || self.settings_panel.is_some()
            || paused;
        if self.chrome.tick(frame_start, held) && matches!(self.mode, Mode::Watching) {
            cursor::hide_until_mouse_moves();
        }

        let program_info = self.current_program_info();
        let elapsed_ms = self.launched.elapsed().as_millis() as u64;
        self.ui_plugins.poll(self.plugins.host().as_ref(), &self.settings.pipeline, &program_info, elapsed_ms);

        self.tick_guide_meter();
        let guide = self.render_guide(frame_start, window, cx);
        let in_guide = guide.is_some();

        let picture = self.current.as_ref().map(|p| (p.image.clone(), p.aspect));
        let upload = self.meter.upload.clone();
        let watching = !in_guide;
        let caption_layer = if watching && self.settings.captions {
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
        let fullscreen = window.is_fullscreen();
        let overlay_layer = watching.then(|| self.ui_plugins.render_overlays()).flatten();
        let chrome_overlay = watching.then(|| self.render_chrome(frame_start, timeline, fullscreen, cx)).flatten();
        let track_menu = watching.then(|| self.render_track_menu(cx)).flatten();
        let drawer = watching.then(|| self.render_channel_drawer(cx)).flatten();
        let plugin_drawer = (watching && self.plugin_panel_open)
            .then(|| self.ui_plugins.render_plugin_panel(cx.listener(|this, _, _, _| this.plugin_panel_open = false)))
            .flatten();
        let settings_modal = watching.then(|| self.render_settings(cx)).flatten();
        let capture_pill = (watching && self.opening_capture.is_some()).then(|| {
            div()
                .absolute()
                .top(px(64.))
                .right(px(16.))
                .px(px(12.))
                .py(px(6.))
                .rounded_full()
                .bg(theme::c(theme::SURFACE))
                .border_1()
                .border_color(theme::c(theme::BORDER))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(theme::icon(icons::Icon::Camera, 13., theme::ACCENT))
                .child(div().text_size(px(theme::CAPTION)).text_color(theme::c(theme::TEXT)).child("キャプチャを準備中..."))
        });

        let key_ctx = if in_guide {
            "Guide"
        } else if self.settings_panel.is_some() {
            "Settings"
        } else {
            "Player"
        };

        div()
            .id("marin-root")
            .size_full()
            .relative()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .key_context(key_ctx)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if paths.paths().first().is_some_and(|p| marin_plugin_host::install::looks_like_plugin(p)) {
                    this.install_dropped(paths.paths(), cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, _| {
                this.chrome.pointer_moved(Instant::now());
                if this.dragging_seek {
                    this.update_scrub_from_x(ev.position.x);
                }
                if this.dragging_volume {
                    this.set_volume_from_x(ev.position.x);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| {
                if this.dragging_seek {
                    this.dragging_seek = false;
                    if let (Some(frac), Some(t)) = (this.scrub_fraction.take(), this.current_timeline()) {
                        this.seek_timeshift(Goal::At(t.at_fraction(frac)));
                    }
                }
                if this.dragging_volume {
                    this.dragging_volume = false;
                    state::save_settings(&this.settings);
                }
            }))
            .on_action(cx.listener(|this, _: &TogglePause, _, _| this.toggle_pause()))
            .on_action(cx.listener(|this, _: &PrevChannel, window, _| this.step_channel(-1, window)))
            .on_action(cx.listener(|this, _: &NextChannel, window, _| this.step_channel(1, window)))
            .on_action(cx.listener(|this, _: &Capture, _, _| this.capture()))
            .on_action(cx.listener(|this, _: &CloseCapture, window, cx| {
                if this.settings_panel.is_some() {
                    this.close_settings(window, cx);
                } else if this.tracks_open {
                    this.tracks_open = false;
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
                .children(chrome_overlay)
                .children(capture_pill)
                .children(track_menu)
                .children(drawer)
                .children(plugin_drawer)
                .children(settings_modal)
            })
    }
}

struct Args {
    mirakurun: Option<String>,
    service: Option<String>,
    out: Option<PathBuf>,
    file: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args { mirakurun: None, service: None, out: None, file: None };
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

fn connect_mirakurun(url: &str, want_service: Option<&str>, launched: Instant) -> Result<(Live, Logos), String> {
    let client = Client::new(BaseUrl::parse(url).map_err(|e| e.to_string())?);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let services = runtime.block_on(client.services()).map_err(|e| e.to_string())?;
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

fn open_origin(args: &Args, settings: &Settings, launched: Instant) -> Result<(Origin, Logos), String> {
    if let Some(url) = &args.mirakurun {
        let (live, logos) = connect_mirakurun(url, args.service.as_deref(), launched)?;
        return Ok((Origin::Mirakurun(Box::new(live)), logos));
    }
    if let Some(file) = &args.file {
        return Ok((Origin::File(file.clone()), Logos::none()));
    }
    if let Some(url) = &settings.mirakurun {
        let (live, logos) = connect_mirakurun(url, args.service.as_deref(), launched)?;
        return Ok((Origin::Mirakurun(Box::new(live)), logos));
    }
    Ok((Origin::File("fixtures/sample.ts".into()), Logos::none()))
}

fn main() {
    let launched = Instant::now();
    let settings = state::load_settings();
    let (origin, logos, out_dir) = parse_args()
        .and_then(|args| {
            let (origin, logos) = open_origin(&args, &settings, launched)?;
            let out_dir = args.out.or_else(|| settings.capture_dir.clone()).unwrap_or_else(marin_capture::default_dir);
            Ok((origin, logos, out_dir))
        })
        .unwrap_or_else(|e| {
            eprintln!("marin: {e}");
            std::process::exit(1);
        });
    let channel_band = match &origin {
        Origin::Mirakurun(live) => Band::of(&live.service),
        Origin::File(_) => Band::GR,
    };
    let plugins = Plugins::load();
    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        let player = Some("Player");
        let capture = Some("Capture");
        let settings_ctx = Some("Settings && !Search");
        let guide = Some("Guide && !Search");
        let search = Some("Search");
        cx.bind_keys([
            KeyBinding::new("space", TogglePause, player),
            KeyBinding::new("up", PrevChannel, player),
            KeyBinding::new("down", NextChannel, player),
            KeyBinding::new("c", Capture, player),
            KeyBinding::new("escape", CloseCapture, player),
            KeyBinding::new("escape", CloseCapture, settings_ctx),
            KeyBinding::new("left", PrevFrame, capture),
            KeyBinding::new("right", NextFrame, capture),
            KeyBinding::new("pageup", BackSecond, capture),
            KeyBinding::new("pagedown", ForwardSecond, capture),
            KeyBinding::new("enter", SaveFrame, capture),
            KeyBinding::new("escape", CloseCapture, capture),
            KeyBinding::new("g", OpenGuide, player),
            KeyBinding::new("g", CloseGuide, guide),
            KeyBinding::new("escape", CloseGuide, guide),
            KeyBinding::new("up", GuideUp, guide),
            KeyBinding::new("down", GuideDown, guide),
            KeyBinding::new("pageup", GuidePageUp, guide),
            KeyBinding::new("pagedown", GuidePageDown, guide),
            KeyBinding::new("left", GuideLeft, guide),
            KeyBinding::new("right", GuideRight, guide),
            KeyBinding::new("home", GuideNow, guide),
            KeyBinding::new("tab", NextBand, guide),
            KeyBinding::new("a", ToggleAnime, guide),
            KeyBinding::new("/", OpenSearch, guide),
            KeyBinding::new("enter", SearchNext, search),
            KeyBinding::new("escape", CloseSearch, search),
            KeyBinding::new("backspace", search::Backspace, search),
            KeyBinding::new(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" }, search::Paste, search),
        ]);
        let bounds = Bounds::centered(None, size(px(1120.), px(630.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(20.))),
            }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                let now = Instant::now();
                let mut marin = Marin {
                    origin,
                    out_dir,
                    settings,
                    plugins,
                    ui_plugins: UiPlugins::new(),
                    plugin_panel_open: false,
                    logos,
                    mode: Mode::Watching,
                    tuned: None,
                    tuning: None,
                    seeking: None,
                    opening_capture: None,
                    status: None,
                    current: None,
                    focus,
                    meter: Meter::new(),
                    launched,
                    first_shown: false,
                    guide_filter: Filter::default(),
                    chrome: Chrome::hidden(now),
                    hover_controls: false,
                    channels_open: false,
                    tracks_open: false,
                    selection: Selection::default(),
                    caption_cache: CaptionCache::default(),
                    channel_band,
                    settings_panel: None,
                    dragging_seek: false,
                    scrub_fraction: None,
                    seek_bounds: Rc::default(),
                    dragging_volume: false,
                    volume_bounds: Rc::default(),
                };
                marin.tune(window);
                marin
            })
        });
        let main_window = opened.expect("open window");
        let main_window_id = AnyWindowHandle::from(main_window).window_id();
        cx.on_window_closed(move |cx, closed_id| {
            if closed_id == main_window_id || cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
