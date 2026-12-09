//! The player window: the video component under the chrome bars, the side panels, the notice
//! and the status. It draws the core's snapshots and sends the core commands.

mod chrome;
mod panels;

use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use marin_player_core::keymap::Command as Key;
use marin_player_core::model::{Chrome, HoverZones};
use marin_player_core::player::Command;
use nsh_core::prelude::*;
use nsh_engine::HostChannel;
use nsh_platform_macos::{AppView, Root};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSCursor, NSFloatingWindowLevel, NSNormalWindowLevel, NSOpenPanel};
use objc2_foundation::NSString;

use crate::core::CoreHandle;
use crate::present::Snapshot;
use crate::video::{self, DisplayLink, VideoComponent};
use crate::windows::{self, Screen, WindowSpec};

const KIND: &str = "player";
const VIDEO: &str = "marin-video";

static CORE: OnceLock<CoreHandle> = OnceLock::new();

fn core() -> &'static CoreHandle {
    CORE.get().expect("the player screen sets the core")
}

pub struct PlayerScreen {
    core: CoreHandle,
    title: String,
    link: Mutex<Option<DisplayLink>>,
}

impl PlayerScreen {
    pub fn new(core: CoreHandle, title: String) -> Self {
        Self { core, title, link: Mutex::new(None) }
    }
}

impl Screen for PlayerScreen {
    fn spec(&self) -> WindowSpec {
        WindowSpec { kind: KIND, title: self.title.clone(), size: (1120., 630.), min_size: (480., 270.), keeps_app: true, full_size_content: true }
    }

    fn load(&self, view: &AppView, host: &HostChannel) {
        let _ = CORE.set(self.core.clone());
        let mtm = MainThreadMarker::new().expect("main thread");
        let screen = video::screen().expect("Metal");
        let component = screen.clone();
        view.register_component(VIDEO, Rc::new(move |_| Box::new(VideoComponent::new(mtm, component.clone()))));
        *self.link.lock().unwrap() = Some(video::start(self.core.clone(), screen));
        let host = host.clone();
        self.core.subscribe(move || {
            let _ = host.send("core", nsh_core::JsonValue::Null);
        });
        view.load(Root::of::<Player>().into());
    }

    fn closed(&self) {
        self.link.lock().unwrap().take();
    }
}

/// Which side panel is open; one at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    None,
    Tracks,
    Channels,
    Info,
}

/// The player window's state on the engine thread.
#[derive(Clone, Copy)]
pub struct Ui {
    pub snap: Signal<Arc<Snapshot>>,
    pub opacity: Signal<f32>,
    pub panel: Signal<Panel>,
    pub scrub: Signal<Option<f32>>,
    pub dragging: Signal<bool>,
    chrome: Stored<Chrome>,
    hover: Stored<HoverZones>,
    unhovered_since: Stored<Option<Instant>>,
}

impl Ui {
    pub fn read<R: PartialEq + 'static>(self, f: impl Fn(&Snapshot) -> R + 'static) -> Memo<R> {
        computed(move || self.snap.with(|s| f(s)))
    }

    pub fn toggle(self, panel: Panel) {
        self.panel.update(|p| *p = if *p == panel { Panel::None } else { panel });
        println!("ui: panel {:?}", self.panel.get_untracked());
    }

    pub fn hover(self, zone: fn(&mut HoverZones) -> &mut bool) -> impl Fn(bool) + Clone + 'static {
        move |on| self.hover.with(|h| *zone(h) = on)
    }

    fn pointer_moved(self) {
        self.unhovered_since.replace(None);
        self.chrome.with(|c| c.pointer_moved(Instant::now()));
    }

    /// Advances the chrome's timers and publishes its opacity.
    fn tick(self) {
        let now = Instant::now();
        let paused = self.snap.with_untracked(|s| s.paused);
        let modal = self.dragging.get_untracked() || self.panel.get_untracked() != Panel::None || paused;
        let held = self.hover.with(|h| h.any()) || modal;
        let unhovered = self.unhovered_since.get();
        let hid = self.chrome.with(|c| !c.tick_leave(now, unhovered, modal) && c.tick(now, held));
        if hid && unhovered.is_none() {
            windows::on_main(|_| NSCursor::setHiddenUntilMouseMoves(true));
        }
        let shown = self.chrome.with(|c| c.shown());
        if !shown {
            self.hover.with(|h| {
                h.top = false;
                h.bottom = false;
            });
        }
        let opacity = self.chrome.with(|c| c.opacity(now));
        self.opacity.set((opacity * 100.0).round() / 100.0);
    }

    /// Runs a player shortcut.
    pub fn run(self, key: Key) {
        println!("key: {key:?}");
        let core = core();
        match key {
            Key::TogglePause => core.command(Command::TogglePause),
            Key::PrevChannel => core.command(Command::StepChannel(-1)),
            Key::NextChannel => core.command(Command::StepChannel(1)),
            Key::Capture => core.command(Command::Capture),
            Key::ToggleRecording => core.command(Command::ToggleRecording { series_hint: None }),
            Key::ToggleAlwaysOnTop => core.edit(true, |s| s.always_on_top = !s.always_on_top),
            Key::OpenFile => open_file(),
            Key::ToggleProgramInfo => self.toggle(Panel::Info),
            Key::PrevChapter => core.command(Command::JumpChapter { forward: false }),
            Key::NextChapter => core.command(Command::JumpChapter { forward: true }),
            Key::ClosePanel => self.panel.set(Panel::None),
            Key::OpenGuide => not_ported("番組表"),
            Key::OpenLibrary => not_ported("ライブラリ"),
            _ => {}
        }
    }
}

/// A screen another task ports: says so over the video.
pub fn not_ported(name: &str) {
    core().command(Command::Notify { text: format!("{name}はまだ移植されていません"), level: marin_player_core::player::NotifyLevel::Info });
}

/// Asks for a `.ts` file and plays it.
pub fn open_file() {
    windows::on_main(|mtm| {
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        panel.setMessage(Some(&NSString::from_str("MPEG-TS ファイルを選択")));
        if panel.runModal() != 1 {
            return;
        }
        let path = panel.URLs().firstObject().and_then(|u| u.path()).map(|p| p.to_string());
        if let Some(path) = path {
            core().command(Command::OpenFile(path.into()));
        }
    });
}

#[component]
pub fn Player() -> impl IntoElement {
    let ui = Ui {
        snap: signal(core().snapshot()),
        opacity: signal(0.0),
        panel: signal(Panel::None),
        scrub: signal(None),
        dragging: signal(false),
        chrome: stored(Chrome::hidden_with(Instant::now(), Duration::from_millis(2500))),
        hover: stored(HoverZones::default()),
        unhovered_since: stored(None),
    };
    on_host_event("core", move |_| ui.snap.set(core().snapshot()));
    set_interval(Duration::from_millis(16), move || ui.tick());

    let hide_ms = ui.read(|s| s.prefs.hide_ms);
    effect(move || {
        let ms = hide_ms.get();
        ui.chrome.with(|c| c.set_idle_hide(Duration::from_millis(ms)));
    });
    let title = ui.read(|s| s.window_title.clone());
    effect(move || {
        let title = title.get();
        windows::on_main(move |_| {
            windows::with(KIND, |w| w.setTitle(&NSString::from_str(&title)));
        });
    });
    let on_top = ui.read(|s| s.prefs.always_on_top);
    effect(move || {
        let on_top = on_top.get();
        println!("window: always_on_top={on_top}");
        windows::on_main(move |_| {
            windows::with(KIND, |w| w.setLevel(if on_top { NSFloatingWindowLevel } else { NSNormalWindowLevel }));
        });
    });
    let keys = ui.read(|s| s.prefs.keys.clone());

    view()
        .size_full()
        .bg(rgb(0x000000))
        .on_mouse_move(move |_: &MouseEvent| ui.pointer_moved())
        .on_mouse_leave(move |_: &MouseEvent| {
            ui.hover.with(|h| h.clear());
            ui.unhovered_since.with(|u| *u = Some(u.unwrap_or_else(Instant::now)));
        })
        .child(dynamic(move || {
            keys.with(|k| crate::keys::bind(k, move |key| ui.run(key)));
            view()
        }))
        .child(native(VIDEO).absolute().inset_0())
        .child(
            view().absolute().inset_0().on_press_down(move |e: &PressEvent| {
                if e.clicks >= 2 {
                    windows::on_main(|_| {
                        windows::with(KIND, |w| w.toggleFullScreen(None));
                    });
                } else {
                    ui.panel.set(Panel::None);
                }
            }),
        )
        .child(panels::status(ui))
        .child(chrome::bars(ui))
        .child(panels::corner(ui))
        .child(panels::track_menu(ui))
        .child(panels::channel_drawer(ui))
        .child(panels::program_info(ui))
}
