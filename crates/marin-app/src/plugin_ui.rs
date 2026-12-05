//! Reusable schema-driven plugin settings forms and concern-based plugin lists.
//!
//! Shared by the settings window, the capture window's settings drawer, and the player's
//! overlay control popover so every plugin can be toggled and configured where it is used.

use std::collections::HashMap;

use gpui::{App, Context, Div, Entity, FontWeight, PathPromptOptions, SharedString, div, prelude::*, px};
use marin_plugin_host::install::{InstallSource, InstallSourceKind};
use marin_plugin_host::{Manifest, PluginId, StepRef, World};

use crate::icons::Icon;
use crate::plugins;
use crate::prefs;
use crate::search::SearchField;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN};

#[derive(Clone, Debug, PartialEq)]
pub enum FieldType {
    String,
    Enum(Vec<String>),
    FileBase64,
    Integer,
    Number,
    Boolean,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SchemaField {
    pub key: String,
    pub title: String,
    pub kind: FieldType,
    pub default: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldInputValue {
    Text(String),
    Bool(bool),
}

pub enum PluginFieldInput {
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
                FieldType::String | FieldType::Integer | FieldType::Number => {
                    let initial = initial_text_value(field, current_obj);
                    let placeholder = default_placeholder(field);
                    PluginFieldInput::Text(cx.new(|cx| SearchField::with_initial(initial, placeholder, cx)))
                }
                FieldType::Enum(options) => {
                    let initial = initial_text_value(field, current_obj);
                    let val = if options.contains(&initial) {
                        initial
                    } else {
                        options.first().cloned().unwrap_or(initial)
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
            PluginFieldInput::Text(entity) => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(field.title.clone())))
                .child(entity.clone()),
            PluginFieldInput::Enum(current) => {
                let FieldType::Enum(options) = &field.kind else { unreachable!() };
                let chips = options.iter().enumerate().map(|(oi, opt)| {
                    let selected = opt == current;
                    let id_clone = id.clone();
                    let opt_val = opt.clone();
                    let display = friendly_enum_label(opt);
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
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(field.title.clone())))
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
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(field.title.clone())))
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

/// Installed plugin manifests matching `world`, in deterministic manifest order.
pub fn manifests_for_world(world: World, cx: &App) -> Vec<Manifest> {
    let Some(host) = plugins::host(cx) else {
        return Vec::new();
    };
    host.manifests().filter(|m| m.world == world).cloned().collect()
}

/// Renders compact cards for all installed plugins of `world`, with extension toggle switches
/// and expandable inline settings forms. With none installed it renders nothing: `empty_hint`
/// is kept for callers written against the old empty box and is no longer shown.
pub fn render_world_cards<V: 'static>(
    scope: &'static str,
    world: World,
    _empty_hint: &'static str,
    get_forms_ref: fn(&V) -> &PluginForms,
    get_forms_mut: fn(&mut V) -> &mut PluginForms,
    view: &V,
    cx: &mut Context<V>,
) -> Div {
    render_world_cards_if_any(scope, world, get_forms_ref, get_forms_mut, view, cx).unwrap_or_else(div)
}

/// `render_world_cards`, or `None` when no plugin of `world` is installed, so the caller can
/// drop the whole section.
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
                            prefs::edit(cx, |s| plugins::toggle(&mut s.pipeline, &m_clone, s_clone.clone()));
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

/// Where a plugin was installed from, for its row: `GitHub: owner/repo`, or the link itself.
pub fn install_source_label(source: &InstallSource) -> String {
    match (source.kind, source.owner.as_deref(), source.repo.as_deref()) {
        (InstallSourceKind::Direct, _, _) | (_, None, _) | (_, _, None) => source.url.clone(),
        (_, Some(owner), Some(repo)) => format!("GitHub: {owner}/{repo}"),
    }
}

/// `v0.1.0 → v0.2.0`.
pub fn update_badge_label(installed: &str, latest: &str) -> String {
    let v = |s: &str| if s.starts_with('v') { s.to_owned() } else { format!("v{s}") };
    format!("{} → {}", v(installed), v(latest))
}

/// The banner text over the plugin list when updates are available.
pub fn updates_banner_label(count: usize) -> String {
    format!("{count}件のプラグインに更新があります")
}

pub fn friendly_enum_label(raw: &str) -> String {
    match raw {
        "top-left" => "左上".into(),
        "top-right" => "右上".into(),
        "bottom-left" => "左下".into(),
        "bottom-right" => "右下".into(),
        other => other.to_owned(),
    }
}

pub fn base64_encode(input: &[u8]) -> String {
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

pub fn base64_decoded_len(b64: &str) -> usize {
    let bytes = b64.trim().as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    let padding = bytes.iter().rev().take(2).take_while(|&&b| b == b'=').count();
    (bytes.len() * 3 / 4).saturating_sub(padding)
}

pub fn format_byte_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub fn parse_schema_fields(schema: &serde_json::Value) -> Vec<SchemaField> {
    let Some(props) = schema.get("properties").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, prop) in props {
        let Some(obj) = prop.as_object() else { continue };
        let kind = match obj.get("type").and_then(|v| v.as_str()) {
            Some("string") if obj.get("format").and_then(|v| v.as_str()) == Some("file-base64") => FieldType::FileBase64,
            Some("string") => {
                if let Some(opts) = obj.get("enum").and_then(|v| v.as_array()) {
                    let strings: Vec<String> = opts.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
                    if !strings.is_empty() {
                        FieldType::Enum(strings)
                    } else {
                        FieldType::String
                    }
                } else {
                    FieldType::String
                }
            }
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
        FieldType::String | FieldType::Enum(_) | FieldType::FileBase64 => value.as_str().map(str::to_owned),
        FieldType::Integer => value
            .as_i64()
            .map(|n| n.to_string())
            .or_else(|| value.as_u64().map(|n| n.to_string())),
        FieldType::Number => value.as_f64().map(|n| n.to_string()),
        FieldType::Boolean => None,
    }
}

pub fn initial_text_value(field: &SchemaField, current: Option<&serde_json::Map<String, serde_json::Value>>) -> String {
    current
        .and_then(|m| m.get(&field.key))
        .and_then(|v| value_to_text(&field.kind, v))
        .or_else(|| field.default.as_ref().and_then(|v| value_to_text(&field.kind, v)))
        .unwrap_or_default()
}

pub fn default_placeholder(field: &SchemaField) -> String {
    field
        .default
        .as_ref()
        .and_then(|v| value_to_text(&field.kind, v))
        .unwrap_or_default()
}

pub fn initial_bool_value(field: &SchemaField, current: Option<&serde_json::Map<String, serde_json::Value>>) -> bool {
    current
        .and_then(|m| m.get(&field.key))
        .and_then(|v| v.as_bool())
        .or_else(|| field.default.as_ref().and_then(|v| v.as_bool()))
        .unwrap_or(false)
}

pub fn build_settings_json(
    fields: &[SchemaField],
    values: &[FieldInputValue],
    existing: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let mut map = existing.cloned().unwrap_or_default();
    for (field, val) in fields.iter().zip(values.iter()) {
        match (&field.kind, val) {
            (FieldType::String | FieldType::Enum(_) | FieldType::FileBase64, FieldInputValue::Text(s)) => {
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
    fn parse_schema_fields_handles_supported_types_enums_and_fallbacks() {
        let schema = json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "title": "API URL", "default": "http://localhost:41595" },
                "corner": { "type": "string", "title": "位置", "enum": ["top-left", "top-right"], "default": "top-right" },
                "retries": { "type": "integer", "default": 3 },
                "opacity": { "type": "number", "title": "", "default": 0.75 },
                "enabled": { "type": "boolean", "title": "有効", "default": true },
                "file": { "type": "string", "format": "file-base64", "title": "ファイル" },
                "tags": { "type": "array" },
                "nested": { "type": "object" }
            }
        });
        let fields = parse_schema_fields(&schema);
        assert_eq!(fields.len(), 6);
        assert_eq!(
            fields.iter().find(|f| f.key == "corner").unwrap().kind,
            FieldType::Enum(vec!["top-left".into(), "top-right".into()])
        );
        assert_eq!(
            fields.iter().find(|f| f.key == "file").unwrap().kind,
            FieldType::FileBase64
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
        assert_eq!(initial_text_value(field("url"), None), "http://default");
        assert_eq!(initial_text_value(field("count"), None), "5");
        assert!(initial_bool_value(field("flag"), None));
    }

    #[test]
    fn build_settings_json_validates_numbers_and_preserves_unknown_keys() {
        let schema = json!({
            "properties": {
                "url": { "type": "string", "title": "URL" },
                "count": { "type": "integer", "title": "回数" },
                "ratio": { "type": "number", "title": "倍率" },
                "flag": { "type": "boolean", "title": "有効" }
            }
        });
        let fields = parse_schema_fields(&schema);
        let existing = json!({ "extra": "keep" });
        let values = [
            FieldInputValue::Text("http://a".into()),
            FieldInputValue::Text("10".into()),
            FieldInputValue::Text("0.5".into()),
            FieldInputValue::Bool(true),
        ];
        // Note: JSON object property order is alphabetical in serde_json::Map (BTreeMap).
        let by_key: Vec<FieldInputValue> = fields
            .iter()
            .map(|f| match f.key.as_str() {
                "url" => values[0].clone(),
                "count" => values[1].clone(),
                "ratio" => values[2].clone(),
                "flag" => values[3].clone(),
                _ => unreachable!(),
            })
            .collect();
        let out = build_settings_json(&fields, &by_key, existing.as_object()).unwrap();
        assert_eq!(out["extra"], "keep");
        assert_eq!(out["url"], "http://a");
        assert_eq!(out["count"], 10);
        assert_eq!(out["ratio"], 0.5);
        assert_eq!(out["flag"], true);
    }

    #[test]
    fn install_source_label_names_the_repo_or_falls_back_to_the_link() {
        let mut source = InstallSource {
            url: "https://github.com/acme/marin-tools/releases".into(),
            kind: InstallSourceKind::GithubRelease,
            owner: Some("acme".into()),
            repo: Some("marin-tools".into()),
            git_ref: None,
            subpath: None,
            release_tag: Some("v1.0.0".into()),
            installed_version: "1.0.0".into(),
        };
        assert_eq!(install_source_label(&source), "GitHub: acme/marin-tools");
        source.kind = InstallSourceKind::Direct;
        assert_eq!(install_source_label(&source), "https://github.com/acme/marin-tools/releases");
        source.kind = InstallSourceKind::GithubRepo;
        source.owner = None;
        assert_eq!(install_source_label(&source), "https://github.com/acme/marin-tools/releases");
    }

    #[test]
    fn update_labels_are_short_and_versioned() {
        assert_eq!(update_badge_label("0.1.0", "0.2.0"), "v0.1.0 → v0.2.0");
        assert_eq!(update_badge_label("v1.0.0", "1.1.0"), "v1.0.0 → v1.1.0");
        assert_eq!(updates_banner_label(2), "2件のプラグインに更新があります");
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
}
