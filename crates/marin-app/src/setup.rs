//! First-run setup window: shown when marin starts without a command-line source and has no
//! saved Mirakurun, or when the saved Mirakurun cannot be reached. Lets the user enter a
//! Mirakurun URL (and capture folder) or open a local MPEG-TS file, then opens the player window.

use std::time::Instant;

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, FontWeight, PathPromptOptions, Render, SharedString, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, actions, div, point, prelude::*, px, size,
};
use marin_source::BaseUrl;

use crate::icons::Icon;
use crate::logos::Logos;
use crate::prefs::{self, Prefs};
use crate::prefs_ui::{self, CaptureFields, Probe};
use crate::search::SearchField;
use crate::theme::{self, BODY, BORDER, CAPTION, SURFACE, TEXT, TEXT_2, TEXT_3, TITLE};
use crate::{Origin, connect_mirakurun, open_player};

actions!(setup, [Start]);

const TITLE_BAR_H: f32 = 44.;

pub struct SetupWindow {
    focus: FocusHandle,
    launched: Instant,
    mirakurun_field: Entity<SearchField>,
    capture: CaptureFields,
    probe: Probe,
    _prefs: Subscription,
}

impl SetupWindow {
    pub fn open(error: Option<String>, launched: Instant, cx: &mut App) {
        let bounds = Bounds::centered(None, size(px(540.), px(420.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("marin 初期設定".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(16.))),
            }),
            window_min_size: Some(size(px(460.), px(360.))),
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| cx.new(|cx| SetupWindow::new(error, launched, window, cx))) {
            Ok(_) => {
                cx.activate(true);
                println!("setup: open");
            }
            Err(e) => {
                eprintln!("marin: open setup window failed: {e}");
                cx.quit();
            }
        }
    }

    fn new(error: Option<String>, launched: Instant, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let saved = prefs::get(cx).mirakurun.clone().unwrap_or_default();
        let mirakurun_field = cx.new(|cx| SearchField::with_initial(saved, "http://localhost:40772", cx));
        let field_focus = mirakurun_field.read(cx).focus_handle();
        window.focus(&field_focus, cx);
        let probe = match error {
            Some(msg) => Probe::Done(Err(msg)),
            None => Probe::Idle,
        };
        SetupWindow {
            focus,
            launched,
            mirakurun_field,
            capture: CaptureFields::new(cx),
            probe,
            _prefs: cx.observe_global::<Prefs>(|_, cx| cx.notify()),
        }
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.probe, Probe::Running) {
            return;
        }
        let url = self.mirakurun_field.read(cx).query().trim().to_owned();
        if url.is_empty() {
            self.probe = Probe::Done(Err("Mirakurun URL を入力してください".into()));
            cx.notify();
            return;
        }
        if let Err(e) = BaseUrl::parse(&url) {
            self.probe = Probe::Done(Err(format!("URLが不正です: {e}")));
            cx.notify();
            return;
        }
        self.capture.apply_dir(cx);
        self.probe = Probe::Running;
        cx.notify();
        let launched = self.launched;
        let connect = cx.background_executor().spawn({
            let url = url.clone();
            async move { connect_mirakurun(&url, None, launched) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = connect.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((live, logos)) => {
                    prefs::edit(cx, |s| s.mirakurun = Some(url.clone()));
                    println!("setup: connected {url}");
                    open_player(Origin::Mirakurun(Box::new(live)), logos, this.launched, cx);
                    window.remove_window();
                }
                Err(e) => {
                    this.probe = Probe::Done(Err(format!("接続エラー: {e}")));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.probe, Probe::Running) {
            return;
        }
        self.capture.apply_dir(cx);
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("MPEG-TS ファイルを選択".into()),
        });
        let launched = self.launched;
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |_, window, cx| {
                println!("setup: open file {}", path.display());
                open_player(Origin::File(path), Logos::none(), launched, cx);
                window.remove_window();
            });
        })
        .detach();
    }
}

impl Render for SetupWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = matches!(self.probe, Probe::Running);
        let in_use = prefs::capture_dir(cx).display().to_string();
        let in_use: SharedString =
            if prefs::capture_dir_overridden(cx) { format!("使用中: {in_use}（起動オプション --out）") } else { format!("使用中: {in_use}") }
                .into();

        let title = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .text_size(px(BODY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::c(TEXT))
            .child(theme::icon(Icon::Channels, 15., theme::ACCENT))
            .child("marin 初期設定");

        theme::apply_ui_font(div(), prefs::get(cx))
            .id("setup-window")
            .key_context("Setup")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Start, window, cx| this.connect(window, cx)))
            .size_full()
            .bg(theme::c(SURFACE))
            .text_color(theme::c(TEXT))
            .flex()
            .flex_col()
            .child(theme::title_bar("setup-titlebar", window, None, title, None).h(px(TITLE_BAR_H)).border_b_1().border_color(theme::c(BORDER)))
            .child(
                div()
                    .flex_1()
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(20.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(18.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(div().text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).child("Mirakurun に接続"))
                                    .child(
                                        div()
                                            .text_size(px(BODY))
                                            .text_color(theme::c(TEXT_2))
                                            .child("視聴する Mirakurun サーバーの URL を入力してください。設定画面から後から変更できます。"),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(prefs_ui::label("Mirakurun URL"))
                                    .child(self.mirakurun_field.clone())
                                    .children(prefs_ui::probe_note(&self.probe)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(prefs_ui::label("キャプチャ保存先（省略時はデフォルト）"))
                                    .child(prefs_ui::capture_dir_row(&self.capture))
                                    .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(in_use)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .pt(px(12.))
                            .border_t_1()
                            .border_color(theme::c(BORDER))
                            .child(
                                theme::button("setup-open-file", "TS ファイルを開く...", Some(Icon::FolderOpen), false)
                                    .when(running, |d| d.opacity(0.5))
                                    .on_click(cx.listener(|this, _, window, cx| this.open_file(window, cx))),
                            )
                            .child(
                                theme::button("setup-connect", "接続して開始", Some(Icon::Play), true)
                                    .when(running, |d| d.opacity(0.5))
                                    .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                            ),
                    ),
            )
    }
}
