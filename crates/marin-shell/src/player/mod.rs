//! The player window: the video component under the chrome bars, the side panels, the notice
//! and the status. It draws the core's snapshots and sends the core commands.

mod chrome;
mod menu;
mod panels;
pub(crate) mod quick;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use marin_player_core::keymap::Command as Key;
use marin_player_core::model::{Chrome, HoverZones};
use marin_player_core::player::Command;
use marin_player_core::state::ToolbarItem;
use nsh_core::element::Answer;
use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::prelude::*;
use nsh_engine::{HostChannel, Root};

use crate::core::CoreHandle;
use crate::present::Snapshot;
use crate::video::{self, VideoLink};
use crate::windows::{self, AppView, Screen, WindowSpec};

pub const KIND: &str = "player";

static CORE: OnceLock<CoreHandle> = OnceLock::new();

pub(crate) fn core() -> &'static CoreHandle {
    CORE.get().expect("the player screen sets the core")
}

pub struct PlayerScreen {
    core: CoreHandle,
    title: String,
    link: Mutex<Option<VideoLink>>,
}

impl PlayerScreen {
    pub fn new(core: CoreHandle, title: String) -> Self {
        Self { core, title, link: Mutex::new(None) }
    }
}

impl Screen for PlayerScreen {
    fn spec(&self) -> WindowSpec {
        WindowSpec { kind: KIND, title: self.title.clone(), size: (1120., 630.), min_size: (480., 270.), keeps_app: true, hidden_title: true, standard_title_bar: false, own_caption: true }
    }

    fn load(&self, view: &AppView, host: &HostChannel) {
        let _ = CORE.set(self.core.clone());
        *self.link.lock().unwrap() = Some(video::attach(view, self.core.clone()));
        #[cfg(feature = "js")]
        if let Some(plugins) = crate::plugins::host() {
            plugins.subscribe(KIND, host.clone());
        }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    None,
    Tracks,
    Channels,
    Info,
    #[cfg_attr(not(feature = "js"), allow(dead_code))]
    Plugins,
}

#[derive(Clone, Copy)]
pub struct Ui {
    pub snap: Signal<Arc<Snapshot>>,
    pub opacity: Signal<f32>,
    pub panel: Signal<Panel>,
    pub scrub: Signal<Option<f32>>,
    pub dragging: Signal<bool>,
    /// Where the right-click menu was opened, while it is open.
    pub menu: Signal<Option<(f32, f32)>>,
    pub size: Signal<(f32, f32)>,
    #[cfg(feature = "js")]
    pub plugins: Signal<Arc<crate::plugins::Listing>>,
    /// The window root's owner. Native menus open under it: one opened under the bars would
    /// close when the bars fade out or rebuild.
    owner: Owner,
    /// Native menus open now; the chrome stays up while any is.
    popups: Signal<u32>,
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

    /// Opens a native menu below the pressed control.
    pub fn popup_at_press(self, items: Vec<MenuItem>, e: &PressEvent, height: f32) {
        self.popup(|| crate::kit::popup_below_press(items, e, height));
    }

    /// Opens a native menu with its top-left corner at `at`.
    pub fn popup_menu_at(self, items: Vec<MenuItem>, at: Point<Points>) {
        self.popup(|| popup_menu_at(items, at));
    }

    fn popup(self, open: impl FnOnce() -> Answer<()>) {
        self.owner.run(|| {
            let closed = open();
            self.popups.update(|n| *n += 1);
            drop(spawn(async move {
                closed.await;
                self.popups.update(|n| *n = n.saturating_sub(1));
            }));
        });
    }

    fn pointer_moved(self) {
        self.unhovered_since.replace(None);
        self.chrome.with(|c| c.pointer_moved(Instant::now()));
    }

    /// Advances the chrome's timers and publishes its opacity.
    fn tick(self) {
        let now = Instant::now();
        let paused = self.snap.with_untracked(|s| s.paused);
        let modal = self.dragging.get_untracked()
            || self.panel.get_untracked() != Panel::None
            || self.menu.with_untracked(Option::is_some)
            || self.popups.get_untracked() > 0
            || paused;
        let held = self.hover.with(|h| h.any()) || modal;
        let unhovered = self.unhovered_since.get();
        let hid = self.chrome.with(|c| !c.tick_leave(now, unhovered, modal) && c.tick(now, held));
        if hid && unhovered.is_none() {
            windows::hide_cursor_until_moved();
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

    pub fn run(self, key: Key) {
        println!("key: {key:?}");
        let core = core();
        match key {
            Key::TogglePause => core.command(Command::TogglePause),
            Key::PrevChannel => core.command(Command::StepChannel(-1)),
            Key::NextChannel => core.command(Command::StepChannel(1)),
            Key::Capture => core.command(Command::Capture),
            Key::QuickCapture => core.send(crate::core::Msg::QuickCapture { copy_only: false }),
            Key::QuickCopy => core.send(crate::core::Msg::QuickCapture { copy_only: true }),
            Key::ToggleRecording => core.command(Command::ToggleRecording { series_hint: crate::plugins::recording_series() }),
            Key::ToggleAlwaysOnTop => core.edit(true, |s| s.always_on_top = !s.always_on_top),
            Key::OpenFile => open_file(),
            Key::OpenSettings => crate::settings::open(core.clone(), crate::settings::model::Category::Appearance),
            Key::ToggleProgramInfo => self.toggle(Panel::Info),
            Key::PrevChapter => core.command(Command::JumpChapter { forward: false }),
            Key::NextChapter => core.command(Command::JumpChapter { forward: true }),
            Key::ClosePanel => {
                self.menu.set(None);
                self.panel.set(Panel::None);
            }
            Key::OpenGuide => crate::guide::open(core),
            Key::OpenLibrary => crate::library::open(core.clone()),
            _ => {}
        }
    }
}

pub fn open_file() {
    windows::pick_ts_file(|path| core().command(Command::OpenFile(path)));
}

#[component]
pub fn Player() -> impl IntoElement {
    let ui = Ui {
        snap: signal(core().snapshot()),
        opacity: signal(0.0),
        panel: signal(Panel::None),
        scrub: signal(None),
        dragging: signal(false),
        menu: signal(None),
        size: signal((0., 0.)),
        #[cfg(feature = "js")]
        plugins: signal(crate::plugins::drawer::listing()),
        owner: Owner::current(),
        popups: signal(0),
        chrome: stored(Chrome::hidden_with(Instant::now(), Duration::from_millis(2500))),
        hover: stored(HoverZones::default()),
        unhovered_since: stored(None),
    };
    on_host_event("core", move |_| ui.snap.set(core().snapshot()));
    #[cfg(feature = "js")]
    on_host_event("plugins", move |_| ui.plugins.set(crate::plugins::drawer::listing()));
    on_host_event("run", move |e| {
        if let Ok(key) = serde_json::from_value::<Key>(e.clone()) {
            ui.run(key);
        }
    });
    set_interval(Duration::from_millis(16), move || ui.tick());

    let hide_ms = ui.read(|s| s.prefs.hide_ms);
    effect(move || {
        let ms = hide_ms.get();
        ui.chrome.with(|c| c.set_idle_hide(Duration::from_millis(ms)));
    });
    let title = ui.read(|s| s.window_title.clone());
    effect(move || {
        windows::set_title(KIND, title.get());
    });
    let on_top = ui.read(|s| s.prefs.always_on_top);
    effect(move || {
        let on_top = on_top.get();
        println!("window: always_on_top={on_top}");
        windows::set_on_top(KIND, on_top);
    });
    let toolbar = ui.read(|s| s.prefs.toolbar.clone());
    effect(move || {
        let shown = toolbar.get();
        let stale = match ui.panel.get_untracked() {
            Panel::Tracks => !shown.contains(&ToolbarItem::Tracks),
            Panel::Channels => !shown.contains(&ToolbarItem::Channels),
            Panel::Info => !shown.contains(&ToolbarItem::Info),
            Panel::Plugins => !shown.contains(&ToolbarItem::Plugins),
            Panel::None => false,
        };
        if stale {
            ui.panel.set(Panel::None);
        }
    });
    let no_tracks = ui.read(|s| s.tracks.is_empty());
    effect(move || {
        if no_tracks.get() && ui.panel.get() == Panel::Tracks {
            ui.panel.set(Panel::None);
        }
    });
    let keys = ui.read(|s| s.prefs.keys.clone());

    crate::theme::with_ui_font(view())
        .size_full()
        .bg(rgb(0x000000))
        .on_layout(move |b: &Bounds<Points>| ui.size.set((b.size.width.0, b.size.height.0)))
        .on_context_menu(move |e: &ContextMenuEvent| ui.menu.set(Some((e.page_position.x.0, e.page_position.y.0))))
        .on_mouse_move(move |_: &MouseEvent| ui.pointer_moved())
        .on_mouse_up(move |e: &MouseEvent| {
            if let Some(key) = keys.with_untracked(|k| crate::keys::mouse_up(k, e)) {
                ui.run(key);
            } else {
                plugin_mouse_up(ui, e);
            }
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            ui.hover.with(|h| h.clear());
            ui.unhovered_since.with(|u| *u = Some(u.unwrap_or_else(Instant::now)));
        })
        .child(dynamic(move || {
            keys.with(|k| crate::keys::bind(k, move |key| ui.run(key)));
            view()
        }))
        .child(plugin_keys(ui))
        .child(native(video::NAME).absolute().inset_0())
        .child(
            view().absolute().inset_0().on_press_down(move |e: &PressEvent| {
                if e.clicks >= 2 {
                    windows::toggle_fullscreen(KIND);
                } else {
                    ui.panel.set(Panel::None);
                }
            }),
        )
        .child(panels::status(ui))
        .child(chrome::bars(ui))
        .child(panels::track_menu(ui))
        .child(panels::channel_drawer(ui))
        .child(panels::program_info(ui))
        .child(plugin_drawer(ui))
        .child(panels::corner(ui))
        .child(menu::context_menu(ui))
}

#[cfg(feature = "js")]
use crate::plugins::drawer::{bind as plugin_keys, drawer as plugin_drawer, mouse_up as plugin_mouse_up};

#[cfg(not(feature = "js"))]
fn plugin_keys(_: Ui) -> Option<AnyElement> {
    None
}

#[cfg(not(feature = "js"))]
fn plugin_mouse_up(_: Ui, _: &MouseEvent) {}

#[cfg(not(feature = "js"))]
use plugin_keys as plugin_drawer;
