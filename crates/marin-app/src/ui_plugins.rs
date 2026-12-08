//! GPUI render helpers for UI extension plugins (overlays and panels), and the panel's
//! interactive parts: inputs, clickable items, buttons and links.

use std::ops::{Deref, DerefMut};

use gpui::{AnyElement, App, AppContext, ClickEvent, Div, Entity, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px, relative};
pub use marin_player_core::ui_plugins::{ActionQueue, ActionRequest, input_payload, push_action};
use marin_plugin_host::types::{Corner, OverlayItem, PanelView};
use marin_plugin_host::StepRef;

use crate::icons::Icon;
use crate::plugin_bridge::is_web_url;
use crate::search::SearchField;
use crate::theme::{self, ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, LIVE, R_MD, R_SM, SMALL, TEXT, TEXT_2, TEXT_3};

/// Vertical clearance below the hover top bar (`56px`).
const TOP_CLEARANCE: f32 = 68.;
/// Vertical clearance above the hover bottom bar.
const BOTTOM_CLEARANCE: f32 = 96.;
/// Horizontal margin from window edges.
const EDGE_MARGIN: f32 = 16.;
/// Width of the floating plugin panel on the right side.
const PANEL_W: f32 = 320.;

/// The overlay and panel poller, with a text field per panel input.
#[derive(Default)]
pub struct UiPlugins(marin_player_core::ui_plugins::UiPlugins<Entity<SearchField>>);

impl Deref for UiPlugins {
    type Target = marin_player_core::ui_plugins::UiPlugins<Entity<SearchField>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for UiPlugins {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl UiPlugins {
    pub fn new() -> Self {
        Self::default()
    }

    /// Renders all cached overlay items positioned in the four corners, clear of the
    /// top and bottom hover bars.
    pub fn render_overlays(&self) -> Option<AnyElement> {
        if !self.has_overlays() {
            return None;
        }

        let mut top_left = Vec::new();
        let mut top_right = Vec::new();
        let mut bottom_left = Vec::new();
        let mut bottom_right = Vec::new();

        for item in self.overlays() {
            let badge = render_overlay_badge(item);
            match item.corner {
                Corner::TopLeft => top_left.push(badge),
                Corner::TopRight => top_right.push(badge),
                Corner::BottomLeft => bottom_left.push(badge),
                Corner::BottomRight => bottom_right.push(badge),
            }
        }

        let mut layer = div().absolute().inset_0();

        if !top_left.is_empty() {
            layer = layer.child(
                div()
                    .absolute()
                    .top(px(TOP_CLEARANCE))
                    .left(px(EDGE_MARGIN))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .children(top_left),
            );
        }
        if !top_right.is_empty() {
            layer = layer.child(
                div()
                    .absolute()
                    .top(px(TOP_CLEARANCE))
                    .right(px(EDGE_MARGIN))
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(8.))
                    .children(top_right),
            );
        }
        if !bottom_left.is_empty() {
            layer = layer.child(
                div()
                    .absolute()
                    .bottom(px(BOTTOM_CLEARANCE))
                    .left(px(EDGE_MARGIN))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(8.))
                    .children(bottom_left),
            );
        }
        if !bottom_right.is_empty() {
            layer = layer.child(
                div()
                    .absolute()
                    .bottom(px(BOTTOM_CLEARANCE))
                    .right(px(EDGE_MARGIN))
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(8.))
                    .children(bottom_right),
            );
        }

        Some(layer.into_any_element())
    }

    /// The text field for one panel input, created the first time the input appears and kept
    /// while it stays, so what the user typed survives re-renders.
    fn input_field(&mut self, step: &StepRef, input: &marin_plugin_host::types::PanelInput, cx: &mut App) -> Entity<SearchField> {
        self.0
            .input_or_insert_with(step, &input.id, || {
                let initial = input.initial_value.clone().unwrap_or_default();
                let placeholder = input.placeholder.clone().unwrap_or_default();
                cx.new(|cx| SearchField::with_initial(initial, placeholder, cx))
            })
            .clone()
    }

    /// Renders cached panel plugin views inside a floating right-hand panel styled with
    /// `theme::panel()`. Buttons, items and input submits queue an action for the next `poll`.
    pub fn render_plugin_panel(
        &mut self,
        on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !self.has_panels() {
            return None;
        }
        self.0.retain_live_inputs();

        let panels = self.panels().to_vec();
        let header_title = if panels.len() == 1 { panels[0].1.title.clone() } else { "プラグインパネル".to_string() };
        let show_card_titles = panels.len() > 1;
        let cards: Vec<Div> = panels
            .iter()
            .enumerate()
            .map(|(pi, (step, view))| {
                let fields: Vec<Entity<SearchField>> = view.inputs.iter().map(|input| self.input_field(step, input, cx)).collect();
                render_panel_card(pi, step, view, &fields, show_card_titles, self.action_queue())
            })
            .collect();
        let error = self.action_error().map(str::to_owned);

        let panel = theme::panel()
            .id("plugin-panel")
            .absolute()
            .top(px(TOP_CLEARANCE))
            .right(px(EDGE_MARGIN))
            .bottom(px(BOTTOM_CLEARANCE))
            .w(px(PANEL_W))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_hover(on_hover)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT)).truncate().child(header_title))
                    .child(theme::icon_button("close-plugin-panel", Icon::Close, 26.).on_click(on_close)),
            )
            .child(
                div()
                    .id("plugin-panel-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(cards)
                    .when_some(error, |d, e| {
                        d.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_start()
                                .gap(px(6.))
                                .text_size(px(CAPTION))
                                .text_color(theme::c(LIVE))
                                .child(theme::icon(Icon::Alert, 12., LIVE))
                                .child(div().min_w_0().child(e)),
                        )
                    }),
            );

        Some(panel.into_any_element())
    }
}

fn render_overlay_badge(item: &OverlayItem) -> Div {
    let accent = item.accent_rgba.unwrap_or(ACCENT);
    div()
        .max_w(px(360.))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(R_MD))
        .bg(theme::c(0x121318D9))
        .border_1()
        .border_color(theme::c(BORDER))
        .shadow(vec![theme::shadow(0x00000055, 4., 16.)])
        .flex()
        .flex_row()
        .items_center()
        .gap(px(9.))
        .child(
            div()
                .flex_none()
                .w(px(3.))
                .h(px(24.))
                .rounded_full()
                .bg(theme::c(accent)),
        )
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(BODY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::c(TEXT))
                        .truncate()
                        .child(item.text.clone()),
                )
                .when_some(item.subtext.clone(), |d, sub| {
                    d.child(
                        div()
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_2))
                            .truncate()
                            .child(sub),
                    )
                }),
        )
}

/// A small rounded label, tinted with `accent` (the theme accent when the plugin gives none).
fn panel_badge(text: String, accent: Option<u32>) -> Div {
    let (fg, bg) = match accent {
        Some(rgba) => (rgba | 0xFF, (rgba & 0xFFFF_FF00) | 0x2E),
        None => (ACCENT, ACCENT_SOFT),
    };
    div().flex_none().px(px(7.)).py(px(1.)).rounded_full().bg(theme::c(bg)).text_size(px(CAPTION)).text_color(theme::c(fg)).child(text)
}

fn render_panel_card(pi: usize, step: &StepRef, view: &PanelView, fields: &[Entity<SearchField>], show_title: bool, queue: &ActionQueue) -> Div {
    let id = |kind: &'static str, i: usize| (kind, pi * 1_000 + i);
    let request = |action_id: &str, payload: Option<serde_json::Value>| ActionRequest { step: step.clone(), action_id: action_id.to_owned(), payload };

    let badges = (!view.badges.is_empty()).then(|| div().flex().flex_row().flex_wrap().gap(px(5.)).children(view.badges.iter().map(|b| panel_badge(b.text.clone(), b.accent_rgba))));

    let progress = view.progress.as_ref().map(|p| {
        let value = if p.value.is_finite() { p.value.clamp(0.0, 1.0) } else { 0.0 };
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(div().h(px(5.)).w_full().rounded_full().bg(theme::c(0xFFFFFF1A)).child(div().h_full().w(relative(value as f32)).rounded_full().bg(theme::c(ACCENT))))
            .when_some(p.label.clone(), |d, label| d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(label)))
    });

    let rows = view.rows.iter().map(|row| {
        div()
            .flex()
            .flex_row()
            .items_baseline()
            .justify_between()
            .gap(px(10.))
            .child(div().flex_none().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(row.label.clone()))
            .child(div().min_w_0().text_size(px(SMALL)).text_color(theme::c(TEXT)).truncate().child(row.value.clone()))
    });

    let inputs = view.inputs.iter().zip(fields).enumerate().map(|(i, (input, field))| {
        let (queue, field_for_submit) = (queue.clone(), field.clone());
        let submit = request(&input.action_id, None);
        let input_id = input.id.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .when_some(input.label.clone(), |d, label| d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(label)))
            .child(
                div().flex().flex_row().items_center().gap(px(6.)).child(div().flex_1().min_w_0().child(field.clone())).child(
                    theme::button(id("panel-input-submit", i), input.submit_label.clone().unwrap_or_else(|| "送信".into()), None, true).h(px(30.)).px(px(10.)).text_size(px(SMALL)).on_click(
                        move |_, _, cx| {
                            let value = field_for_submit.read(cx).query().to_owned();
                            push_action(&queue, ActionRequest { payload: Some(input_payload(&input_id, &value)), ..submit.clone() });
                        },
                    ),
                ),
            )
    });

    let items = view.items.iter().enumerate().map(|(i, item)| {
        let action = item.action.as_ref().map(|a| request(&a.id, a.payload.clone()));
        let clickable = action.is_some();
        let secondary = item.secondary_action.as_ref().map(|a| (a, queue.clone(), request(&a.id, a.payload.clone())));
        let queue = queue.clone();
        div()
            .id(id("panel-item", i))
            .px(px(8.))
            .py(px(6.))
            .rounded(px(R_SM))
            .border_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .when(clickable, |d| d.cursor_pointer().hover(|d| d.bg(theme::c(FILL_HOVER))))
            .when_some(action, |d, action| d.on_click(move |_, _, _| push_action(&queue, action.clone())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT)).truncate().child(item.title.clone()))
                    .when_some(item.subtitle.clone(), |d, sub| d.child(div().text_size(px(CAPTION)).text_color(theme::c(TEXT_2)).truncate().child(sub))),
            )
            .when_some(item.badge.clone(), |d, badge| d.child(panel_badge(badge, None)))
            .when_some(secondary, |d, (secondary, queue, req)| {
                // The row's own click must not fire too, so the press stops at the button.
                d.child(
                    theme::button(id("panel-item-secondary", i), secondary.label.clone(), None, secondary.primary)
                        .h(px(24.))
                        .px(px(8.))
                        .text_size(px(CAPTION))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            push_action(&queue, req.clone());
                        }),
                )
            })
    });

    let actions = (!view.actions.is_empty()).then(|| {
        div().flex().flex_row().flex_wrap().gap(px(6.)).children(view.actions.iter().enumerate().map(|(i, action)| {
            let (queue, req) = (queue.clone(), request(&action.id, action.payload.clone()));
            theme::button(id("panel-action", i), action.label.clone(), None, action.primary).h(px(28.)).px(px(10.)).text_size(px(SMALL)).on_click(move |_, _, _| push_action(&queue, req.clone()))
        }))
    });

    let links = (!view.links.is_empty()).then(|| {
        div().flex().flex_row().flex_wrap().gap(px(10.)).children(view.links.iter().enumerate().map(|(i, link)| {
            let url = link.url.clone();
            let ok = is_web_url(&url);
            div()
                .id(id("panel-link", i))
                .text_size(px(SMALL))
                .text_color(theme::c(if ok { ACCENT } else { TEXT_3 }))
                .when(ok, |d| d.cursor_pointer().hover(|d| d.underline()).on_click(move |_, _, cx| cx.open_url(url.trim())))
                .child(SharedString::from(link.label.clone()))
        }))
    });

    div()
        .p(px(10.))
        .rounded(px(R_SM))
        .bg(theme::c(FILL))
        .border_1()
        .border_color(theme::c(BORDER))
        .flex()
        .flex_col()
        .gap(px(6.))
        .when(show_title, |d| d.child(theme::section_label(view.title.clone())))
        .children(badges)
        .children(progress)
        .children(rows)
        .children(inputs)
        .children(items)
        .when_some(view.body.clone(), |d, body| d.child(div().pt(px(4.)).text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(body)))
        .children(actions)
        .children(links)
}
