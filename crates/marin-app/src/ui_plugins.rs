//! Non-blocking background poller and GPUI render helpers for UI extension plugins (overlays
//! and panels), and the panel's interactive parts: inputs, clickable items, buttons and links.
//!
//! Calls into JS plugins run on a worker thread at most once per second (and only when at least
//! one overlay or panel extension is enabled in `PipelineConfig`), so the 60fps player UI thread
//! never blocks. A panel action runs on its own worker thread and forces a re-poll when it ends,
//! so the panel shows its effect at once.

use std::collections::HashMap;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::{AnyElement, App, AppContext, ClickEvent, Div, Entity, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px, relative};
use marin_plugin_host::types::{Corner, OverlayItem, PanelView, PlayerContext};
use marin_plugin_host::{Host, PipelineConfig, StepRef};

use crate::icons::Icon;
use crate::plugin_bridge::is_web_url;
use crate::search::SearchField;
use crate::theme::{self, ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, LIVE, R_MD, R_SM, SMALL, TEXT, TEXT_2, TEXT_3};

/// Minimum interval between background plugin render polls (1 Hz).
const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Vertical clearance below the hover top bar (`56px`).
const TOP_CLEARANCE: f32 = 68.;
/// Vertical clearance above the hover bottom bar.
const BOTTOM_CLEARANCE: f32 = 96.;
/// Horizontal margin from window edges.
const EDGE_MARGIN: f32 = 16.;
/// Width of the floating plugin panel on the right side.
const PANEL_W: f32 = 320.;

struct PollOutput {
    overlays: Vec<OverlayItem>,
    panels: Vec<(StepRef, PanelView)>,
    errors: Vec<String>,
}

/// A button press, input submit or item click waiting to reach the panel's `onAction`.
#[derive(Clone, Debug, PartialEq)]
struct ActionRequest {
    step: StepRef,
    action_id: String,
    payload: Option<serde_json::Value>,
}

type ActionQueue = Arc<Mutex<Vec<ActionRequest>>>;
/// How a panel action ended; the error names the panel.
type ActionResult = Result<(), String>;

fn push_action(queue: &ActionQueue, request: ActionRequest) {
    queue.lock().unwrap_or_else(PoisonError::into_inner).push(request);
}

/// The payload an input's submit sends: which input, and its text.
pub fn input_payload(input_id: &str, value: &str) -> serde_json::Value {
    serde_json::json!({ "id": input_id, "value": value })
}

/// Manages background polling and cached render output for overlay and panel plugins.
pub struct UiPlugins {
    overlays: Vec<OverlayItem>,
    panels: Vec<(StepRef, PanelView)>,
    last_poll: Option<Instant>,
    last_settings_gen: u64,
    last_overlay_steps: Vec<StepRef>,
    last_panel_steps: Vec<StepRef>,
    in_flight: Option<mpsc::Receiver<PollOutput>>,
    /// Poll on the next frame regardless of the interval: a panel action just finished.
    force_poll: bool,
    /// Filled by click handlers, emptied by `poll`.
    actions: ActionQueue,
    actions_done: (mpsc::Sender<ActionResult>, mpsc::Receiver<ActionResult>),
    /// The last panel action's failure, shown under the panels until the next action.
    action_error: Option<String>,
    /// Panel text inputs, kept across re-renders so typed text survives the 1 Hz re-poll.
    inputs: HashMap<(StepRef, String), Entity<SearchField>>,
}

impl Default for UiPlugins {
    fn default() -> Self {
        Self::new()
    }
}

impl UiPlugins {
    pub fn new() -> Self {
        Self {
            overlays: Vec::new(),
            panels: Vec::new(),
            last_poll: None,
            last_settings_gen: 0,
            last_overlay_steps: Vec::new(),
            last_panel_steps: Vec::new(),
            in_flight: None,
            force_poll: false,
            actions: ActionQueue::default(),
            actions_done: mpsc::channel(),
            action_error: None,
            inputs: HashMap::new(),
        }
    }

    fn has_queued_actions(&self) -> bool {
        !self.actions.lock().unwrap_or_else(PoisonError::into_inner).is_empty()
    }

    /// Whether the next `poll` will call plugins and so needs the real player context. Building
    /// the context every frame for nothing is avoided this way.
    pub fn wants_context(&self, config: &PipelineConfig, settings_gen: u64) -> bool {
        if config.overlays.is_empty() && config.panels.is_empty() {
            return false;
        }
        self.has_queued_actions() || (self.in_flight.is_none() && (self.force_poll || self.config_changed(config, settings_gen) || self.last_poll.is_none_or(|last| last.elapsed() >= POLL_INTERVAL)))
    }

    fn config_changed(&self, config: &PipelineConfig, settings_gen: u64) -> bool {
        settings_gen != self.last_settings_gen || config.overlays != self.last_overlay_steps || config.panels != self.last_panel_steps
    }

    /// Runs queued panel actions on worker threads, each followed by an immediate re-poll.
    fn dispatch_actions(&mut self, host: Option<&Arc<Host>>, ctx: &PlayerContext) {
        let queued = std::mem::take(&mut *self.actions.lock().unwrap_or_else(PoisonError::into_inner));
        let Some(host) = host else { return };
        for request in queued {
            self.action_error = None;
            let (host, ctx, done) = (host.clone(), ctx.clone(), self.actions_done.0.clone());
            let spawned = std::thread::Builder::new().name("marin-panel-action".into()).spawn(move || {
                let result = host.invoke_panel_action(&request.step, &request.action_id, request.payload, &ctx).map_err(|e| format!("{}: {e}", request.step));
                let _ = done.send(result);
            });
            if let Err(e) = spawned {
                self.action_error = Some(e.to_string());
            }
        }
    }

    /// Collects any completed background poll and, when enabled and due (at most 1 Hz, or
    /// immediately when enabled steps or plugin settings changed or a panel action finished),
    /// dispatches a new non-blocking poll on a worker thread. Queued panel actions run here too.
    ///
    /// Returns `true` if the cached overlay or panel state changed.
    pub fn poll(&mut self, host: Option<&Arc<Host>>, config: &PipelineConfig, ctx: &PlayerContext, settings_gen: u64) -> bool {
        let mut changed = false;

        while let Ok(result) = self.actions_done.1.try_recv() {
            self.force_poll = true;
            if let Err(e) = result {
                eprintln!("marin: panel action {e}");
                self.action_error = Some(e);
                changed = true;
            }
        }

        if let Some(rx) = &self.in_flight {
            match rx.try_recv() {
                Ok(out) => {
                    for err in out.errors {
                        eprintln!("marin: ui-plugin: {err}");
                    }
                    if self.overlays != out.overlays || self.panels != out.panels {
                        self.overlays = out.overlays;
                        self.panels = out.panels;
                        changed = true;
                    }
                    self.in_flight = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.in_flight = None;
                }
            }
        }

        if config.overlays.is_empty() && config.panels.is_empty() {
            if !self.overlays.is_empty() || !self.panels.is_empty() {
                self.overlays.clear();
                self.panels.clear();
                changed = true;
            }
            self.last_overlay_steps.clear();
            self.last_panel_steps.clear();
            self.inputs.clear();
            self.actions.lock().unwrap_or_else(PoisonError::into_inner).clear();
            return changed;
        }

        if self.has_queued_actions() {
            self.dispatch_actions(host, ctx);
        }

        if self.in_flight.is_some() {
            return changed;
        }

        if !self.force_poll && !self.config_changed(config, settings_gen) && self.last_poll.is_some_and(|last| last.elapsed() < POLL_INTERVAL) {
            return changed;
        }

        let Some(host) = host.cloned() else {
            return changed;
        };

        self.force_poll = false;
        self.last_settings_gen = settings_gen;
        self.last_overlay_steps = config.overlays.clone();
        self.last_panel_steps = config.panels.clone();
        let overlay_steps = config.overlays.clone();
        let panel_steps = config.panels.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.last_poll = Some(Instant::now());

        let spawned = std::thread::Builder::new().name("marin-ui-plugins".into()).spawn(move || {
            let mut errors = Vec::new();
            let overlays = if overlay_steps.is_empty() {
                Vec::new()
            } else {
                let (items, failures) = host.render_overlays(&overlay_steps, &ctx);
                errors.extend(failures.into_iter().map(|f| f.to_string()));
                items
            };
            let panels = if panel_steps.is_empty() {
                Vec::new()
            } else {
                let (views, failures) = host.render_panels(&panel_steps, &ctx);
                errors.extend(failures.into_iter().map(|f| f.to_string()));
                views
            };
            let _ = tx.send(PollOutput { overlays, panels, errors });
        });

        if spawned.is_ok() {
            self.in_flight = Some(rx);
        }

        changed
    }

    pub fn has_overlays(&self) -> bool {
        !self.overlays.is_empty()
    }

    pub fn has_panels(&self) -> bool {
        !self.panels.is_empty()
    }

    pub fn overlays(&self) -> &[OverlayItem] {
        &self.overlays
    }

    pub fn panels(&self) -> &[(StepRef, PanelView)] {
        &self.panels
    }

    /// Renders all cached overlay items positioned in the four corners, clear of the
    /// top and bottom hover bars.
    pub fn render_overlays(&self) -> Option<AnyElement> {
        if self.overlays.is_empty() {
            return None;
        }

        let mut top_left = Vec::new();
        let mut top_right = Vec::new();
        let mut bottom_left = Vec::new();
        let mut bottom_right = Vec::new();

        for item in &self.overlays {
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
        let key = (step.clone(), input.id.clone());
        self.inputs
            .entry(key)
            .or_insert_with(|| {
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
        if self.panels.is_empty() {
            return None;
        }
        let live: Vec<(StepRef, String)> = self.panels.iter().flat_map(|(step, view)| view.inputs.iter().map(move |i| (step.clone(), i.id.clone()))).collect();
        self.inputs.retain(|key, _| live.contains(key));

        let header_title = if self.panels.len() == 1 { self.panels[0].1.title.clone() } else { "プラグインパネル".to_string() };
        let show_card_titles = self.panels.len() > 1;
        let panels = self.panels.clone();
        let cards: Vec<Div> = panels
            .iter()
            .enumerate()
            .map(|(pi, (step, view))| {
                let fields: Vec<Entity<SearchField>> = view.inputs.iter().map(|input| self.input_field(step, input, cx)).collect();
                render_panel_card(pi, step, view, &fields, show_card_titles, &self.actions)
            })
            .collect();
        let error = self.action_error.clone();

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_never_polls_and_clears_cached_items() {
        let mut ui = UiPlugins::new();
        ui.overlays.push(OverlayItem { corner: Corner::TopRight, text: "test".into(), subtext: None, accent_rgba: None });
        let config = PipelineConfig::default();
        let ctx = PlayerContext::default();
        assert!(!ui.wants_context(&config, 0));
        assert!(ui.poll(None, &config, &ctx, 0));
        assert!(!ui.has_overlays());
        assert!(!ui.has_panels());
        assert!(ui.in_flight.is_none());
        assert!(!ui.poll(None, &config, &ctx, 0));
    }

    #[test]
    fn poll_without_host_is_non_blocking_noop() {
        let mut ui = UiPlugins::new();
        let config = PipelineConfig { overlays: vec!["dev.marin.program-hud/hud".parse().unwrap()], ..PipelineConfig::default() };
        assert!(ui.wants_context(&config, 0));
        assert!(!ui.poll(None, &config, &PlayerContext::default(), 0));
        assert!(ui.in_flight.is_none());
    }

    #[test]
    fn queued_actions_without_a_host_are_dropped() {
        let mut ui = UiPlugins::new();
        let step: StepRef = "a/panel".parse().unwrap();
        let config = PipelineConfig { panels: vec![step.clone()], ..PipelineConfig::default() };
        push_action(&ui.actions, ActionRequest { step, action_id: "go".into(), payload: None });
        assert!(ui.wants_context(&config, 0));
        ui.poll(None, &config, &PlayerContext::default(), 0);
        assert!(!ui.has_queued_actions());
    }

    #[test]
    fn a_finished_action_forces_the_next_poll() {
        let mut ui = UiPlugins::new();
        let config = PipelineConfig { panels: vec!["a/panel".parse().unwrap()], ..PipelineConfig::default() };
        ui.last_poll = Some(Instant::now());
        ui.last_panel_steps = config.panels.clone();
        assert!(!ui.wants_context(&config, 0));
        ui.actions_done.0.send(Err("a/panel: failed".into())).unwrap();
        assert!(ui.poll(None, &config, &PlayerContext::default(), 0));
        assert!(ui.force_poll);
        assert_eq!(ui.action_error.as_deref(), Some("a/panel: failed"));
        assert!(ui.wants_context(&config, 0));
    }

    #[test]
    fn input_payload_names_the_input_and_its_text() {
        assert_eq!(input_payload("q", "灯台"), serde_json::json!({ "id": "q", "value": "灯台" }));
    }
}
