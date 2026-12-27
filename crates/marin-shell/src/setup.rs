//! The window shown when there is nothing to play: asks for a server (and a capture folder),
//! connects to it, saves it and opens the player, or opens a local MPEG-TS file instead.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

use marin_player_core::player::Live;
use marin_player_core::state;
use marin_source::ServerUrl;
use nsh_core::prelude::*;
use nsh_engine::{HostChannel, Root};

use crate::core::{self, Origin};
use crate::icons::{Icon, icon};
use crate::kit::{button, text_input};
use crate::player::PlayerScreen;
use crate::settings::rows::{self, EDCB_NOTE, Probe, probe_note};
use crate::theme::{ACCENT, BODY, BORDER, CAPTION, CONTENT_BG, SMALL, TEXT, TEXT_2, TEXT_3, TITLE, c};
use crate::windows::{self, AppView, Screen, TITLE_BAR, WindowSpec};

const KIND: &str = "setup";

struct Context {
    error: Option<String>,
    launched: Instant,
    host: HostChannel,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();

pub struct SetupScreen {
    error: Option<String>,
    launched: Instant,
}

impl SetupScreen {
    pub fn new(error: Option<String>, launched: Instant) -> Self {
        Self { error, launched }
    }
}

impl Screen for SetupScreen {
    fn spec(&self) -> WindowSpec {
        WindowSpec { kind: KIND, title: "marin 初期設定".into(), size: (540., 420.), min_size: (460., 360.), keeps_app: true, hidden_title: true, standard_title_bar: false, own_caption: false }
    }

    fn load(&self, view: &AppView, host: &HostChannel) {
        let _ = CONTEXT.set(Context { error: self.error.clone(), launched: self.launched, host: host.clone() });
        println!("setup: open");
        view.load(Root::of::<Setup>().into());
    }
}

/// Saves the capture folder typed in the field; an empty field means the default folder.
fn save_capture_dir(raw: &str) {
    let raw = raw.trim();
    let mut settings = state::load_settings();
    let dir = (!raw.is_empty()).then(|| PathBuf::from(raw));
    if settings.capture_dir != dir {
        settings.capture_dir = dir;
        state::save_settings(&settings);
    }
}

/// Opens the player on `origin` in place of this window.
fn play(origin: Origin, title: String) {
    let context = CONTEXT.get().expect("set on load");
    let core = core::spawn(origin, state::load_settings(), context.launched);
    #[cfg(feature = "js")]
    if !crate::plugins::is_disabled() {
        crate::plugins::init(core.clone(), None);
    }
    #[cfg(feature = "js")]
    crate::update::check_at_start(core.clone());
    windows::open(PlayerScreen::new(core, title));
    windows::close(KIND);
}

/// Connects to `url` off the engine thread; on success it is saved and the player replaces this
/// window.
fn connect(url: String) {
    let context = CONTEXT.get().expect("set on load");
    let (launched, host) = (context.launched, context.host.clone());
    std::thread::spawn(move || match Live::connect(&url, None, launched) {
        Ok(live) => windows::on_main(move || {
            println!("setup: connected {url}");
            let mut settings = state::load_settings();
            settings.mirakurun = Some(url);
            state::save_settings(&settings);
            let title = format!("{} - marin", live.service.name);
            play(Origin::Live(Box::new(live)), title);
        }),
        Err(e) => {
            println!("setup: connect failed {url}: {e}");
            let _ = host.send("error", nsh_core::JsonValue::String(format!("接続エラー: {e}")));
        }
    });
}

fn label(line: &'static str) -> Text {
    text(line).text_size(px(SMALL)).text_color(c(TEXT_2))
}

#[component]
fn Setup() -> impl IntoElement {
    let context = CONTEXT.get().expect("set on load");
    let saved = state::load_settings();
    let url = signal(saved.mirakurun.clone().unwrap_or_default());
    let capture_dir = signal(saved.capture_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default());
    let probe = signal(context.error.clone().map_or(Probe::Idle, |e| Probe::Done(Err(e))));
    on_host_event("error", move |e| probe.set(Probe::Done(Err(e.as_str().unwrap_or_default().to_owned()))));
    let running = computed(move || probe.get().running());
    let submit = move || {
        if probe.get_untracked().running() {
            return;
        }
        let target = url.get_untracked().trim().to_owned();
        if target.is_empty() {
            probe.set(Probe::Done(Err("サーバーの URL を入力してください".into())));
            return;
        }
        if let Err(e) = ServerUrl::parse(&target) {
            probe.set(Probe::Done(Err(format!("URLが不正です: {e}"))));
            return;
        }
        save_capture_dir(&capture_dir.get_untracked());
        probe.set(Probe::Running);
        connect(target);
    };
    let open_file = move || {
        if probe.get_untracked().running() {
            return;
        }
        save_capture_dir(&capture_dir.get_untracked());
        windows::pick_ts_file(|path| {
            println!("setup: open file {}", path.display());
            let title = marin_player_core::player::file_window_title(&path);
            play(Origin::File(path), title);
        });
    };
    let in_use = computed(move || {
        let raw = capture_dir.get();
        let dir = if raw.trim().is_empty() { marin_capture::default_dir() } else { PathBuf::from(raw.trim()) };
        format!("使用中: {}", dir.display())
    });
    let dimmed = move || if running.get() { 0.5_f32 } else { 1.0 };

    let title_bar = windows::moves_window(view(), KIND)
        .flex_row()
        .h(px(TITLE_BAR.max(16.) + 16.))
        .pl(px(if cfg!(target_os = "macos") { 84. } else { 16. }))
        .items_center()
        .gap(px(8.))
        .border_b_1()
        .border_color(c(BORDER))
        .child(icon(Icon::Channels, 15., ACCENT))
        .child(text("marin 初期設定").text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(TEXT)));
    let for_edcb = computed(move || url.with(|u| u.trim_start().to_ascii_lowercase().starts_with("tcp:")));
    let body = view()
        .p(px(24.))
        .gap(px(18.))
        .child(
            view()
                .gap(px(6.))
                .child(text("Mirakurun / EDCB に接続").text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
                .child(
                    text("視聴する Mirakurun または EDCB サーバーの URL を入力してください。設定画面から後から変更できます。").text_size(px(BODY)).text_color(c(TEXT_2)),
                ),
        )
        .child(
            view()
                .gap(px(6.))
                .child(label("サーバー URL（Mirakurun: http://ホスト:40772、EDCB: tcp://ホスト:4510）"))
                .child(text_input(url, "http://localhost:40772", submit).auto_focus(true))
                .child(when(move || for_edcb.get(), || text(EDCB_NOTE).text_size(px(CAPTION)).text_color(c(TEXT_3))))
                .child(probe_note(probe)),
        )
        .child(
            view()
                .gap(px(6.))
                .child(label("キャプチャ保存先（省略時はデフォルト）"))
                .child(rows::field_row(
                    text_input(capture_dir, &crate::settings::CAPTURE_DIR, submit),
                    vec![
                        button("参照...", Some(Icon::FolderOpen), false, move || {
                            rows::browse_folder("キャプチャ保存先フォルダを選択", move |path| capture_dir.set(path.display().to_string()))
                        })
                        .into_element(),
                    ],
                ))
                .child(text(move || in_use.get()).truncate().text_size(px(CAPTION)).text_color(c(TEXT_3))),
        );
    let footer = view()
        .flex_row()
        .mx(px(24.))
        .py(px(14.))
        .items_center()
        .justify_between()
        .gap(px(12.))
        .border_t_1()
        .border_color(c(BORDER))
        .child(button("TS ファイルを開く...", Some(Icon::FolderOpen), false, open_file).opacity(dimmed))
        .child(button("接続して開始", Some(Icon::Play), true, submit).opacity(dimmed));
    crate::theme::with_ui_font(view()).size_full().bg(c(CONTENT_BG)).child(title_bar).child(scroll().flex_1().min_h(px(0.)).child(body)).child(footer)
}
