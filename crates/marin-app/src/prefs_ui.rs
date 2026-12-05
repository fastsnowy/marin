//! Preference controls that any window can host. Each control writes `Prefs` from a plain `App`
//! closure, and each text field is an entity the hosting view owns, so the settings window, the
//! setup window and the capture window can show the same section.

use std::path::PathBuf;

use gpui::{App, Div, Entity, PathPromptOptions, SharedString, div, prelude::*, px};

use crate::icons::Icon;
use crate::prefs;
use crate::search::SearchField;
use crate::state::Format;
use crate::theme::{self, CAPTION, SMALL, TEXT_2, TEXT_3, WARN};

const CAPTURE_WINDOW_PRESETS: &[(u32, &str)] = &[(500, "±0.5秒"), (1000, "±1.0秒"), (2000, "±2.0秒"), (3000, "±3.0秒")];

/// The text fields of the capture section, owned by the view that shows it.
#[derive(Clone)]
pub struct CaptureFields {
    pub dir: Entity<SearchField>,
}

impl CaptureFields {
    pub fn new(cx: &mut App) -> Self {
        let saved = prefs::get(cx).capture_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let placeholder = marin_capture::default_dir().display().to_string();
        Self { dir: cx.new(|cx| SearchField::with_initial(saved, placeholder, cx)) }
    }

    /// Saves the folder typed in the field. An empty field means the default folder.
    pub fn apply_dir(&self, cx: &mut App) {
        let raw = self.dir.read(cx).query().trim().to_owned();
        prefs::edit(cx, |s| s.capture_dir = (!raw.is_empty()).then(|| PathBuf::from(raw)));
    }
}

/// Save format, decode range and save folder.
pub fn capture_section(fields: &CaptureFields, cx: &App) -> Div {
    let settings = prefs::get(cx);
    let format = settings.format;
    let window_ms = settings.clamped_capture_window_ms();
    let format_control = theme::segmented([Format::Png, Format::Jpeg].map(|f| {
        let label = match f {
            Format::Png => "PNG",
            Format::Jpeg => "JPEG",
        };
        (div().id(label).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.format = f)).child(label), format == f)
    }));
    let window_control = theme::segmented(CAPTURE_WINDOW_PRESETS.iter().map(|&(ms, label)| {
        (
            div().id(("cap-win", ms as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.capture_window_ms = ms)).child(label),
            window_ms == ms,
        )
    }));
    let in_use = prefs::capture_dir(cx).display().to_string();
    let in_use: SharedString = if prefs::capture_dir_overridden(cx) { format!("使用中: {in_use}（起動オプション --out）") } else { format!("使用中: {in_use}") }.into();
    let apply = fields.clone();

    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .child(setting_row("保存形式", format_control))
        .child(setting_row("前後デコード範囲", window_control))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(label("キャプチャ保存先"))
                .child(
                    capture_dir_row(fields).child(
                        theme::button("capture-dir-apply", "適用", Some(Icon::Check), true).on_click(move |_, _, cx: &mut App| apply.apply_dir(cx)),
                    ),
                )
                .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(in_use)),
        )
}

/// The folder field and its 参照 button. 参照 saves the picked folder right away.
pub fn capture_dir_row(fields: &CaptureFields) -> Div {
    let field = fields.dir.clone();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(div().flex_1().min_w_0().child(fields.dir.clone()))
        .child(theme::button("capture-dir-browse", "参照...", Some(Icon::FolderOpen), false).on_click(move |_, _, cx: &mut App| browse_capture_dir(field.clone(), cx)))
}

fn browse_capture_dir(field: Entity<SearchField>, cx: &mut App) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("キャプチャ保存先フォルダを選択".into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = receiver.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        cx.update(|cx| {
            field.update(cx, |f, cx| f.set_text(path.display().to_string(), cx));
            prefs::edit(cx, |s| s.capture_dir = Some(path));
        });
    })
    .detach();
}

/// Where a Mirakurun connection test stands.
pub enum Probe {
    Idle,
    Running,
    Done(Result<String, String>),
}

pub fn probe_note(probe: &Probe) -> Option<Div> {
    let (text, color, glyph) = match probe {
        Probe::Idle => return None,
        Probe::Running => ("接続しています...".to_owned(), TEXT_2, Icon::Network),
        Probe::Done(Ok(msg)) => (msg.clone(), theme::ACCENT, Icon::Check),
        Probe::Done(Err(msg)) => (msg.clone(), WARN, Icon::Alert),
    };
    Some(
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(6.))
            .text_size(px(SMALL))
            .text_color(theme::c(color))
            .child(theme::icon(glyph, 13., color))
            .child(div().flex_1().min_w_0().child(SharedString::from(text))),
    )
}

pub fn label(text: &'static str) -> Div {
    div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(text)
}

pub fn setting_row(text: &'static str, control: impl IntoElement) -> Div {
    div().flex().flex_row().items_center().justify_between().gap(px(12.)).child(label(text)).child(control)
}
