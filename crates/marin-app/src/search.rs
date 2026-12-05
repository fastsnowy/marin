//! Single-line text input with IME composition (marked text) so Japanese can be entered.
//! Used for the guide's search field and the settings panel's URL / folder fields.

use std::ops::Range;

use gpui::{
    Bounds, Context, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Pixels, Point, Render, SharedString, UTF16Selection, Window,
    actions, canvas, div, prelude::*, px,
};

use crate::theme::{self, BODY, BORDER, FILL, R_SM, TEXT, TEXT_3};

actions!(search, [Backspace, Paste]);

pub struct SearchField {
    focus: FocusHandle,
    text: String,
    placeholder: SharedString,
    leading: Option<SharedString>,
    width: Option<f32>,
    /// The IME composition, a byte range of `text`. Text is always typed at the end, so the
    /// caret sits after it.
    marked: Option<Range<usize>>,
}

impl SearchField {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), text: String::new(), placeholder: "番組を検索...".into(), leading: None, width: Some(220.), marked: None }
    }

    pub fn with_initial(text: impl Into<String>, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: text.into(),
            placeholder: placeholder.into(),
            leading: None,
            width: None,
            marked: None,
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The committed text, without a composition in progress.
    pub fn query(&self) -> &str {
        match &self.marked {
            Some(m) => &self.text[..m.start],
            None => &self.text,
        }
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.text = text.into();
        self.marked = None;
        cx.notify();
    }

    pub fn append(&mut self, suffix: &str, cx: &mut Context<Self>) {
        if let Some(m) = self.marked.take() {
            self.text.truncate(m.start);
        }
        self.text.push_str(suffix);
        cx.notify();
    }

    /// Appends the clipboard's text, on one line.
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        let line: String = text.lines().map(str::trim).collect::<Vec<_>>().join(" ");
        if let Some(m) = self.marked.take() {
            self.text.truncate(m.start);
        }
        self.text.push_str(line.trim());
        cx.notify();
    }

    fn on_paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        self.paste(cx);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if self.marked.is_none() {
            self.text.pop();
            cx.notify();
        }
    }

    fn utf16_of(&self, offset: usize) -> usize {
        self.text[..offset].encode_utf16().count()
    }

    fn offset_of_utf16(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        for (i, c) in self.text.char_indices() {
            if utf16 >= offset {
                return i;
            }
            utf16 += c.len_utf16();
        }
        self.text.len()
    }

    fn range_of_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_of_utf16(r.start)..self.offset_of_utf16(r.end)
    }

    /// The range an edit replaces: the one given, else the composition, else the end.
    fn target(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        range_utf16.map(|r| self.range_of_utf16(&r)).or(self.marked.clone()).unwrap_or(self.text.len()..self.text.len())
    }
}

impl EntityInputHandler for SearchField {
    fn text_for_range(&mut self, range: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let range = self.range_of_utf16(&range);
        actual.replace(self.utf16_of(range.start)..self.utf16_of(range.end));
        Some(self.text[range].to_owned())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let end = self.utf16_of(self.text.len());
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.utf16_of(self.text.len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| self.utf16_of(m.start)..self.utf16_of(m.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.target(range);
        self.text.replace_range(range, text);
        self.marked = None;
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        self.text.replace_range(range.clone(), text);
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        cx.notify();
    }

    /// The IME candidate window opens under the whole field.
    fn bounds_for_range(&mut self, _: Range<usize>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.utf16_of(self.text.len()))
    }
}

impl Render for SearchField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (committed, composing) = match &self.marked {
            Some(m) => (self.text[..m.start].to_owned(), self.text[m.clone()].to_owned()),
            None => (self.text.clone(), String::new()),
        };
        let focused = self.focus.is_focused(window);
        let empty = self.text.is_empty();
        let entity: Entity<Self> = cx.entity();
        let focus = self.focus.clone();
        let focus_click = self.focus.clone();
        div()
            .id("text-input")
            .key_context("Search")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::on_paste))
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                window.focus(&focus_click, cx);
            })
            .relative()
            .when_some(self.width, |d, w| d.w(px(w)))
            .when(self.width.is_none(), |d| d.w_full())
            .h(px(30.))
            .px(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .overflow_hidden()
            .rounded(px(R_SM))
            .bg(theme::c(FILL))
            .border_1()
            .border_color(theme::c(if focused { theme::ACCENT } else { BORDER }))
            .text_size(px(BODY))
            .text_color(theme::c(TEXT))
            .cursor_text()
            .children(self.leading.clone().map(|l| div().text_color(theme::c(TEXT_3)).child(l)))
            .when(empty && !focused, |d| d.child(div().text_color(theme::c(TEXT_3)).truncate().child(self.placeholder.clone())))
            .when(!empty || focused, |d| {
                d.child(SharedString::from(committed))
                    .child(div().underline().child(SharedString::from(composing)))
                    .when(focused, |d| d.child(div().w(px(1.5)).h(px(15.)).bg(theme::c(TEXT))))
                    .when(empty && focused, |d| d.child(div().text_color(theme::c(TEXT_3)).truncate().child(self.placeholder.clone())))
            })
            .child(
                canvas(|_, _, _| {}, move |bounds, (), window, cx| window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx))
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
    }
}
