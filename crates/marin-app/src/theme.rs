//! One look for every surface: colours, the type scale, and the few controls the app is built
//! from (icon buttons, chips, segmented controls, switches, buttons, panels).

use gpui::{
    AnyElement, BoxShadow, Div, ElementId, FontWeight, Hsla, SharedString, Stateful, Svg, Window, WindowControlArea, div, point, prelude::*, px,
    rgba, svg,
};

use crate::icons::Icon;

/// `0xRRGGBBAA` as a colour.
pub fn c(hex: u32) -> Hsla {
    rgba(hex).into()
}

pub const TEXT: u32 = 0xF5F5F7FF;
pub const TEXT_2: u32 = 0xEBEBF5A3;
pub const TEXT_3: u32 = 0xEBEBF561;
/// Panels and sheets over the picture.
pub const SURFACE: u32 = 0x16171CF2;
/// Controls on a surface.
pub const FILL: u32 = 0xFFFFFF0F;
pub const FILL_HOVER: u32 = 0xFFFFFF1F;
pub const FILL_ACTIVE: u32 = 0xFFFFFF2E;
pub const BORDER: u32 = 0xFFFFFF14;
pub const ACCENT: u32 = 0x3DB2FFFF;
pub const ACCENT_SOFT: u32 = 0x3DB2FF2E;
pub const LIVE: u32 = 0xFF453AFF;
pub const WARN: u32 = 0xFFB340FF;
/// The settings window's sidebar, page background and hairlines between rows.
pub const SIDEBAR_BG: u32 = 0x111318FF;
pub const CONTENT_BG: u32 = 0x16181EFF;
pub const DIVIDER: u32 = 0xFFFFFF12;

/// The type scale, in points.
pub const CAPTION: f32 = 11.;
pub const SMALL: f32 = 12.;
pub const BODY: f32 = 13.;
pub const TITLE: f32 = 17.;

/// Corner radii.
pub const R_SM: f32 = 6.;
pub const R_MD: f32 = 10.;
pub const R_LG: f32 = 16.;

pub fn icon(icon: Icon, size: f32, color: u32) -> Svg {
    svg().path(icon.path()).size(px(size)).flex_none().text_color(c(color))
}

/// A round button holding one icon, for the bars and panel headers.
pub fn icon_button(id: impl Into<ElementId>, glyph: Icon, size: f32) -> Stateful<Div> {
    icon_button_in(id, glyph, size, TEXT)
}

/// `icon_button` with the icon drawn in `color`.
pub fn icon_button_in(id: impl Into<ElementId>, glyph: Icon, size: f32, color: u32) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|d| d.bg(c(FILL_HOVER)))
        .active(|d| d.bg(c(FILL_ACTIVE)))
        .child(icon(glyph, (size * 0.5).round(), color))
}

/// A pill that toggles: filters, presets.
pub fn chip(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(28.))
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded_full()
        .border_1()
        .text_size(px(BODY))
        .cursor_pointer()
        .when(on, |d| d.bg(c(ACCENT_SOFT)).border_color(c(0x3DB2FF80)).text_color(c(0xBFE5FFFF)))
        .when(!on, |d| d.bg(c(FILL)).border_color(c(BORDER)).text_color(c(TEXT_2)).hover(|d| d.bg(c(FILL_HOVER)).text_color(c(TEXT))))
        .child(label.into())
}

/// A row of mutually exclusive options. `items` are (id, label, selected).
pub fn segmented(items: impl IntoIterator<Item = (Stateful<Div>, bool)>) -> Div {
    div().flex_none().flex().flex_row().p(px(3.)).gap(px(2.)).rounded(px(R_MD)).bg(c(FILL)).children(items.into_iter().map(|(item, selected)| {
        item.h(px(26.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(R_MD - 3.))
            .text_size(px(BODY))
            .cursor_pointer()
            .when(selected, |d| d.bg(c(FILL_ACTIVE)).text_color(c(TEXT)).font_weight(FontWeight::MEDIUM))
            .when(!selected, |d| d.text_color(c(TEXT_2)).hover(|d| d.text_color(c(TEXT))))
    }))
}

/// An on/off switch.
pub fn switch(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .w(px(34.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .cursor_pointer()
        .bg(c(if on { ACCENT } else { 0xFFFFFF29 }))
        .flex()
        .when(on, |d| d.justify_end())
        .child(div().size(px(16.)).rounded_full().bg(c(0xFFFFFFFF)).shadow(vec![shadow(0x00000040, 1., 2.)]))
}

/// A text button, optionally with a leading icon. Primary buttons are filled with the accent.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, glyph: Option<Icon>, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(34.))
        .px(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .rounded(px(R_MD))
        .text_size(px(BODY))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(primary, |d| d.bg(c(ACCENT)).text_color(c(0x04121EFF)).hover(|d| d.bg(c(0x62C2FFFF))))
        .when(!primary, |d| d.bg(c(FILL)).border_1().border_color(c(BORDER)).text_color(c(TEXT)).hover(|d| d.bg(c(FILL_HOVER))))
        .children(glyph.map(|g| icon(g, 15., if primary { 0x04121EFF } else { TEXT })))
        .child(label.into())
}

/// A floating panel: dark, translucent, rounded, with a hairline border and a soft shadow.
pub fn panel() -> Div {
    div()
        .bg(c(SURFACE))
        .border_1()
        .border_color(c(BORDER))
        .rounded(px(R_LG))
        .shadow(vec![shadow(0x00000066, 12., 40.), shadow(0x00000033, 2., 8.)])
        .text_color(c(TEXT))
}

pub fn shadow(color: u32, y: f32, blur: f32) -> BoxShadow {
    BoxShadow { color: c(color), offset: point(px(0.), px(y)), blur_radius: px(blur), spread_radius: px(0.), inset: false }
}

/// A small heading over a group of settings or list items.
pub fn section_label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_3)).child(text.into())
}

/// Sets the saved UI font on `d`, so everything inside inherits it. `None` keeps the OS default.
pub fn apply_ui_font(d: Div, settings: &crate::state::Settings) -> Div {
    d.when_some(settings.ui_font.clone().filter(|f| !f.trim().is_empty()), |d, f| d.font_family(f))
}

/// One settings row: title and optional description on the left, the control on the right,
/// with a hairline under it.
pub fn setting_item(title: impl Into<SharedString>, description: Option<impl Into<SharedString>>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_row()
        .justify_between()
        .items_center()
        .gap(px(16.))
        .py(px(12.))
        .border_b_1()
        .border_color(c(DIVIDER))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(div().text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(TEXT)).child(title.into()))
                .children(description.map(|d| div().text_size(px(SMALL)).text_color(c(TEXT_2)).child(d.into()))),
        )
        .child(div().flex_none().flex().flex_row().items_center().gap(px(8.)).child(control))
}

/// `setting_item` for a wide control (a text field, a list): the control goes under the words.
pub fn setting_block(title: impl Into<SharedString>, description: Option<impl Into<SharedString>>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .py(px(12.))
        .border_b_1()
        .border_color(c(DIVIDER))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(div().text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(TEXT)).child(title.into()))
                .children(description.map(|d| div().text_size(px(SMALL)).text_color(c(TEXT_2)).child(d.into()))),
        )
        .child(control)
}

/// A heading that opens a group of `setting_item` rows.
pub fn setting_group_heading(text: impl Into<SharedString>) -> Div {
    div()
        .mt(px(24.))
        .pb(px(6.))
        .text_size(px(CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(TEXT_3))
        .child(text.into())
}

/// Left padding that clears the macOS traffic lights in a frameless title bar.
pub const TRAFFIC_LIGHT_PAD: f32 = if cfg!(target_os = "macos") { 78. } else { 16. };
const TITLE_GAP: f32 = 12.;

/// A frameless window's title bar; the caller sets its height and background.
///
/// `content` fills the drag region, so it must hold nothing clickable: Windows answers its
/// caption hit test with the first drag or caption region under the pointer, parents first, so a
/// button inside the drag region would move the window instead of being clicked. `leading` and
/// `trailing` controls sit beside the drag region, outside it. On Windows the minimise, maximise
/// and close caption buttons come last, except in full screen, where GPUI skips that hit test.
pub fn title_bar(
    id: impl Into<ElementId>,
    window: &Window,
    leading: Option<AnyElement>,
    content: impl IntoElement,
    trailing: Option<AnyElement>,
) -> Stateful<Div> {
    let captions = cfg!(windows) && !window.is_fullscreen();
    let drag = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .when(leading.is_some(), |d| d.pl(px(TITLE_GAP)))
        .when(trailing.is_some() || captions, |d| d.pr(px(TITLE_GAP)))
        .flex()
        .flex_row()
        .items_center()
        .window_control_area(WindowControlArea::Drag)
        .child(content);
    div()
        .id(id)
        .flex_none()
        .pl(px(TRAFFIC_LIGHT_PAD))
        .when(!captions, |d| d.pr(px(16.)))
        .flex()
        .flex_row()
        .items_center()
        .children(leading)
        .child(drag)
        .children(trailing)
        .when(captions, |d| d.child(caption_buttons(window)))
}

/// Windows' minimise, maximise and close. They have no click handlers: the system acts on the
/// caption hit test (close posts WM_CLOSE itself), so a handler would act a second time.
fn caption_buttons(window: &Window) -> Div {
    let button = |id: &'static str, area: WindowControlArea, glyph: Icon, hover: u32| {
        div()
            .id(id)
            .flex_none()
            .w(px(46.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .window_control_area(area)
            .hover(|d| d.bg(c(hover)))
            .child(icon(glyph, 14., TEXT))
    };
    let max_glyph = if window.is_maximized() { Icon::Copy } else { Icon::Square };
    div()
        .flex_none()
        .h_full()
        .flex()
        .flex_row()
        .child(button("caption-min", WindowControlArea::Min, Icon::Minus, FILL_HOVER))
        .child(button("caption-max", WindowControlArea::Max, max_glyph, FILL_HOVER))
        .child(button("caption-close", WindowControlArea::Close, Icon::Close, 0xC42B1CFF))
}
