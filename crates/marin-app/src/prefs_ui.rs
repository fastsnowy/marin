//! Preference controls that any window can host. Each control writes `Prefs` from a plain `App`
//! closure, and each text field is an entity the hosting view owns, so the settings window, the
//! setup window and the capture window can show the same section.

use std::path::PathBuf;

use gpui::{AnyElement, App, Div, Entity, PathPromptOptions, SharedString, div, prelude::*, px};

use crate::icons::Icon;
use crate::prefs;
use crate::search::SearchField;
use crate::state::{CaptureCaptionMode, CaptureSize, Format, MAX_JPEG_QUALITY, MIN_JPEG_QUALITY, Settings, SinkCaptionMode};
use crate::theme::{self, CAPTION, SMALL, TEXT, TEXT_2, TEXT_3, WARN};

const CAPTURE_WINDOW_PRESETS: &[(u32, &str)] = &[(500, "±0.5秒"), (1000, "±1.0秒"), (2000, "±2.0秒"), (3000, "±3.0秒")];
const JPEG_QUALITY_PRESETS: &[u8] = &[70, 80, 90, 95, 100];
const CAPTURE_SIZE_CHOICES: &[(CaptureSize, &str)] = &[
    (CaptureSize::Fhd, "1920×1080"),
    (CaptureSize::Hd, "1280×720"),
    (CaptureSize::Uhd, "3840×2160"),
    (CaptureSize::Source, "ソース解像度"),
];
const CAPTION_MODE_CHOICES: &[(CaptureCaptionMode, &str)] = &[
    (CaptureCaptionMode::None, "なし"),
    (CaptureCaptionMode::Burned, "字幕あり"),
    (CaptureCaptionMode::Both, "両方（あり＋なし）"),
];
const SINK_CAPTION_MODE_CHOICES: &[(SinkCaptionMode, &str)] = &[
    (SinkCaptionMode::FollowSave, "保存設定と同じ"),
    (SinkCaptionMode::None, "なし"),
    (SinkCaptionMode::Burned, "字幕あり"),
    (SinkCaptionMode::Both, "両方"),
];

fn caption_mode_label(mode: CaptureCaptionMode) -> &'static str {
    CAPTION_MODE_CHOICES.iter().find(|(m, _)| *m == mode).map_or("なし", |(_, label)| label)
}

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

/// One capture control and the words that go with it, laid out by the hosting view.
pub struct CaptureItem {
    pub title: &'static str,
    pub description: Option<&'static str>,
    pub control: AnyElement,
}

/// Save format, JPEG quality (for JPEG), output size, caption burn-in for saves and for send
/// plugins, copy-on-save and decode range.
pub fn capture_items(cx: &App) -> Vec<CaptureItem> {
    let settings = prefs::get(cx);
    let format = settings.format;
    let jpeg_quality = settings.clamped_jpeg_quality();
    let capture_size = settings.capture_size;
    let copy_on_save = settings.copy_on_save;
    let window_ms = settings.clamped_capture_window_ms();
    let caption_mode = settings.capture_caption_mode;
    let sink_mode = settings.sink_caption_mode;
    let sink_effective = settings.effective_sink_caption_mode();
    let format_control = theme::segmented([Format::Png, Format::Jpeg].map(|f| {
        let label = match f {
            Format::Png => "PNG",
            Format::Jpeg => "JPEG",
        };
        (div().id(label).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.format = f)).child(label), format == f)
    }));
    let quality_control = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(theme::segmented(JPEG_QUALITY_PRESETS.iter().map(|&q| {
            (
                div()
                    .id(("jpg-q", q as usize))
                    .on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.jpeg_quality = q))
                    .child(format!("{q}")),
                jpeg_quality == q,
            )
        })))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(
                    theme::button("jpg-q-dec", "−", None, false)
                        .h(px(26.))
                        .px(px(8.))
                        .on_click(move |_, _, cx: &mut App| {
                            prefs::edit(cx, |s| s.jpeg_quality = s.clamped_jpeg_quality().saturating_sub(5).max(MIN_JPEG_QUALITY));
                        }),
                )
                .child(div().w(px(30.)).text_center().text_size(px(SMALL)).text_color(theme::c(TEXT)).child(format!("{jpeg_quality}")))
                .child(
                    theme::button("jpg-q-inc", "+", None, false)
                        .h(px(26.))
                        .px(px(8.))
                        .on_click(move |_, _, cx: &mut App| {
                            prefs::edit(cx, |s| s.jpeg_quality = s.clamped_jpeg_quality().saturating_add(5).min(MAX_JPEG_QUALITY));
                        }),
                ),
        );
    let size_control = theme::segmented(CAPTURE_SIZE_CHOICES.iter().map(|&(sz, text)| {
        (
            div()
                .id(("cap-size", sz as usize))
                .on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.capture_size = sz))
                .child(text),
            capture_size == sz,
        )
    }));
    let copy_control = theme::switch("cap-copy-on-save", copy_on_save).on_click(move |_, _, cx: &mut App| {
        prefs::edit(cx, |s| s.copy_on_save = !s.copy_on_save);
    });
    let window_control = theme::segmented(CAPTURE_WINDOW_PRESETS.iter().map(|&(ms, label)| {
        (
            div().id(("cap-win", ms as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.capture_window_ms = ms)).child(label),
            window_ms == ms,
        )
    }));
    let caption_control = theme::segmented(CAPTION_MODE_CHOICES.iter().map(|&(mode, text)| {
        (
            div().id(("cap-caption", mode as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.capture_caption_mode = mode)).child(text),
            caption_mode == mode,
        )
    }));
    let sink_control = div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(4.))
        .child(theme::segmented(SINK_CAPTION_MODE_CHOICES.iter().map(|&(mode, text)| {
            (
                div().id(("sink-caption", mode as usize)).on_click(move |_, _, cx: &mut App| prefs::edit(cx, |s| s.sink_caption_mode = mode)).child(text),
                sink_mode == mode,
            )
        })))
        .when(sink_mode == SinkCaptionMode::FollowSave, |d| {
            d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(format!("現在: {}", caption_mode_label(sink_effective))))
        });
    let item = |title, description, control: AnyElement| CaptureItem { title, description, control };
    let mut items = vec![item("保存形式", None, format_control.into_any_element())];
    if format == Format::Jpeg {
        items.push(item("JPEG 品質", Some("50–100。数値が大きいほど高画質でファイルが大きくなります"), quality_control.into_any_element()));
    }
    items.push(item("出力サイズ", None, size_control.into_any_element()));
    items.push(item(
        "字幕の焼き込み",
        Some("キャプチャ保存・コピー時に放送字幕を画像へ焼き込む（両方は字幕あり/なしの2枚を保存）"),
        caption_control.into_any_element(),
    ));
    items.push(item("外部送信の字幕", Some("送信プラグインへ渡す画像の字幕設定"), sink_control.into_any_element()));
    items.push(item("保存時にクリップボードへコピー", None, copy_control.into_any_element()));
    items.push(item("前後デコード範囲", Some("キャプチャ画面で前後に選べるフレームの範囲"), window_control.into_any_element()));
    items
}

/// The capture folder field with 参照 and 適用, and the folder in use under it.
pub fn capture_dir_block(fields: &CaptureFields, cx: &App) -> Div {
    let in_use = prefs::capture_dir(cx).display().to_string();
    let in_use: SharedString = if prefs::capture_dir_overridden(cx) { format!("使用中: {in_use}（起動オプション --out）") } else { format!("使用中: {in_use}") }.into();
    let apply = fields.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(capture_dir_row(fields).child(
            theme::button("capture-dir-apply", "適用", Some(Icon::Check), true).on_click(move |_, _, cx: &mut App| apply.apply_dir(cx)),
        ))
        .child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).truncate().child(in_use))
}

/// Every control of `capture_items` and the save folder.
pub fn capture_section(fields: &CaptureFields, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(16.))
        .children(capture_items(cx).into_iter().map(|i| setting_row(i.title, i.control)))
        .child(div().flex().flex_col().gap(px(6.)).child(label("キャプチャ保存先")).child(capture_dir_block(fields, cx)))
}

/// The folder field and its 参照 button. 参照 saves the picked folder right away.
pub fn capture_dir_row(fields: &CaptureFields) -> Div {
    folder_row(&fields.dir, "capture-dir-browse", "キャプチャ保存先フォルダを選択", |s, path| s.capture_dir = Some(path))
}

/// A folder field and a 参照 button that saves the picked folder with `save`.
pub fn folder_row(field: &Entity<SearchField>, browse_id: &'static str, prompt: &'static str, save: fn(&mut Settings, PathBuf)) -> Div {
    let browse = field.clone();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(div().flex_1().min_w_0().child(field.clone()))
        .child(theme::button(browse_id, "参照...", Some(Icon::FolderOpen), false).on_click(move |_, _, cx: &mut App| browse_dir(browse.clone(), prompt, save, cx)))
}

fn browse_dir(field: Entity<SearchField>, prompt: &'static str, save: fn(&mut Settings, PathBuf), cx: &mut App) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt.into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = receiver.await else { return };
        let Some(path) = paths.into_iter().next() else { return };
        cx.update(|cx| {
            field.update(cx, |f, cx| f.set_text(path.display().to_string(), cx));
            prefs::edit(cx, |s| save(s, path));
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
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(label(text))
        .child(control)
}
