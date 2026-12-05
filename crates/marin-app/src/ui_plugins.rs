//! Non-blocking background poller and GPUI render helpers for UI extension plugins
//! (`overlay-plugin` and `panel-plugin`).
//!
//! Calls into JS plugins run on a worker thread at most once per second (and only when
//! at least one overlay or panel extension is enabled in `PipelineConfig`), so the 60fps
//! player UI thread never blocks.

use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AnyElement, App, ClickEvent, Div, FontWeight, MouseButton, Window, div, prelude::*, px};
use marin_plugin_host::types::{Corner, OverlayItem, PanelView, ProgramInfo};
use marin_plugin_host::{Host, PipelineConfig};

use crate::icons::Icon;
use crate::theme::{
    self, ACCENT, BODY, BORDER, CAPTION, FILL, R_MD, R_SM, SMALL, TEXT, TEXT_2, TEXT_3,
};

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
    panels: Vec<PanelView>,
    errors: Vec<String>,
}

/// Manages background polling and cached render output for overlay and panel plugins.
pub struct UiPlugins {
    overlays: Vec<OverlayItem>,
    panels: Vec<PanelView>,
    last_poll: Option<Instant>,
    last_settings_gen: u64,
    last_overlay_steps: Vec<marin_plugin_host::StepRef>,
    last_panel_steps: Vec<marin_plugin_host::StepRef>,
    in_flight: Option<mpsc::Receiver<PollOutput>>,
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
        }
    }

    /// Collects any completed background poll and, when enabled and due (at most 1 Hz, or
    /// immediately when enabled steps or plugin settings changed), dispatches a new non-blocking
    /// poll on a worker thread.
    ///
    /// Returns `true` if the cached overlay or panel state changed.
    pub fn poll(
        &mut self,
        host: Option<&Arc<Host>>,
        config: &PipelineConfig,
        program: &ProgramInfo,
        elapsed_ms: u64,
        settings_gen: u64,
    ) -> bool {
        let mut changed = false;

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
            return changed;
        }

        if self.in_flight.is_some() {
            return changed;
        }

        let config_changed = settings_gen != self.last_settings_gen
            || config.overlays != self.last_overlay_steps
            || config.panels != self.last_panel_steps;

        if !config_changed
            && self
                .last_poll
                .is_some_and(|last| last.elapsed() < POLL_INTERVAL)
        {
            return changed;
        }

        let Some(host) = host.cloned() else {
            return changed;
        };

        self.last_settings_gen = settings_gen;
        self.last_overlay_steps = config.overlays.clone();
        self.last_panel_steps = config.panels.clone();
        let overlay_steps = config.overlays.clone();
        let panel_steps = config.panels.clone();
        let program = program.clone();
        let (tx, rx) = mpsc::channel();
        self.last_poll = Some(Instant::now());

        let spawned = std::thread::Builder::new()
            .name("marin-ui-plugins".into())
            .spawn(move || {
                let mut errors = Vec::new();
                let overlays = if overlay_steps.is_empty() {
                    Vec::new()
                } else {
                    let (items, failures) = host.render_overlays(&overlay_steps, &program, elapsed_ms);
                    errors.extend(failures.into_iter().map(|f| f.to_string()));
                    items
                };
                let panels = if panel_steps.is_empty() {
                    Vec::new()
                } else {
                    let (views, failures) = host.render_panels(&panel_steps, &program);
                    errors.extend(failures.into_iter().map(|f| f.to_string()));
                    views
                };
                let _ = tx.send(PollOutput {
                    overlays,
                    panels,
                    errors,
                });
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

    pub fn panels(&self) -> &[PanelView] {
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

    /// Renders cached panel plugin views inside a floating right-hand panel styled with
    /// `theme::panel()`.
    pub fn render_plugin_panel(
        &self,
        on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Option<AnyElement> {
        if self.panels.is_empty() {
            return None;
        }

        let header_title = if self.panels.len() == 1 {
            self.panels[0].title.clone()
        } else {
            "プラグインパネル".to_string()
        };

        let show_card_titles = self.panels.len() > 1;
        let cards = self
            .panels
            .iter()
            .map(|view| render_panel_card(view, show_card_titles));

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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::c(TEXT))
                            .truncate()
                            .child(header_title),
                    )
                    .child(
                        theme::icon_button("close-plugin-panel", Icon::Close, 26.)
                            .on_click(on_close),
                    ),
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
                    .children(cards),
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

fn render_panel_card(view: &PanelView, show_title: bool) -> Div {
    let rows = view.rows.iter().map(|row| {
        div()
            .flex()
            .flex_row()
            .items_baseline()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(CAPTION))
                    .text_color(theme::c(TEXT_3))
                    .child(row.label.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .text_size(px(SMALL))
                    .text_color(theme::c(TEXT))
                    .truncate()
                    .child(row.value.clone()),
            )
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
        .children(rows)
        .when_some(view.body.clone(), |d, body| {
            d.child(
                div()
                    .pt(px(4.))
                    .text_size(px(SMALL))
                    .text_color(theme::c(TEXT_2))
                    .child(body),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_program() -> ProgramInfo {
        ProgramInfo {
            name: None,
            service: None,
            broadcast_time: None,
        }
    }

    #[test]
    fn empty_config_never_polls_and_clears_cached_items() {
        let mut ui = UiPlugins::new();
        ui.overlays.push(OverlayItem {
            corner: Corner::TopRight,
            text: "test".into(),
            subtext: None,
            accent_rgba: None,
        });
        let config = PipelineConfig::default();
        assert!(ui.poll(None, &config, &empty_program(), 0, 0));
        assert!(!ui.has_overlays());
        assert!(!ui.has_panels());
        assert!(ui.in_flight.is_none());
        assert!(!ui.poll(None, &config, &empty_program(), 1_000, 0));
    }

    #[test]
    fn poll_without_host_is_non_blocking_noop() {
        let mut ui = UiPlugins::new();
        let config = PipelineConfig {
            overlays: vec!["dev.marin.program-hud/hud".parse().unwrap()],
            ..PipelineConfig::default()
        };
        assert!(!ui.poll(None, &config, &empty_program(), 5_000, 0));
        assert!(ui.in_flight.is_none());
    }
}
