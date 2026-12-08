//! Single-line text input with IME composition (marked text), cursor navigation, mouse and
//! keyboard text selection, copy/cut/paste, and horizontal scrolling.
//! Used for the guide's search field and the settings/setup URL, folder, and template fields.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    Bounds, ClipboardItem, ContentMask, Context, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, ShapedLine, SharedString, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
    actions, canvas, div, fill, point, prelude::*, px, size,
};

use marin_player_core::text::TextBuffer;
pub use marin_player_core::text::{escape_newlines, mask_text, unescape_newlines};

use crate::theme::{self, BODY, BORDER, FILL, R_SM, TEXT, TEXT_3};

actions!(search, [Backspace, Delete, Left, Right, Home, End, SelectLeft, SelectRight, SelectHome, SelectEnd, SelectAll, Copy, Cut, Paste]);

/// Selection highlight colour over the text.
const SELECTION_BG: u32 = 0x3DB2FF55;

/// Cached layout from the last paint so mouse hit-testing and IME candidate placement use the
/// exact shaped glyph coordinates.
struct LastLayout {
    bounds: Bounds<Pixels>,
    line: Option<ShapedLine>,
    scroll_x: Pixels,
}

pub struct SearchField {
    focus: FocusHandle,
    buf: TextBuffer,
    placeholder: SharedString,
    leading: Option<SharedString>,
    width: Option<f32>,
    is_selecting: bool,
    /// Shows a mask character per character instead of the text, and refuses copy and cut.
    masked: bool,
    /// Pasted line breaks become `\n` escapes (see [`escape_newlines`]) instead of spaces.
    escape_newlines: bool,
    scroll_x: Rc<RefCell<Pixels>>,
    last_layout: Rc<RefCell<Option<LastLayout>>>,
}

impl SearchField {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            buf: TextBuffer::default(),
            placeholder: "番組を検索...".into(),
            leading: None,
            width: Some(220.),
            is_selecting: false,
            masked: false,
            escape_newlines: false,
            scroll_x: Rc::new(RefCell::new(px(0.))),
            last_layout: Rc::new(RefCell::new(None)),
        }
    }

    pub fn with_initial(text: impl Into<String>, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            buf: TextBuffer::new(text.into()),
            placeholder: placeholder.into(),
            leading: None,
            width: None,
            is_selecting: false,
            masked: false,
            escape_newlines: false,
            scroll_x: Rc::new(RefCell::new(px(0.))),
            last_layout: Rc::new(RefCell::new(None)),
        }
    }

    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        self.masked = masked;
        cx.notify();
    }

    pub fn is_masked(&self) -> bool {
        self.masked
    }

    /// Keeps pasted line breaks as `\n` escapes, for a field that stands in for a text area.
    pub fn with_escaped_newlines(mut self) -> Self {
        self.escape_newlines = true;
        self
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The committed text, without a composition in progress.
    pub fn query(&self) -> &str {
        self.buf.query()
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.buf.set_text(text.into());
        *self.scroll_x.borrow_mut() = px(0.);
        cx.notify();
    }

    pub fn append(&mut self, suffix: &str, cx: &mut Context<Self>) {
        self.buf.append(suffix);
        cx.notify();
    }

    /// Inserts the clipboard's text on one line, replacing any current selection.
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        if self.escape_newlines {
            self.buf.insert_at_selection(&escape_newlines(&text));
            cx.notify();
            return;
        }
        let line: String = text.lines().map(str::trim).collect::<Vec<_>>().join(" ");
        self.buf.insert_at_selection(line.trim());
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.buf.selected.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(self.buf.selected_text().to_owned()));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if !self.buf.selected.is_empty() && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(self.buf.selected_text().to_owned()));
            self.buf.insert_at_selection("");
            cx.notify();
        }
    }

    fn on_paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        self.paste(cx);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.backspace() {
            cx.notify();
        }
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.delete() {
            cx.notify();
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.marked.is_none() {
            self.buf.move_left();
            cx.notify();
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.marked.is_none() {
            self.buf.move_right();
            cx.notify();
        }
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.marked.is_none() {
            self.buf.move_to(0);
            cx.notify();
        }
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.marked.is_none() {
            self.buf.move_to(self.buf.text.len());
            cx.notify();
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.marked.is_none() {
            self.buf.select_left();
            cx.notify();
        }
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.marked.is_none() {
            self.buf.select_right();
            cx.notify();
        }
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.marked.is_none() {
            self.buf.select_to(0);
            cx.notify();
        }
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        if self.buf.marked.is_none() {
            self.buf.select_to(self.buf.text.len());
            cx.notify();
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.buf.select_all();
        cx.notify();
    }

    fn index_for_x(&self, x: Pixels) -> usize {
        let guard = self.last_layout.borrow();
        let Some(layout) = guard.as_ref() else {
            return self.buf.text.len();
        };
        let Some(line) = layout.line.as_ref() else {
            return 0;
        };
        let rel_x = (x - layout.bounds.origin.x + layout.scroll_x).max(px(0.));
        self.buf.clamp_boundary(line.closest_index_for_x(rel_x))
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let idx = self.index_for_x(ev.position.x);
        if ev.click_count >= 3 {
            self.buf.select_all();
            self.is_selecting = false;
        } else if ev.click_count == 2 {
            self.buf.select_word_at(idx);
            self.is_selecting = false;
        } else if ev.modifiers.shift {
            self.buf.select_to(idx);
            self.is_selecting = true;
        } else {
            self.buf.marked = None;
            self.buf.move_to(idx);
            self.is_selecting = true;
        }
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.is_selecting {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.is_selecting = false;
            return;
        }
        let idx = self.index_for_x(ev.position.x);
        self.buf.select_to(idx);
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }
}

impl EntityInputHandler for SearchField {
    fn text_for_range(&mut self, range: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let range = self.buf.range_of_utf16(&range);
        actual.replace(self.buf.utf16_of(range.start)..self.buf.utf16_of(range.end));
        Some(self.buf.text[range].to_owned())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buf.utf16_of(self.buf.selected.start)..self.buf.utf16_of(self.buf.selected.end),
            reversed: self.buf.reversed,
        })
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.buf.utf16_of(self.buf.text.len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buf.marked.as_ref().map(|m| self.buf.utf16_of(m.start)..self.buf.utf16_of(m.end))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.buf.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let range = self.buf.target(range);
        self.buf.replace_range(range, text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        new_selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.buf.target(range);
        self.buf.replace_and_mark(range, text, new_selected);
        cx.notify();
    }

    fn bounds_for_range(&mut self, range_utf16: Range<usize>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let guard = self.last_layout.borrow();
        let Some(layout) = guard.as_ref() else {
            return Some(bounds);
        };
        let Some(line) = layout.line.as_ref() else {
            return Some(Bounds::from_corners(layout.bounds.origin, point(layout.bounds.origin.x + px(2.), layout.bounds.bottom())));
        };
        let range = self.buf.range_of_utf16(&range_utf16);
        let start_x = layout.bounds.origin.x + line.x_for_index(range.start) - layout.scroll_x;
        let end_x = layout.bounds.origin.x + line.x_for_index(range.end) - layout.scroll_x;
        let left = start_x.min(end_x).clamp(layout.bounds.left(), layout.bounds.right());
        let right = start_x.max(end_x).max(left + px(2.)).clamp(layout.bounds.left(), layout.bounds.right());
        Some(Bounds::from_corners(point(left, layout.bounds.top()), point(right, layout.bounds.bottom())))
    }

    fn character_index_for_point(&mut self, pt: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let idx = self.index_for_x(pt.x);
        Some(self.buf.utf16_of(idx))
    }
}

impl Render for SearchField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let entity: Entity<Self> = cx.entity();
        let focus = self.focus.clone();
        let text = if self.masked { mask_text(&self.buf.text) } else { self.buf.text.clone() };
        let placeholder = self.placeholder.clone();
        let selected = self.buf.selected.clone();
        let cursor = self.buf.cursor();
        let marked = self.buf.marked.clone();
        let scroll_x_cell = self.scroll_x.clone();
        let last_layout = self.last_layout.clone();

        div()
            .id(("text-input", cx.entity_id()))
            .key_context("Search")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::on_paste))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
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
            .children(self.leading.clone().map(|l| div().flex_none().text_color(theme::c(TEXT_3)).child(l)))
            .child(
                div().flex_1().min_w_0().h_full().child(
                    canvas(
                        move |bounds, window, _| {
                            let font = window.text_style().font();
                            let font_size = px(BODY);
                            let (display_line, text_line) = if text.is_empty() {
                                let run = TextRun {
                                    len: placeholder.len(),
                                    font,
                                    color: theme::c(TEXT_3),
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                };
                                let ph = window.text_system().shape_line(placeholder.clone(), font_size, &[run], None);
                                (ph, None)
                            } else {
                                let runs = build_text_runs(&text, font, marked.as_ref());
                                let shaped = window.text_system().shape_line(SharedString::from(text.clone()), font_size, &runs, None);
                                (shaped.clone(), Some(shaped))
                            };

                            let visible_w = bounds.size.width.max(px(1.));
                            let mut scroll_x = *scroll_x_cell.borrow();
                            if let Some(ref line) = text_line {
                                let cursor_x = line.x_for_index(cursor);
                                let max_scroll = (line.width - visible_w + px(4.)).max(px(0.));
                                if cursor_x < scroll_x {
                                    scroll_x = cursor_x;
                                } else if cursor_x > scroll_x + visible_w - px(4.) {
                                    scroll_x = cursor_x - visible_w + px(4.);
                                }
                                scroll_x = scroll_x.clamp(px(0.), max_scroll);
                            } else {
                                scroll_x = px(0.);
                            }
                            *scroll_x_cell.borrow_mut() = scroll_x;
                            *last_layout.borrow_mut() = Some(LastLayout { bounds, line: text_line.clone(), scroll_x });
                            (display_line, text_line, scroll_x)
                        },
                        move |bounds, (display_line, text_line, scroll_x), window, cx| {
                            window.handle_input(&focus, ElementInputHandler::new(bounds, entity.clone()), cx);
                            let line_height = px(BODY * 1.35);
                            let text_y = bounds.origin.y + ((bounds.size.height - line_height) / 2.).max(px(0.));
                            let origin = point(bounds.origin.x - scroll_x, text_y);

                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                if let Some(ref line) = text_line
                                    && !selected.is_empty()
                                {
                                    let start_x = bounds.origin.x + line.x_for_index(selected.start) - scroll_x;
                                    let end_x = bounds.origin.x + line.x_for_index(selected.end) - scroll_x;
                                    let sel_bounds = Bounds::new(
                                        point(start_x, text_y),
                                        size((end_x - start_x).max(px(2.)), line_height),
                                    );
                                    window.paint_quad(fill(sel_bounds, theme::c(SELECTION_BG)));
                                }

                                let _ = display_line.paint(origin, line_height, TextAlign::Left, None, window, cx);

                                if focused && selected.is_empty() {
                                    let caret_x = match text_line.as_ref() {
                                        Some(line) => bounds.origin.x + line.x_for_index(cursor) - scroll_x,
                                        None => bounds.origin.x,
                                    };
                                    let caret_h = px(15.);
                                    let caret_y = bounds.origin.y + ((bounds.size.height - caret_h) / 2.).max(px(0.));
                                    window.paint_quad(fill(
                                        Bounds::new(point(caret_x, caret_y), size(px(1.5), caret_h)),
                                        theme::c(TEXT),
                                    ));
                                }
                            });
                        },
                    )
                    .size_full(),
                ),
            )
    }
}

fn build_text_runs(text: &str, font: gpui::Font, marked: Option<&Range<usize>>) -> Vec<TextRun> {
    let plain = |len: usize| TextRun {
        len,
        font: font.clone(),
        color: theme::c(TEXT),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let Some(m) = marked.filter(|m| !m.is_empty() && m.end <= text.len()) else {
        return vec![plain(text.len())];
    };
    let mut runs = Vec::with_capacity(3);
    if m.start > 0 {
        runs.push(plain(m.start));
    }
    runs.push(TextRun {
        len: m.len(),
        font: font.clone(),
        color: theme::c(TEXT),
        background_color: None,
        underline: Some(UnderlineStyle { thickness: px(1.), color: Some(theme::c(TEXT)), wavy: false }),
        strikethrough: None,
    });
    if m.end < text.len() {
        runs.push(plain(text.len() - m.end));
    }
    runs
}
