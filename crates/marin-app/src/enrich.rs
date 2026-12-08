//! Status views for the enricher runner.

use gpui::{App, ClickEvent, Div, FontWeight, SharedString, Window, div, prelude::*, px};
pub use marin_player_core::enrich::{EnrichStatus, EnrichTracker};
use marin_plugin_host::types::ProgramInfo;

use crate::icons::Icon;
use crate::theme::{self, ACCENT, ACCENT_SOFT, BORDER, CAPTION, FILL, R_SM, SMALL, TEXT, TEXT_2, TEXT_3, WARN};

/// Compact and detailed status indicators so users can see whether enrichment resolved.
pub trait EnrichView {
    /// Compact pill suitable for the player top bar or capture header.
    fn render_pill(&self) -> Option<Div>;

    /// `render_card`, or nothing when no enricher plugin is installed: a 無効 card would only
    /// point at a switch that does not exist.
    fn render_card_if_installed(
        &self,
        installed: bool,
        id_prefix: &'static str,
        program: &ProgramInfo,
        on_refresh: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Option<Div>;

    /// Detailed status card for the capture settings drawer and filename settings page.
    fn render_card(
        &self,
        id_prefix: &'static str,
        program: &ProgramInfo,
        on_refresh: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Div;
}

impl EnrichView for EnrichTracker {
    fn render_pill(&self) -> Option<Div> {
        match self.status() {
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

    fn render_card_if_installed(
        &self,
        installed: bool,
        id_prefix: &'static str,
        program: &ProgramInfo,
        on_refresh: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Option<Div> {
        installed.then(|| self.render_card(id_prefix, program, on_refresh))
    }

    fn render_card(
        &self,
        id_prefix: &'static str,
        program: &ProgramInfo,
        on_refresh: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        let (badge_label, badge_color, badge_bg) = match self.status() {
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
            .when(!matches!(self.status(), EnrichStatus::Disabled), |d| {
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

        match self.status() {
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
