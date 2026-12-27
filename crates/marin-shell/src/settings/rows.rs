//! The rows the settings pages and the setup window are laid out with.

use nsh_core::prelude::*;

use crate::icons::{Icon, icon};
use crate::theme::{ACCENT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, WARN, c};

/// A row of a list being dragged: where it started and how far the pointer has moved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowDrag {
    pub from: usize,
    pub dy: f32,
}

impl RowDrag {
    /// The slot the row would drop into among `len` rows, each `row_h` high.
    pub fn to(self, len: usize, row_h: f32) -> usize {
        (self.from as f32 + (self.dy / row_h).round()).clamp(0., len.saturating_sub(1) as f32) as usize
    }

    /// How far row `idx` is drawn from its place: the dragged row follows the pointer, and the rows
    /// between its start and its slot make room.
    pub fn offset(self, idx: usize, len: usize, row_h: f32) -> f32 {
        let to = self.to(len, row_h);
        if idx == self.from {
            self.dy.clamp(-(self.from as f32) * row_h, (len.saturating_sub(1) - self.from) as f32 * row_h)
        } else if self.from < to && (self.from + 1..=to).contains(&idx) {
            -row_h
        } else if to < self.from && (to..self.from).contains(&idx) {
            row_h
        } else {
            0.
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Probe {
    Idle,
    Running,
    Done(Result<String, String>),
}

impl Probe {
    pub fn running(&self) -> bool {
        matches!(self, Probe::Running)
    }
}

/// What an EDCB needs set up before marin can play from it.
pub const EDCB_NOTE: &str = "EDCB を使うには、EpgTimerSrv でネットワーク接続を許可し、「視聴に使用するBonDriver」を設定し、EpgDataCap_Bon の TCP 送信先に「SrvPipe」を追加してください";

/// The line under a URL field saying how its test went.
pub fn probe_note(probe: Signal<Probe>) -> AnyElement {
    dynamic(move || {
        let (line, color, glyph) = match probe.get() {
            Probe::Idle => return None,
            Probe::Running => ("接続しています...".to_owned(), TEXT_2, Icon::Network),
            Probe::Done(Ok(msg)) => (msg, ACCENT, Icon::Check),
            Probe::Done(Err(msg)) => (msg, WARN, Icon::Alert),
        };
        Some(
            view()
                .flex_row()
                .items_start()
                .gap(px(6.))
                .child(icon(glyph, 13., color))
                .child(text(line).flex_1().text_size(px(SMALL)).text_color(c(color))),
        )
    })
}

pub fn group_heading(label: &'static str) -> View {
    view().pt(px(22.)).pb(px(6.)).child(text(label).text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_3)))
}

fn titles(title: &'static str, description: Option<AnyElement>) -> View {
    view()
        .flex_1()
        .gap(px(3.))
        .child(text(title).text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(TEXT)))
        .child(description)
}

pub fn note(line: impl IntoReactive<SharedString>) -> Text {
    text(line).text_size(px(SMALL)).text_color(c(TEXT_2))
}

pub fn item(title: &'static str, description: Option<&'static str>, control: impl IntoElement) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .py(px(12.))
        .border_b_1()
        .border_color(c(BORDER))
        .child(titles(title, description.map(|d| note(d).into_element())))
        .child(view().flex_none().child(control))
}

pub fn block(title: &'static str, description: Option<AnyElement>, control: impl IntoElement) -> View {
    view().gap(px(10.)).py(px(12.)).border_b_1().border_color(c(BORDER)).child(titles(title, description)).child(control)
}

pub fn nav_item(glyph: Icon, label: &'static str, on: bool, on_press: impl Fn() + 'static) -> View {
    view()
        .flex_row()
        .h(px(30.))
        .px(px(10.))
        .rounded(px(R_MD - 3.))
        .items_center()
        .gap(px(9.))
        .bg(c(if on { FILL_ACTIVE } else { 0x00000000 }))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(icon(glyph, 15., if on { ACCENT } else { TEXT_2 }))
        .child(
            text(label)
                .flex_1()
                .truncate()
                .text_size(px(BODY))
                .font_weight(if on { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                .text_color(c(if on { TEXT } else { TEXT_2 })),
        )
}

/// Asks for a folder; `picked` hears it unless the user cancels.
pub fn browse_folder(prompt: &'static str, picked: impl FnOnce(std::path::PathBuf) + 'static) {
    spawn(async move {
        let dialog = nsh_core::file_dialog::OpenDialog::folders().title(prompt);
        if let Ok(Some(paths)) = nsh_core::element::pick_paths(dialog).await
            && let Some(path) = paths.into_iter().next()
        {
            picked(path);
        }
    });
}

/// Mutually exclusive options side by side, each as wide as its label. `items` are (label,
/// selected, on_press).
pub fn segmented(items: Vec<(String, bool, crate::kit::Action)>) -> View {
    view().flex_row().flex_none().p(px(3.)).gap(px(2.)).rounded(px(R_MD)).bg(c(FILL)).child(
        items
            .into_iter()
            .map(|(label, selected, action)| {
                view()
                    .flex_none()
                    .h(px(26.))
                    .px(px(10.))
                    .items_center()
                    .justify_center()
                    .rounded(px(R_MD - 3.))
                    .bg(c(if selected { FILL_ACTIVE } else { 0x00000000 }))
                    .hover(|s| s.bg(c(FILL_HOVER)))
                    .cursor(Cursor::Pointer)
                    .on_press(move || action())
                    .child(text(label).whitespace_nowrap().text_size(px(SMALL)).text_color(c(if selected { TEXT } else { TEXT_2 })))
            })
            .collect::<Vec<_>>(),
    )
}

pub fn field_row(field: impl IntoElement, buttons: Vec<AnyElement>) -> View {
    view().flex_row().items_center().gap(px(8.)).child(view().flex_1().child(field)).child(buttons)
}
