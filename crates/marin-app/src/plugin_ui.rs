//! Reusable schema-driven plugin settings forms and concern-based plugin lists.
//!
//! Shared by the settings window, the capture window's settings drawer, and the player's
//! overlay control popover so every plugin can be toggled and configured where it is used.

use std::collections::HashMap;

use gpui::{App, Context, Div, Entity, FontWeight, PathPromptOptions, SharedString, div, prelude::*, px};
use marin_plugin_host::{PluginId, StepRef, World};

pub use marin_player_core::plugin_ui::*;
use marin_player_core::text::unescape_newlines;

use crate::icons::Icon;
use crate::plugins;
use crate::prefs;
use crate::search::SearchField;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN};

pub enum PluginFieldInput {
    /// Strings, numbers, passwords, text areas and string lists: typed text, read per kind.
    Text(Entity<SearchField>),
    Enum(String),
    FileBase64(String),
    Bool(bool),
}

pub struct PluginSettingsForm {
    pub fields: Vec<SchemaField>,
    pub inputs: Vec<PluginFieldInput>,
    pub note: Option<(String, bool)>,
}

/// Manages open plugin settings forms inside any GPUI view.
#[derive(Default)]
pub struct PluginForms {
    forms: HashMap<PluginId, PluginSettingsForm>,
}

impl PluginForms {
    pub fn new() -> Self {
        Self { forms: HashMap::new() }
    }

    pub fn clear(&mut self) {
        self.forms.clear();
    }

    pub fn get(&self, id: &PluginId) -> Option<&PluginSettingsForm> {
        self.forms.get(id)
    }

    pub fn contains(&self, id: &PluginId) -> bool {
        self.forms.contains_key(id)
    }

    /// Opens the settings form for `id` if not already open, or closes it if open.
    pub fn toggle(&mut self, id: PluginId, fields: Vec<SchemaField>, cx: &mut App) {
        if self.forms.remove(&id).is_some() {
            return;
        }
        self.open(id, fields, cx);
    }

    /// Ensures the settings form for `id` is open (no-op if already open).
    pub fn open(&mut self, id: PluginId, fields: Vec<SchemaField>, cx: &mut App) {
        if self.forms.contains_key(&id) {
            return;
        }
        let current = plugins::host(cx).and_then(|h| h.settings(&id).ok());
        let current_obj = current.as_ref().and_then(|v| v.as_object());
        let inputs = fields
            .iter()
            .map(|field| match &field.kind {
                FieldType::String | FieldType::Integer | FieldType::Number | FieldType::Password | FieldType::Textarea | FieldType::StringArray => {
                    let initial = initial_text_value(field, current_obj);
                    let placeholder = default_placeholder(field);
                    let (masked, escaped) = (field.kind == FieldType::Password, field.kind == FieldType::Textarea);
                    PluginFieldInput::Text(cx.new(|cx| {
                        let mut input = SearchField::with_initial(initial, placeholder, cx);
                        if masked {
                            input.set_masked(true, cx);
                        }
                        if escaped { input.with_escaped_newlines() } else { input }
                    }))
                }
                FieldType::Enum { values, .. } => {
                    let initial = initial_text_value(field, current_obj);
                    let val = if values.contains(&initial) {
                        initial
                    } else {
                        values.first().cloned().unwrap_or(initial)
                    };
                    PluginFieldInput::Enum(val)
                }
                FieldType::FileBase64 => PluginFieldInput::FileBase64(initial_text_value(field, current_obj)),
                FieldType::Boolean => PluginFieldInput::Bool(initial_bool_value(field, current_obj)),
            })
            .collect();
        self.forms.insert(id, PluginSettingsForm { fields, inputs, note: None });
    }

    pub fn set_file_result(&mut self, id: &PluginId, field_index: usize, result: Result<String, String>) {
        let Some(form) = self.forms.get_mut(id) else { return };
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
    }

    pub fn clear_file(&mut self, id: &PluginId, field_index: usize) {
        let Some(form) = self.forms.get_mut(id) else { return };
        if let Some(PluginFieldInput::FileBase64(val)) = form.inputs.get_mut(field_index) {
            val.clear();
            form.note = None;
        }
    }

    pub fn toggle_bool(&mut self, id: &PluginId, field_index: usize) {
        let Some(form) = self.forms.get_mut(id) else { return };
        if let Some(PluginFieldInput::Bool(b)) = form.inputs.get_mut(field_index) {
            *b = !*b;
            form.note = None;
        }
    }

    pub fn set_enum(&mut self, id: &PluginId, field_index: usize, value: String) {
        let Some(form) = self.forms.get_mut(id) else { return };
        if let Some(PluginFieldInput::Enum(cur)) = form.inputs.get_mut(field_index) {
            *cur = value;
            form.note = None;
        }
    }

    pub fn save(&mut self, id: &PluginId, cx: &App) -> bool {
        let Some(form) = self.forms.get(id) else { return false };
        let fields = form.fields.clone();
        let values: Vec<FieldInputValue> = form
            .inputs
            .iter()
            .map(|input| match input {
                PluginFieldInput::Text(entity) => FieldInputValue::Text(entity.read(cx).query().to_owned()),
                PluginFieldInput::Enum(s) | PluginFieldInput::FileBase64(s) => FieldInputValue::Text(s.clone()),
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

        let ok = result.is_ok();
        if ok {
            plugins::bump_settings_generation();
        }
        if let Some(form) = self.forms.get_mut(id) {
            form.note = Some(match result {
                Ok(()) => ("設定を保存しました".into(), false),
                Err(e) => (e, true),
            });
        }
        ok
    }
}

/// Prompts for a local file, base64-encodes it on a background thread, and stores it into `forms`.
pub fn pick_file_for<V: 'static>(
    id: PluginId,
    field_index: usize,
    get_forms: fn(&mut V) -> &mut PluginForms,
    cx: &mut Context<V>,
) {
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
            .spawn(async move {
                std::fs::read(&path)
                    .map(|bytes| base64_encode(&bytes))
                    .map_err(|e| e.to_string())
            })
            .await;
        let _ = this.update(cx, |this, cx| {
            get_forms(this).set_file_result(&id, field_index, result);
            cx.notify();
        });
    })
    .detach();
}

/// Renders an open plugin settings form for any GPUI view `V` that owns a `PluginForms`.
/// When `instant_save` is true, boolean and enum toggles immediately save to the plugin host.
pub fn render_settings_form<V: 'static>(
    scope: &'static str,
    mi: usize,
    id: &PluginId,
    form: &PluginSettingsForm,
    instant_save: bool,
    get_forms: fn(&mut V) -> &mut PluginForms,
    cx: &mut Context<V>,
) -> Div {
    let has_manual_fields = form.inputs.iter().any(|i| {
        matches!(i, PluginFieldInput::Text(_) | PluginFieldInput::FileBase64(_))
    });
    let rows: Vec<_> = form
        .fields
        .iter()
        .zip(form.inputs.iter())
        .enumerate()
        .map(|(fi, (field, input))| match input {
            PluginFieldInput::Text(entity) => {
                let reveal = (field.kind == FieldType::Password).then(|| {
                    let masked = entity.read(cx).is_masked();
                    let entity = entity.clone();
                    theme::button((scope, 700_000 + mi * 64 + fi), if masked { "表示" } else { "隠す" }, None, false)
                        .h(px(30.))
                        .px(px(10.))
                        .text_size(px(SMALL))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            entity.update(cx, |input, cx| {
                                let masked = input.is_masked();
                                input.set_masked(!masked, cx);
                            });
                            cx.notify();
                        }))
                });
                let preview = (field.kind == FieldType::Textarea).then(|| {
                    let text = unescape_newlines(entity.read(cx).query());
                    div()
                        .min_h(px(54.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(R_MD))
                        .border_1()
                        .border_color(theme::c(BORDER))
                        .text_size(px(SMALL))
                        .text_color(theme::c(if text.is_empty() { TEXT_3 } else { TEXT_2 }))
                        .children(if text.is_empty() { vec![div().child("改行は \\n で入力できます")] } else { text.lines().map(|l| div().child(l.to_owned())).collect() })
                });
                let hint = (field.kind == FieldType::StringArray).then_some("カンマか改行で区切って入力");
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(field_title(field))
                    .child(div().flex().flex_row().items_center().gap(px(6.)).child(div().flex_1().min_w_0().child(entity.clone())).children(reveal))
                    .children(hint.map(|h| div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(h)))
                    .children(preview)
            }
            PluginFieldInput::Enum(current) => {
                let FieldType::Enum { values, labels } = &field.kind else { unreachable!() };
                let chips = values.iter().zip(labels).enumerate().map(|(oi, (opt, label))| {
                    let selected = opt == current;
                    let id_clone = id.clone();
                    let opt_val = opt.clone();
                    let display = label.clone();
                    theme::chip((scope, mi * 1024 + fi * 32 + oi), display, selected)
                        .h(px(26.))
                        .px(px(10.))
                        .text_size(px(SMALL))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let forms = get_forms(this);
                            forms.set_enum(&id_clone, fi, opt_val.clone());
                            if instant_save {
                                forms.save(&id_clone, cx);
                            }
                            cx.notify();
                        }))
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(field_title(field))
                    .child(div().flex().flex_row().flex_wrap().gap(px(6.)).children(chips))
            }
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
                    .child(field_title(field))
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
                                    .child(
                                        theme::button((scope, 100_000 + mi * 64 + fi), "ファイルを選択...", None, false)
                                            .h(px(28.))
                                            .px(px(10.))
                                            .text_size(px(SMALL))
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                pick_file_for(id_pick.clone(), fi, get_forms, cx);
                                            })),
                                    )
                                    .child(
                                        theme::button((scope, 200_000 + mi * 64 + fi), "クリア", None, false)
                                            .h(px(28.))
                                            .px(px(10.))
                                            .text_size(px(SMALL))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                get_forms(this).clear_file(&id_clear, fi);
                                                cx.notify();
                                            })),
                                    ),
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
                    .child(field_title(field))
                    .child(theme::switch((scope, 300_000 + mi * 64 + fi), *val).on_click(cx.listener(move |this, _, _, cx| {
                        let forms = get_forms(this);
                        forms.toggle_bool(&id_clone, fi);
                        if instant_save {
                            forms.save(&id_clone, cx);
                        }
                        cx.notify();
                    })))
            }
        })
        .collect();

    let save_id = id.clone();
    let note_el = form.note.as_ref().map(|(msg, is_err)| {
        div()
            .text_size(px(CAPTION))
            .text_color(theme::c(if *is_err { WARN } else { ACCENT }))
            .child(SharedString::from(msg.clone()))
    });

    let mut container = div()
        .pt(px(8.))
        .border_t_1()
        .border_color(theme::c(BORDER))
        .flex()
        .flex_col()
        .gap(px(8.))
        .children(rows);

    if has_manual_fields || !instant_save {
        container = container.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(div().flex_1().children(note_el))
                .child(
                    theme::button((scope, 400_000 + mi), "保存", Some(Icon::Check), true)
                        .h(px(28.))
                        .px(px(12.))
                        .text_size(px(SMALL))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            get_forms(this).save(&save_id, cx);
                            cx.notify();
                        })),
                ),
        );
    } else if let Some(note) = note_el {
        container = container.child(note);
    }

    container
}

/// A field's title (with `*` when required) and its caption under it.
fn field_title(field: &SchemaField) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(1.))
        .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(field.label())))
        .children(field.caption().map(|c| div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(SharedString::from(c))))
}

/// Running plugins that registered an extension of `world`, in plugin id order.
pub fn manifests_for_world(world: World, cx: &App) -> Vec<plugins::PluginView> {
    let Some(host) = plugins::host(cx) else {
        return Vec::new();
    };
    plugins::views(&host).into_iter().filter(|p| p.has_world(world)).collect()
}

/// Compact cards for all installed plugins of `world`, with extension toggle switches and
/// expandable inline settings forms, or `None` when no plugin of `world` is installed, so the
/// caller can drop the whole section.
pub fn render_world_cards_if_any<V: 'static>(
    scope: &'static str,
    world: World,
    get_forms_ref: fn(&V) -> &PluginForms,
    get_forms_mut: fn(&mut V) -> &mut PluginForms,
    view: &V,
    cx: &mut Context<V>,
) -> Option<Div> {
    let manifests = manifests_for_world(world, cx);
    if manifests.is_empty() {
        return None;
    }

    let active_list = plugins::steps(&prefs::get(cx).pipeline, world).to_vec();
    let forms = get_forms_ref(view);

    let cards = manifests.into_iter().enumerate().map(|(mi, manifest)| {
        let schema_fields = manifest.settings_schema.as_ref().map(parse_schema_fields).unwrap_or_default();
        let has_settings = !schema_fields.is_empty();
        let expanded_form = forms.get(&manifest.id);
        let is_expanded = expanded_form.is_some();

        let ext_rows: Vec<_> = manifest
            .extensions_for(world)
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
                    .gap(px(8.))
                    .py(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(SMALL))
                            .text_color(theme::c(TEXT))
                            .truncate()
                            .child(SharedString::from(ext.label.clone())),
                    )
                    .child(
                        theme::switch((scope, 500_000 + mi * 32 + ei), enabled).on_click(cx.listener(move |_, _, _, cx| {
                            plugins::toggle_saved(cx, &m_clone, &s_clone);
                        })),
                    )
            })
            .collect();

        let toggle_id = manifest.id.clone();
        let toggle_fields = schema_fields.clone();
        let form_el = expanded_form.map(|form| {
            render_settings_form(scope, mi, &manifest.id, form, false, get_forms_mut, cx)
        });

        div()
            .p(px(10.))
            .rounded(px(R_MD))
            .bg(theme::c(FILL))
            .border_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(BODY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::c(TEXT))
                                    .truncate()
                                    .child(SharedString::from(manifest.name.clone())),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(CAPTION))
                                    .text_color(theme::c(TEXT_3))
                                    .child(format!("v{}", manifest.version)),
                            ),
                    )
                    .when(has_settings, |d| {
                        d.child(
                            theme::chip((scope, 600_000 + mi), "設定", is_expanded)
                                .h(px(24.))
                                .px(px(10.))
                                .text_size(px(CAPTION))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    get_forms_mut(this).toggle(toggle_id.clone(), toggle_fields.clone(), cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .children(ext_rows)
            .children(form_el)
    });

    Some(div().flex().flex_col().gap(px(8.)).children(cards))
}
