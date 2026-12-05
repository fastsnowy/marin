//! The settings window: one instance, a sidebar of categories, and a scrolling pane for the one
//! picked. It reads and writes the `Prefs` and `Plugins` globals and redraws when any window
//! changes them. It never calls a `Marin` method that takes a `Window`, because those must run on
//! the player's window.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, Context, Entity, ExternalPaths, FocusHandle, FontWeight, KeyDownEvent, MouseButton, PathPromptOptions, Render, SharedString, Subscription,
    Task, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, actions, div, point, prelude::*, px, size,
};
use marin_capture::{DEFAULT_TEMPLATE, Format, Meta, NameTemplate, Timestamp};
use marin_core::Pts90k;
use marin_plugin_host::{Manifest, Permissions, PluginId, StepRef, World};
use marin_source::BaseUrl;

use crate::Marin;
use crate::icons::Icon;
use crate::keymap::{self, Command};
use crate::plugin_install::InstallPanel;
use crate::plugins::{self, Plugins};
use crate::prefs::{self, Prefs};
use crate::prefs_ui::{self, CaptureFields, Probe};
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

#[derive(Clone, Debug, PartialEq)]
enum FieldType {
    String,
    FileBase64,
    Integer,
    Number,
    Boolean,
}

#[derive(Clone, Debug, PartialEq)]
struct SchemaField {
    key: String,
    title: String,
    kind: FieldType,
    default: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq)]
enum FieldInputValue {
    Text(String),
    Bool(bool),
}

enum PluginFieldInput {
    Text(Entity<SearchField>),
    FileBase64(String),
    Bool(bool),
}

struct PluginSettingsForm {
    fields: Vec<SchemaField>,
    inputs: Vec<PluginFieldInput>,
    note: Option<(String, bool)>,
}

pub struct SettingsWindow {
    category: Category,
    focus: FocusHandle,
    /// Read for the timeshift buffer's state, never updated from here.
    marin: WeakEntity<Marin>,
    mirakurun_field: Entity<SearchField>,
    buffer_dir_field: Entity<SearchField>,
    template_field: Entity<SearchField>,
    connection: Probe,
    capture: CaptureFields,
    /// When set, the next key-down in the settings window becomes a binding for this command.
    recording: Option<Command>,
    plugin_forms: HashMap<PluginId, PluginSettingsForm>,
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
        let template_initial = settings.file_name_template.clone();
        let mirakurun_field = cx.new(|cx| SearchField::with_initial(mirakurun, "http://localhost:40772", cx));
        let buffer_dir_field = cx.new(|cx| SearchField::with_initial(buffer_dir, std::env::temp_dir().display().to_string(), cx));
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
            template_field,
            connection: Probe::Idle,
            capture: CaptureFields::new(cx),
            recording: None,
            plugin_forms: HashMap::new(),
            install: InstallPanel::new(cx),
            _observers: [
                cx.observe_global::<Prefs>(|_, cx| cx.notify()),
                // Open forms show the settings of a host that is gone.
                cx.observe_global::<Plugins>(|this, cx| {
                    this.plugin_forms.clear();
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
        let Some(cmd) = self.recording else { return };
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
        prefs::edit(cx, |s| {
            let mut keys = keymap::effective_keys(s, cmd);
            if !keys.contains(&raw) {
                keys.push(raw);
            }
            keymap::set_keys(s, cmd, keys);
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
    }

    fn preview_meta(&self, cx: &App) -> Meta {
        if let Some(marin) = self.marin.upgrade() {
            let meta = marin.read(cx).origin.capture_meta();
            if meta.program.is_some() || meta.service.is_some() {
                return Meta {
                    work: meta.work.or_else(|| meta.program.clone()),
                    episode: meta.episode.or_else(|| Some("1".into())),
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
    }

    fn render_keyboard(&self, cx: &mut Context<Self>) -> gpui::Div {
        let os = cx.platform_info().os;
        let settings = prefs::get(cx);
        let all_conflicts = keymap::conflicts(settings, os);
        let has_any_override = !settings.keys.is_empty();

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
                        .on_click(|_, _, cx: &mut App| prefs::edit(cx, |s| s.keys.clear())),
                )
            });

        let groups = keymap::GROUPS.iter().map(|&group_name| {
            let rows = keymap::COMMANDS.iter().filter(|s| s.group == group_name).map(|spec| {
                let cmd = spec.command;
                let keys = keymap::effective_keys(settings, cmd);
                let overridden = keymap::is_overridden(settings, cmd);
                let recording_this = self.recording == Some(cmd);
                let row_conflicts = all_conflicts.get(&cmd);

                let chips = keys.iter().enumerate().map(|(idx, raw)| {
                    let display = keymap::format_key(raw, os);
                    let conflicted = row_conflicts.is_some_and(|list| list.iter().any(|(k, _)| k == raw));
                    let raw_to_remove = raw.clone();
                    div()
                        .id(("key-chip", (cmd as usize) * 32 + idx))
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
                                .id(("key-del", (cmd as usize) * 32 + idx))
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
                                    prefs::edit(cx, |s| {
                                        let mut cur = keymap::effective_keys(s, cmd);
                                        cur.retain(|k| k != &remove);
                                        keymap::set_keys(s, cmd, cur);
                                    });
                                })
                                .child(theme::icon(Icon::Close, 10., TEXT_2)),
                        )
                });

                let add_control = if recording_this {
                    div()
                        .id(("key-rec", cmd as usize))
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
                        .id(("key-add", cmd as usize))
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
                            this.recording = Some(cmd);
                            window.focus(&this.focus, cx);
                            cx.notify();
                        }))
                        .child("+")
                };

                let conflict_note = row_conflicts.map(|list| {
                    let msg = list
                        .iter()
                        .map(|(k, others)| {
                            let names: Vec<&str> = others.iter().map(|c| keymap::spec(*c).label).collect();
                            format!("{} が「{}」と競合しています", keymap::format_key(k, os), names.join("・"))
                        })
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
                            .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(spec.label))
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
                                            theme::icon_button(("key-reset", cmd as usize), Icon::Back, 24.)
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                .on_click(move |_, _, cx: &mut App| {
                                                    prefs::edit(cx, |s| {
                                                        s.keys.remove(&cmd);
                                                    });
                                                }),
                                        )
                                    }),
                            ),
                    )
                    .children(conflict_note)
            });

            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(theme::section_label(group_name))
                .children(rows)
        });

        div().flex().flex_col().gap(px(16.)).child(header).children(groups)
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.category {
            Category::Connection => self.render_connection(cx),
            Category::Playback => self.render_playback(cx),
            Category::Capture => prefs_ui::capture_section(&self.capture, cx),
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

    fn toggle_plugin_settings(&mut self, id: PluginId, fields: Vec<SchemaField>, cx: &mut Context<Self>) {
        if self.plugin_forms.remove(&id).is_some() {
            return;
        }
        let current = plugins::host(cx).and_then(|h| h.settings(&id).ok());
        let current_obj = current.as_ref().and_then(|v| v.as_object());
        let inputs = fields
            .iter()
            .map(|field| match field.kind {
                FieldType::String | FieldType::Integer | FieldType::Number => {
                    let initial = initial_text_value(field, current_obj);
                    let placeholder = default_placeholder(field);
                    PluginFieldInput::Text(cx.new(|cx| SearchField::with_initial(initial, placeholder, cx)))
                }
                FieldType::FileBase64 => PluginFieldInput::FileBase64(initial_text_value(field, current_obj)),
                FieldType::Boolean => PluginFieldInput::Bool(initial_bool_value(field, current_obj)),
            })
            .collect();
        self.plugin_forms.insert(id, PluginSettingsForm { fields, inputs, note: None });
    }

    fn pick_plugin_file(&mut self, id: PluginId, field_index: usize, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("ファイルを選択".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::read(&path).map(|bytes| base64_encode(&bytes)) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(form) = this.plugin_forms.get_mut(&id) {
                    match result {
                        Ok(encoded) => {
                            if let Some(PluginFieldInput::FileBase64(val)) = form.inputs.get_mut(field_index) {
                                *val = encoded;
                            }
                            form.note = None;
                        }
                        Err(e) => {
                            form.note = Some((format!("ファイル読込エラー: {e}"), true));
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn clear_plugin_file(&mut self, id: &PluginId, field_index: usize) {
        let Some(form) = self.plugin_forms.get_mut(id) else { return };
        if let Some(PluginFieldInput::FileBase64(val)) = form.inputs.get_mut(field_index) {
            val.clear();
            form.note = None;
        }
    }

    fn toggle_plugin_bool(&mut self, id: &PluginId, field_index: usize) {
        let Some(form) = self.plugin_forms.get_mut(id) else { return };
        if let Some(PluginFieldInput::Bool(b)) = form.inputs.get_mut(field_index) {
            *b = !*b;
            form.note = None;
        }
    }

    fn save_plugin_settings(&mut self, id: &PluginId, cx: &mut Context<Self>) {
        let Some(form) = self.plugin_forms.get(id) else { return };
        let fields = form.fields.clone();
        let values: Vec<FieldInputValue> = form
            .inputs
            .iter()
            .map(|input| match input {
                PluginFieldInput::Text(entity) => FieldInputValue::Text(entity.read(cx).query().to_owned()),
                PluginFieldInput::FileBase64(s) => FieldInputValue::Text(s.clone()),
                PluginFieldInput::Bool(b) => FieldInputValue::Bool(*b),
            })
            .collect();

        let result = match plugins::host(cx) {
            Some(host) => {
                let existing = host.settings(id).ok();
                let existing_obj = existing.as_ref().and_then(|v| v.as_object());
                build_settings_json(&fields, &values, existing_obj)
                    .and_then(|obj| host.set_settings(id, obj).map_err(|e| format!("保存エラー: {e}")))
            }
            None => Err("プラグインホストが準備できていません".into()),
        };

        if let Some(form) = self.plugin_forms.get_mut(id) {
            form.note = Some(match result {
                Ok(()) => ("設定を保存しました".into(), false),
                Err(e) => (e, true),
            });
        }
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
        let schema_fields = manifest.settings_schema.as_ref().map(parse_schema_fields).unwrap_or_default();
        let has_settings = !schema_fields.is_empty();
        let expanded_form = self.plugin_forms.get(&manifest.id);
        let is_expanded = expanded_form.is_some();

        let ext_rows: Vec<_> = manifest.extensions.iter().enumerate().map(|(ei, ext)| {
            let step = StepRef { plugin: manifest.id.clone(), extension: ext.id.clone() };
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
        }).collect();

        let toggle_id = manifest.id.clone();
        let toggle_fields = schema_fields.clone();
        let settings_form_el = expanded_form.map(|form| self.render_plugin_settings_form(mi, &manifest.id, form, cx));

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
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(theme::icon(world_icon, 15., theme::ACCENT))
                            .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).child(SharedString::from(manifest.name.clone())))
                            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(format!("v{}", manifest.version))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .when(has_settings, |d| {
                                d.child(theme::chip(("plugin-settings-toggle", mi), "設定", is_expanded).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.toggle_plugin_settings(toggle_id.clone(), toggle_fields.clone(), cx);
                                    },
                                )))
                            })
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

    fn render_plugin_settings_form(&self, mi: usize, id: &PluginId, form: &PluginSettingsForm, cx: &mut Context<Self>) -> gpui::Div {
        let rows: Vec<_> = form.fields.iter().zip(form.inputs.iter()).enumerate().map(|(fi, (field, input))| match input {
            PluginFieldInput::Text(entity) => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(field.title.clone())))
                .child(entity.clone()),
            PluginFieldInput::FileBase64(val) => {
                let id_pick = id.clone();
                let id_clear = id.clone();
                let status = if val.is_empty() {
                    div().text_size(px(SMALL)).text_color(theme::c(TEXT_3)).child("未設定")
                } else {
                    div()
                        .text_size(px(SMALL))
                        .text_color(theme::c(TEXT))
                        .child(format!("読込済み ({})", format_byte_size(base64_decoded_len(val))))
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(field.title.clone())))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(status))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(theme::button(("plugin-file-pick", mi * 64 + fi), "ファイルを選択...", None, false).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.pick_plugin_file(id_pick.clone(), fi, cx);
                                        }),
                                    ))
                                    .child(theme::button(("plugin-file-clear", mi * 64 + fi), "クリア", None, false).on_click(
                                        cx.listener(move |this, _, _, _| {
                                            this.clear_plugin_file(&id_clear, fi);
                                        }),
                                    )),
                            ),
                    )
            }
            PluginFieldInput::Bool(val) => {
                let id_clone = id.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .py(px(2.))
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(field.title.clone())))
                    .child(theme::switch(("plugin-bool", mi * 64 + fi), *val).on_click(cx.listener(move |this, _, _, _| {
                        this.toggle_plugin_bool(&id_clone, fi);
                    })))
            }
        }).collect();

        let save_id = id.clone();
        let note_el = form.note.as_ref().map(|(msg, is_err)| {
            div()
                .text_size(px(SMALL))
                .text_color(theme::c(if *is_err { WARN } else { theme::ACCENT }))
                .child(SharedString::from(msg.clone()))
        });

        div()
            .pt(px(8.))
            .border_t_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(rows)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().flex_1().children(note_el))
                    .child(theme::button(("plugin-save", mi), "保存", Some(Icon::Check), true).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.save_plugin_settings(&save_id, cx);
                        },
                    ))),
            )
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

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

fn base64_decoded_len(b64: &str) -> usize {
    let bytes = b64.trim().as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    let padding = bytes.iter().rev().take(2).take_while(|&&b| b == b'=').count();
    (bytes.len() * 3 / 4).saturating_sub(padding)
}

fn format_byte_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn parse_schema_fields(schema: &serde_json::Value) -> Vec<SchemaField> {
    let Some(props) = schema.get("properties").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, prop) in props {
        let Some(obj) = prop.as_object() else { continue };
        let kind = match obj.get("type").and_then(|v| v.as_str()) {
            Some("string") if obj.get("format").and_then(|v| v.as_str()) == Some("file-base64") => FieldType::FileBase64,
            Some("string") => FieldType::String,
            Some("integer") => FieldType::Integer,
            Some("number") => FieldType::Number,
            Some("boolean") => FieldType::Boolean,
            _ => continue,
        };
        let title = obj
            .get("title")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(key)
            .to_owned();
        let default = obj.get("default").cloned();
        out.push(SchemaField { key: key.clone(), title, kind, default });
    }
    out
}

fn value_to_text(kind: &FieldType, value: &serde_json::Value) -> Option<String> {
    match kind {
        FieldType::String | FieldType::FileBase64 => value.as_str().map(str::to_owned),
        FieldType::Integer => value
            .as_i64()
            .map(|n| n.to_string())
            .or_else(|| value.as_u64().map(|n| n.to_string())),
        FieldType::Number => value.as_f64().map(|n| n.to_string()),
        FieldType::Boolean => None,
    }
}

fn initial_text_value(field: &SchemaField, current: Option<&serde_json::Map<String, serde_json::Value>>) -> String {
    current
        .and_then(|m| m.get(&field.key))
        .and_then(|v| value_to_text(&field.kind, v))
        .or_else(|| field.default.as_ref().and_then(|v| value_to_text(&field.kind, v)))
        .unwrap_or_default()
}

fn default_placeholder(field: &SchemaField) -> String {
    field
        .default
        .as_ref()
        .and_then(|v| value_to_text(&field.kind, v))
        .unwrap_or_default()
}

fn initial_bool_value(field: &SchemaField, current: Option<&serde_json::Map<String, serde_json::Value>>) -> bool {
    current
        .and_then(|m| m.get(&field.key))
        .and_then(|v| v.as_bool())
        .or_else(|| field.default.as_ref().and_then(|v| v.as_bool()))
        .unwrap_or(false)
}

fn build_settings_json(
    fields: &[SchemaField],
    values: &[FieldInputValue],
    existing: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let mut map = existing.cloned().unwrap_or_default();
    for (field, val) in fields.iter().zip(values.iter()) {
        match (&field.kind, val) {
            (FieldType::String | FieldType::FileBase64, FieldInputValue::Text(s)) => {
                if s.is_empty() {
                    map.remove(&field.key);
                } else {
                    map.insert(field.key.clone(), serde_json::Value::String(s.clone()));
                }
            }
            (FieldType::Integer, FieldInputValue::Text(s)) => {
                let t = s.trim();
                if t.is_empty() {
                    map.remove(&field.key);
                } else {
                    let n = t
                        .parse::<i64>()
                        .map_err(|_| format!("{} は整数で入力してください", field.title))?;
                    map.insert(field.key.clone(), serde_json::Value::from(n));
                }
            }
            (FieldType::Number, FieldInputValue::Text(s)) => {
                let t = s.trim();
                if t.is_empty() {
                    map.remove(&field.key);
                } else {
                    let n = t
                        .parse::<f64>()
                        .ok()
                        .filter(|n| n.is_finite())
                        .and_then(serde_json::Number::from_f64)
                        .ok_or_else(|| format!("{} は数値で入力してください", field.title))?;
                    map.insert(field.key.clone(), serde_json::Value::Number(n));
                }
            }
            (FieldType::Boolean, FieldInputValue::Bool(b)) => {
                map.insert(field.key.clone(), serde_json::Value::Bool(*b));
            }
            _ => {}
        }
    }
    Ok(serde_json::Value::Object(map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_schema_fields_handles_supported_types_and_fallbacks() {
        let schema = json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "title": "API URL", "default": "http://localhost:41595" },
                "retries": { "type": "integer", "default": 3 },
                "opacity": { "type": "number", "title": "", "default": 0.75 },
                "enabled": { "type": "boolean", "title": "有効", "default": true },
                "tags": { "type": "array" },
                "nested": { "type": "object" }
            }
        });
        let fields = parse_schema_fields(&schema);
        assert_eq!(
            fields,
            vec![
                SchemaField {
                    key: "url".into(),
                    title: "API URL".into(),
                    kind: FieldType::String,
                    default: Some(json!("http://localhost:41595")),
                },
                SchemaField {
                    key: "retries".into(),
                    title: "retries".into(),
                    kind: FieldType::Integer,
                    default: Some(json!(3)),
                },
                SchemaField {
                    key: "opacity".into(),
                    title: "opacity".into(),
                    kind: FieldType::Number,
                    default: Some(json!(0.75)),
                },
                SchemaField {
                    key: "enabled".into(),
                    title: "有効".into(),
                    kind: FieldType::Boolean,
                    default: Some(json!(true)),
                },
            ]
        );
        assert!(parse_schema_fields(&json!({ "type": "object" })).is_empty());
    }

    #[test]
    fn initial_values_prefer_saved_settings_over_defaults() {
        let schema = json!({
            "properties": {
                "url": { "type": "string", "default": "http://default" },
                "count": { "type": "integer", "default": 5 },
                "flag": { "type": "boolean", "default": true }
            }
        });
        let fields = parse_schema_fields(&schema);
        let field = |k: &str| fields.iter().find(|f| f.key == k).unwrap();
        let saved = json!({ "url": "http://saved", "flag": false });
        let saved_obj = saved.as_object();

        assert_eq!(initial_text_value(field("url"), saved_obj), "http://saved");
        assert_eq!(initial_text_value(field("count"), saved_obj), "5");
        assert!(!initial_bool_value(field("flag"), saved_obj));

        // Without saved values, falls back to schema defaults.
        assert_eq!(initial_text_value(field("url"), None), "http://default");
        assert_eq!(initial_text_value(field("count"), None), "5");
        assert!(initial_bool_value(field("flag"), None));
    }

    #[test]
    fn build_settings_json_validates_numbers_and_builds_object() {
        let schema = json!({
            "properties": {
                "url": { "type": "string", "title": "URL" },
                "token": { "type": "string", "title": "Token" },
                "retries": { "type": "integer", "title": "リトライ回数" },
                "scale": { "type": "number", "title": "倍率" },
                "enabled": { "type": "boolean", "title": "有効" }
            }
        });
        let fields = parse_schema_fields(&schema);
        let values_for = |entries: &[(&str, FieldInputValue)]| -> Vec<FieldInputValue> {
            fields
                .iter()
                .map(|f| {
                    entries
                        .iter()
                        .find(|(k, _)| *k == f.key)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_else(|| match f.kind {
                            FieldType::Boolean => FieldInputValue::Bool(false),
                            _ => FieldInputValue::Text(String::new()),
                        })
                })
                .collect()
        };

        let existing = json!({ "token": "old", "rect": [0, 0, 10, 10] });
        let values = values_for(&[
            ("url", FieldInputValue::Text("http://localhost:41595".into())),
            ("token", FieldInputValue::Text(String::new())),
            ("retries", FieldInputValue::Text(" -2 ".into())),
            ("scale", FieldInputValue::Text("1.5".into())),
            ("enabled", FieldInputValue::Bool(true)),
        ]);
        let obj = build_settings_json(&fields, &values, existing.as_object()).unwrap();
        assert_eq!(
            obj,
            json!({
                "enabled": true,
                "retries": -2,
                "scale": 1.5,
                "url": "http://localhost:41595",
                "rect": [0, 0, 10, 10]
            })
        );

        // Invalid integer rejected
        let bad_int = values_for(&[("retries", FieldInputValue::Text("1.5".into()))]);
        let err = build_settings_json(&fields, &bad_int, None).unwrap_err();
        assert!(err.contains("リトライ回数"), "{err}");

        // Invalid number (non-numeric and NaN) rejected
        for bad in ["abc", "NaN", "inf"] {
            let bad_num = values_for(&[("scale", FieldInputValue::Text(bad.into()))]);
            let err = build_settings_json(&fields, &bad_num, None).unwrap_err();
            assert!(err.contains("倍率"), "{err}");
        }
    }

    #[test]
    fn parse_schema_fields_supports_file_base64_format() {
        let schema = json!({
            "type": "object",
            "properties": {
                "lgd_base64": {
                    "type": "string",
                    "format": "file-base64",
                    "title": ".lgd ファイル (Base64)",
                    "default": ""
                },
                "plain": {
                    "type": "string",
                    "format": "uri",
                    "title": "Plain"
                }
            }
        });
        let fields = parse_schema_fields(&schema);
        assert_eq!(
            fields,
            vec![
                SchemaField {
                    key: "lgd_base64".into(),
                    title: ".lgd ファイル (Base64)".into(),
                    kind: FieldType::FileBase64,
                    default: Some(json!("")),
                },
                SchemaField {
                    key: "plain".into(),
                    title: "Plain".into(),
                    kind: FieldType::String,
                    default: None,
                },
            ]
        );

        let obj = build_settings_json(
            &fields,
            &[FieldInputValue::Text("Zm9v".into()), FieldInputValue::Text(String::new())],
            None,
        )
        .unwrap();
        assert_eq!(obj, json!({ "lgd_base64": "Zm9v" }));

        let cleared = build_settings_json(
            &fields,
            &[FieldInputValue::Text(String::new()), FieldInputValue::Text(String::new())],
            obj.as_object(),
        )
        .unwrap();
        assert_eq!(cleared, json!({}));
    }

    #[test]
    fn base64_encode_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0x00, 0xFF, 0x80, 0x7F]), "AP+Afw==");

        assert_eq!(base64_decoded_len(""), 0);
        assert_eq!(base64_decoded_len("Zg=="), 1);
        assert_eq!(base64_decoded_len("Zm8="), 2);
        assert_eq!(base64_decoded_len("Zm9v"), 3);
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(12_698), "12.4 KiB");
    }

    #[test]
    fn format_duration_ja_formats_seconds_minutes_hours() {
        assert_eq!(format_duration_ja(45), "45秒");
        assert_eq!(format_duration_ja(83), "1分23秒");
        assert_eq!(format_duration_ja(3661), "1時間1分1秒");
    }
}
