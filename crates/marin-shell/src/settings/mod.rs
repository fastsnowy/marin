//! The settings window: one instance, a sidebar of pages and a scrolling pane for the page picked.
//! It shows the core's settings and changes them through the core thread, which applies them to
//! the player (`PlayerCore::set_settings`) and saves them.

mod fonts;
mod keyboard;
pub mod model;
mod pages;
#[cfg(feature = "js")]
mod plugins;
pub mod rows;
pub mod server;

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use marin_player_core::state::Settings;
use nsh_core::JsonValue;
use nsh_core::element::scroll;
use nsh_core::prelude::*;
use nsh_engine::{HostChannel, Root};

use crate::core::{CoreHandle, SettingsView};
use crate::icons::icon;
use crate::theme::{ACCENT, ACCENT_SOFT, BORDER, CAPTION, CONTENT_BG, TEXT, TEXT_2, TEXT_3, TITLE, c};
use crate::windows::{self, AppView, Screen, TITLE_BAR, WindowSpec};
use model::{Category, FontTarget, Shortcut};
use rows::Probe;
use server::ServerField;

pub const KIND: &str = "settings";

/// The capture folder used while none is set, as field placeholder.
pub static CAPTURE_DIR: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| marin_capture::default_dir().display().to_string());
const SIDEBAR_BG: u32 = 0x111318FF;
const SIDEBAR_W: f32 = 224.;
const CONTENT_MAX_W: f32 = 720.;

struct Context {
    core: CoreHandle,
    host: HostChannel,
    page: Category,
}

static CONTEXT: Mutex<Option<Context>> = Mutex::new(None);

fn core() -> CoreHandle {
    CONTEXT.lock().unwrap().as_ref().expect("set on load").core.clone()
}

/// Opens the settings window on `page`, or brings the open one forward and switches to `page`.
/// From any thread.
pub fn open(core: CoreHandle, page: Category) {
    windows::on_main(move || {
        if windows::raise(KIND) {
            let host = CONTEXT.lock().unwrap().as_mut().map(|c| {
                c.page = page;
                c.host.clone()
            });
            if let Some(host) = host {
                let _ = host.send("page", JsonValue::String(format!("{page:?}")));
            }
        } else {
            println!("settings: open {page:?}");
            windows::open(SettingsScreen { core, page });
        }
    });
}

/// The settings window as plugins see it, while it is open.
#[cfg(feature = "js")]
pub fn window_state() -> Option<marin_plugins::api::SettingsWindow> {
    let open = CONTEXT.lock().unwrap().is_some();
    open.then(|| marin_plugins::api::SettingsWindow { always_on_top: windows::on_top(KIND) })
}

/// Shows what an update check found in the open settings window: the 情報 page's line and the
/// sidebar's badge. From any thread.
#[cfg(feature = "js")]
pub fn show_update(update: &marin_plugins::api::AppUpdate) {
    let host = CONTEXT.lock().unwrap().as_ref().map(|c| c.host.clone());
    if let Some(host) = host {
        let _ = host.send("update", JsonValue::Array(vec![update.available.into(), crate::update::summary(update).into()]));
    }
}

struct SettingsScreen {
    core: CoreHandle,
    page: Category,
}

impl Screen for SettingsScreen {
    fn spec(&self) -> WindowSpec {
        WindowSpec { kind: KIND, title: "設定".into(), size: (880., 620.), min_size: (680., 480.), keeps_app: false, hidden_title: false, standard_title_bar: false, own_caption: false }
    }

    fn load(&self, view: &AppView, host: &HostChannel) {
        *CONTEXT.lock().unwrap() = Some(Context { core: self.core.clone(), host: host.clone(), page: self.page });
        #[cfg(feature = "js")]
        if let Some(plugins) = crate::plugins::host() {
            plugins.subscribe(KIND, host.clone());
        }
        let events = host.clone();
        self.core.subscribe_keyed(KIND, move || {
            let _ = events.send("core", JsonValue::Null);
        });
        view.load(Root::of::<SettingsRoot>().into());
    }

    fn closed(&self) {
        println!("settings: closed");
        self.core.unsubscribe(KIND);
        CONTEXT.lock().unwrap().take();
    }
}

fn edit(f: impl FnOnce(&mut Settings) + Send + 'static) {
    core().edit(true, f);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Test {
    Mirakurun,
    EpgStation,
    KonomiTv,
    Update,
}

impl Test {
    fn name(self) -> &'static str {
        match self {
            Test::Mirakurun => "mirakurun",
            Test::EpgStation => "epgstation",
            Test::KonomiTv => "konomitv",
            Test::Update => "update",
        }
    }
}

/// Runs a connection test off the engine thread; its result comes back as the `probe` event.
fn probe(test: Test, work: impl FnOnce() -> Result<String, String> + Send + 'static) {
    let host = CONTEXT.lock().unwrap().as_ref().expect("set on load").host.clone();
    std::thread::spawn(move || {
        let result = work();
        println!("settings: probe {} {result:?}", test.name());
        let (ok, msg) = match result {
            Ok(m) => (true, m),
            Err(m) => (false, m),
        };
        let _ = host.send("probe", JsonValue::Array(vec![test.name().into(), ok.into(), msg.into()]));
    });
}

#[derive(Clone, Copy)]
pub struct State {
    view: Signal<Arc<SettingsView>>,
    page: Signal<Category>,
    server: ServerField,
    connection: Signal<Probe>,
    epgstation: (Signal<String>, Signal<Probe>),
    konomitv: (Signal<String>, Signal<Probe>),
    update: Signal<Probe>,
    /// Whether the last update check found a newer release.
    update_available: Signal<bool>,
    buffer_dir: Signal<String>,
    record_dir: Signal<String>,
    capture_dir: Signal<String>,
    template: Signal<String>,
    fonts: Signal<Option<Rc<Vec<String>>>>,
    font_picker: Signal<Option<FontTarget>>,
    font_search: Signal<String>,
    /// The command the ホットキー page is recording a key for.
    recording: Signal<Option<Shortcut>>,
    /// The window's root owner: a popup menu shown under it survives a refresh of the view that
    /// opened it.
    #[cfg(feature = "js")]
    owner: Owner,
    #[cfg(feature = "js")]
    plugins: plugins::PageState,
}

impl State {
    fn read<R: PartialEq + 'static>(self, f: impl Fn(&Settings) -> R + 'static) -> Memo<R> {
        computed(move || self.view.with(|v| f(&v.settings)))
    }

    fn go_to(self, page: Category) {
        if self.page.get_untracked() != page {
            println!("settings: page {page:?}");
            self.page.set(page);
            self.recording.set(None);
            self.font_picker.set(None);
        }
    }

    fn probe_of(self, test: Test) -> Signal<Probe> {
        match test {
            Test::Mirakurun => self.connection,
            Test::EpgStation => self.epgstation.1,
            Test::KonomiTv => self.konomitv.1,
            Test::Update => self.update,
        }
    }
}

fn path_text(path: Option<&std::path::PathBuf>) -> String {
    path.map(|p| p.display().to_string()).unwrap_or_default()
}

/// What each text field shows for `view`, in the order of [`State::text_fields`].
fn field_texts(view: &SettingsView) -> [String; 7] {
    let s = &view.settings;
    [
        s.mirakurun.clone().or_else(|| view.playing.clone()).unwrap_or_default(),
        s.effective_epgstation_url().unwrap_or_default().to_owned(),
        s.effective_konomitv_url().unwrap_or_default().to_owned(),
        path_text(s.buffer_dir.as_ref()),
        path_text(s.record_dir.as_ref()),
        path_text(s.capture_dir.as_ref()),
        s.file_name_template.clone(),
    ]
}

impl State {
    fn text_fields(self) -> [Signal<String>; 7] {
        [self.server.url, self.epgstation.0, self.konomitv.0, self.buffer_dir, self.record_dir, self.capture_dir, self.template]
    }

    /// Shows settings changed elsewhere (a plugin, another window) in the text fields, except in
    /// one holding an edit not yet saved.
    fn follow_fields(self, old: &SettingsView, new: &SettingsView) {
        for ((field, old), new) in self.text_fields().into_iter().zip(field_texts(old)).zip(field_texts(new)) {
            if old != new && field.with_untracked(|t| *t == old) {
                field.set(new);
            }
        }
    }
}

#[component]
fn SettingsRoot() -> impl IntoElement {
    let core = core();
    let first = core.settings();
    let page = CONTEXT.lock().unwrap().as_ref().map_or(Category::Appearance, |c| c.page);
    let [server, epgstation, konomitv, buffer_dir, record_dir, capture_dir, template] = field_texts(&first);
    #[cfg(feature = "js")]
    let found = crate::update::shown();
    #[cfg(not(feature = "js"))]
    let found: Option<(bool, String)> = None;
    let state = State {
        view: signal(first.clone()),
        page: signal(page),
        server: ServerField::new(server),
        connection: signal(Probe::Idle),
        epgstation: (signal(epgstation), signal(Probe::Idle)),
        konomitv: (signal(konomitv), signal(Probe::Idle)),
        update: signal(found.as_ref().map_or(Probe::Idle, |(_, line)| Probe::Done(Ok(line.clone())))),
        update_available: signal(found.as_ref().is_some_and(|(available, _)| *available)),
        buffer_dir: signal(buffer_dir),
        record_dir: signal(record_dir),
        capture_dir: signal(capture_dir),
        template: signal(template),
        fonts: signal(None),
        font_picker: signal(None),
        font_search: signal(String::new()),
        recording: signal(None),
        #[cfg(feature = "js")]
        owner: Owner::current(),
        #[cfg(feature = "js")]
        plugins: plugins::PageState::new(),
    };
    #[cfg(feature = "js")]
    on_host_event("plugins", move |_| state.plugins.refresh());
    on_host_event("core", move |_| {
        let next = core.settings();
        let old = state.view.get_untracked();
        if !Arc::ptr_eq(&old, &next) {
            state.follow_fields(&old, &next);
            state.view.set(next);
        }
    });
    on_host_event("page", move |e| {
        if let Some(page) = e.as_str().and_then(Category::parse) {
            state.go_to(page);
        }
    });
    on_host_event("update", move |e| {
        state.update_available.set(e[0].as_bool() == Some(true));
        // A check or install the user started reports its own result; keep its progress showing.
        if !state.update.get_untracked().running() {
            state.update.set(Probe::Done(Ok(e[1].as_str().unwrap_or_default().to_owned())));
        }
    });
    on_host_event("probe", move |e| {
        let test = match e[0].as_str() {
            Some("mirakurun") => Test::Mirakurun,
            Some("epgstation") => Test::EpgStation,
            Some("update") => Test::Update,
            _ => Test::KonomiTv,
        };
        let msg = e[2].as_str().unwrap_or_default().to_owned();
        state.probe_of(test).set(Probe::Done(if e[1].as_bool() == Some(true) { Ok(msg) } else { Err(msg) }));
    });

    let sidebar = view()
        .w(px(SIDEBAR_W))
        .flex_none()
        .h_full()
        .pt(px(TITLE_BAR + 12.))
        .px(px(10.))
        .gap(px(1.))
        .bg(c(SIDEBAR_BG))
        .border_r_1()
        .border_color(c(BORDER))
        .child(view().px(px(10.)).pt(px(4.)).pb(px(6.)).child(text("オプション").text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_3))))
        .child(dynamic(move || {
            let on = state.page.get();
            let update = state.update_available.get();
            Category::ALL
                .into_iter()
                .map(|category| {
                    let row = rows::nav_item(category.icon(), category.label(), on == category, move || state.go_to(category));
                    if category == Category::About && update { row.child(crate::kit::badge("更新", ACCENT, ACCENT_SOFT)) } else { row }
                })
                .collect::<Vec<_>>()
        }));

    let pane = scroll().flex_1().h_full().bg(c(CONTENT_BG)).child(
        view()
            .max_w(px(CONTENT_MAX_W))
            .px(px(32.))
            .pt(px(TITLE_BAR + 20.))
            .pb(px(40.))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .pb(px(12.))
                    .border_b_1()
                    .border_color(c(BORDER))
                    .child(dynamic(move || icon(state.page.get().icon(), 17., TEXT_2)))
                    .child(text(move || state.page.get().label()).text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT))),
            )
            .child(dynamic(move || match state.page.get() {
                Category::Appearance => pages::appearance(state),
                Category::Connection => pages::connection(state),
                Category::Playback => pages::playback(state),
                Category::Capture => pages::capture(state),
                Category::FileName => pages::file_name(state),
                Category::Keyboard => keyboard::page(state),
                #[cfg(feature = "js")]
                Category::Plugins => plugins::page(state),
                #[cfg(feature = "js")]
                Category::About => pages::about(state),
                #[cfg(not(feature = "js"))]
                Category::Plugins | Category::About => view().into_element(),
            })),
    );

    crate::theme::with_ui_font(view()).size_full().flex_row().bg(c(CONTENT_BG)).child(sidebar).child(pane).child(windows::title_bar_strip()).child(
        // Over the strip, which would take its presses, and over the page scrolling under it.
        view().absolute().top(px(8.)).right(px(16.)).rounded_full().bg(c(CONTENT_BG)).child(windows::pin_button(KIND)),
    )
}
