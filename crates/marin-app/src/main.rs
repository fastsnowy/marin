#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! marin: plays an MPEG-TS file or a Mirakurun service in a frameless GPUI window.
//!
//! Usage: `marin [--out DIR] [FILE.ts]` or
//! `marin [--out DIR] --mirakurun http://host:40772 [--service NAME_OR_ID]`. With neither, it plays
//! the saved Mirakurun, or opens the setup window when there is none or it does not answer.
//!
//! Mouse-first controls appear on hover; keyboard shortcuts remain available: Space pauses,
//! Up/Down switch channels, C opens the capture picker, R starts or stops recording, G opens the
//! programme guide, L the library, I the programme details, Cmd/Ctrl+O a `.ts` file, `[` and `]`
//! jump between chapters, Esc closes panels or the picker.

mod captions;
mod chrome;
mod cursor;
mod enrich;
mod guide_window;
mod icons;
mod keymap;
mod library;
mod logos;
mod picker;
mod plugin_bridge;
mod plugin_install;
mod plugin_ui;
mod plugins;
mod prefs;
mod prefs_ui;
mod program_info;
mod search;
mod settings;
mod setup;
mod theme;
mod topmost;
mod tracks;
mod ui_plugins;
mod video;

use marin_player_core::{jst, model, playback, record, state, timeshift};
pub use marin_player_core::tokio_runtime;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Corners, ExternalPaths, FocusHandle, MouseButton, MouseMoveEvent, MouseUpEvent, PathPromptOptions, Pixels, Render,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, actions, canvas, div, point, prelude::*, px, size,
};
use marin_buffer::RingBuffer;
use marin_capture::{Meta, Target};
use marin_guide::Band;
use marin_source::{RecordedProgram, Service};

use captions::CaptionCache;
use enrich::EnrichTracker;
use guide_window::GuideWindow;
use library::LibraryWindow;
use logos::Logos;
use model::{Chrome, HoverZones};
use picker::{CaptureConfig, CaptureWindow};
use plugin_ui::PluginForms;
use plugins::Plugins;
use prefs::Prefs;
use settings::SettingsWindow;
use setup::SetupWindow;
use state::Settings;
use timeshift::{Goal, Timeline};
use marin_player_core::player::{CaptureReady, Command as PlayerCommand, CoreEvent, PlayerCore};
pub use marin_player_core::player::{GuideState, Live, file_window_title, probe_mirakurun};
use ui_plugins::UiPlugins;
use video::{Picture, fit, picture_of};

actions!(
    marin,
    [
        TogglePause,
        PrevChannel,
        NextChannel,
        Capture,
        ToggleRecording,
        ToggleAlwaysOnTop,
        ClosePanel,
        PrevFrame,
        NextFrame,
        BackSecond,
        ForwardSecond,
        SaveFrame,
        CopyFrame,
        CloseCapture,
        OpenFile,
        OpenLibrary,
        ToggleProgramInfo,
        PrevChapter,
        NextChapter
    ]
);
actions!(guide, [OpenGuide, CloseGuide, GuideUp, GuideDown, GuidePageUp, GuidePageDown, GuideLeft, GuideRight, GuideNow, NextBand, ToggleAnime, OpenSearch, SearchNext, CloseSearch]);

/// Dispatched by a user-assigned shortcut in the capture window to send the selected frame to a
/// specific sink plugin without writing a duplicate local file.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = marin, no_json)]
pub struct SendToSink {
    pub step: marin_plugin_host::StepRef,
}

/// Dispatched by a user-assigned shortcut, or a button in the player's plugin popover, to run a
/// command extension.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = marin, no_json)]
pub struct RunPluginCommand {
    pub step: marin_plugin_host::StepRef,
}

/// Dispatched by a user-assigned shortcut to toggle a plugin extension (processor, enricher,
/// overlay, panel, hook or chapter provider) on or off in the active pipeline.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = marin, no_json)]
pub struct TogglePluginStep {
    pub step: marin_plugin_host::StepRef,
}

/// What the player window opens on.
pub enum Origin {
    File(PathBuf),
    Mirakurun(Box<Live>),
}

pub struct Marin {
    /// What plays and the background work around it.
    pub core: PlayerCore<Picture>,
    pub ui_plugins: UiPlugins,
    pub enrich: EnrichTracker,
    pub plugin_panel_open: bool,
    pub overlay_menu_open: bool,
    pub program_info_open: bool,
    pub overlay_forms: PluginForms,
    pub logos: Logos,
    /// Hooks, chapter providers, the guide sent to plugins and command results.
    plugin_bridge: plugin_bridge::PluginBridge,
    current: Option<Picture>,
    pub focus: FocusHandle,
    pub chrome: Chrome,
    pub hover: HoverZones,
    pub unhovered_since: Option<Instant>,
    pub channels_open: bool,
    pub tracks_open: bool,
    caption_cache: CaptionCache,
    pub channel_band: Band,
    pub dragging_seek: bool,
    pub scrub_fraction: Option<f32>,
    pub seek_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub dragging_volume: bool,
    pub volume_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Tracks fullscreen transitions so macOS re-applies `always_on_top` after exiting fullscreen.
    was_fullscreen: bool,
    _observers: [Subscription; 2],
}

impl Marin {
    pub fn live(&self) -> Option<&Live> {
        self.core.live()
    }

    pub fn retry_tune(&mut self) {
        self.core.command(PlayerCommand::Retry);
    }

    pub fn is_busy_tuning(&self) -> bool {
        self.core.is_busy_tuning()
    }

    pub fn open_local_ts(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.core.command(PlayerCommand::OpenFile(path));
        cx.notify();
    }

    pub fn open_recorded(&mut self, program: RecordedProgram, cx: &mut Context<Self>) {
        self.core.command(PlayerCommand::OpenRecorded(Box::new(program)));
        cx.notify();
    }

    /// Asks for a `.ts` file and plays it.
    pub fn prompt_open_file(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("MPEG-TS ファイルを選択".into()) });
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            cx.update(|cx| open_local_ts_in_player(path, cx));
        })
        .detach();
    }

    pub fn open_guide(&mut self, cx: &mut Context<Self>) {
        if self.core.live().is_none() {
            return;
        }
        self.channels_open = false;
        let marin = cx.weak_entity();
        cx.defer(move |cx| {
            GuideWindow::open(marin, cx);
        });
    }

    pub fn open_library(&mut self, cx: &mut Context<Self>) {
        cx.defer(|cx| {
            LibraryWindow::open(cx);
        });
    }

    /// Follows a change to the settings from any window.
    fn prefs_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        topmost::set_always_on_top(window, prefs::get(cx).always_on_top);
        self.chrome.set_idle_hide(Duration::from_millis(u64::from(prefs::get(cx).clamped_controls_hide_ms())));
        self.core.set_settings(prefs::get(cx).clone());
    }

    pub fn toggle_pause(&mut self) {
        self.core.command(PlayerCommand::TogglePause);
    }

    pub fn toggle_mute(&mut self, cx: &mut App) {
        prefs::edit(cx, |s| s.muted = !s.muted);
    }

    pub fn toggle_always_on_top(&mut self, cx: &mut App) {
        prefs::edit(cx, |s| s.always_on_top = !s.always_on_top);
    }

    pub fn toggle_program_info(&mut self) {
        self.program_info_open = !self.program_info_open;
        if self.program_info_open {
            self.close_drawers_except_info();
        }
    }

    /// Closes the drawers and popovers that share the right side with the programme details.
    fn close_drawers_except_info(&mut self) {
        self.tracks_open = false;
        self.channels_open = false;
        self.overlay_menu_open = false;
        self.plugin_panel_open = false;
    }

    /// Closes the topmost open panel. Returns whether one was open.
    fn close_top_panel(&mut self) -> bool {
        for open in [&mut self.tracks_open, &mut self.overlay_menu_open, &mut self.channels_open, &mut self.plugin_panel_open, &mut self.program_info_open] {
            if *open {
                *open = false;
                return true;
            }
        }
        false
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
        use marin_plugin_host::World;
        let Some(manifest) = plugins::host(cx).and_then(|h| plugins::view(&h, &step.plugin)) else {
            return;
        };
        let Some(world) = manifest.extension(&step.extension).map(|e| e.world) else { return };
        if !matches!(world, World::Overlay | World::Panel | World::Chapter) {
            return;
        }
        let enabled_after = plugins::toggle_saved(cx, &manifest, step);
        match world {
            World::Panel => {
                self.plugin_panel_open = enabled_after;
                if self.plugin_panel_open {
                    self.tracks_open = false;
                    self.channels_open = false;
                    self.overlay_menu_open = false;
                    self.program_info_open = false;
                }
            }
            World::Chapter if enabled_after => self.refresh_plugin_chapters(cx),
            _ => {}
        }
        if let Some(ext) = manifest.extension(&step.extension) {
            self.set_notice(format!("{}: {}", ext.label, if enabled_after { "ON" } else { "OFF" }));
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

    /// Ends a seek-bar drag at the fraction it reached.
    fn finish_scrub(&mut self) {
        if let Some(frac) = self.scrub_fraction.take() {
            self.core.command(PlayerCommand::SeekFraction(frac));
        }
    }

    pub fn capture_meta(&self) -> Meta {
        self.core.capture_meta()
    }

    pub fn media_source(&self) -> Option<String> {
        self.core.media_source()
    }

    /// Shows `text` over the video for a few seconds.
    pub fn set_notice(&mut self, text: String) {
        self.show_notice(text, marin_plugin_host::types::NotifyLevel::Info);
    }

    pub fn show_notice(&mut self, text: String, level: marin_plugin_host::types::NotifyLevel) {
        self.core.command(PlayerCommand::Notify { text, level });
    }

    fn current_timeline(&self) -> Option<Timeline> {
        self.core.current_timeline()
    }

    pub fn playback_position_ms(&self) -> Option<(u64, u64)> {
        self.core.playback_position_ms()
    }

    pub fn toggle_recording(&mut self) {
        let series_hint = self.enrich.enrichment().and_then(|e| e.work.clone());
        self.core.command(PlayerCommand::ToggleRecording { series_hint });
    }

    pub fn recording_program_end(&self) -> Option<marin_guide::Millis> {
        self.core.recording_program_end()
    }

    pub fn seek_relative(&mut self, delta_secs: i64) {
        self.core.command(PlayerCommand::SeekRelative(delta_secs));
    }

    pub fn jump_chapter(&mut self, forward: bool) {
        self.core.command(PlayerCommand::JumpChapter { forward });
    }

    pub fn seek_to_chapter(&mut self, chapter: &marin_core::chapter::Chapter) {
        self.core.command(PlayerCommand::SeekChapter(chapter.clone()));
    }

    pub fn seek_timeshift(&mut self, goal: Goal) {
        self.core.command(PlayerCommand::SeekTimeshift(goal));
    }

    fn step_channel(&mut self, delta: isize) {
        self.core.command(PlayerCommand::StepChannel(delta));
    }

    pub fn select_service(&mut self, service: Service) {
        self.core.command(PlayerCommand::SelectService(service));
    }

    pub fn current_capture_snapshot(&self) -> Option<(Meta, RingBuffer, Target)> {
        self.core.current_capture_snapshot()
    }

    /// Decodes the session around the frame on screen on a background thread without pausing
    /// playback, then opens or updates the capture window when ready.
    pub fn capture(&mut self) {
        self.core.command(PlayerCommand::Capture);
    }

    pub fn capture_caption_track(&self) -> (Option<marin_ts::Pid>, u8) {
        self.core.capture_caption_track()
    }

    /// Reacts to what the core reports: the picture, the title, logos and the capture window.
    fn handle_core_events(&mut self, events: Vec<CoreEvent>, window: &mut Window, cx: &mut Context<Self>) {
        for event in events {
            match event {
                CoreEvent::PlaybackStopped => {
                    self.tracks_open = false;
                    self.caption_cache.clear(window);
                    if let Some(old) = self.current.take() {
                        let _ = window.drop_image(old.image);
                    }
                }
                CoreEvent::TitleChanged(title) => window.set_window_title(&title),
                CoreEvent::Opened { live: false } => self.refresh_plugin_chapters(cx),
                CoreEvent::Connected => {
                    if let Some(live) = self.core.live() {
                        self.logos = Logos::fetch(live.client.clone(), live.guide.services());
                    }
                }
                CoreEvent::ServiceChanged(service) => self.channel_band = Band::of(&service),
                CoreEvent::CaptureReady(ready) => {
                    let CaptureReady { session, meta, buffer, caption_pid, caption_language } = *ready;
                    let config = CaptureConfig { meta, buffer: Some(buffer), read_before: session.read_before(), caption_pid, caption_language, marin: cx.weak_entity() };
                    cx.defer(move |cx| {
                        CaptureWindow::open(session, config, cx);
                    });
                }
                event => self.handle_recording_event(event, cx),
            }
        }
    }

    fn handle_recording_event(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        use marin_plugin_host::types::PluginEvent;
        match event {
            CoreEvent::RecordingStarted { path } => plugin_bridge::emit(PluginEvent::RecordingStarted { path: path.display().to_string() }),
            CoreEvent::RecordingFinished { path, duration_ms } => {
                plugin_bridge::emit(PluginEvent::RecordingFinished { path: path.display().to_string(), duration_ms: Some(duration_ms) });
                cx.notify();
            }
            _ => {}
        }
    }

    /// Plays dropped `.ts` files; a dropped plugin archive opens the settings to install it.
    fn handle_drop(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if let Some(path) = paths.iter().find(|p| playback::is_ts_path(p)) {
            self.open_local_ts(path.clone(), cx);
            return;
        }
        if paths.first().is_some_and(|p| marin_plugin_host::install::looks_like_plugin(p)) {
            let (marin, paths) = (cx.weak_entity(), paths.to_vec());
            cx.defer(move |cx| {
                if let Some(settings) = SettingsWindow::open(marin, cx) {
                    let _ = settings.update(cx, |settings, _, cx| settings.install_dropped(&paths, cx));
                }
            });
        }
    }
}

impl Render for Marin {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame_start = Instant::now();
        let events = self.core.tick(frame_start);
        self.handle_core_events(events, window, cx);
        plugins::poll(cx);
        self.logos.poll();
        let is_fullscreen = window.is_fullscreen();
        if self.was_fullscreen && !is_fullscreen && prefs::get(cx).always_on_top {
            topmost::set_always_on_top(window, true);
        }
        self.was_fullscreen = is_fullscreen;
        let mut fresh = false;
        if let Some(picture) = self.core.present() {
            fresh = true;
            if let Some(old) = self.current.replace(picture) {
                let _ = window.drop_image(old.image);
            }
        }
        window.request_animation_frame();

        let paused = self.core.view().paused;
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
        if !self.program_info_open {
            self.hover.program_info = false;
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
            || self.program_info_open
            || paused;
        let held = self.hover.any() || modal_held;
        if !self.chrome.tick_leave(frame_start, self.unhovered_since, modal_held)
            && self.chrome.tick(frame_start, held)
            && self.unhovered_since.is_none()
            && window.is_window_hovered()
        {
            cursor::hide_until_mouse_moves();
        }

        let host = plugins::host(cx);
        let settings_gen = plugins::settings_generation();
        let pipeline_cfg = prefs::get(cx).pipeline.clone();
        if !pipeline_cfg.enrichers.is_empty() {
            let program_info = self.current_program_info();
            self.enrich.poll(host.as_ref(), &pipeline_cfg.enrichers, &program_info, settings_gen);
        } else {
            self.enrich.poll(host.as_ref(), &[], &marin_plugin_host::types::ProgramInfo::default(), settings_gen);
        }
        let ctx = if self.ui_plugins.wants_context(&pipeline_cfg, settings_gen) { self.current_player_context() } else { marin_plugin_host::types::PlayerContext::default() };
        self.ui_plugins.poll(host.as_ref(), &pipeline_cfg, &ctx, settings_gen);
        self.poll_plugins(host.as_ref(), cx);

        let picture = self.current.as_ref().map(|p| (p.image.clone(), p.aspect));
        let upload = self.core.meter().upload.clone();
        let caption_layer = if prefs::get(cx).captions {
            let aspect = picture.as_ref().map(|(_, a)| *a).unwrap_or(16.0 / 9.0);
            let viewport = Bounds { origin: point(px(0.), px(0.)), size: window.viewport_size() };
            let target = fit(viewport, aspect);
            let font = prefs::effective_caption_font(prefs::get(cx)).map(str::to_owned);
            self.core
                .tuned()
                .and_then(|t| t.head.player.caption())
                .and_then(|screen| captions::render_caption_with_font(&screen, target, &mut self.caption_cache, font.as_deref(), window))
        } else {
            None
        };
        let timeline = self.current_timeline();
        let overlay_layer = self.ui_plugins.render_overlays();
        let chrome_overlay = self.render_chrome(frame_start, timeline, window, cx);
        let track_menu = self.render_track_menu(cx);
        let overlay_menu = self.render_overlay_menu(cx);
        let drawer = self.render_channel_drawer(cx);
        let info_panel = self.program_info_open.then(|| self.render_program_info_panel(cx));
        let plugin_drawer = if self.plugin_panel_open {
            let on_close = cx.listener(|this, _, _, _| this.plugin_panel_open = false);
            let on_hover = cx.listener(|this, hovered, _, _| this.hover.plugin_panel = *hovered);
            self.ui_plugins.render_plugin_panel(on_close, on_hover, cx)
        } else {
            None
        };
        let empty_status = self.current.is_none().then(|| self.render_empty_status(cx)).flatten();
        let corner = self.render_corner();

        theme::apply_ui_font(div(), prefs::get(cx))
            .id("marin-root")
            .size_full()
            .relative()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .key_context("Player")
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.handle_drop(paths.paths(), cx)))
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
                    this.finish_scrub();
                }
                if this.dragging_volume {
                    this.dragging_volume = false;
                    prefs::save(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TogglePause, _, _| this.toggle_pause()))
            .on_action(cx.listener(|this, _: &PrevChannel, _, _| this.step_channel(-1)))
            .on_action(cx.listener(|this, _: &NextChannel, _, _| this.step_channel(1)))
            .on_action(cx.listener(|this, _: &Capture, _, _| this.capture()))
            .on_action(cx.listener(|this, _: &ToggleRecording, _, _| this.toggle_recording()))
            .on_action(cx.listener(|this, _: &ToggleAlwaysOnTop, _, cx| this.toggle_always_on_top(cx)))
            .on_action(cx.listener(|this, ev: &TogglePluginStep, _, cx| this.handle_toggle_plugin_step(&ev.step, cx)))
            .on_action(cx.listener(|this, ev: &RunPluginCommand, _, cx| this.run_plugin_command(&ev.step, cx)))
            .on_action(cx.listener(|this, _: &ClosePanel, _, _| {
                this.close_top_panel();
            }))
            .on_action(cx.listener(|this, _: &OpenGuide, _, cx| this.open_guide(cx)))
            .on_action(cx.listener(|this, _: &OpenLibrary, _, cx| this.open_library(cx)))
            .on_action(cx.listener(|this, _: &OpenFile, _, cx| this.prompt_open_file(cx)))
            .on_action(cx.listener(|this, _: &ToggleProgramInfo, _, _| this.toggle_program_info()))
            .on_action(cx.listener(|this, _: &PrevChapter, _, _| this.jump_chapter(false)))
            .on_action(cx.listener(|this, _: &NextChapter, _, _| this.jump_chapter(true)))
            .child(
                div()
                    .id("video-surface")
                    .relative()
                    .size_full()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &gpui::MouseDownEvent, window, cx| {
                        // A click on the video takes focus back from a plugin panel's text field,
                        // so the player's shortcuts work again.
                        window.focus(&this.focus, cx);
                        if ev.click_count >= 2 {
                            window.toggle_fullscreen();
                        } else {
                            this.close_top_panel();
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
            .children(info_panel)
            .children(plugin_drawer)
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
        let _ = handle.update(cx, |marin, window, _| {
            marin.select_service(service);
            window.activate_window();
        });
    }
}

pub fn open_local_ts_in_player(path: PathBuf, cx: &mut App) {
    if let Some(handle) = cx.windows().into_iter().find_map(|w| w.downcast::<Marin>()) {
        let _ = handle.update(cx, |marin, window, cx| {
            marin.open_local_ts(path, cx);
            window.activate_window();
        });
    }
}

pub fn open_recorded_in_player(program: RecordedProgram, cx: &mut App) {
    if let Some(handle) = cx.windows().into_iter().find_map(|w| w.downcast::<Marin>()) {
        let _ = handle.update(cx, |marin, window, cx| {
            marin.open_recorded(program, cx);
            window.activate_window();
        });
    }
}

pub fn connect_mirakurun(url: &str, want_service: Option<&str>, launched: Instant) -> Result<(Live, Logos), String> {
    let live = Live::connect(url, want_service, launched)?;
    let logos = Logos::fetch(live.client.clone(), live.guide.services());
    Ok((live, logos))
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
    let (mirakurun, file) = match origin {
        Origin::Mirakurun(live) => (Some(live), None),
        Origin::File(path) => (None, Some(path)),
    };
    let channel_band = mirakurun.as_ref().map_or(Band::GR, |live| Band::of(&live.service));
    let initial_title = match (&mirakurun, &file) {
        (_, Some(path)) => file_window_title(path),
        (Some(live), None) if !live.service.name.is_empty() => format!("{} - marin", live.service.name),
        _ => "marin".into(),
    };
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
            let core = PlayerCore::new(Arc::new(|frame| picture_of(&frame)), prefs::get(cx).clone(), mirakurun, launched);
            let mut marin = Marin {
                core,
                ui_plugins: UiPlugins::new(),
                enrich: EnrichTracker::new(),
                plugin_panel_open: false,
                overlay_menu_open: false,
                program_info_open: false,
                overlay_forms: PluginForms::new(),
                logos,
                plugin_bridge: plugin_bridge::PluginBridge::default(),
                current: None,
                focus,
                chrome: Chrome::hidden_with(now, Duration::from_millis(u64::from(prefs::get(cx).clamped_controls_hide_ms()))),
                hover: HoverZones::default(),
                unhovered_since: None,
                channels_open: false,
                tracks_open: false,
                caption_cache: CaptionCache::default(),
                channel_band,
                dragging_seek: false,
                scrub_fraction: None,
                seek_bounds: Rc::default(),
                dragging_volume: false,
                volume_bounds: Rc::default(),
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
            match file {
                Some(path) => marin.open_local_ts(path, cx),
                None => marin.core.command(PlayerCommand::Tune),
            }
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let reaped = this.update(cx, |this, cx| {
                        for event in this.core.tick_recording() {
                            this.handle_recording_event(event, cx);
                        }
                    });
                    if reaped.is_err() {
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
    let plugins = Plugins::load(settings.enabled_plugins.clone());
    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        prefs::init(settings, out_override, cx);
        cx.set_global(plugins);
        keymap::install(cx);
        cx.on_app_quit(|cx| {
            plugins::dispose_all(cx);
            async {}
        })
        .detach();
        // The run ends with the player, or with the setup window when it closes without one.
        cx.on_window_closed(|cx, _| {
            let running = cx.windows().iter().any(|w| w.downcast::<Marin>().is_some() || w.downcast::<SetupWindow>().is_some());
            if !running {
                plugins::dispose_all(cx);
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
}
