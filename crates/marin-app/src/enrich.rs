//! Non-blocking background runner and status views for enricher plugins.
//!
//! Runs active enrichers off the UI thread whenever the current programme, active enricher list,
//! loaded plugin host, or plugin settings generation changes, and exposes compact and detailed
//! status indicators so users can see whether work title, episode number, and tags were resolved.

use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;

use gpui::{App, ClickEvent, Div, FontWeight, SharedString, Window, div, prelude::*, px};
use marin_plugin_host::types::{Enrichment, ProgramInfo};
use marin_plugin_host::{Host, PipelineConfig, StepRef};

use crate::icons::Icon;
use crate::theme::{self, ACCENT, ACCENT_SOFT, BORDER, CAPTION, FILL, R_SM, SMALL, TEXT, TEXT_2, TEXT_3, WARN};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    program: ProgramInfo,
    steps: Vec<StepRef>,
    host_ptr: usize,
    settings_gen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EnrichStatus {
    /// No enricher extensions are enabled in the pipeline.
    Disabled,
    /// Currently fetching / running enrichers on a background thread.
    Loading,
    /// Enrichers finished for the current programme.
    Ready {
        enrichment: Enrichment,
        failures: Vec<String>,
    },
}

struct PollResult {
    key: Key,
    enrichment: Enrichment,
    failures: Vec<String>,
}

pub struct EnrichTracker {
    status: EnrichStatus,
    last_key: Option<Key>,
    in_flight: Option<mpsc::Receiver<PollResult>>,
}

impl Default for EnrichTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl EnrichTracker {
    pub fn new() -> Self {
        Self {
            status: EnrichStatus::Disabled,
            last_key: None,
            in_flight: None,
        }
    }

    pub fn status(&self) -> &EnrichStatus {
        &self.status
    }

    /// Returns the resolved enrichment when ready.
    pub fn enrichment(&self) -> Option<&Enrichment> {
        match &self.status {
            EnrichStatus::Ready { enrichment, .. } => Some(enrichment),
            _ => None,
        }
    }

    /// Forces the next `poll` to re-run enrichers even if programme and settings haven't changed.
    pub fn invalidate(&mut self) {
        self.last_key = None;
        self.in_flight = None;
    }

    pub fn is_loading(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Collects completed work and dispatches a new background enrichment when inputs change.
    /// Returns `true` when the displayed status changed.
    pub fn poll(
        &mut self,
        host: Option<&Arc<Host>>,
        steps: &[StepRef],
        program: &ProgramInfo,
        settings_gen: u64,
    ) -> bool {
        let mut changed = false;

        if let Some(rx) = &self.in_flight {
            match rx.try_recv() {
                Ok(res) => {
                    self.in_flight = None;
                    if self.last_key.as_ref() == Some(&res.key) {
                        self.status = EnrichStatus::Ready {
                            enrichment: res.enrichment,
                            failures: res.failures,
                        };
                        changed = true;
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.in_flight = None;
                }
            }
        }

        if steps.is_empty() {
            if self.status != EnrichStatus::Disabled || self.last_key.is_some() {
                self.status = EnrichStatus::Disabled;
                self.last_key = None;
                self.in_flight = None;
                changed = true;
            }
            return changed;
        }

        let Some(host) = host.cloned() else {
            return changed;
        };

        let key = Key {
            program: program.clone(),
            steps: steps.to_vec(),
            host_ptr: Arc::as_ptr(&host) as usize,
            settings_gen,
        };

        if self.last_key.as_ref() == Some(&key) {
            return changed;
        }

        self.last_key = Some(key.clone());
        self.status = EnrichStatus::Loading;
        changed = true;

        let (tx, rx) = mpsc::channel();
        let cfg = PipelineConfig {
            enrichers: steps.to_vec(),
            ..PipelineConfig::default()
        };
        let prog = program.clone();
        let spawned = std::thread::Builder::new()
            .name("marin-enricher".into())
            .spawn(move || {
                let (pipeline, resolve_errs) = host.pipeline(&cfg);
                let mut failures: Vec<String> = resolve_errs.into_iter().map(|e| e.to_string()).collect();
                let (enrichment, call_errs) = pipeline.enrich(&prog);
                failures.extend(call_errs.into_iter().map(|f| f.to_string()));
                let _ = tx.send(PollResult {
                    key,
                    enrichment,
                    failures,
                });
            });

        if spawned.is_ok() {
            self.in_flight = Some(rx);
        } else {
            self.status = EnrichStatus::Ready {
                enrichment: Enrichment {
                    work: None,
                    episode: None,
                    tags: Vec::new(),
                },
                failures: vec!["取得スレッドの起動に失敗しました".into()],
            };
        }

        changed
    }

    /// Compact pill suitable for the player top bar or capture header.
    pub fn render_pill(&self) -> Option<Div> {
        match &self.status {
            EnrichStatus::Disabled => None,
            EnrichStatus::Loading => Some(pill(Icon::Enricher, TEXT_2, FILL, "番組情報を取得中...")),
            EnrichStatus::Ready { enrichment, failures } => {
                if let Some(work) = enrichment.work.as_deref() {
                    let label = match enrichment.episode.as_deref() {
                        Some(ep) => format!("{work} #{ep}"),
                        None => work.to_owned(),
                    };
                    let color = if failures.is_empty() { ACCENT } else { WARN };
                    let bg = if failures.is_empty() { ACCENT_SOFT } else { 0xFFB34022 };
                    Some(pill(Icon::Enricher, color, bg, label))
                } else if !failures.is_empty() {
                    Some(pill(Icon::Alert, WARN, 0xFFB34022, "番組情報取得エラー"))
                } else {
                    Some(pill(Icon::Enricher, TEXT_3, FILL, "作品名: 未取得"))
                }
            }
        }
    }

    /// `render_card`, or nothing when no enricher plugin is installed: a 無効 card would only
    /// point at a switch that does not exist.
    pub fn render_card_if_installed(
        &self,
        installed: bool,
        id_prefix: &'static str,
        program: &ProgramInfo,
        on_refresh: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Option<Div> {
        installed.then(|| self.render_card(id_prefix, program, on_refresh))
    }

    /// Detailed status card for the capture settings drawer and filename settings page.
    pub fn render_card(
        &self,
        id_prefix: &'static str,
        program: &ProgramInfo,
        on_refresh: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        let (badge_label, badge_color, badge_bg) = match &self.status {
            EnrichStatus::Disabled => ("無効", TEXT_3, FILL),
            EnrichStatus::Loading => ("取得中...", TEXT_2, FILL),
            EnrichStatus::Ready { enrichment, failures } => {
                if enrichment.work.is_some() {
                    if failures.is_empty() {
                        ("取得済み", ACCENT, ACCENT_SOFT)
                    } else {
                        ("一部エラー", WARN, 0xFFB34022)
                    }
                } else if !failures.is_empty() {
                    ("取得エラー", WARN, 0xFFB34022)
                } else {
                    ("未取得", TEXT_3, FILL)
                }
            }
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(theme::icon(Icon::Enricher, 13., badge_color))
                    .child(
                        div()
                            .text_size(px(SMALL))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::c(TEXT))
                            .child("作品情報ステータス"),
                    )
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(1.))
                            .rounded_full()
                            .bg(theme::c(badge_bg))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(badge_color))
                            .child(badge_label),
                    ),
            )
            .when(!matches!(self.status, EnrichStatus::Disabled), |d| {
                d.child(
                    theme::button((id_prefix, 0usize), "再取得", Some(Icon::Back), false)
                        .h(px(24.))
                        .px(px(8.))
                        .text_size(px(CAPTION))
                        .on_click(on_refresh),
                )
            });

        let mut card = div()
            .p(px(10.))
            .rounded(px(R_SM))
            .bg(theme::c(FILL))
            .border_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(header);

        match &self.status {
            EnrichStatus::Disabled => {
                card = card.child(
                    div()
                        .text_size(px(CAPTION))
                        .text_color(theme::c(TEXT_3))
                        .child("番組情報プラグインを有効にすると、作品名・話数を自動で取得します。"),
                );
            }
            EnrichStatus::Loading => {
                card = card.child(
                    div()
                        .text_size(px(CAPTION))
                        .text_color(theme::c(TEXT_2))
                        .child("現在の番組から作品名・話数を照会しています..."),
                );
            }
            EnrichStatus::Ready { enrichment, failures } => {
                let work = enrichment.work.as_deref().unwrap_or("（未取得）");
                let episode = enrichment.episode.as_deref().unwrap_or("—");
                let tags = if enrichment.tags.is_empty() {
                    "—".to_owned()
                } else {
                    enrichment.tags.join(", ")
                };
                card = card
                    .child(kv_row("作品名", work, enrichment.work.is_some()))
                    .child(kv_row("話数", episode, enrichment.episode.is_some()))
                    .child(kv_row("タグ", &tags, !enrichment.tags.is_empty()));
                if let Some(name) = program.name.as_deref() {
                    card = card.child(kv_row("番組名", name, false));
                }
                for err in failures {
                    card = card.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(5.))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(WARN))
                            .child(theme::icon(Icon::Alert, 11., WARN))
                            .child(div().flex_1().min_w_0().child(SharedString::from(err.clone()))),
                    );
                }
            }
        }

        card
    }
}

fn pill(glyph: Icon, color: u32, bg: u32, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .max_w(px(260.))
        .px(px(8.))
        .py(px(3.))
        .rounded_full()
        .bg(theme::c(bg))
        .border_1()
        .border_color(theme::c(BORDER))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.))
        .child(theme::icon(glyph, 11., color))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(CAPTION))
                .text_color(theme::c(color))
                .child(text.into()),
        )
}

fn kv_row(label: &'static str, value: &str, highlight: bool) -> Div {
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
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(SMALL))
                .text_color(theme::c(if highlight { TEXT } else { TEXT_2 }))
                .child(SharedString::from(value.to_owned())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_steps_stays_disabled() {
        let mut tracker = EnrichTracker::new();
        let prog = ProgramInfo::default();
        assert!(!tracker.poll(None, &[], &prog, 0));
        assert_eq!(*tracker.status(), EnrichStatus::Disabled);
    }

    #[test]
    fn without_host_is_noop() {
        let mut tracker = EnrichTracker::new();
        let steps = vec!["dev.marin.syobocal-enricher/syobocal".parse().unwrap()];
        let prog = ProgramInfo {
            name: Some("テスト".into()),
            service: None,
            broadcast_time: None,
        };
        assert!(!tracker.poll(None, &steps, &prog, 0));
        assert!(!tracker.is_loading());
    }
}
