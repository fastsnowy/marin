//! The settings modal: 4 per-feature tabs (Connection, Playback/Timeshift, Capture, Plugins).

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{AnyElement, Context, Entity, ExternalPaths, FontWeight, PathPromptOptions, SharedString, Window, div, prelude::*, px};
use marin_plugin_host::{Manifest, Permissions, PluginId, StepRef, World};
use marin_source::BaseUrl;

use crate::icons::Icon;
use crate::plugin_install::InstallPanel;
use crate::plugins::{self, Plugins};
use crate::search::SearchField;
use crate::state::{self, Format};
use crate::theme::{self, BODY, BORDER, CAPTION, FILL, R_MD, R_SM, SMALL, TEXT, TEXT_2, TEXT_3, TITLE, WARN};
use crate::timeshift;
use crate::Marin;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SettingsTab {
    #[default]
    Connection,
    Playback,
    Capture,
    Plugins,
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

pub struct SettingsPanel {
    tab: SettingsTab,
    mirakurun_field: Entity<SearchField>,
    capture_dir_field: Entity<SearchField>,
    connection_note: Option<(String, bool)>,
    capture_note: Option<(String, bool)>,
    plugin_forms: HashMap<PluginId, PluginSettingsForm>,
    pub(crate) install: InstallPanel,
}

impl SettingsPanel {
    pub fn new(mirakurun: &str, capture_dir: &str, cx: &mut Context<Marin>) -> Self {
        let mirakurun_field = cx.new(|cx| SearchField::with_initial(mirakurun.to_owned(), "http://localhost:40772", cx));
        let capture_dir_field = cx.new(|cx| SearchField::with_initial(capture_dir.to_owned(), "~/Pictures/marin", cx));
        Self {
            tab: SettingsTab::Connection,
            mirakurun_field,
            capture_dir_field,
            connection_note: None,
            capture_note: None,
            plugin_forms: HashMap::new(),
            install: InstallPanel::new(cx),
        }
    }

    pub(crate) fn show_plugins_tab(&mut self) {
        self.tab = SettingsTab::Plugins;
    }

    pub(crate) fn clear_plugin_forms(&mut self) {
        self.plugin_forms.clear();
    }
}

const TIMESHIFT_PRESETS: &[(u32, &str)] = &[
    (512, "512 MB (約4分)"),
    (1024, "1 GB (約8分)"),
    (2048, "2 GB (約16分)"),
    (4096, "4 GB (約32分)"),
];

const CAPTURE_WINDOW_PRESETS: &[(u32, &str)] = &[
    (500, "±0.5秒"),
    (1000, "±1.0秒"),
    (2000, "±2.0秒"),
    (3000, "±3.0秒"),
];

impl Marin {
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_panel.is_some() {
            return;
        }
        let mirakurun = self.settings.mirakurun.clone().or_else(|| self.live().map(|l| l.client.base().to_string())).unwrap_or_default();
        let capture_dir = self
            .settings
            .capture_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| self.out_dir.display().to_string());
        self.settings_panel = Some(SettingsPanel::new(&mirakurun, &capture_dir, cx));
        self.channels_open = false;
        self.tracks_open = false;
        self.plugin_panel_open = false;
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_panel.take().is_some() {
            window.focus(&self.focus, cx);
        }
    }

    fn apply_connection_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &self.settings_panel else { return };
        let url_raw = panel.mirakurun_field.read(cx).query().trim().to_owned();

        if url_raw.is_empty() {
            self.settings.mirakurun = None;
            state::save_settings(&self.settings);
            if let Some(p) = &mut self.settings_panel {
                p.connection_note = Some(("接続設定をクリアしました".into(), false));
            }
            return;
        }

        let parsed = match BaseUrl::parse(&url_raw) {
            Ok(url) => url,
            Err(e) => {
                if let Some(p) = &mut self.settings_panel {
                    p.connection_note = Some((format!("URLが不正です: {e}"), true));
                }
                return;
            }
        };

        let needs_reconnect = should_reconnect(&parsed, self.live().map(|l| l.client.base()));
        self.settings.mirakurun = Some(url_raw.clone());
        state::save_settings(&self.settings);

        let note = if needs_reconnect {
            match self.reconnect_mirakurun(&url_raw, window) {
                Ok(()) => ("Mirakurunに接続しました".into(), false),
                Err(e) => (format!("接続エラー: {e}"), true),
            }
        } else {
            ("設定を保存しました".into(), false)
        };
        if let Some(p) = &mut self.settings_panel {
            p.connection_note = Some(note);
        }
    }

    fn apply_capture_dir(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &self.settings_panel else { return };
        let dir_raw = panel.capture_dir_field.read(cx).query().trim().to_owned();

        if dir_raw.is_empty() {
            self.settings.capture_dir = None;
            self.out_dir = marin_capture::default_dir();
        } else {
            let path = PathBuf::from(&dir_raw);
            self.settings.capture_dir = Some(path.clone());
            self.out_dir = path;
        }
        state::save_settings(&self.settings);
        if let Some(p) = &mut self.settings_panel {
            p.capture_note = Some(("保存先を保存しました".into(), false));
        }
    }

    fn pick_capture_dir(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("キャプチャ保存先フォルダを選択".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                if let Some(panel) = &this.settings_panel {
                    let display = path.display().to_string();
                    panel.capture_dir_field.update(cx, |field, cx| field.set_text(display, cx));
                }
                this.settings.capture_dir = Some(path.clone());
                this.out_dir = path;
                state::save_settings(&this.settings);
                if let Some(panel) = &mut this.settings_panel {
                    panel.capture_note = Some(("保存先を保存しました".into(), false));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_settings(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.settings_panel.as_ref()?;
        let active_tab = panel.tab;

        let tab_bar = theme::segmented([
            (
                div().id("settings-tab-connection").on_click(cx.listener(|this, _, _, _| {
                    if let Some(p) = &mut this.settings_panel {
                        p.tab = SettingsTab::Connection;
                    }
                })).child("接続"),
                active_tab == SettingsTab::Connection,
            ),
            (
                div().id("settings-tab-playback").on_click(cx.listener(|this, _, _, _| {
                    if let Some(p) = &mut this.settings_panel {
                        p.tab = SettingsTab::Playback;
                    }
                })).child("再生・タイムシフト"),
                active_tab == SettingsTab::Playback,
            ),
            (
                div().id("settings-tab-capture").on_click(cx.listener(|this, _, _, _| {
                    if let Some(p) = &mut this.settings_panel {
                        p.tab = SettingsTab::Capture;
                    }
                })).child("キャプチャ"),
                active_tab == SettingsTab::Capture,
            ),
            (
                div().id("settings-tab-plugins").on_click(cx.listener(|this, _, _, _| {
                    if let Some(p) = &mut this.settings_panel {
                        p.tab = SettingsTab::Plugins;
                    }
                })).child("プラグイン"),
                active_tab == SettingsTab::Plugins,
            ),
        ]);

        let tab_content = match active_tab {
            SettingsTab::Connection => self.render_connection_tab(panel, cx),
            SettingsTab::Playback => self.render_playback_tab(cx),
            SettingsTab::Capture => self.render_capture_tab(panel, cx),
            SettingsTab::Plugins => self.render_plugins_section(cx),
        };

        let modal = theme::panel()
            .id("settings-modal")
            .w(px(600.))
            .max_h(px(520.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(theme::c(theme::ACCENT)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.install_dropped(paths.paths(), cx);
            }))
            // Header
            .child(
                div()
                    .flex_none()
                    .h(px(52.))
                    .px(px(20.))
                    .border_b_1()
                    .border_color(theme::c(BORDER))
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
                            .child(theme::icon(Icon::Settings, 18., TEXT))
                            .child(div().text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).child("設定")),
                    )
                    .child(theme::icon_button("settings-close", Icon::Close, 30.).on_click(cx.listener(|this, _, window, cx| {
                        this.close_settings(window, cx);
                    }))),
            )
            // Tabs
            .child(
                div()
                    .flex_none()
                    .px(px(20.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(tab_bar),
            )
            // Body
            .child(
                div()
                    .id("settings-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(tab_content),
            );

        Some(
            div()
                .id("settings-backdrop")
                .absolute()
                .inset_0()
                .bg(theme::c(0x00000088))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, window, cx| {
                    this.close_settings(window, cx);
                }))
                .child(modal)
                .into_any_element(),
        )
    }

    fn render_connection_tab(&self, panel: &SettingsPanel, cx: &mut Context<Self>) -> gpui::Div {
        let mirakurun_field = panel.mirakurun_field.clone();
        let note_el = panel.connection_note.as_ref().map(|(msg, is_err)| {
            div()
                .text_size(px(SMALL))
                .text_color(theme::c(if *is_err { WARN } else { theme::ACCENT }))
                .child(SharedString::from(msg.clone()))
        });

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(theme::section_label("Mirakurun 接続"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child("Mirakurun URL"))
                    .child(mirakurun_field),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().flex_1().children(note_el))
                    .child(theme::button("settings-connection-apply", "接続を適用", Some(Icon::Check), true).on_click(
                        cx.listener(|this, _, window, cx| this.apply_connection_settings(window, cx)),
                    )),
            )
    }

    fn render_playback_tab(&self, cx: &mut Context<Self>) -> gpui::Div {
        let selected_mb = self.settings.clamped_timeshift_buffer_mb();
        let buffer_control = theme::segmented(TIMESHIFT_PRESETS.iter().map(|&(mb, label)| {
            (
                div()
                    .id(("ts-buf", usize::try_from(mb).unwrap_or(0)))
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.settings.timeshift_buffer_mb = mb;
                        state::save_settings(&this.settings);
                    }))
                    .child(label),
                selected_mb == mb,
            )
        }));

        let retained_info = self.current_timeline().map(|timeline| {
            let retained_secs = ((timeline.live - timeline.oldest).max(0) / timeshift::SECOND) as u64;
            let active_mb = self
                .tuned
                .as_ref()
                .map(|t| (t.buffer.capacity() / (1 << 20)) as u32)
                .unwrap_or(selected_mb);
            let max_est_min = (active_mb / 128).max(1);
            div()
                .p(px(10.))
                .rounded(px(R_SM))
                .bg(theme::c(FILL))
                .border_1()
                .border_color(theme::c(BORDER))
                .text_size(px(SMALL))
                .text_color(theme::c(TEXT_2))
                .child(format!(
                    "現在の遡及可能時間: {} / 最大目安 約{}分",
                    format_duration_ja(retained_secs),
                    max_est_min
                ))
        });

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(theme::section_label("タイムシフトバッファ"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child("バッファ容量"))
                    .child(div().flex().flex_row().child(buffer_control))
                    .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("次回選局から反映されます")),
            )
            .children(retained_info)
            .child(div().h(px(1.)).w_full().bg(theme::c(BORDER)))
            .child(theme::section_label("字幕"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child("字幕を表示"))
                            .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child("字幕がある番組でARIB字幕を重ねて表示します")),
                    )
                    .child(theme::switch("settings-captions-toggle", self.settings.captions).on_click(cx.listener(|this, _, _, _| {
                        this.toggle_captions();
                    }))),
            )
    }

    fn render_capture_tab(&self, panel: &SettingsPanel, cx: &mut Context<Self>) -> gpui::Div {
        let format = self.settings.format;
        let window_ms = self.settings.clamped_capture_window_ms();
        let capture_dir_field = panel.capture_dir_field.clone();
        let note_el = panel.capture_note.as_ref().map(|(msg, is_err)| {
            div()
                .text_size(px(SMALL))
                .text_color(theme::c(if *is_err { WARN } else { theme::ACCENT }))
                .child(SharedString::from(msg.clone()))
        });

        let format_control = theme::segmented([
            (
                div().id("fmt-png").on_click(cx.listener(|this, _, _, _| {
                    this.settings.format = Format::Png;
                    state::save_settings(&this.settings);
                })).child("PNG"),
                format == Format::Png,
            ),
            (
                div().id("fmt-jpeg").on_click(cx.listener(|this, _, _, _| {
                    this.settings.format = Format::Jpeg;
                    state::save_settings(&this.settings);
                })).child("JPEG"),
                format == Format::Jpeg,
            ),
        ]);

        let window_control = theme::segmented(CAPTURE_WINDOW_PRESETS.iter().map(|&(ms, label)| {
            (
                div()
                    .id(("cap-win", usize::try_from(ms).unwrap_or(0)))
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.settings.capture_window_ms = ms;
                        state::save_settings(&this.settings);
                    }))
                    .child(label),
                window_ms == ms,
            )
        }));

        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(theme::section_label("キャプチャ"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child("保存形式"))
                    .child(format_control),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child("前後デコード範囲"))
                    .child(window_control),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child("キャプチャ保存先"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(capture_dir_field))
                            .child(theme::button("capture-dir-browse", "参照...", None, false).on_click(
                                cx.listener(|this, _, _, cx| this.pick_capture_dir(cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().flex_1().children(note_el))
                    .child(theme::button("capture-dir-apply", "保存先を適用", Some(Icon::Check), true).on_click(
                        cx.listener(|this, _, _, cx| this.apply_capture_dir(cx)),
                    )),
            )
    }

    fn render_plugins_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let dir_text = self.plugins.dir().display().to_string();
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
                    .child(theme::section_label("プラグイン"))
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
                    .child(theme::button("plugins-reload", "再読み込み", Some(Icon::Back), false).on_click(cx.listener(|this, _, _, _| {
                        this.plugins = Plugins::load();
                        if let Some(panel) = &mut this.settings_panel {
                            panel.plugin_forms.clear();
                        }
                    }))),
            );

        let mut body = div().flex().flex_col().gap(px(12.)).child(header);
        if let Some(panel) = &self.settings_panel {
            body = body.child(self.render_install_card(&panel.install, cx));
        }

        match &self.plugins {
            Plugins::Loading { .. } => {
                body = body.child(div().text_size(px(BODY)).text_color(theme::c(TEXT_2)).child("プラグインを読み込み中..."));
            }
            Plugins::Failed { error, .. } => {
                body = body.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(SMALL))
                        .text_color(theme::c(WARN))
                        .child(theme::icon(Icon::Alert, 14., WARN))
                        .child(SharedString::from(error.clone())),
                );
            }
            Plugins::Ready { host, errors, .. } => {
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
                    let list = plugins::steps(&self.settings.pipeline, world);
                    if list.len() > 1 {
                        body = body.child(self.render_stage_order(world, list, cx));
                    }
                }
            }
        }
        body
    }

    fn toggle_plugin_settings(&mut self, id: PluginId, fields: Vec<SchemaField>, cx: &mut Context<Self>) {
        let already_open = self.settings_panel.as_ref().is_some_and(|p| p.plugin_forms.contains_key(&id));
        if already_open {
            if let Some(panel) = &mut self.settings_panel {
                panel.plugin_forms.remove(&id);
            }
            return;
        }
        let current = self.plugins.host().and_then(|h| h.settings(&id).ok());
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
        if let Some(panel) = &mut self.settings_panel {
            panel.plugin_forms.insert(id, PluginSettingsForm { fields, inputs, note: None });
        }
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
                if let Some(panel) = &mut this.settings_panel
                    && let Some(form) = panel.plugin_forms.get_mut(&id)
                {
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
        let Some(panel) = &mut self.settings_panel else { return };
        let Some(form) = panel.plugin_forms.get_mut(id) else { return };
        if let Some(PluginFieldInput::FileBase64(val)) = form.inputs.get_mut(field_index) {
            val.clear();
            form.note = None;
        }
    }

    fn toggle_plugin_bool(&mut self, id: &PluginId, field_index: usize) {
        let Some(panel) = &mut self.settings_panel else { return };
        let Some(form) = panel.plugin_forms.get_mut(id) else { return };
        if let Some(PluginFieldInput::Bool(b)) = form.inputs.get_mut(field_index) {
            *b = !*b;
            form.note = None;
        }
    }

    fn save_plugin_settings(&mut self, id: &PluginId, cx: &mut Context<Self>) {
        let Some(panel) = &self.settings_panel else { return };
        let Some(form) = panel.plugin_forms.get(id) else { return };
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

        let result = match self.plugins.host() {
            Some(host) => {
                let existing = host.settings(id).ok();
                let existing_obj = existing.as_ref().and_then(|v| v.as_object());
                build_settings_json(&fields, &values, existing_obj)
                    .and_then(|obj| host.set_settings(id, obj).map_err(|e| format!("保存エラー: {e}")))
            }
            None => Err("プラグインホストが準備できていません".into()),
        };

        if let Some(panel) = &mut self.settings_panel
            && let Some(form) = panel.plugin_forms.get_mut(id)
        {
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
        let active_list = plugins::steps(&self.settings.pipeline, manifest.world);
        let schema_fields = manifest.settings_schema.as_ref().map(parse_schema_fields).unwrap_or_default();
        let has_settings = !schema_fields.is_empty();
        let expanded_form = self.settings_panel.as_ref().and_then(|p| p.plugin_forms.get(&manifest.id));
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
                .child(theme::switch(("plugin-ext", mi * 32 + ei), enabled).on_click(cx.listener(move |this, _, _, _| {
                    plugins::toggle(&mut this.settings.pipeline, &m_clone, s_clone.clone());
                    state::save_settings(&this.settings);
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
                        .child(theme::icon_button(("step-up", base_id), Icon::ArrowUp, 24.).on_click(cx.listener(move |this, _, _, _| {
                            plugins::shift(plugins::steps_mut(&mut this.settings.pipeline, world), &s_up, -1);
                            state::save_settings(&this.settings);
                        })))
                        .child(theme::icon_button(("step-dn", base_id + 1), Icon::ArrowDown, 24.).on_click(cx.listener(move |this, _, _, _| {
                            plugins::shift(plugins::steps_mut(&mut this.settings.pipeline, world), &s_dn, 1);
                            state::save_settings(&this.settings);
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

fn should_reconnect(parsed: &BaseUrl, active: Option<&BaseUrl>) -> bool {
    active != Some(parsed)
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
    fn should_reconnect_compares_against_active_base_url() {
        let a = BaseUrl::parse("http://localhost:40772").unwrap();
        let a_slash = BaseUrl::parse("http://localhost:40772/api/").unwrap();
        let b = BaseUrl::parse("http://192.168.0.10:40772").unwrap();
        assert!(!should_reconnect(&a, Some(&a_slash)));
        assert!(should_reconnect(&b, Some(&a)));
        assert!(should_reconnect(&a, None));
    }

    #[test]
    fn format_duration_ja_formats_seconds_minutes_hours() {
        assert_eq!(format_duration_ja(45), "45秒");
        assert_eq!(format_duration_ja(83), "1分23秒");
        assert_eq!(format_duration_ja(3661), "1時間1分1秒");
    }
}
