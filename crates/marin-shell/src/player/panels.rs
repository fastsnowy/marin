//! What opens over the video: the status while nothing shows, the notice, the track menu, the
//! channel drawer and the programme details.

use std::rc::Rc;

use marin_guide::Band;
use marin_player_core::player::Command;
use nsh_core::element::scroll;
use nsh_core::prelude::*;

use super::{Panel, Ui, core};
use crate::core::Msg;
use crate::icons::{Icon, icon};
use crate::kit::{Action, badge, logo_box, button, choice_row, drawer, panel, section_label, segmented, switch};
use crate::present::{Block, Level};
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, LIVE, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, TITLE, WARN, c};

/// The status in the middle while no frame is on screen: tuning, or why it failed with 再試行.
pub fn status(ui: Ui) -> AnyElement {
    let status = ui.read(|s| (!s.shown).then(|| s.status.clone()).flatten());
    let failed = ui.read(|s| s.failed);
    when(
        move || status.with(Option::is_some),
        move || {
            view().absolute().inset_0().px(px(16.)).items_center().justify_center().pointer_events(PointerEvents::BoxNone).child(
                panel()
                    .max_w(px(520.))
                    .px(px(18.))
                    .py(px(14.))
                    .gap(px(10.))
                    .items_center()
                    .child(
                        view()
                            .flex_row()
                            .max_w(relative(1.0))
                            .gap(px(8.))
                            .items_center()
                            .child(dynamic(move || if failed.get() { icon(Icon::Alert, 16., WARN) } else { icon(Icon::Channels, 16., ACCENT) }))
                            .child(text(move || status.get().unwrap_or_default()).flex_1().min_w_0().text_size(px(BODY)).text_color(c(TEXT))),
                    )
                    .child(when(move || failed.get(), || button("再試行", Some(Icon::Back), true, || core().command(Command::Retry)))),
            )
        },
    )
    .into_element()
}

/// The notice and a capture being prepared, in the top right corner.
pub fn corner(ui: Ui) -> AnyElement {
    let notice = ui.read(|s| s.notice.clone());
    let capturing = ui.read(|s| s.capturing);
    view()
        .absolute()
        .top(px(64.))
        .left(px(16.))
        .right(px(16.))
        .gap(px(6.))
        .items_end()
        .pointer_events(PointerEvents::BoxNone)
        .child(dynamic(move || {
            notice.get().map(|(text_, level)| {
                let (glyph, color) = match level {
                    Level::Info => (Icon::Check, ACCENT),
                    Level::Warn => (Icon::Alert, WARN),
                    Level::Error => (Icon::Alert, LIVE),
                };
                corner_pill().max_w(px(520.)).child(icon(glyph, 13., color)).child(text(text_).min_w_0().truncate().text_size(px(SMALL)).text_color(c(TEXT)))
            })
        }))
        .child(when(
            move || capturing.get(),
            || corner_pill().child(icon(Icon::Camera, 13., ACCENT)).child(text("キャプチャを準備中...").text_size(px(SMALL)).text_color(c(TEXT))),
        ))
        .into_element()
}

fn corner_pill() -> View {
    view()
        .flex_row()
        .h(px(30.))
        .px(px(12.))
        .gap(px(8.))
        .items_center()
        .rounded_full()
        .bg(c(0x16171CE6))
        .border_1()
        .border_color(c(0xFFFFFF1A))
}

/// The video, audio and caption choices, above the bottom bar.
pub fn track_menu(ui: Ui) -> AnyElement {
    let sections = ui.read(|s| s.tracks.clone());
    let open = computed(move || ui.panel.get() == Panel::Tracks && sections.with(|s| !s.is_empty()));
    when(
        move || open.get(),
        move || {
            let hover = ui.hover(|h| &mut h.tracks);
            let (leave, unmounted) = (hover.clone(), hover.clone());
            // Closing it under the pointer (Esc, the toolbar) sends no mouse-leave.
            cleanup(move || unmounted(false));
            // Above the bottom bar, below the top bar, in a window down to its minimum height.
            let max_h = computed(move || (ui.size.get().1 - 88. - 64.).max(80.));
            panel()
                .absolute()
                .right(px(16.))
                .bottom(px(88.))
                .w(px(272.))
                .on_mouse_enter(move |_: &MouseEvent| hover(true))
                .on_mouse_leave(move |_: &MouseEvent| leave(false))
                .on_press(|| {})
                .child(scroll().style_with(move |s| s.max_h(px(max_h.get()))).child(view().p(px(12.)).gap(px(12.)).child(dynamic(move || {
                    sections.with(|sections| {
                        sections
                            .iter()
                            .enumerate()
                            .map(|(i, section)| {
                                let header = view().flex_row().items_center().justify_between().child(section_label(section.label)).child(section.switch.map(|on| {
                                    switch(on, || core().edit(true, |s| s.captions = !s.captions))
                                }));
                                let rows = section
                                    .rows
                                    .iter()
                                    .map(|choice| {
                                        let pick = choice.pick;
                                        choice_row(choice.label.clone(), choice.selected, move || core().send(Msg::Pick(pick)))
                                    })
                                    .collect::<Vec<_>>();
                                let segments = (!section.segments.is_empty()).then(|| {
                                    segmented(
                                        section
                                            .segments
                                            .iter()
                                            .map(|choice| {
                                                let pick = choice.pick;
                                                let action: Action = Rc::new(move || core().send(Msg::Pick(pick)));
                                                (choice.label.clone(), choice.selected, action)
                                            })
                                            .collect(),
                                    )
                                });
                                view()
                                    .gap(px(6.))
                                    .child((i > 0).then(|| view().h(px(1.)).w_full().bg(c(BORDER))))
                                    .child(header)
                                    .child(view().gap(px(2.)).child(rows))
                                    .child(segments)
                            })
                            .collect::<Vec<_>>()
                    })
                }))))
        },
    )
    .into_element()
}

/// The services of the drawer's band with what is on air; a press tunes one.
pub fn channel_drawer(ui: Ui) -> AnyElement {
    let channels = ui.read(|s| s.channels.clone());
    let band = ui.read(|s| s.band);
    let open = computed(move || ui.panel.get() == Panel::Channels);
    drawer(
        "チャンネル",
        310.,
        move || open.get(),
        move || ui.panel.set(Panel::None),
        ui.hover(|h| &mut h.channels),
        move || {
            let tabs = dynamic(move || {
                let current = band.get();
                segmented(
                    Band::ALL
                        .into_iter()
                        .map(|b| {
                            let action: Action = Rc::new(move || core().send(Msg::Band(b)));
                            (b.label().to_owned(), current == Some(b), action)
                        })
                        .collect(),
                )
            });
            let rows = dynamic(move || {
                let current = band.get();
                channels.with(|channels| {
                    channels
                        .iter()
                        .filter(|ch| Some(ch.band) == current)
                        .map(|ch| {
                            let id = ch.id;
                            view()
                                .px(px(12.))
                                .py(px(10.))
                                .gap(px(6.))
                                .rounded(px(R_MD))
                                .bg(c(if ch.selected { ACCENT_SOFT } else { 0x00000000 }))
                                .hover(|s| s.bg(c(FILL_HOVER)))
                                .cursor(Cursor::Pointer)
                                .on_press(move || {
                                    println!("ui: select service {id}");
                                    core().send(Msg::SelectService(id));
                                })
                                .child(
                                    view()
                                        .flex_row()
                                        .gap(px(10.))
                                        .items_center()
                                        .child(match ch.logo.clone() {
                                            Some(uri) => logo_box(uri, 36., 22.),
                                            None => view().w(px(36.)).h(px(22.)).flex_none().rounded(px(4.)).bg(c(FILL)).items_center().justify_center().child(icon(Icon::Channels, 12., TEXT_3)),
                                        })
                                        .child(
                                            view()
                                                .flex_1()
                                                .min_w_0()
                                                .child(text(ch.name.clone()).truncate().text_size(px(BODY)).font_weight(if ch.selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).text_color(c(TEXT)))
                                                .child((!ch.program.is_empty()).then(|| text(ch.program.clone()).truncate().text_size(px(CAPTION)).text_color(c(TEXT_2)))),
                                        ),
                                )
                                .child(ch.progress.map(|f| progress(f, if ch.selected { ACCENT } else { TEXT_3 })))
                        })
                        .collect::<Vec<_>>()
                })
            });
            view().gap(px(8.)).child(tabs).child(view().gap(px(2.)).child(rows)).into_element()
        },
    )
}

fn progress(frac: f32, color: u32) -> View {
    view().w_full().h(px(3.)).rounded_full().bg(c(0xFFFFFF1A)).child(view().h_full().rounded_full().bg(c(color)).style_with(move |s| s.w(relative(frac))))
}

/// What plays: the programme and the next one, a recording or a file, with chapters.
pub fn program_info(ui: Ui) -> AnyElement {
    let blocks = ui.read(|s| s.info.clone());
    let open = computed(move || ui.panel.get() == Panel::Info);
    drawer(
        "番組情報",
        340.,
        move || open.get(),
        move || ui.panel.set(Panel::None),
        ui.hover(|h| &mut h.program_info),
        move || view().gap(px(10.)).child(dynamic(move || blocks.with(|b| b.iter().map(block).collect::<Vec<_>>()))).child(enrichment(ui)).into_element(),
    )
}

fn block(b: &Block) -> AnyElement {
    match b {
        Block::Heading(t) => text(t.clone()).text_size(px(TITLE)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)).into_element(),
        Block::Note(t) => text(t.clone()).text_size(px(SMALL)).text_color(c(TEXT_3)).into_element(),
        Block::Text(t) => text(t.clone()).text_size(px(SMALL)).text_color(c(TEXT)).into_element(),
        Block::Badges(badges) => view()
            .flex_row()
            .flex_wrap()
            .gap(px(6.))
            .child(
                badges
                    .iter()
                    .map(|(label, level)| match level {
                        Level::Info => badge(label, ACCENT, ACCENT_SOFT),
                        _ => badge(label, WARN, 0xFFB34022),
                    })
                    .collect::<Vec<_>>(),
            )
            .into_element(),
        Block::Fields(rows) => view()
            .gap(px(4.))
            .child(
                rows.iter()
                    .map(|(key, value)| {
                        view()
                            .flex_row()
                            .gap(px(10.))
                            .child(text(*key).w(px(72.)).flex_none().text_size(px(CAPTION)).text_color(c(TEXT_3)))
                            .child(text(value.clone()).flex_1().min_w_0().text_size(px(SMALL)).text_color(c(TEXT)))
                    })
                    .collect::<Vec<_>>(),
            )
            .into_element(),
        Block::Labeled(key, value) => view()
            .gap(px(4.))
            .child(section_label(key.clone()))
            .child(text(value.clone()).text_size(px(SMALL)).text_color(c(TEXT_2)))
            .into_element(),
        Block::Airtime { span, left, progress: frac } => view()
            .gap(px(6.))
            .child(
                view()
                    .flex_row()
                    .justify_between()
                    .child(text(span.clone()).text_size(px(SMALL)).text_color(c(TEXT_2)))
                    .child(text(left.clone()).text_size(px(SMALL)).text_color(c(TEXT_2))),
            )
            .child(progress(*frac, ACCENT))
            .into_element(),
        Block::Section(label) => view().pt(px(12.)).border_t_1().border_color(c(BORDER)).child(section_label(*label)).into_element(),
        Block::Chapter { index, at, title, active, commercial } => {
            let index = *index;
            view()
                .flex_row()
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .items_center()
                .rounded(px(R_MD))
                .bg(c(if *active { ACCENT_SOFT } else { 0x00000000 }))
                .hover(|s| s.bg(c(FILL_HOVER)))
                .cursor(Cursor::Pointer)
                .on_press(move || core().send(Msg::SeekChapter(index)))
                .child(text(at.clone()).w(px(56.)).flex_none().text_size(px(CAPTION)).text_color(c(if *active { ACCENT } else { TEXT_3 })))
                .child(text(title.clone()).flex_1().min_w_0().truncate().text_size(px(SMALL)).text_color(c(if *commercial { TEXT_2 } else { TEXT })))
                .child(commercial.then(|| badge("CM", WARN, 0xFFB34022)))
                .into_element()
        }
    }
}

#[cfg(feature = "js")]
use crate::plugins::drawer::enrichment;

#[cfg(not(feature = "js"))]
fn enrichment(_: Ui) -> Option<AnyElement> {
    None
}
