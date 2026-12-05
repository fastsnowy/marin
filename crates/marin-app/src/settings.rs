//! The settings modal: Mirakurun URL, capture folder & format, and plugins (enable/disable,
//! stage order, permissions, reload).

use std::path::PathBuf;

use gpui::{AnyElement, Context, Entity, FontWeight, SharedString, Window, div, prelude::*, px};
use marin_plugin_host::{Manifest, Permissions, StepRef, World};

use crate::icons::Icon;
use crate::plugins::{self, Plugins};
use crate::search::SearchField;
use crate::state::{self, Format};
use crate::theme::{self, BODY, BORDER, CAPTION, FILL, R_MD, R_SM, SMALL, TEXT, TEXT_2, TEXT_3, TITLE, WARN};
use crate::Marin;

pub struct SettingsPanel {
    mirakurun_field: Entity<SearchField>,
    capture_dir_field: Entity<SearchField>,
    note: Option<String>,
}

impl SettingsPanel {
    pub fn new(mirakurun: &str, capture_dir: &str, cx: &mut Context<Marin>) -> Self {
        let mirakurun_field = cx.new(|cx| SearchField::with_initial(mirakurun.to_owned(), "http://localhost:40772", cx));
        let capture_dir_field = cx.new(|cx| SearchField::with_initial(capture_dir.to_owned(), "~/Pictures/marin", cx));
        Self { mirakurun_field, capture_dir_field, note: None }
    }
}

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
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_panel.take().is_some() {
            window.focus(&self.focus, cx);
        }
    }

    fn apply_settings_paths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &self.settings_panel else { return };
        let url_raw = panel.mirakurun_field.read(cx).query().trim().to_owned();
        let dir_raw = panel.capture_dir_field.read(cx).query().trim().to_owned();

        let mut note = "設定を保存しました".to_owned();
        let url_opt = (!url_raw.is_empty()).then_some(url_raw);
        let url_changed = url_opt != self.settings.mirakurun;
        if let Some(ref url) = url_opt
            && let Err(e) = marin_source::BaseUrl::parse(url)
        {
            if let Some(p) = &mut self.settings_panel {
                p.note = Some(format!("URLが不正です: {e}"));
            }
            return;
        }
        self.settings.mirakurun = url_opt.clone();

        if dir_raw.is_empty() {
            self.settings.capture_dir = None;
            self.out_dir = marin_capture::default_dir();
        } else {
            let path = PathBuf::from(&dir_raw);
            self.settings.capture_dir = Some(path.clone());
            self.out_dir = path;
        }
        state::save_settings(&self.settings);

        if url_changed
            && let Some(url) = url_opt
        {
            match self.reconnect_mirakurun(&url, window) {
                Ok(()) => note = "Mirakurunに接続しました".into(),
                Err(e) => note = format!("接続エラー: {e}"),
            }
        }
        if let Some(p) = &mut self.settings_panel {
            p.note = Some(note);
        }
    }

    pub fn render_settings(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.settings_panel.as_ref()?;
        let format = self.settings.format;
        let mirakurun_field = panel.mirakurun_field.clone();
        let capture_dir_field = panel.capture_dir_field.clone();
        let note = panel.note.clone();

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

        let plugins_section = self.render_plugins_section(cx);

        let modal = theme::panel()
            .id("settings-modal")
            .w(px(580.))
            .max_h(px(500.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                    .gap(px(20.))
                    // Connection & Capture
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(theme::section_label("ソースと保存先"))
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
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child("キャプチャ保存先"))
                                    .child(capture_dir_field),
                            )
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
                                            .gap(px(10.))
                                            .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child("保存形式"))
                                            .child(format_control),
                                    )
                                    .child(theme::button("settings-apply", "適用", Some(Icon::Check), true).on_click(
                                        cx.listener(|this, _, window, cx| this.apply_settings_paths(window, cx)),
                                    )),
                            )
                            .children(note.map(|n| div().text_size(px(SMALL)).text_color(theme::c(theme::ACCENT)).child(n))),
                    )
                    // Divider
                    .child(div().h(px(1.)).w_full().bg(theme::c(BORDER)))
                    // Plugins
                    .child(plugins_section),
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

    fn render_plugins_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let dir_text = self.plugins.dir().display().to_string();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(theme::section_label("プラグイン"))
                    .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(dir_text)),
            )
            .child(
                theme::button("plugins-reload", "再読み込み", Some(Icon::Back), false).on_click(cx.listener(|this, _, _, _| {
                    this.plugins = Plugins::load();
                })),
            );

        let mut body = div().flex().flex_col().gap(px(12.)).child(header);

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
                for world in [World::Enricher, World::Processor, World::Sink] {
                    let list = plugins::steps(&self.settings.pipeline, world);
                    if list.len() > 1 {
                        body = body.child(self.render_stage_order(world, list, cx));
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
        };
        let perms = permission_badges(&manifest.permissions);
        let active_list = plugins::steps(&self.settings.pipeline, manifest.world);

        let ext_rows = manifest.extensions.iter().enumerate().map(|(ei, ext)| {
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
        });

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
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_2))
                            .child(plugins::world_label(manifest.world)),
                    ),
            )
            .when(!perms.is_empty(), |d| d.child(div().flex().flex_row().flex_wrap().gap(px(6.)).children(perms)))
            .children(ext_rows)
    }

    fn render_stage_order(&self, world: World, list: &[StepRef], cx: &mut Context<Self>) -> gpui::Div {
        let rows = list.iter().enumerate().map(|(i, step)| {
            let s_up = step.clone();
            let s_dn = step.clone();
            let base_id = match world {
                World::Enricher => 1000,
                World::Processor => 2000,
                World::Sink => 3000,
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
