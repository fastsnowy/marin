//! The settings window: one instance, a sidebar of categories, and a scrolling pane for the one
//! picked. It reads and writes the `Prefs` and `Plugins` globals and redraws when any window
//! changes them. It never calls a `Marin` method that takes a `Window`, because those must run on
//! the player's window.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, Context, Entity, ExternalPaths, FocusHandle, FontWeight, KeyDownEvent, MouseButton, PathPromptOptions, Render, SharedString, Subscription,
    Task, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, actions, div, point, prelude::*, px, size,
};
use marin_capture::{DEFAULT_TEMPLATE, Format, Meta, NameTemplate, Timestamp};
use marin_core::Pts90k;
use marin_plugin_host::types::ProgramInfo;
use marin_plugin_host::{Manifest, Permissions, PluginId, StepRef, World};
use marin_source::BaseUrl;

use crate::Marin;
use crate::enrich::EnrichTracker;
use crate::icons::Icon;
use crate::keymap::{self, BindingTarget};
use crate::plugin_install::InstallPanel;
use crate::plugin_ui::{self, PluginForms};
use crate::plugins::{self, Plugins};
use crate::prefs::{self, Prefs};
use crate::prefs_ui::{self, CaptureFields, Probe};
use crate::record;
use crate::search::SearchField;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_MD, R_SM, SMALL, TEXT, TEXT_2, TEXT_3, TITLE, WARN};
use crate::timeshift;

actions!(settings, [CloseSettings]);

/// A page of the settings window. Adding one is a variant here, its entry in `ALL`, `label` and
/// `icon`, and a render function matched in `SettingsWindow::render`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Connection,
    Playback,
    Capture,
    FileName,
    Keyboard,
    Plugins,
}

impl Category {
    const ALL: [Category; 6] = [
        Category::Connection,
        Category::Playback,
        Category::Capture,
        Category::FileName,
        Category::Keyboard,
        Category::Plugins,
    ];

    fn label(self) -> &'static str {
        match self {
            Category::Connection => "接続",
            Category::Playback => "再生・タイムシフト",
            Category::Capture => "キャプチャ",
            Category::FileName => "ファイル名",
            Category::Keyboard => "キーボード",
            Category::Plugins => "プラグイン",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Category::Connection => Icon::Network,
            Category::Playback => Icon::Play,
            Category::Capture => Icon::Camera,
            Category::FileName => Icon::FilePlus,
            Category::Keyboard => Icon::Sliders,
            Category::Plugins => Icon::Plugin,
        }
    }
}

pub struct SettingsWindow {
    category: Category,
    focus: FocusHandle,
    /// Read for the timeshift buffer's state, never updated from here.
    marin: WeakEntity<Marin>,
    mirakurun_field: Entity<SearchField>,
    buffer_dir_field: Entity<SearchField>,
    record_dir_field: Entity<SearchField>,
    template_field: Entity<SearchField>,
    connection: Probe,
    capture: CaptureFields,
    /// When set, the next key-down in the settings window becomes a binding for this target.
    recording: Option<BindingTarget>,
    plugin_forms: PluginForms,
    confirm_uninstall: Option<PluginId>,
    enrich: EnrichTracker,
    pub(crate) install: InstallPanel,
    _observers: [Subscription; 3],
    /// Redraws the playback page once a second, as the timeshift buffer fills.
    _ticker: Task<()>,
}

const SIDEBAR_W: f32 = 200.;
const TITLE_BAR_H: f32 = 44.;
const SIDEBAR_BG: u32 = 0x111217FF;

const TIMESHIFT_PRESETS: &[(u32, &str)] = &[
    (512, "512 MB (約4分)"),
    (1024, "1 GB (約8分)"),
    (2048, "2 GB (約16分)"),
    (4096, "4 GB (約32分)"),
];

const SEEK_STEP_PRESETS: &[(u32, &str)] = &[(5, "5秒"), (10, "10秒"), (15, "15秒"), (30, "30秒"), (60, "60秒")];
const CONTROLS_HIDE_PRESETS: &[(u32, &str)] = &[(1500, "1.5秒"), (2500, "2.5秒"), (5000, "5秒"), (10000, "10秒")];

const TEMPLATE_CHIPS: &[(&str, &str)] = &[
    ("{title}", "タイトル"),
    ("{work}", "作品名"),
    ("{episode}", "話数"),
    ("{program}", "番組名"),
    ("{service}", "放送局"),
    ("{time:%Y%m%d_%H%M%S}", "放送時刻"),
    ("{captured:%Y%m%d_%H%M%S}", "撮影時刻"),
    ("{pts_ms}", "PTS(ms)"),
    ("{pts}", "PTS"),
    ("/", "フォルダ"),
];

impl SettingsWindow {
    /// Opens the settings window (or brings it to front) on a specific category.
    pub fn open_category(marin: WeakEntity<Marin>, category: Category, cx: &mut App) {
        if let Some(handle) = Self::open(marin, cx) {
            let _ = handle.update(cx, |this, _, cx| this.show(category, cx));
        }
    }

    /// Opens the settings window, or brings the open one to the front.
    pub fn open(marin: WeakEntity<Marin>, cx: &mut App) -> Option<WindowHandle<SettingsWindow>> {
        if let Some(open) = cx.windows().into_iter().find_map(|w| w.downcast::<SettingsWindow>()) {
            let _ = open.update(cx, |_, window, _| window.activate_window());
            return Some(open);
        }
        let bounds = gpui::Bounds::centered(None, size(px(780.), px(560.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("設定".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(16.))),
            }),
            window_min_size: Some(size(px(600.), px(420.))),
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| cx.new(|cx| SettingsWindow::new(marin, window, cx))) {
            Ok(handle) => {
                cx.activate(true);
                println!("settings: open");
                Some(handle)
            }
            Err(e) => {
                eprintln!("marin: open settings window failed: {e}");
                None
            }
        }
    }

    fn new(marin: WeakEntity<Marin>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let playing = marin.upgrade().and_then(|m| m.read(cx).live().map(|l| l.client.base().to_string()));
        let settings = prefs::get(cx);
        let mirakurun = settings.mirakurun.clone().or(playing).unwrap_or_default();
        let buffer_dir = settings.buffer_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let record_dir = settings.record_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let template_initial = settings.file_name_template.clone();
        let mirakurun_field = cx.new(|cx| SearchField::with_initial(mirakurun, "http://localhost:40772", cx));
        let buffer_dir_field = cx.new(|cx| SearchField::with_initial(buffer_dir, std::env::temp_dir().display().to_string(), cx));
        let record_dir_field = cx.new(|cx| SearchField::with_initial(record_dir, record::default_dir().display().to_string(), cx));
        let template_field = cx.new(|cx| SearchField::with_initial(template_initial, DEFAULT_TEMPLATE, cx));
        let template_obs = cx.observe(&template_field, |this, field, cx| {
            let raw = field.read(cx).query().to_owned();
            if NameTemplate::parse(&raw).is_ok() {
                prefs::edit(cx, |s| s.file_name_template = raw);
            }
            let _ = this;
            cx.notify();
        });
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update(cx, |this, cx| {
                    if this.category == Category::Playback {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        SettingsWindow {
            category: Category::Connection,
            focus,
            marin,
            mirakurun_field,
            buffer_dir_field,
            record_dir_field,
            template_field,
            connection: Probe::Idle,
            capture: CaptureFields::new(cx),
            recording: None,
            plugin_forms: PluginForms::new(),
            confirm_uninstall: None,
            enrich: EnrichTracker::new(),
            install: InstallPanel::new(cx),
            _observers: [
                cx.observe_global::<Prefs>(|_, cx| cx.notify()),
                // Open forms show the settings of a host that is gone.
                cx.observe_global::<Plugins>(|this, cx| {
                    this.plugin_forms.clear();
                    this.confirm_uninstall = None;
                    cx.notify();
                }),
                template_obs,
            ],
            _ticker: ticker,
        }
    }

    pub(crate) fn show(&mut self, category: Category, cx: &mut Context<Self>) {
        if self.category != category {
            self.category = category;
            self.recording = None;
            println!("settings: category {category:?}");
            cx.notify();
        }
    }

    fn on_capture_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.recording.clone() else { return };
        cx.stop_propagation();
        window.prevent_default();
        if ev.keystroke.key.is_empty() {
            return;
        }
        if ev.keystroke.key == "escape" && !ev.keystroke.modifiers.modified() {
            self.recording = None;
            cx.notify();
            return;
        }
        let raw = ev.keystroke.unparse(cx.platform_info().os);
        prefs::edit(cx, |s| match &target {
            BindingTarget::Command(cmd) => {
                let mut keys = keymap::effective_keys(s, *cmd);
                if !keys.contains(&raw) {
                    keys.push(raw);
                }
                keymap::set_keys(s, *cmd, keys);
            }
            BindingTarget::Plugin(step) => {
                let mut keys = keymap::effective_plugin_keys(s, step);
                if !keys.contains(&raw) {
                    keys.push(raw);
                }
                keymap::set_plugin_keys(s, step.clone(), keys);
            }
        });
        self.recording = None;
        cx.notify();
    }

    /// Tests the URL in the field and saves it once it answers; the player then switches to it.
    /// An empty field forgets the saved Mirakurun.
    fn apply_connection(&mut self, cx: &mut Context<Self>) {
        if matches!(self.connection, Probe::Running) {
            return;
        }
        let url = self.mirakurun_field.read(cx).query().trim().to_owned();
        if url.is_empty() {
            prefs::edit(cx, |s| s.mirakurun = None);
            self.connection = Probe::Done(Ok("接続設定をクリアしました".into()));
            return;
        }
        if let Err(e) = BaseUrl::parse(&url) {
            self.connection = Probe::Done(Err(format!("URLが不正です: {e}")));
            return;
        }
        self.connection = Probe::Running;
        let probe = cx.background_executor().spawn({
            let url = url.clone();
            async move { crate::probe_mirakurun(&url) }
        });
        cx.spawn(async move |this, cx| {
            let result = probe.await;
            let _ = this.update(cx, |this, cx| {
                this.connection = Probe::Done(match result {
                    Ok(services) => {
                        prefs::edit(cx, |s| s.mirakurun = Some(url));
                        Ok(format!("接続しました（テレビ {services} サービス）"))
                    }
                    Err(e) => Err(format!("接続エラー: {e}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let items = Category::ALL.into_iter().map(|category| {
            let on = category == self.category;
            div()
                .id(("settings-category", category as usize))
                .h(px(32.))
                .px(px(10.))
                .rounded(px(R_SM))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .text_size(px(BODY))
                .when(on, |d| d.bg(theme::c(FILL_ACTIVE)).text_color(theme::c(TEXT)).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(theme::c(TEXT_2)).hover(|d| d.bg(theme::c(FILL_HOVER)).text_color(theme::c(TEXT))))
                .on_click(cx.listener(move |this, _, _, cx| this.show(category, cx)))
                .child(theme::icon(category.icon(), 15., if on { ACCENT } else { TEXT_2 }))
                .child(category.label())
        });
        div()
            .w(px(SIDEBAR_W))
            .flex_none()
            .h_full()
            .p(px(8.))
            .bg(theme::c(SIDEBAR_BG))
            .border_r_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(items)
    }

    fn render_connection(&self, cx: &mut Context<Self>) -> gpui::Div {
        let running = matches!(self.connection, Probe::Running);
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(prefs_ui::label("Mirakurun URL"))
            .child(self.mirakurun_field.clone())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .justify_between()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().pt(px(8.)).children(prefs_ui::probe_note(&self.connection)))
                    .child(
                        theme::button("settings-connection-apply", "接続を適用", Some(Icon::Check), true)
                            .when(running, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.apply_connection(cx))),
                    ),
            )
            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("接続を確認してから保存し、プレーヤーをこの Mirakurun に切り替えます。"))
    }

    fn apply_buffer_dir(&self, cx: &mut App) {
        let raw = self.buffer_dir_field.read(cx).query().trim().to_owned();
        prefs::edit(cx, |s| s.buffer_dir = (!raw.is_empty()).then(|| PathBuf::from(raw)));
    }

    fn browse_buffer_dir(&self, cx: &mut App) {
        let field = self.buffer_dir_field.clone();
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("タイムシフトバッファ保存先フォルダを選択".into()),
        });
        cx.spawn(async move |cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            cx.update(|cx| {
                field.update(cx, |f, cx| f.set_text(path.display().to_string(), cx));
                prefs::edit(cx, |s| s.buffer_dir = Some(path));
            });
        })
        .detach();
    }

    fn render_playback(&self, cx: &mut Context<Self>) -> gpui::Div {
        let settings = prefs::get(cx);
        let selected_mb = settings.clamped_timeshift_buffer_mb();
        let seek_step = settings.clamped_seek_step_secs();
        let hide_ms = settings.clamped_controls_hide_ms();
        let in_use_buf = settings.resolved_buffer_dir().display().to_string();
        let buffer_control = theme::segmented(TIMESHIFT_PRESETS.iter().map(|&(mb, label)| {
            (
                div().id(("ts-buf", mb as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.timeshift_buffer_mb = mb)).child(label),
                selected_mb == mb,
            )
        }));
        let seek_control = theme::segmented(SEEK_STEP_PRESETS.iter().map(|&(secs, label)| {
            (
                div().id(("seek-step", secs as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.seek_step_secs = secs)).child(label),
                seek_step == secs,
            )
        }));
        let hide_control = theme::segmented(CONTROLS_HIDE_PRESETS.iter().map(|&(ms, label)| {
            (
                div().id(("ctrl-hide", ms as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.controls_hide_ms = ms)).child(label),
                hide_ms == ms,
            )
        }));
        let retained = self.marin.upgrade().and_then(|marin| {
            let marin = marin.read(cx);
            let timeline = marin.current_timeline()?;
            let retained_secs = ((timeline.live - timeline.oldest).max(0) / timeshift::SECOND) as u64;
            let active_mb = marin.tuned.as_ref().map(|t| (t.buffer.capacity() / (1 << 20)) as u32).unwrap_or(selected_mb);
            Some(format!("現在の遡及可能時間: {} / 最大目安 約{}分", format_duration_ja(retained_secs), (active_mb / 128).max(1)))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(prefs_ui::label("タイムシフトバッファ容量"))
                    .child(div().flex().flex_row().child(buffer_control))
                    .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("次回選局から反映されます"))
                    .children(retained.map(|text| {
                        div()
                            .mt(px(4.))
                            .p(px(10.))
                            .rounded(px(R_SM))
                            .bg(theme::c(FILL))
                            .border_1()
                            .border_color(theme::c(BORDER))
                            .text_size(px(SMALL))
                            .text_color(theme::c(TEXT_2))
                            .child(text)
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(prefs_ui::label("タイムシフトバッファ保存先"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(self.buffer_dir_field.clone()))
                            .child(
                                theme::button("buffer-dir-browse", "参照...", Some(Icon::FolderOpen), false)
                                    .on_click(cx.listener(|this, _, _, cx| this.browse_buffer_dir(cx))),
                            )
                            .child(
                                theme::button("buffer-dir-apply", "適用", Some(Icon::Check), true)
                                    .on_click(cx.listener(|this, _, _, cx| this.apply_buffer_dir(cx))),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_3))
                            .truncate()
                            .child(format!("使用中: {in_use_buf}（次回選局から反映）")),
                    ),
            )
            .child(prefs_ui::setting_row("シーク移動幅（戻る・進む）", seek_control))
            .child(prefs_ui::setting_row("操作バー自動非表示", hide_control))
            .child(prefs_ui::setting_row(
                "字幕を表示",
                theme::switch("settings-captions-toggle", prefs::get(cx).captions).on_click(cx.listener(|_, _, _, cx| {
                    prefs::edit(cx, |s| s.captions = !s.captions);
                })),
            ))
            .child(prefs_ui::setting_row(
                "ウィンドウを常に最前面に表示",
                theme::switch("settings-always-on-top-toggle", prefs::get(cx).always_on_top).on_click(cx.listener(|_, _, _, cx| {
                    prefs::edit(cx, |s| s.always_on_top = !s.always_on_top);
                })),
            ))
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(theme::section_label("オーバーレイ（番組HUD 等）"))
                    .child(
                        div()
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_3))
                            .child("プレーヤー下部のオーバーレイボタンからも表示や位置を切り替えられます。"),
                    )
                    .child(plugin_ui::render_world_cards(
                        "set-overlay",
                        World::Overlay,
                        "オーバーレイプラグインはインストールされていません。",
                        |this: &Self| &this.plugin_forms,
                        |this: &mut Self| &mut this.plugin_forms,
                        self,
                        cx,
                    )),
            )
            .when(!plugin_ui::manifests_for_world(World::Panel, cx).is_empty(), |d| {
                d.child(
                    div()
                        .pt(px(12.))
                        .border_t_1()
                        .border_color(theme::c(BORDER))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(theme::section_label("サイドパネル"))
                        .child(plugin_ui::render_world_cards(
                            "set-panel",
                            World::Panel,
                            "",
                            |this: &Self| &this.plugin_forms,
                            |this: &mut Self| &mut this.plugin_forms,
                            self,
                            cx,
                        )),
                )
            })
    }

    fn apply_record_dir(&self, cx: &mut App) {
        let raw = self.record_dir_field.read(cx).query().trim().to_owned();
        prefs::edit(cx, |s| s.record_dir = (!raw.is_empty()).then(|| PathBuf::from(raw)));
    }

    fn render_capture_page(&self, cx: &mut Context<Self>) -> gpui::Div {
        let record_in_use = format!("使用中: {}", prefs::record_dir(cx).display());
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(prefs_ui::capture_section(&self.capture, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(prefs_ui::label("録画保存先"))
                    .child(
                        prefs_ui::folder_row(&self.record_dir_field, "record-dir-browse", "録画保存先フォルダを選択", |s, path| s.record_dir = Some(path)).child(
                            theme::button("record-dir-apply", "適用", Some(Icon::Check), true).on_click(cx.listener(|this, _, _, cx| this.apply_record_dir(cx))),
                        ),
                    )
                    .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(record_in_use)),
            )
            .child(prefs_ui::setting_row(
                "番組終了で録画を停止",
                theme::switch("record-stop-at-program-end", prefs::get(cx).record_stop_at_program_end).on_click(cx.listener(|_, _, _, cx| {
                    prefs::edit(cx, |s| s.record_stop_at_program_end = !s.record_stop_at_program_end);
                })),
            ))
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(theme::section_label("画像処理（色味・透過ロゴ）"))
                    .child(plugin_ui::render_world_cards(
                        "set-proc",
                        World::Processor,
                        "画像処理プラグイン（透過ロゴ除去・色味調整など）はインストールされていません。",
                        |this: &Self| &this.plugin_forms,
                        |this: &mut Self| &mut this.plugin_forms,
                        self,
                        cx,
                    )),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(theme::section_label("送信プラグイン（Send to Eagle 等）"))
                    .child(
                        div()
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_3))
                            .child("有効にするとキャプチャ画面に専用ボタンが表示されます（一時ファイル経由で送信し、ローカル保存先と二重保存しません）。"),
                    )
                    .child(plugin_ui::render_world_cards(
                        "set-sink",
                        World::Sink,
                        "送信プラグインはインストールされていません。",
                        |this: &Self| &this.plugin_forms,
                        |this: &mut Self| &mut this.plugin_forms,
                        self,
                        cx,
                    )),
            )
    }

    fn current_program_info(&self, cx: &App) -> ProgramInfo {
        self.marin
            .upgrade()
            .map(|m| m.read(cx).current_program_info())
            .unwrap_or_default()
    }

    fn preview_meta(&self, cx: &App) -> Meta {
        if let Some(marin) = self.marin.upgrade() {
            let meta = marin.read(cx).origin.capture_meta();
            if meta.program.is_some() || meta.service.is_some() {
                let enriched = self.enrich.enrichment();
                return Meta {
                    work: enriched
                        .and_then(|e| e.work.clone())
                        .or(meta.work)
                        .or_else(|| meta.program.clone()),
                    episode: enriched
                        .and_then(|e| e.episode.clone())
                        .or(meta.episode)
                        .or_else(|| Some("1".into())),
                    tags: enriched.map(|e| e.tags.clone()).unwrap_or(meta.tags),
                    broadcast_time: meta.broadcast_time.or_else(|| Some(Timestamp::now())),
                    ..meta
                };
            }
        }
        Meta {
            work: Some("灯台守のマリン".into()),
            episode: Some("7".into()),
            program: Some("灯台守のマリン #7「霧の夜に」".into()),
            service: Some("マリンテレビ".into()),
            broadcast_time: Some(Timestamp::now()),
            ..Meta::default()
        }
    }

    fn render_filename(&self, cx: &mut Context<Self>) -> gpui::Div {
        let raw = self.template_field.read(cx).query().to_owned();
        let parsed = NameTemplate::parse(&raw);
        let format: Format = prefs::get(cx).format.into();
        let preview_meta = self.preview_meta(cx);
        let now = Timestamp::now();
        let is_default = raw == DEFAULT_TEMPLATE;

        let chips = TEMPLATE_CHIPS.iter().enumerate().map(|(i, &(token, desc))| {
            let field = self.template_field.clone();
            theme::chip(("tpl-chip", i), format!("{token} ({desc})"), false).on_click(move |_, _, cx: &mut App| {
                field.update(cx, |f, cx| f.append(token, cx));
            })
        });

        let preview_box = match &parsed {
            Ok(tpl) => {
                let rel = tpl.render(&preview_meta, Pts90k::new(900_090), now, format).display().to_string();
                div()
                    .p(px(12.))
                    .rounded(px(R_SM))
                    .bg(theme::c(FILL))
                    .border_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("保存パスのプレビュー"))
                    .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(SharedString::from(rel)))
            }
            Err(err) => div()
                .p(px(12.))
                .rounded(px(R_SM))
                .bg(theme::c(0xFFB34014))
                .border_1()
                .border_color(theme::c(WARN))
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .text_size(px(SMALL))
                .text_color(theme::c(WARN))
                .child(theme::icon(Icon::Alert, 14., WARN))
                .child(div().flex_1().min_w_0().child(SharedString::from(format!("{err}（有効なテンプレートになるまで保存されません）")))),
        };

        let reset_field = self.template_field.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(prefs_ui::label("ファイル名テンプレート"))
                            .when(!is_default, |d| {
                                d.child(
                                    theme::button("tpl-reset", "デフォルトに戻す", Some(Icon::Back), false)
                                        .h(px(26.))
                                        .px(px(10.))
                                        .on_click(move |_, _, cx: &mut App| {
                                            reset_field.update(cx, |f, cx| f.set_text(DEFAULT_TEMPLATE, cx));
                                            prefs::edit(cx, |s| s.file_name_template = DEFAULT_TEMPLATE.to_owned());
                                        }),
                                )
                            }),
                    )
                    .child(self.template_field.clone())
                    .child(
                        div()
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_3))
                            .child("拡張子 (.png / .jpg) は保存形式に応じて自動で付きます。/ でサブフォルダを分けられます。"),
                    ),
            )
            .child(preview_box)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(prefs_ui::label("クリックして変数を追加"))
                    .child(div().flex().flex_row().flex_wrap().gap(px(6.)).children(chips)),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(theme::section_label("番組情報・作品名補完（しょぼかる等）"))
                    .child(self.enrich.render_card(
                        "set-enrich-refresh",
                        &self.current_program_info(cx),
                        cx.listener(|this, _, _, cx| {
                            this.enrich.invalidate();
                            cx.notify();
                        }),
                    ))
                    .child(plugin_ui::render_world_cards(
                        "set-enrich",
                        World::Enricher,
                        "番組情報プラグイン（しょぼいカレンダー等）はインストールされていません。",
                        |this: &Self| &this.plugin_forms,
                        |this: &mut Self| &mut this.plugin_forms,
                        self,
                        cx,
                    )),
            )
    }

    fn render_keyboard(&self, cx: &mut Context<Self>) -> gpui::Div {
        let os = cx.platform_info().os;
        let settings = prefs::get(cx).clone();
        let host = plugins::host(cx);
        let all_conflicts = keymap::conflicts(&settings, host.as_deref(), os);
        let has_any_override = !settings.keys.is_empty() || !settings.plugin_keys.is_empty();

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(SMALL))
                    .text_color(theme::c(TEXT_2))
                    .child("変更はプレーヤー・番組表・キャプチャにすぐ反映されます。+ を押してから割り当てたいキーを押してください。"),
            )
            .when(has_any_override, |d| {
                d.child(
                    theme::button("keys-reset-all", "すべてデフォルトに戻す", Some(Icon::Back), false)
                        .h(px(28.))
                        .px(px(10.))
                        .on_click(|_, _, cx: &mut App| {
                            prefs::edit(cx, |s| {
                                s.keys.clear();
                                s.plugin_keys.clear();
                            })
                        }),
                )
            });

        let groups: Vec<_> = keymap::GROUPS
            .iter()
            .map(|&group_name| {
                let rows: Vec<_> = keymap::COMMANDS
                    .iter()
                    .filter(|s| s.group == group_name)
                    .map(|spec| {
                        let cmd = spec.command;
                        let target = BindingTarget::Command(cmd);
                        let keys = keymap::effective_keys(&settings, cmd);
                        let overridden = keymap::is_overridden(&settings, cmd);
                        let row_conflicts = all_conflicts.get(&target);
                        self.render_key_row(
                            cmd as usize,
                            spec.label.to_owned(),
                            None,
                            None,
                            target,
                            keys,
                            overridden,
                            row_conflicts,
                            os,
                            cx,
                        )
                    })
                    .collect();

                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(theme::section_label(group_name))
                    .children(rows)
            })
            .collect();

        let plugin_cmds = keymap::plugin_commands(host.as_deref());
        let plugin_section = (!plugin_cmds.is_empty()).then(|| {
            let rows: Vec<_> = plugin_cmds
                .into_iter()
                .enumerate()
                .map(|(i, pc)| {
                    let target = BindingTarget::Plugin(pc.step.clone());
                    let keys = keymap::effective_plugin_keys(&settings, &pc.step);
                    let overridden = !keys.is_empty();
                    let row_conflicts = all_conflicts.get(&target);
                    self.render_key_row(
                        10_000 + i,
                        pc.label,
                        Some(pc.plugin_name),
                        Some(pc.context_label),
                        target,
                        keys,
                        overridden,
                        row_conflicts,
                        os,
                        cx,
                    )
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(theme::section_label("プラグイン"))
                .children(rows)
        });

        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(header)
            .children(groups)
            .children(plugin_section)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_key_row(
        &self,
        row_id: usize,
        label: String,
        subtitle: Option<String>,
        context_badge: Option<&'static str>,
        target: BindingTarget,
        keys: Vec<String>,
        overridden: bool,
        row_conflicts: Option<&Vec<(String, Vec<String>)>>,
        os: gpui::OperatingSystem,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let recording_this = self.recording.as_ref() == Some(&target);

        let chips: Vec<_> = keys.iter().enumerate().map(|(idx, raw)| {
            let display = keymap::format_key(raw, os);
            let conflicted = row_conflicts.is_some_and(|list| list.iter().any(|(k, _)| k == raw));
            let raw_to_remove = raw.clone();
            let del_target = target.clone();
            div()
                .id(("key-chip", row_id * 32 + idx))
                .flex_none()
                .h(px(26.))
                .pl(px(9.))
                .pr(px(5.))
                .rounded(px(R_SM))
                .border_1()
                .bg(theme::c(if conflicted { 0xFFB34024 } else { FILL }))
                .border_color(theme::c(if conflicted { WARN } else { BORDER }))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_size(px(SMALL))
                .text_color(theme::c(if conflicted { WARN } else { TEXT }))
                .child(SharedString::from(display))
                .child(
                    div()
                        .id(("key-del", row_id * 32 + idx))
                        .size(px(16.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::c(FILL_HOVER)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx: &mut App| {
                            let remove = raw_to_remove.clone();
                            let t = del_target.clone();
                            prefs::edit(cx, |s| match t {
                                BindingTarget::Command(cmd) => {
                                    let mut cur = keymap::effective_keys(s, cmd);
                                    cur.retain(|k| k != &remove);
                                    keymap::set_keys(s, cmd, cur);
                                }
                                BindingTarget::Plugin(step) => {
                                    let mut cur = keymap::effective_plugin_keys(s, &step);
                                    cur.retain(|k| k != &remove);
                                    keymap::set_plugin_keys(s, step, cur);
                                }
                            });
                        })
                        .child(theme::icon(Icon::Close, 10., TEXT_2)),
                )
        })
        .collect();

        let rec_target = target.clone();
        let add_control = if recording_this {
            div()
                .id(("key-rec", row_id))
                .flex_none()
                .h(px(26.))
                .px(px(10.))
                .rounded(px(R_SM))
                .bg(theme::c(theme::ACCENT_SOFT))
                .border_1()
                .border_color(theme::c(ACCENT))
                .flex()
                .items_center()
                .text_size(px(SMALL))
                .text_color(theme::c(TEXT))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.recording = None;
                    cx.notify();
                }))
                .child("キーを押してください…")
        } else {
            div()
                .id(("key-add", row_id))
                .flex_none()
                .h(px(26.))
                .px(px(9.))
                .rounded(px(R_SM))
                .bg(theme::c(FILL))
                .border_1()
                .border_color(theme::c(BORDER))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(BODY))
                .text_color(theme::c(TEXT_2))
                .cursor_pointer()
                .hover(|d| d.bg(theme::c(FILL_HOVER)).text_color(theme::c(TEXT)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.recording = Some(rec_target.clone());
                    window.focus(&this.focus, cx);
                    cx.notify();
                }))
                .child("+")
        };

        let conflict_note = row_conflicts.map(|list| {
            let msg = list
                .iter()
                .map(|(k, others)| format!("{} が「{}」と競合しています", keymap::format_key(k, os), others.join("・")))
                .collect::<Vec<_>>()
                .join(" / ");
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .text_size(px(CAPTION))
                .text_color(theme::c(WARN))
                .child(theme::icon(Icon::Alert, 12., WARN))
                .child(SharedString::from(msg))
        });

        let reset_target = target;
        let label_col = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).truncate().child(SharedString::from(label)))
                    .when_some(context_badge, |d, ctx_label| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded_full()
                                .bg(theme::c(FILL))
                                .text_size(px(CAPTION))
                                .text_color(theme::c(TEXT_3))
                                .child(ctx_label),
                        )
                    }),
            )
            .when_some(subtitle, |d, sub| {
                d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(SharedString::from(sub)))
            });

        div()
            .py(px(8.))
            .px(px(10.))
            .rounded(px(R_SM))
            .bg(theme::c(0xFFFFFF05))
            .border_1()
            .border_color(theme::c(if row_conflicts.is_some() { WARN } else { BORDER }))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(label_col)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap(px(6.))
                            .children(chips)
                            .when(keys.is_empty() && !recording_this, |d| {
                                d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("未割り当て"))
                            })
                            .child(add_control)
                            .when(overridden, |d| {
                                d.child(
                                    theme::icon_button(("key-reset", row_id), Icon::Back, 24.)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(move |_, _, cx: &mut App| {
                                            let t = reset_target.clone();
                                            prefs::edit(cx, |s| match t {
                                                BindingTarget::Command(cmd) => {
                                                    s.keys.remove(&cmd);
                                                }
                                                BindingTarget::Plugin(step) => {
                                                    s.plugin_keys.remove(&step);
                                                }
                                            });
                                        }),
                                )
                            }),
                    ),
            )
            .children(conflict_note)
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.category == Category::FileName {
            let program = self.current_program_info(cx);
            self.enrich.poll(
                plugins::host(cx).as_ref(),
                &prefs::get(cx).pipeline.enrichers,
                &program,
                plugins::settings_generation(),
            );
            if self.enrich.is_loading() {
                window.request_animation_frame();
            }
        }
        let page = match self.category {
            Category::Connection => self.render_connection(cx),
            Category::Playback => self.render_playback(cx),
            Category::Capture => self.render_capture_page(cx),
            Category::FileName => self.render_filename(cx),
            Category::Keyboard => self.render_keyboard(cx),
            Category::Plugins => self.render_plugins_section(cx),
        };
        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(theme::icon(Icon::Settings, 15., TEXT_2))
            .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).child("設定"));
        div()
            .id("settings-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::c(0x16171CFF))
            .text_color(theme::c(TEXT))
            .track_focus(&self.focus)
            .key_context("SettingsWindow")
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.recording.is_some() {
                    this.recording = None;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_, _: &CloseSettings, window, _| window.remove_window()))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(theme::c(0x182230FF)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.install_dropped(paths.paths(), cx)))
            .child(theme::title_bar("settings-title-bar", window, None, title, None).h(px(TITLE_BAR_H)).bg(theme::c(SIDEBAR_BG)).border_b_1().border_color(theme::c(BORDER)))
            .child(
                div().flex_1().min_h_0().flex().flex_row().child(self.render_sidebar(cx)).child(
                    div()
                        .id("settings-page")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_y_scroll()
                        .px(px(28.))
                        .py(px(24.))
                        .flex()
                        .flex_col()
                        .gap(px(18.))
                        .child(div().text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).child(self.category.label()))
                        .child(page),
                ),
            )
    }
}

impl SettingsWindow {
    fn render_plugins_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let dir_text = cx.global::<Plugins>().dir().display().to_string();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(prefs_ui::label("プラグインフォルダ"))
                    .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(dir_text)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        theme::button("plugins-open-folder", "フォルダを開く", Some(Icon::FolderOpen), false)
                            .on_click(cx.listener(|this, _, _, cx| this.open_plugins_folder(cx))),
                    )
                    .child(theme::button("plugins-reload", "再読み込み", Some(Icon::Back), false).on_click(|_, _, cx: &mut App| plugins::reload(cx))),
            );

        let mut body = div().flex().flex_col().gap(px(12.)).child(header).child(self.render_install_card(cx));

        let loaded = match cx.global::<Plugins>() {
            Plugins::Loading { .. } => None,
            Plugins::Failed { error, .. } => Some(Err(error.clone())),
            Plugins::Ready { host, errors, .. } => Some(Ok((host.clone(), errors.clone()))),
        };
        match loaded {
            None => {
                body = body.child(div().text_size(px(BODY)).text_color(theme::c(TEXT_2)).child("プラグインを読み込み中..."));
            }
            Some(Err(error)) => {
                body = body.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(SMALL))
                        .text_color(theme::c(WARN))
                        .child(theme::icon(Icon::Alert, 14., WARN))
                        .child(SharedString::from(error)),
                );
            }
            Some(Ok((host, errors))) => {
                for err in errors {
                    body = body.child(
                        div()
                            .p(px(8.))
                            .rounded(px(R_SM))
                            .bg(theme::c(0xFFB3401A))
                            .border_1()
                            .border_color(theme::c(0xFFB34044))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(WARN))
                            .child(theme::icon(Icon::Alert, 13., WARN))
                            .child(SharedString::from(err.clone())),
                    );
                }

                let manifests: Vec<Manifest> = host.manifests().cloned().collect();
                if manifests.is_empty() {
                    body = body.child(
                        div()
                            .p(px(12.))
                            .rounded(px(R_MD))
                            .bg(theme::c(FILL))
                            .text_size(px(SMALL))
                            .text_color(theme::c(TEXT_2))
                            .child("インストール済みのプラグインはありません。"),
                    );
                } else {
                    for (mi, manifest) in manifests.into_iter().enumerate() {
                        body = body.child(self.render_plugin_card(mi, manifest, cx));
                    }
                }

                // Active pipeline order per world
                for world in [World::Enricher, World::Processor, World::Sink, World::Overlay, World::Panel] {
                    let list = plugins::steps(&prefs::get(cx).pipeline, world).to_vec();
                    if list.len() > 1 {
                        body = body.child(self.render_stage_order(world, &list, cx));
                    }
                }
            }
        }
        body
    }

    fn render_plugin_card(&self, mi: usize, manifest: Manifest, cx: &mut Context<Self>) -> gpui::Div {
        let world_icon = match manifest.world {
            World::Processor => Icon::Processor,
            World::Enricher => Icon::Enricher,
            World::Sink => Icon::Sink,
            World::Overlay => Icon::Plugin,
            World::Panel => Icon::Plugin,
        };
        let perms = permission_badges(&manifest.permissions);
        let active_list = plugins::steps(&prefs::get(cx).pipeline, manifest.world).to_vec();
        let schema_fields = manifest
            .settings_schema
            .as_ref()
            .map(plugin_ui::parse_schema_fields)
            .unwrap_or_default();
        let has_settings = !schema_fields.is_empty();
        let expanded_form = self.plugin_forms.get(&manifest.id);
        let is_expanded = expanded_form.is_some();
        let confirming_uninstall = self.confirm_uninstall.as_ref() == Some(&manifest.id);

        let ext_rows: Vec<_> = manifest
            .extensions
            .iter()
            .enumerate()
            .map(|(ei, ext)| {
                let step = StepRef {
                    plugin: manifest.id.clone(),
                    extension: ext.id.clone(),
                };
                let enabled = active_list.contains(&step);
                let m_clone = manifest.clone();
                let s_clone = step.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .py(px(4.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(SharedString::from(ext.label.clone())))
                            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(SharedString::from(step.to_string()))),
                    )
                    .child(theme::switch(("plugin-ext", mi * 32 + ei), enabled).on_click(cx.listener(move |_, _, _, cx| {
                        prefs::edit(cx, |s| plugins::toggle(&mut s.pipeline, &m_clone, s_clone.clone()));
                    })))
            })
            .collect();

        let toggle_id = manifest.id.clone();
        let toggle_fields = schema_fields.clone();
        let ask_uninstall_id = manifest.id.clone();
        let do_uninstall_id = manifest.id.clone();
        let do_uninstall_name = manifest.name.clone();
        let settings_form_el = expanded_form.map(|form| {
            plugin_ui::render_settings_form(
                "set-plugin",
                mi,
                &manifest.id,
                form,
                false,
                |this: &mut Self| &mut this.plugin_forms,
                cx,
            )
        });

        let uninstall_controls = if confirming_uninstall {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .id(("plugin-uninstall-confirm", mi))
                        .h(px(24.))
                        .px(px(9.))
                        .rounded_full()
                        .bg(theme::c(0xFF453A33))
                        .border_1()
                        .border_color(theme::c(theme::LIVE))
                        .flex()
                        .items_center()
                        .text_size(px(CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::c(theme::LIVE))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::c(0xFF453A55)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_uninstall = None;
                            this.uninstall_plugin(do_uninstall_id.clone(), do_uninstall_name.clone(), cx);
                        }))
                        .child("削除する"),
                )
                .child(
                    theme::chip(("plugin-uninstall-cancel", mi), "キャンセル", false)
                        .h(px(24.))
                        .px(px(8.))
                        .text_size(px(CAPTION))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_uninstall = None;
                            cx.notify();
                        })),
                )
        } else {
            div().child(
                theme::chip(("plugin-uninstall-ask", mi), "アンインストール", false)
                    .h(px(24.))
                    .px(px(9.))
                    .text_size(px(CAPTION))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_uninstall = Some(ask_uninstall_id.clone());
                        cx.notify();
                    })),
            )
        };

        div()
            .p(px(12.))
            .rounded(px(R_MD))
            .bg(theme::c(FILL))
            .border_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(theme::icon(world_icon, 15., theme::ACCENT))
                            .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).truncate().child(SharedString::from(manifest.name.clone())))
                            .child(div().flex_none().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(format!("v{}", manifest.version))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .when(has_settings, |d| {
                                d.child(
                                    theme::chip(("plugin-settings-toggle", mi), "設定", is_expanded)
                                        .h(px(24.))
                                        .px(px(10.))
                                        .text_size(px(CAPTION))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.plugin_forms.toggle(toggle_id.clone(), toggle_fields.clone(), cx);
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(uninstall_controls)
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(theme::c(FILL))
                                    .text_size(px(CAPTION))
                                    .text_color(theme::c(TEXT_2))
                                    .child(plugins::world_label(manifest.world)),
                            ),
                    ),
            )
            .when(!perms.is_empty(), |d| d.child(div().flex().flex_row().flex_wrap().gap(px(6.)).children(perms)))
            .children(ext_rows)
            .children(settings_form_el)
    }

    fn render_stage_order(&self, world: World, list: &[StepRef], cx: &mut Context<Self>) -> gpui::Div {
        let rows = list.iter().enumerate().map(|(i, step)| {
            let s_up = step.clone();
            let s_dn = step.clone();
            let base_id = match world {
                World::Enricher => 1000,
                World::Processor => 2000,
                World::Sink => 3000,
                World::Overlay => 4000,
                World::Panel => 5000,
            } + i * 2;
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(R_SM))
                .bg(theme::c(FILL))
                .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT)).child(format!("{}. {}", i + 1, step)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(2.))
                        .child(theme::icon_button(("step-up", base_id), Icon::ArrowUp, 24.).on_click(cx.listener(move |_, _, _, cx| {
                            prefs::edit(cx, |s| plugins::shift(plugins::steps_mut(&mut s.pipeline, world), &s_up, -1));
                        })))
                        .child(theme::icon_button(("step-dn", base_id + 1), Icon::ArrowDown, 24.).on_click(cx.listener(move |_, _, _, cx| {
                            prefs::edit(cx, |s| plugins::shift(plugins::steps_mut(&mut s.pipeline, world), &s_dn, 1));
                        }))),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(format!("{}の実行順", plugins::world_label(world))))
            .children(rows)
    }
}

fn permission_badges(p: &Permissions) -> Vec<gpui::Div> {
    let mut out = Vec::new();
    let badge = |glyph: Icon, label: String| {
        div()
            .px(px(7.))
            .py(px(2.))
            .rounded_full()
            .bg(theme::c(0xFFFFFF0A))
            .border_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .text_size(px(CAPTION))
            .text_color(theme::c(TEXT_2))
            .child(theme::icon(glyph, 11., TEXT_2))
            .child(label)
    };
    if !p.hosts.is_empty() {
        out.push(badge(Icon::Network, format!("通信 ({})", p.hosts.len())));
    }
    if p.storage {
        out.push(badge(Icon::Storage, "ストレージ".into()));
    }
    if p.capture {
        out.push(badge(Icon::Image, "キャプチャ画像".into()));
    }
    if p.program {
        out.push(badge(Icon::Info, "番組情報".into()));
    }
    out
}

fn format_duration_ja(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}時間{m}分{s}秒")
    } else if m > 0 {
        format!("{m}分{s}秒")
    } else {
        format!("{s}秒")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_duration_ja_formats_seconds_minutes_hours() {
        assert_eq!(format_duration_ja(45), "45秒");
        assert_eq!(format_duration_ja(83), "1分23秒");
        assert_eq!(format_duration_ja(3661), "1時間1分1秒");
    }
}
