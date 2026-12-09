//! The controls the screens are built from: buttons, a slider that follows drags, a drawer, a
//! popup menu and a text input, in the app's look.

use std::rc::Rc;

use nsh_core::element::{Input, input, scroll};
use nsh_core::prelude::*;

use crate::icons::{Icon, icon};
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_LG, R_MD, SMALL, SURFACE, TEXT, TEXT_2, TEXT_3, TITLE, c};

/// What a menu item or an option runs when pressed.
pub type Action = Rc<dyn Fn()>;

/// A text button, optionally with a leading icon. Primary buttons are filled with the accent.
pub fn button(label: &str, glyph: Option<Icon>, primary: bool, on_press: impl Fn() + 'static) -> View {
    let fg = if primary { 0x04121EFF } else { TEXT };
    view()
        .flex_none()
        .flex_row()
        .h(px(34.))
        .px(px(14.))
        .items_center()
        .justify_center()
        .gap(px(7.))
        .rounded(px(R_MD))
        .bg(c(if primary { ACCENT } else { FILL }))
        .border_1()
        .border_color(c(if primary { ACCENT } else { BORDER }))
        .hover(move |s| s.bg(c(if primary { 0x62C2FFFF } else { FILL_HOVER })))
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(glyph.map(|g| icon(g, 15., fg)))
        .child(text(label.to_owned()).text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(fg)))
}

/// A round button holding one icon; `glyph` and `on` (drawn highlighted) may change.
pub fn icon_button(
    size: f32,
    glyph: impl Fn() -> Icon + 'static,
    on: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> View {
    let on = Rc::new(on);
    let bg_on = on.clone();
    view()
        .flex_none()
        .w(px(size))
        .h(px(size))
        .rounded_full()
        .items_center()
        .justify_center()
        .bg(move || c(if bg_on() { ACCENT_SOFT } else { 0x00000000 }))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .active(|s| s.bg(c(FILL_ACTIVE)))
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(dynamic(move || icon(glyph(), (size * 0.5).round(), if on() { ACCENT } else { TEXT })))
}

/// A horizontal slider over `0..=1`. `on_change` hears every drag position, then `done` once the
/// pointer lets go.
pub fn slider(value: impl Fn() -> f32 + 'static, on_change: impl Fn(f32) + 'static, done: impl Fn() + 'static) -> View {
    let width = signal(1.0f32);
    let on_change = Rc::new(on_change);
    let (grant, drag) = (on_change.clone(), on_change);
    let at = move |x: f32| (x / width.get_untracked().max(1.0)).clamp(0.0, 1.0);
    let value = Rc::new(value);
    let fill = value.clone();
    view()
        .h(px(28.))
        .justify_center()
        .cursor(Cursor::Pointer)
        .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
        .pointer_events(PointerEvents::BoxOnly)
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| grant(at(e.location.x.0)))
        .on_responder_move(move |e: &ResponderEvent| drag(at(e.location.x.0)))
        .on_responder_release(move |_: &ResponderEvent| done())
        .child(
            view()
                .h(px(4.))
                .w_full()
                .rounded_full()
                .bg(c(0xFFFFFF2E))
                .child(view().h_full().rounded_full().bg(c(TEXT)).style_with(move |s| s.w(relative(fill().clamp(0.0, 1.0))))),
        )
        .child(
            view()
                .absolute()
                .w(px(12.))
                .h(px(12.))
                .rounded_full()
                .bg(c(0xFFFFFFFF))
                .translate_x(relative(-0.5))
                .style_with(move |s| s.left(relative(value().clamp(0.0, 1.0)))),
        )
}

/// A floating panel: dark, translucent, rounded, with a hairline border.
pub fn panel() -> View {
    view().bg(c(SURFACE)).border_1().border_color(c(BORDER)).rounded(px(R_LG)).overflow_hidden()
}

/// A panel along the right edge with a title and a close button, shown while `open`. `hover`
/// hears the pointer entering and leaving it.
pub fn drawer(
    title: &'static str,
    width: f32,
    open: impl Fn() -> bool + 'static,
    close: impl Fn() + Clone + 'static,
    hover: impl Fn(bool) + Clone + 'static,
    body: impl Fn() -> AnyElement + 'static,
) -> AnyElement {
    when(open, move || {
        let (enter, leave, close) = (hover.clone(), hover.clone(), close.clone());
        panel()
            .absolute()
            .top(px(64.))
            .right(px(12.))
            .bottom(px(88.))
            .w(px(width))
            .on_mouse_enter(move |_: &MouseEvent| enter(true))
            .on_mouse_leave(move |_: &MouseEvent| leave(false))
            .on_press(|| {})
            .child(
                view()
                    .flex_none()
                    .flex_row()
                    .px(px(14.))
                    .py(px(12.))
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(c(BORDER))
                    .child(text(title).text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
                    .child(icon_button(28., || Icon::Close, || false, close)),
            )
            .child(scroll().flex_1().child(view().p(px(12.)).gap(px(10.)).child(body())))
    })
    .into_element()
}

/// A menu of commands shown at `anchor` (top-left, in the parent's points) while `open`. A press
/// outside closes it.
pub fn popup_menu(open: Signal<bool>, anchor: (f32, f32), items: Vec<(&'static str, Action)>) -> AnyElement {
    let items = Rc::new(items);
    when(
        move || open.get(),
        move || {
            let rows = items.iter().map(|(label, action)| {
                let action = action.clone();
                view()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(R_MD - 2.))
                    .justify_center()
                    .hover(|s| s.bg(c(FILL_HOVER)))
                    .cursor(Cursor::Pointer)
                    .on_press(move || {
                        open.set(false);
                        action();
                    })
                    .child(text(*label).text_size(px(SMALL)).text_color(c(TEXT)))
            });
            view()
                .absolute()
                .inset_0()
                .on_press(move || open.set(false))
                .child(panel().absolute().left(px(anchor.0)).top(px(anchor.1)).w(px(200.)).p(px(6.)).on_press(|| {}).child(rows.collect::<Vec<_>>()))
        },
    )
    .into_element()
}

/// A one-line text field. Typing (and IME composition) edits `value`; Return calls `on_submit`.
pub fn text_input(value: Signal<String>, placeholder: &'static str, on_submit: impl Fn() + 'static) -> Input {
    input()
        .value(move || value.get())
        .on_change(move |t: &str| value.set(t.to_owned()))
        .on_submit(move |_: &str| on_submit())
        .placeholder(placeholder)
        .h(px(34.))
        .px(px(10.))
        .rounded(px(R_MD))
        .bg(c(FILL))
        .border_1()
        .border_color(c(BORDER))
        .text_size(px(BODY))
        .text_color(c(TEXT))
}

/// A small heading over a group of rows.
pub fn section_label(label: impl Into<SharedString>) -> Text {
    text(label.into()).text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_3))
}

/// A pill-shaped selectable row of a menu.
pub fn choice_row(label: String, selected: bool, on_press: impl Fn() + 'static) -> View {
    view()
        .flex_row()
        .h(px(30.))
        .px(px(10.))
        .rounded(px(R_MD - 2.))
        .items_center()
        .justify_between()
        .gap(px(8.))
        .bg(c(if selected { ACCENT_SOFT } else { 0x00000000 }))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(text(label).flex_1().truncate().text_size(px(SMALL)).text_color(c(if selected { TEXT } else { TEXT_2 })))
        .child(selected.then(|| icon(Icon::Check, 14., ACCENT)))
}

/// Mutually exclusive options side by side. `items` are (label, selected, on_press).
pub fn segmented(items: Vec<(String, bool, Action)>) -> View {
    view().flex_row().p(px(3.)).gap(px(2.)).rounded(px(R_MD)).bg(c(FILL)).child(
        items
            .into_iter()
            .map(|(label, selected, action)| {
                view()
                    .flex_1()
                    .h(px(26.))
                    .px(px(12.))
                    .items_center()
                    .justify_center()
                    .rounded(px(R_MD - 3.))
                    .bg(c(if selected { FILL_ACTIVE } else { 0x00000000 }))
                    .cursor(Cursor::Pointer)
                    .on_press(move || action())
                    .child(text(label).text_size(px(BODY)).text_color(c(if selected { TEXT } else { TEXT_2 })))
            })
            .collect::<Vec<_>>(),
    )
}

/// An on/off switch.
pub fn switch(on: bool, on_press: impl Fn() + 'static) -> View {
    view()
        .flex_none()
        .flex_row()
        .w(px(34.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .bg(c(if on { ACCENT } else { 0xFFFFFF29 }))
        .map(|v| if on { v.justify_end() } else { v.justify_start() })
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(view().w(px(16.)).h(px(16.)).rounded_full().bg(c(0xFFFFFFFF)))
}

/// A rounded label in `color` over `bg`.
pub fn badge(label: &str, color: u32, bg: u32) -> View {
    view().flex_none().px(px(8.)).py(px(2.)).rounded_full().bg(c(bg)).child(text(label.to_owned()).text_size(px(CAPTION)).text_color(c(color)))
}

/// A service logo, drawn from its `data:` URI, in a `w` × `h` box.
pub fn logo_box(uri: std::sync::Arc<str>, w: f32, h: f32) -> View {
    view()
        .w(px(w))
        .h(px(h))
        .flex_none()
        .rounded(px(3.))
        .overflow_hidden()
        .bg(c(0xFFFFFF10))
        .child(image(SharedString::from(uri)).size_full().object_fit(ResizeMode::Stretch))
}
