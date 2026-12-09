//! The window shown when there is nothing to play: asks for a Mirakurun, connects to it, saves it
//! and opens the player. The full setup (recorders, plugins) comes with the settings screen.

use std::sync::OnceLock;
use std::time::Instant;

use marin_player_core::player::Live;
use marin_player_core::state;
use nsh_core::prelude::*;
use nsh_engine::HostChannel;
use nsh_platform_macos::{AppView, Root};

use crate::core::{self, Origin};
use crate::kit::{button, text_input};
use crate::player::PlayerScreen;
use crate::theme::{BODY, CONTENT_BG, SMALL, TEXT, TEXT_2, TITLE, WARN, c};
use crate::windows::{self, Screen, WindowSpec};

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
        WindowSpec { kind: KIND, title: "marin のセットアップ".into(), size: (560., 320.), min_size: (420., 260.), keeps_app: true, hidden_title: false }
    }

    fn load(&self, view: &AppView, host: &HostChannel) {
        let _ = CONTEXT.set(Context { error: self.error.clone(), launched: self.launched, host: host.clone() });
        view.load(Root::of::<Setup>().into());
    }
}

/// Connects to `url` off the engine thread; on success the player replaces this window.
fn connect(url: String) {
    let context = CONTEXT.get().expect("set on load");
    let (launched, host) = (context.launched, context.host.clone());
    std::thread::spawn(move || match Live::connect(&url, None, launched) {
        Ok(live) => windows::on_main(move |mtm| {
            let mut settings = state::load_settings();
            settings.mirakurun = Some(url);
            state::save_settings(&settings);
            let title = format!("{} - marin", live.service.name);
            let core = core::spawn(Origin::Mirakurun(Box::new(live)), settings, launched);
            windows::open(mtm, PlayerScreen::new(core, title));
            windows::close(KIND);
        }),
        Err(e) => {
            let _ = host.send("error", nsh_core::JsonValue::String(format!("{url} に接続できませんでした: {e}")));
        }
    });
}

#[component]
fn Setup() -> impl IntoElement {
    let context = CONTEXT.get().expect("set on load");
    let url = signal("http://127.0.0.1:40772".to_owned());
    let error = signal(context.error.clone());
    let busy = signal(false);
    on_host_event("error", move |e| {
        busy.set(false);
        error.set(e.as_str().map(str::to_owned));
    });
    let submit = move || {
        busy.set(true);
        error.set(None);
        connect(url.get_untracked());
    };
    view()
        .size_full()
        .bg(c(CONTENT_BG))
        .p(px(24.))
        .pt(px(crate::windows::TITLE_BAR + 16.))
        .gap(px(14.))
        .child(text("Mirakurun に接続").text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
        .child(text("視聴に使う Mirakurun の URL を入力してください。").text_size(px(BODY)).text_color(c(TEXT_2)))
        .child(text_input(url, "http://host:40772", submit))
        .child(when(move || error.with(Option::is_some), move || text(move || error.get().unwrap_or_default()).text_size(px(SMALL)).text_color(c(WARN))))
        .child(view().flex_row().justify_end().child(dynamic(move || {
            if busy.get() { text("接続中...").text_size(px(BODY)).text_color(c(TEXT_2)).into_element() } else { button("接続", None, true, submit).into_element() }
        })))
}
