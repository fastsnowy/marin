//! Track labels (from Mirakurun programme metadata when available, numbered fallback for files)
//! and the floating track/caption popover anchored above the bottom bar.

use gpui::{AnyElement, App, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use marin_media::{DualMono, Pid, Selection, Tracks};
use marin_source::Program;

pub use marin_player_core::tracks::*;

use crate::icons::Icon;
use crate::jst::now_ms;
use crate::prefs;
use crate::theme::{self, ACCENT_SOFT, BORDER, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2};
use crate::Marin;

const MENU_W: f32 = 272.;

impl Marin {
    pub fn current_program(&self) -> Option<&Program> {
        if !self.playback.is_live() {
            return None;
        }
        let live = self.live()?;
        live.guide.now_next(live.service.id, now_ms()).now
    }

    pub fn current_tracks(&self) -> Option<Tracks> {
        self.tuned.as_ref().map(|t| t.head.player.tracks())
    }

    pub fn has_track_choices(&self) -> bool {
        self.current_tracks().is_some_and(|t| t.has_choices(self.selection))
    }

    pub fn apply_selection(&mut self) {
        if let Some(t) = &self.tuned {
            t.head.player.select(self.selection);
        }
    }

    pub fn select_video(&mut self, pid: Pid) {
        self.selection.video = Some(pid);
        self.apply_selection();
    }

    pub fn select_audio(&mut self, pid: Pid) {
        self.selection.audio = Some(pid);
        self.apply_selection();
    }

    pub fn select_dual_mono(&mut self, mode: DualMono) {
        self.selection.dual_mono = mode;
        self.apply_selection();
    }

    pub fn select_caption(&mut self, pid: Pid) {
        self.selection.caption = Some(pid);
        self.apply_selection();
    }

    pub fn select_caption_language(&mut self, tag: u8) {
        self.selection.caption_language = tag;
        self.apply_selection();
    }

    pub fn toggle_captions(&mut self, cx: &mut App) {
        prefs::edit(cx, |s| s.captions = !s.captions);
    }

    /// Floating popover anchored above the bottom bar showing only sections that have choices.
    pub fn render_track_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tracks_open {
            return None;
        }
        let tracks = self.current_tracks()?;
        if !tracks.has_choices(self.selection) {
            return None;
        }
        let program = self.current_program();
        let selection: Selection = self.selection;

        let mut sections: Vec<AnyElement> = Vec::new();

        // 1. Video tracks (only when multi-view: 2+ video streams)
        if tracks.video.len() >= 2 {
            let active_pid = tracks.video_for(selection.video).map(|t| t.pid);
            let rows = tracks.video.iter().enumerate().map(|(i, track)| {
                let selected = active_pid == Some(track.pid);
                let label = video_label(track.component_tag, i, tracks.video.len(), program);
                let pid = track.pid;
                choice_row(("track-video", i), label, selected).on_click(cx.listener(move |this, _, _, _| {
                    this.select_video(pid);
                }))
            });
            sections.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(theme::section_label("映像"))
                    .children(rows)
                    .into_any_element(),
            );
        }

        // 2. Audio tracks (when 2+ audio streams) and/or Dual Mono selector
        let active_audio_idx = tracks
            .audio_for(selection.audio)
            .and_then(|a| tracks.audio.iter().position(|t| t.pid == a.pid));
        let active_audio = active_audio_idx.map(|i| &tracks.audio[i]);
        let show_audio_tracks = tracks.audio.len() >= 2;
        let show_dual_mono = active_audio.is_some_and(|a| a.dual_mono);
        if show_audio_tracks || show_dual_mono {
            let active_pid = active_audio.map(|a| a.pid);
            let mut section = div().flex().flex_col().gap(px(6.)).child(theme::section_label("音声"));
            if show_audio_tracks {
                let rows = tracks.audio.iter().enumerate().map(|(i, track)| {
                    let selected = active_pid == Some(track.pid);
                    let label = audio_label(track.component_tag, i, program);
                    let pid = track.pid;
                    choice_row(("track-audio", i), label, selected).on_click(cx.listener(move |this, _, _, _| {
                        this.select_audio(pid);
                    }))
                });
                section = section.child(div().flex().flex_col().gap(px(2.)).children(rows));
            }
            if let (Some(idx), Some(track)) = (active_audio_idx, active_audio.filter(|a| a.dual_mono)) {
                let labels = dual_mono_labels(track.component_tag, idx, program);
                let seg = theme::segmented(labels.into_iter().enumerate().map(|(i, (mode, label))| {
                    (
                        div()
                            .id(("track-dual-mono", i))
                            .flex_1()
                            .justify_center()
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.select_dual_mono(mode);
                            }))
                            .child(SharedString::from(label)),
                        selection.dual_mono == mode,
                    )
                }))
                .w_full();
                section = section.child(seg);
            }
            sections.push(section.into_any_element());
        }

        // 3. Captions (when at least 1 caption stream exists)
        if !tracks.captions.is_empty() {
            let captions_on = prefs::get(cx).captions;
            let active_cap = tracks.caption_for(selection.caption);
            let active_cap_pid = active_cap.map(|c| c.pid);
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(theme::section_label("字幕"))
                        .child(theme::switch("track-caption-toggle", captions_on).on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_captions(cx);
                        }))),
                );
            if tracks.captions.len() >= 2 {
                let rows = tracks.captions.iter().enumerate().map(|(i, track)| {
                    let selected = active_cap_pid == Some(track.pid);
                    let pid = track.pid;
                    choice_row(("track-caption-stream", i), format!("字幕{}", i + 1), selected).on_click(cx.listener(move |this, _, _, _| {
                        this.select_caption(pid);
                    }))
                });
                section = section.child(div().flex().flex_col().gap(px(2.)).children(rows));
            }
            if let Some(cap) = active_cap
                && cap.languages.len() >= 2
            {
                let active_lang = cap.language_for(selection.caption_language);
                let seg = theme::segmented(cap.languages.iter().enumerate().map(|(i, &lang)| {
                    let tag = lang.tag;
                    (
                        div()
                            .id(("track-caption-lang", i))
                            .flex_1()
                            .justify_center()
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.select_caption_language(tag);
                            }))
                            .child(SharedString::from(caption_language_label(lang))),
                        active_lang == tag,
                    )
                }))
                .w_full();
                section = section.child(seg);
            }
            sections.push(section.into_any_element());
        }

        if sections.is_empty() {
            return None;
        }

        let mut body = div().p(px(12.)).flex().flex_col().gap(px(12.));
        for (i, sec) in sections.into_iter().enumerate() {
            if i > 0 {
                body = body.child(div().h(px(1.)).w_full().bg(theme::c(BORDER)));
            }
            body = body.child(sec);
        }

        Some(
            theme::panel()
                .id("track-menu")
                .absolute()
                .right(px(16.))
                .bottom(px(88.))
                .w(px(MENU_W))
                .overflow_hidden()
                .on_hover(cx.listener(|this, hovered, _, _| {
                    this.hover.tracks = *hovered;
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(body)
                .into_any_element(),
        )
    }
}

fn choice_row(id: (&'static str, usize), label: String, selected: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(10.))
        .rounded(px(R_MD - 2.))
        .cursor_pointer()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .text_size(px(SMALL))
        .when(selected, |d| {
            d.bg(theme::c(ACCENT_SOFT))
                .text_color(theme::c(TEXT))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!selected, |d| {
            d.text_color(theme::c(TEXT_2))
                .hover(|d| d.bg(theme::c(FILL_HOVER)).text_color(theme::c(TEXT)))
        })
        .child(div().min_w_0().flex_1().truncate().child(SharedString::from(label)))
        .when(selected, |d| d.child(theme::icon(Icon::Check, 14., theme::ACCENT)))
}
