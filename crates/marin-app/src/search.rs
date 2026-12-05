//! The guide's search field: one line of text typed at its end, with IME composition (marked
//! text) so Japanese can be entered. Enter and Esc are handled by the guide, which owns it.

use std::ops::Range;

use gpui::{
    Bounds, Context, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Pixels, Point, Render, SharedString, UTF16Selection,
    Window, actions, canvas, div, prelude::*, px, rgb,
};

actions!(search, [Backspace]);

pub struct SearchField {
    focus: FocusHandle,
    text: String,
    /// The IME composition, a byte range of `text`. Text is always typed at the end, so the
    /// caret sits after it.
    marked: Option<Range<usize>>,
}

impl SearchField {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), text: String::new(), marked: None }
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (committed, composing) = match &self.marked {
            Some(m) => (self.text[..m.start].to_owned(), self.text[m.clone()].to_owned()),
            None => (self.text.clone(), String::new()),
        };
        let entity: Entity<Self> = cx.entity();
        let focus = self.focus.clone();
        div()
            .key_context("Search")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::backspace))
            .relative()
            .w(px(220.))
            .h(px(26.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .rounded_md()
            .bg(rgb(0x0c0c0c))
            .border_1()
            .border_color(rgb(0x4a6fa5))
            .text_sm()
            .child(div().text_color(rgb(0x808080)).mr_1().child("/"))
            .child(SharedString::from(committed))
            .child(div().underline().child(SharedString::from(composing)))
            .child(div().w(px(1.)).h(px(16.)).bg(rgb(0xf0f0f0)))
            .child(
                canvas(|_, _, _| {}, move |bounds, (), window, cx| window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx))
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
    }
}
