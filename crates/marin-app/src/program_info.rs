//! The programme details panel: what is playing, for live TV (the guide's programme and the next
//! one), a recorder's recording and a local file, with the chapter list for recordings.

use std::collections::BTreeMap;

use gpui::{AnyElement, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use marin_core::chapter::{self, Chapter, ChapterKind};
use marin_source::Program;

use crate::chrome::logo_box;
use crate::icons::Icon;
use crate::jst::{self, now_ms};
use crate::playback::{self, PlaybackOrigin};
use crate::theme::{self, ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, TITLE, WARN};
use crate::tracks;
use crate::{GuideState, Marin};

const PANEL_W: f32 = 340.;

impl Marin {
    /// The floating panel opened by the programme details button.
    pub fn render_program_info_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let body: Vec<AnyElement> = match self.core.playback() {
            PlaybackOrigin::Live => self.live_details(),
            PlaybackOrigin::Recorded(r) => {
                let p = &r.program;
                let mut out = vec![heading(&p.title)];
                let mut badges = vec![badge(playback::backend_label(p.backend), ACCENT, ACCENT_SOFT)];
                if self.core.playback().has_commercials() {
                    badges.push(badge("CM情報あり", WARN, CM_BG));
                }
                out.push(div().flex().flex_row().flex_wrap().gap(px(6.)).children(badges).into_any_element());
                let mut rows = Vec::new();
                if !p.series_title.is_empty() && p.series_title != p.title {
                    rows.push(("シリーズ", p.series_title.clone()));
                }
                if let Some(ep) = &p.episode {
                    rows.push(("話数", ep.clone()));
                }
                if let Some(ch) = &p.channel_name {
                    rows.push(("チャンネル", ch.clone()));
                }
                if p.start_at > 0 {
                    rows.push(("放送日時", format!("{} {}", jst::date(p.start_at), jst::hhmm(p.start_at))));
                }
                rows.push(("長さ", playback::clock_label(r.probe.duration_ms)));
                out.push(fields(rows));
                out.extend(description(p.description.as_deref(), p.extended.as_ref()));
                out.extend(self.stream_summary());
                out.extend(self.chapter_list(cx));
                out
            }
            PlaybackOrigin::File(f) => {
                let name = f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let mut out = vec![heading(&name), badge("ローカルファイル", TEXT_2, FILL).into_any_element()];
                let mut rows = Vec::new();
                if let Some(dir) = f.path.parent() {
                    rows.push(("フォルダ", dir.display().to_string()));
                }
                rows.push(("長さ", playback::clock_label(f.probe.duration_ms)));
                rows.push(("サイズ", crate::record::format_size(f.probe.total_bytes)));
                out.push(fields(rows));
                out.extend(self.stream_summary());
                out.extend(self.chapter_list(cx));
                out
            }
        };

        theme::panel()
            .id("program-info-panel")
            .absolute()
            .top(px(64.))
            .right(px(12.))
            .bottom(px(88.))
            .w(px(PANEL_W))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_hover(cx.listener(|this, hovered, _, _| {
                this.hover.program_info = *hovered;
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).child("番組情報"))
                    .child(theme::icon_button("program-info-close", Icon::Close, 28.).on_click(cx.listener(|this, _, _, _| {
                        this.program_info_open = false;
                    }))),
            )
            .child(
                div()
                    .id("program-info-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .children(body),
            )
            .into_any_element()
    }

    fn live_details(&self) -> Vec<AnyElement> {
        let Some(live) = self.live() else {
            return vec![note("再生中の番組はありません")];
        };
        let now = now_ms();
        let on = live.guide.now_next(live.service.id, now);
        let mut out = Vec::new();
        out.push(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .children(self.logos.get(live.service.id).map(|img| logo_box(img, 36., 22.)))
                .child(div().text_size(px(BODY)).text_color(theme::c(TEXT_2)).child(SharedString::from(live.service.name.clone())))
                .into_any_element(),
        );
        match on.now {
            Some(p) => {
                out.push(heading(p.name.as_deref().unwrap_or("(番組名なし)")));
                out.push(airtime(p, now));
                let genres: Vec<_> = p.genres.iter().filter_map(|g| marin_guide::Genre::from_lv1(g.lv1)).map(|g| g.label()).collect();
                if !genres.is_empty() {
                    let mut seen = Vec::new();
                    for g in genres {
                        if !seen.contains(&g) {
                            seen.push(g);
                        }
                    }
                    out.push(div().flex().flex_row().flex_wrap().gap(px(6.)).children(seen.into_iter().map(|g| badge(g, TEXT_2, FILL))).into_any_element());
                }
                out.extend(description(p.description.as_deref(), p.extended.as_ref()));
            }
            None => out.push(note(match &live.guide_state {
                GuideState::Loading => "番組情報を読み込み中...",
                GuideState::Failed(_) => "番組情報を取得できませんでした",
                GuideState::Ready => "番組情報なし",
            })),
        }
        out.extend(self.stream_summary());
        if let Some(next) = on.next {
            out.push(
                section("次の番組")
                    .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(format!("{}–{}", jst::hhmm(next.start_at), jst::hhmm(next.end_at()))))
                    .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(SharedString::from(next.name.clone().unwrap_or_else(|| "(番組名なし)".into()))))
                    .into_any_element(),
            );
        }
        out
    }

    /// The video and audio streams playing.
    fn stream_summary(&self) -> Option<AnyElement> {
        let tracks = self.current_tracks()?;
        let program = self.current_program();
        let mut rows = Vec::new();
        if let Some(video) = tracks.video_for(self.core.selection().video) {
            let index = tracks.video.iter().position(|t| t.pid == video.pid).unwrap_or(0);
            let mut label = tracks::video_label(video.component_tag, index, tracks.video.len(), program);
            if let Some(size) = self.current.as_ref().map(|p| p.image.size(0)) {
                label = format!("{label}  {}×{}", size.width.0, size.height.0);
            }
            if let Some(kind) = program.and_then(|p| p.video.as_ref()).and_then(|v| v.resolution.clone()) {
                label = format!("{label} ({kind})");
            }
            rows.push(("映像", label));
        }
        if let Some(audio) = tracks.audio_for(self.core.selection().audio) {
            let index = tracks.audio.iter().position(|t| t.pid == audio.pid).unwrap_or(0);
            let mut label = tracks::audio_label(audio.component_tag, index, program);
            if tracks.audio.len() > 1 {
                label = format!("{label}  ({}本中)", tracks.audio.len());
            }
            rows.push(("音声", label));
        }
        if !tracks.captions.is_empty() {
            rows.push(("字幕", format!("{}本", tracks.captions.len())));
        }
        (!rows.is_empty()).then(|| section("再生中のストリーム").child(fields(rows)).into_any_element())
    }

    /// The recording's chapters; a click seeks to one.
    fn chapter_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chapters = self.core.playback().chapters();
        if chapters.is_empty() {
            return None;
        }
        let pos = self.playback_position_ms().map(|(pos, _)| pos);
        let active = pos.and_then(|pos| chapter::current_chapter_index(chapters, pos));
        let rows = chapters.iter().enumerate().map(|(i, ch)| chapter_row(i, ch, active == Some(i), cx));
        Some(section("チャプター一覧").child(div().flex().flex_col().gap(px(2.)).children(rows)).into_any_element())
    }
}

const CM_BG: u32 = 0xFFB34022;

fn chapter_row(i: usize, ch: &Chapter, active: bool, cx: &mut Context<Marin>) -> AnyElement {
    let target = ch.clone();
    let is_cm = ch.kind == ChapterKind::Commercial;
    div()
        .id(("chapter-row", i))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(R_MD))
        .cursor_pointer()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .when(active, |d| d.bg(theme::c(ACCENT_SOFT)))
        .when(!active, |d| d.hover(|d| d.bg(theme::c(FILL_HOVER))))
        .on_click(cx.listener(move |this, _, _, _| this.seek_to_chapter(&target)))
        .child(
            div()
                .flex_none()
                .w(px(56.))
                .text_size(px(CAPTION))
                .text_color(theme::c(if active { ACCENT } else { TEXT_3 }))
                .child(playback::clock_label(ch.start_ms)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(SMALL))
                .text_color(theme::c(if is_cm { TEXT_2 } else { TEXT }))
                .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(SharedString::from(ch.title.clone())),
        )
        .when(is_cm, |d| d.child(badge("CM", WARN, CM_BG)))
        .into_any_element()
}

fn heading(text: &str) -> AnyElement {
    div().text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT)).child(SharedString::from(text.to_owned())).into_any_element()
}

fn note(text: &str) -> AnyElement {
    div().text_size(px(SMALL)).text_color(theme::c(TEXT_3)).child(SharedString::from(text.to_owned())).into_any_element()
}

fn badge(text: &str, color: u32, bg: u32) -> gpui::Div {
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .bg(theme::c(bg))
        .text_size(px(CAPTION))
        .text_color(theme::c(color))
        .child(SharedString::from(text.to_owned()))
}

fn section(label: &'static str) -> gpui::Div {
    div().pt(px(12.)).border_t_1().border_color(theme::c(BORDER)).flex().flex_col().gap(px(8.)).child(theme::section_label(label))
}

/// Label / value rows.
fn fields(rows: Vec<(&'static str, String)>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(rows.into_iter().map(|(key, value)| {
            div()
                .flex()
                .flex_row()
                .gap(px(10.))
                .child(div().flex_none().w(px(72.)).text_size(px(CAPTION)).text_color(theme::c(TEXT_3)).child(key))
                .child(div().flex_1().min_w_0().text_size(px(SMALL)).text_color(theme::c(TEXT)).child(SharedString::from(value)))
        }))
        .into_any_element()
}

/// Start and end, the progress bar and the minutes left of a programme on air.
fn airtime(p: &Program, now: i64) -> AnyElement {
    let duration = (p.end_at() - p.start_at).max(1) as f32;
    let frac = ((now - p.start_at) as f32 / duration).clamp(0.0, 1.0);
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .text_size(px(SMALL))
                .text_color(theme::c(TEXT_2))
                .child(format!("{} {}–{}", jst::date(p.start_at), jst::hhmm(p.start_at), jst::hhmm(p.end_at())))
                .child(format!("残り{}分", jst::minutes_left(now, p.end_at()))),
        )
        .child(div().w_full().h(px(3.)).rounded_full().bg(theme::c(0xFFFFFF1A)).child(div().h_full().w(gpui::relative(frac)).rounded_full().bg(theme::c(ACCENT))))
        .into_any_element()
}

/// The description and every extended entry.
fn description(text: Option<&str>, extended: Option<&BTreeMap<String, String>>) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) {
        out.push(div().text_size(px(SMALL)).text_color(theme::c(TEXT)).child(SharedString::from(text.to_owned())).into_any_element());
    }
    for (key, value) in extended.into_iter().flatten() {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        out.push(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(theme::section_label(SharedString::from(key.trim().to_owned())))
                .child(div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(value.to_owned())))
                .into_any_element(),
        );
    }
    out
}
