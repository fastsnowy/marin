//! Track labels (from Mirakurun programme metadata when available, numbered fallback for files)
//! and the floating track/caption popover anchored above the bottom bar.

use gpui::{AnyElement, App, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use marin_media::{DualMono, Language, Pid, Selection, Tracks};
use marin_source::{Program, ProgramAudio};

use crate::icons::Icon;
use crate::jst::now_ms;
use crate::prefs;
use crate::theme::{self, ACCENT_SOFT, BORDER, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2};
use crate::Marin;

const MENU_W: f32 = 272.;

/// Maps an ISO 639-2 language code (`jpn`, `eng`, ...) to a concise Japanese display name.
pub fn language_name(code: &str) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "jpn" => "日本語".into(),
        "eng" => "英語".into(),
        "ger" | "deu" => "ドイツ語".into(),
        "fre" | "fra" => "フランス語".into(),
        "ita" => "イタリア語".into(),
        "spa" => "スペイン語".into(),
        "kor" => "韓国語".into(),
        "zho" | "chi" => "中国語".into(),
        "rus" => "ロシア語".into(),
        "por" => "ポルトガル語".into(),
        other if !other.is_empty() => other.to_ascii_uppercase(),
        _ => String::new(),
    }
}

pub fn video_label(component_tag: Option<u8>, index: usize, total: usize, program: Option<&Program>) -> String {
    if program.is_some() {
        if component_tag == Some(0x00) {
            return "主映像".into();
        }
        if total == 2 {
            return "副映像".into();
        }
    }
    format!("映像{}", index + 1)
}

fn match_program_audio(component_tag: Option<u8>, index: usize, program: Option<&Program>) -> Option<&ProgramAudio> {
    let p = program?;
    if let Some(tag) = component_tag
        && let Some(found) = p.audios.iter().find(|a| a.component_tag == tag)
    {
        return Some(found);
    }
    p.audios.get(index)
}

pub fn audio_label(component_tag: Option<u8>, index: usize, program: Option<&Program>) -> String {
    let Some(pa) = match_program_audio(component_tag, index, program) else {
        return format!("音声{}", index + 1);
    };
    let role = if pa.is_main { "主音声" } else { "副音声" };
    let mut langs: Vec<String> = Vec::new();
    for code in &pa.langs {
        let name = language_name(code);
        if !name.is_empty() && langs.last() != Some(&name) {
            langs.push(name);
        }
    }
    if langs.is_empty() {
        role.into()
    } else {
        format!("{role} ({})", langs.join("・"))
    }
}

pub fn dual_mono_labels(component_tag: Option<u8>, index: usize, program: Option<&Program>) -> [(DualMono, String); 3] {
    let pa = match_program_audio(component_tag, index, program);
    let main = pa
        .and_then(|a| a.langs.first())
        .map(|l| language_name(l))
        .filter(|s| !s.is_empty())
        .map(|name| format!("主 ({name})"))
        .unwrap_or_else(|| "主音声".into());
    let sub = pa
        .and_then(|a| a.langs.get(1))
        .map(|l| language_name(l))
        .filter(|s| !s.is_empty())
        .map(|name| format!("副 ({name})"))
        .unwrap_or_else(|| "副音声".into());
    [(DualMono::Main, main), (DualMono::Sub, sub), (DualMono::Both, "主+副".into())]
}

pub fn caption_language_label(lang: Language) -> String {
    let code = std::str::from_utf8(&lang.code).unwrap_or("");
    let name = language_name(code);
    if name.is_empty() {
        format!("言語{}", lang.tag + 1)
    } else {
        name
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use marin_source::{EventId, NetworkId, ProgramId, ServiceId};

    fn sample_program(audios: Vec<ProgramAudio>) -> Program {
        Program {
            id: ProgramId(1),
            event_id: EventId(1),
            service_id: ServiceId(1),
            network_id: NetworkId(1),
            start_at: 0,
            duration: 1000,
            is_free: true,
            name: Some("ニュース".into()),
            description: None,
            genres: vec![],
            extended: None,
            video: None,
            audios,
            related_items: vec![],
        }
    }

    #[test]
    fn audio_and_video_labels_use_program_metadata_and_fall_back_for_files() {
        let p = sample_program(vec![
            ProgramAudio { component_type: 3, component_tag: 0x10, is_main: true, sampling_rate: 48000, langs: vec!["jpn".into()] },
            ProgramAudio { component_type: 3, component_tag: 0x11, is_main: false, sampling_rate: 48000, langs: vec!["eng".into()] },
        ]);
        assert_eq!(audio_label(Some(0x10), 0, Some(&p)), "主音声 (日本語)");
        assert_eq!(audio_label(Some(0x11), 1, Some(&p)), "副音声 (英語)");
        assert_eq!(audio_label(Some(0x10), 0, None), "音声1");
        assert_eq!(audio_label(Some(0x11), 1, None), "音声2");

        assert_eq!(video_label(Some(0x00), 0, 2, Some(&p)), "主映像");
        assert_eq!(video_label(Some(0x01), 1, 2, Some(&p)), "副映像");
        assert_eq!(video_label(Some(0x00), 0, 2, None), "映像1");
        assert_eq!(video_label(Some(0x01), 1, 2, None), "映像2");
    }

    #[test]
    fn dual_mono_and_caption_language_labels_format_cleanly() {
        let p = sample_program(vec![ProgramAudio {
            component_type: 2,
            component_tag: 0x10,
            is_main: true,
            sampling_rate: 48000,
            langs: vec!["jpn".into(), "eng".into()],
        }]);
        assert_eq!(
            dual_mono_labels(Some(0x10), 0, Some(&p)),
            [(DualMono::Main, "主 (日本語)".into()), (DualMono::Sub, "副 (英語)".into()), (DualMono::Both, "主+副".into())]
        );
        assert_eq!(
            dual_mono_labels(Some(0x10), 0, None),
            [(DualMono::Main, "主音声".into()), (DualMono::Sub, "副音声".into()), (DualMono::Both, "主+副".into())]
        );
        assert_eq!(caption_language_label(Language { tag: 0, code: *b"jpn" }), "日本語");
        assert_eq!(caption_language_label(Language { tag: 1, code: *b"eng" }), "英語");
    }
}
