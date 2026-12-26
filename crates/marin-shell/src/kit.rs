//! The controls the screens are built from: buttons, a slider that follows drags, a drawer, a
//! popup menu and a text input, in the app's look.

use std::rc::Rc;

use nsh_core::element::desktop::{MenuItem, popup_menu as desktop_popup_menu, popup_menu_at};
use nsh_core::element::{Answer, Input, input, scroll};
use nsh_core::prelude::*;

use crate::icons::{Icon, icon};
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_LG, R_MD, SMALL, SURFACE, TEXT, TEXT_2, TEXT_3, TITLE, c};

pub type Action = Rc<dyn Fn()>;

pub fn button(label: &str, glyph: Option<Icon>, primary: bool, on_press: impl Fn() + 'static) -> View {
    button_with(label, glyph, primary, None, on_press)
}

/// Like [`button`], capped at `max_w` points with an ellipsis when the label does not fit.
pub fn capped_button(label: &str, max_w: f32, on_press: impl Fn() + 'static) -> View {
    button_with(label, None, false, Some(max_w), on_press)
}

fn button_with(label: &str, glyph: Option<Icon>, primary: bool, max_w: Option<f32>, on_press: impl Fn() + 'static) -> View {
    let fg = if primary { 0x04121EFF } else { TEXT };
    let label_text = text(label.to_owned()).text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(fg));
    let label_text = if let Some(w) = max_w {
        let text_max = (w - 28. - if glyph.is_some() { 22. } else { 0. }).max(0.);
        label_text.max_w(px(text_max)).min_w_0().whitespace_nowrap().truncate()
    } else {
        label_text
    };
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
        .map(|v| if let Some(w) = max_w { v.max_w(px(w)).overflow_hidden() } else { v })
        .on_press(on_press)
        .child(glyph.map(|g| icon(g, 15., fg)))
        .child(label_text)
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
    let done = Rc::new(done);
    let terminated = done.clone();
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
        .on_responder_terminate(move |_: &ResponderEvent| terminated())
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
        let unmounted = hover.clone();
        // Closing it under the pointer (× or Esc) sends no mouse-leave.
        cleanup(move || unmounted(false));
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
        .selection_color(c(ACCENT))
}

pub fn section_label(label: impl Into<SharedString>) -> Text {
    text(label.into()).text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_3))
}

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
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(26.))
                    .px(px(12.))
                    .items_center()
                    .justify_center()
                    .rounded(px(R_MD - 3.))
                    .bg(c(if selected { FILL_ACTIVE } else { 0x00000000 }))
                    .cursor(Cursor::Pointer)
                    .on_press(move || action())
                    .child(text(label).min_w_0().whitespace_nowrap().truncate().text_size(px(BODY)).text_color(c(if selected { TEXT } else { TEXT_2 })))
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

/// Conservative rendered width in points for `s` at `font_size`.
pub fn estimate_text_width(s: &str, font_size: f32) -> f32 {
    s.chars()
        .map(|ch| {
            if !ch.is_ascii() {
                font_size * 1.05
            } else if ch.is_ascii_uppercase() || matches!(ch, 'm' | 'w' | 'M' | 'W' | '@' | '%') {
                font_size * 0.78
            } else if matches!(ch, 'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '1' | '.' | ',' | ':' | ';' | ' ' | '-' | '|') {
                font_size * 0.42
            } else {
                font_size * 0.62
            }
        })
        .sum()
}

/// Estimated width of a pill/tab/button with `pad_x` horizontal padding on each side, capped at `max_w`.
pub fn estimate_item_width(label: &str, font_size: f32, pad_x: f32, max_w: f32) -> f32 {
    (pad_x * 2.0 + estimate_text_width(label, font_size) + 4.0).min(max_w)
}

/// Picks the indices that fit in `budget` (with `gap` between items), reserving `overflow_w` when
/// any item does not fit. When `pinned` is `Some(i)`, item `i` is kept visible even if earlier
/// items must yield to the overflow menu.
pub fn fit_indices(widths: &[f32], budget: f32, gap: f32, overflow_w: f32, pinned: Option<usize>) -> (Vec<usize>, bool) {
    let n = widths.len();
    if n == 0 {
        return (Vec::new(), false);
    }
    let total: f32 = widths.iter().sum::<f32>() + gap * (n.saturating_sub(1) as f32);
    if total <= budget {
        return ((0..n).collect(), false);
    }

    let avail = (budget - overflow_w - gap).max(0.0);
    let mut visible = Vec::new();
    let mut used = 0.0_f32;
    for (i, &w) in widths.iter().enumerate() {
        let step = if visible.is_empty() { w } else { gap + w };
        if used + step <= avail {
            visible.push(i);
            used += step;
        } else {
            break;
        }
    }

    if let Some(sel) = pinned.filter(|&s| s < n)
        && !visible.contains(&sel)
    {
        let w = widths[sel];
        while !visible.is_empty() {
            let step = gap + w;
            if used + step <= avail {
                break;
            }
            if let Some(last) = visible.pop() {
                used -= widths[last] + if visible.is_empty() { 0.0 } else { gap };
            }
        }
        visible.push(sel);
    }

    (visible, true)
}

/// A compact "…" button that opens a native overflow menu via `on_press`.
pub fn overflow_button(size: f32, bordered: bool, on_press: impl Fn(&PressEvent) + 'static) -> View {
    let dots = view()
        .flex_row()
        .items_center()
        .gap(px(2.5))
        .child(view().w(px(3.)).h(px(3.)).rounded_full().bg(c(TEXT_2)))
        .child(view().w(px(3.)).h(px(3.)).rounded_full().bg(c(TEXT_2)))
        .child(view().w(px(3.)).h(px(3.)).rounded_full().bg(c(TEXT_2)));
    let base = view()
        .flex_none()
        .h(px(size))
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(dots);
    if bordered {
        base.px(px(10.))
            .rounded(px(R_MD))
            .bg(c(FILL))
            .border_1()
            .border_color(c(BORDER))
            .hover(|s| s.bg(c(FILL_HOVER)))
    } else {
        base.w(px(size))
            .rounded_full()
            .hover(|s| s.bg(c(FILL_HOVER)))
            .active(|s| s.bg(c(FILL_ACTIVE)))
    }
}

/// Opens an OS popup menu anchored below the pressed control (or at the pointer for keyboard activation).
pub fn popup_at_press(items: Vec<MenuItem>, e: &PressEvent, height: f32) {
    drop(popup_below_press(items, e, height));
}

/// As [`popup_at_press`], answering once the menu closes. The menu also closes when the current
/// owner is disposed, so open it under one that outlives the control that was pressed.
pub fn popup_below_press(items: Vec<MenuItem>, e: &PressEvent, height: f32) -> Answer<()> {
    if e.clicks == 0 {
        desktop_popup_menu(items)
    } else {
        let at = point(px(e.page_position.x.0 - e.position.x.0), px(e.page_position.y.0 - e.position.y.0 + height));
        popup_menu_at(items, at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_indices_keeps_all_when_within_budget() {
        let (vis, overflow) = fit_indices(&[60., 70., 80.], 220., 4., 28., None);
        assert_eq!(vis, vec![0, 1, 2]);
        assert!(!overflow);
    }

    #[test]
    fn fit_indices_overflows_sequentially_and_drops_to_empty_when_tiny() {
        let (vis, overflow) = fit_indices(&[80., 80., 80.], 160., 4., 32., None);
        assert_eq!(vis, vec![0]);
        assert!(overflow);

        let (vis, overflow) = fit_indices(&[80., 80.], 40., 4., 32., None);
        assert!(vis.is_empty());
        assert!(overflow);
    }

    #[test]
    fn fit_indices_keeps_pinned_tab_visible_by_evicting_tail() {
        let widths = [80., 80., 80., 80., 80.];
        let (vis, overflow) = fit_indices(&widths, 256., 4., 28., Some(4));
        assert!(overflow);
        assert_eq!(vis, vec![0, 4]);

        let (vis, overflow) = fit_indices(&[128., 128., 128.], 256., 4., 28., Some(2));
        assert!(overflow);
        assert_eq!(vis, vec![2]);
    }
}
