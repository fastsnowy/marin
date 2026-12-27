//! The library's lists (series, recordings, captures) and the capture preview.

use std::path::Path;
use std::rc::Rc;

use base64::Engine;
use marin_player_core::library::{CaptureEntry, RecordingEntry, RecordingSource, chapter_badge_label, duration_label};
use marin_player_core::{jst, record};
use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::element::{ImageSrc, scroll};
use nsh_core::prelude::*;

use super::thumbs::{Thumb, thumb_key};
use super::{CONTENT_PAD, Listing, Loaded, SERIES_PANE_W, State, WINDOW_BG, deliver, empty, play, play_in_new_window, thumbnail};
use crate::icons::{Icon, icon};
use crate::kit::{badge, button, icon_button, panel, popup_at_press, section_label};
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, R_MD, SMALL, TEXT, TEXT_2, TEXT_3, c};

const REC_ROW_H: f32 = 72. + 2. * 10.;
const REC_ROW_GAP: f32 = 2.;
const CARD_W: f32 = 210.;
const CARD_THUMB_H: f32 = 118.;
const CARD_GAP: f32 = 14.;
/// Thumbnail area plus two lines of text.
const CARD_H: f32 = CARD_THUMB_H + 50.;
const PICTURE_BG: u32 = 0x0C0D10FF;
const R_SM: f32 = 6.;

fn when_label(t: marin_guide::Millis) -> String {
    format!("{} {}", jst::date(t), jst::hhmm(t))
}

fn series_row(title: String, count: usize, sub: Option<String>, on: bool, on_press: impl Fn() + 'static) -> View {
    view()
        .flex_row()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(R_SM))
        .items_center()
        .gap(px(8.))
        .cursor(Cursor::Pointer)
        .map(|v| if on { v.bg(c(FILL_ACTIVE)) } else { v.hover(|s| s.bg(c(FILL_HOVER))) })
        .on_press(on_press)
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .gap(px(1.))
                .child(
                    text(title)
                        .truncate()
                        .text_size(px(BODY))
                        .font_weight(if on { FontWeight::MEDIUM } else { FontWeight::NORMAL })
                        .text_color(c(if on { TEXT } else { TEXT_2 })),
                )
                .child(sub.map(|s| text(s).truncate().text_size(px(CAPTION)).text_color(c(TEXT_3)))),
        )
        .child(badge(&count.to_string(), TEXT_2, FILL))
}

/// The series of the tab, with "すべて" first. Virtualized: a library of many series stays cheap.
pub fn series_pane(st: State, listing: Memo<Listing>) -> View {
    let all = dynamic(move || {
        let (total, on) = listing.with(|l| (l.total, l.selected.is_none()));
        series_row("すべて".into(), total, None, on, move || st.select(None))
    });
    let list = list(
        move || listing.with(|l| l.groups.len()),
        move |at| {
            let row = computed(move || {
                let i = at.index();
                listing.with(|l| {
                    let g = l.groups.get(i)?;
                    Some((g.title.clone(), g.items.len(), l.group_sources.get(i).cloned(), l.selected.as_deref() == Some(g.title.as_str())))
                })
            });
            dynamic(move || {
                row.get().map(|(title, count, sub, on)| {
                    let pick = title.clone();
                    series_row(title, count, sub, on, move || st.select(Some(pick.clone())))
                })
            })
        },
    )
    .header(view().pb(px(2.)).child(all))
    .estimated_item_size(px(48.))
    .row_gap(px(2.))
    .content_padding(px(8.));
    view().flex_none().w(px(SERIES_PANE_W)).h_full().border_r_1().border_color(c(BORDER)).child(list.flex_1())
}

/// The recording's thumbnail, or the source's glyph while it loads or when there is none.
fn recording_thumb(st: State, entry: &RecordingEntry) -> View {
    let key = thumb_key(entry);
    let glyph = if entry.source == RecordingSource::Local { Icon::Record } else { Icon::RadioTower };
    let thumb = computed(move || {
        st.thumb_tick.get();
        key.as_ref().and_then(thumbnail)
    });
    view().flex_none().w(px(128.)).h(px(72.)).rounded(px(R_SM)).overflow_hidden().bg(c(PICTURE_BG)).child(dynamic(move || match thumb.get() {
        Some(Thumb { w, h, pixels }) => image(ImageSrc::rgba(w, h, pixels)).size_full().object_fit(ResizeMode::Contain).into_element(),
        None => view().size_full().items_center().justify_center().child(icon(glyph, 20., TEXT_3)).into_element(),
    }))
}

/// Says on every row whether chapters exist, and whether any is a CM.
fn chapter_badge(entry: &RecordingEntry) -> View {
    let label = chapter_badge_label(entry.chapter_count, entry.has_commercial_chapters);
    match (entry.chapter_count, entry.has_commercial_chapters) {
        (0, _) => badge(&label, TEXT_3, FILL),
        (_, true) => badge(&label, 0xFFD9A0FF, 0xFFB3402E),
        (_, false) => badge(&label, 0xBFE5FFFF, ACCENT_SOFT),
    }
}

/// Where to play a recording: this player, or a new player window.
fn play_menu(st: State, entry: Rc<RecordingEntry>) -> Vec<MenuItem> {
    let here = entry.clone();
    vec![
        MenuItem::new("このウインドウで再生").on_select(move || play(&here)),
        MenuItem::new("新しいウインドウで再生").on_select(move || play_in_new_window(st, &entry)),
    ]
}

/// 再生 plays in the player; the ▾ beside it opens [`play_menu`].
fn play_split_button(st: State, entry: Rc<RecordingEntry>) -> View {
    const FG: u32 = 0x04121EFF;
    const HOVER: u32 = 0x62C2FFFF;
    let here = entry.clone();
    view()
        .flex_none()
        .flex_row()
        .h(px(30.))
        .rounded(px(R_MD))
        .overflow_hidden()
        .bg(c(ACCENT))
        .child(
            view()
                .flex_row()
                .h_full()
                .pl(px(14.))
                .pr(px(10.))
                .items_center()
                .gap(px(7.))
                .hover(|s| s.bg(c(HOVER)))
                .cursor(Cursor::Pointer)
                .on_press(move || play(&here))
                .child(icon(Icon::Play, 15., FG))
                .child(text("再生").text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(FG))),
        )
        .child(view().w(px(1.)).h_full().bg(c(0x04121E40)))
        .child(
            view()
                .h_full()
                .w(px(26.))
                .items_center()
                .justify_center()
                .hover(|s| s.bg(c(HOVER)))
                .cursor(Cursor::Pointer)
                .on_press(move |e: &PressEvent| {
                    println!("library: play menu");
                    let menu = play_menu(st, entry.clone());
                    st.owner.run(|| popup_at_press(menu, e, 30.));
                })
                .child(icon(Icon::ChevronDown, 14., FG)),
        )
}

fn recording_row(st: State, entry: RecordingEntry) -> View {
    let mut meta: Vec<String> = Vec::new();
    meta.extend(entry.channel.clone());
    meta.push(when_label(entry.at));
    meta.extend(entry.duration_ms.map(duration_label));
    meta.extend(entry.size_bytes.map(record::format_size));
    let entry = Rc::new(entry);
    let play_button = if entry.playable {
        play_split_button(st, entry.clone()).into_element()
    } else {
        view()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(text("TS 形式のみ再生可").text_size(px(CAPTION)).text_color(c(TEXT_3)))
            .child(
                view()
                    .flex_row()
                    .h(px(30.))
                    .px(px(14.))
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(R_MD))
                    .bg(c(FILL))
                    .child(icon(Icon::Play, 15., TEXT_3))
                    .child(text("再生").text_size(px(BODY)).text_color(c(TEXT_3))),
            )
            .into_element()
    };
    let reveal = entry.local_path().map(|path| {
        let path = path.to_owned();
        icon_button(30., || Icon::FolderOpen, || false, move || drop(reveal_path(path.clone())))
    });
    let (double, menu) = (entry.clone(), entry.clone());
    view()
        .flex_row()
        .h(px(REC_ROW_H))
        .px(px(12.))
        .rounded(px(R_MD))
        .items_center()
        .gap(px(12.))
        .hover(|s| s.bg(c(FILL)))
        .on_press_down(move |e: &PressEvent| {
            if e.clicks >= 2 {
                play(&double);
            }
        })
        .on_context_menu(move |e: &ContextMenuEvent| {
            if menu.playable {
                st.owner.run(|| drop(popup_menu_at(play_menu(st, menu.clone()), e.page_position)));
            }
        })
        .child(recording_thumb(st, &entry))
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .gap(px(3.))
                .child(text(entry.title.clone()).truncate().text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(TEXT)))
                .child(text(meta.join(" · ")).truncate().text_size(px(CAPTION)).text_color(c(TEXT_3))),
        )
        .child(badge(entry.source.label(), TEXT_2, FILL))
        .child(chapter_badge(&entry))
        .child(play_button)
        // Every row keeps the folder button's slot, so the play buttons line up.
        .child(view().flex_none().w(px(30.)).child(reveal))
}

/// The listed recordings, newest first. Only the rows on screen are made, so only their
/// thumbnails are asked for.
pub fn recordings(st: State, listing: Memo<Listing>) -> AnyElement {
    list(
        move || listing.with(|l| l.indices.len()),
        move |at| {
            let entry = computed(move || {
                let i = at.index();
                let ix = listing.with(|l| l.indices.get(i).copied())?;
                st.recordings.with(|r| r.get(ix).cloned())
            });
            dynamic(move || entry.get().map(|e| recording_row(st, e)))
        },
    )
    .empty(empty(st))
    .estimated_item_size(px(REC_ROW_H))
    .row_gap(px(REC_ROW_GAP))
    .content_padding_x(px(CONTENT_PAD - 12.))
    .content_padding_bottom(px(16.))
    .flex_1()
    .into_element()
}

fn capture_card(st: State, entry: CaptureEntry) -> View {
    let label = entry.label();
    let when = when_label(entry.modified_ms);
    let src = entry.path.display().to_string();
    view()
        .h(px(CARD_H))
        .rounded(px(R_MD))
        .overflow_hidden()
        .border_1()
        .border_color(c(BORDER))
        .bg(c(FILL))
        .cursor(Cursor::Pointer)
        .hover(|s| s.border_color(c(0x3DB2FF80)).bg(c(FILL_HOVER)))
        .on_press(move || {
            println!("library: preview {}", entry.path.display());
            st.preview_note.set(None);
            st.preview.set(Some(entry.clone()));
        })
        .child(
            view()
                .flex_none()
                .w_full()
                .h(px(CARD_THUMB_H))
                .bg(c(PICTURE_BG))
                .items_center()
                .justify_center()
                .child(image(src).size_full().object_fit(ResizeMode::Contain).placeholder(ImageSrc::svg_markup(Icon::Image.markup()))),
        )
        .child(
            view()
                .flex_1()
                .min_h(px(0.))
                .px(px(10.))
                .py(px(7.))
                .gap(px(2.))
                .child(text(label).truncate().text_size(px(SMALL)).text_color(c(TEXT)))
                .child(text(when).truncate().text_size(px(CAPTION)).text_color(c(TEXT_3))),
        )
}

/// The listed captures as a grid of cards, as many columns as fit.
pub fn captures(st: State, listing: Memo<Listing>) -> AnyElement {
    let columns = computed(move || (((st.width.get() - 2. * CONTENT_PAD + CARD_GAP) / (CARD_W + CARD_GAP)).floor() as u32).max(1));
    list(
        move || listing.with(|l| l.indices.len()),
        move |at| {
            let entry = computed(move || {
                let i = at.index();
                let ix = listing.with(|l| l.indices.get(i).copied())?;
                st.captures.with(|r| r.get(ix).cloned())
            });
            dynamic(move || entry.get().map(|e| capture_card(st, e)))
        },
    )
    .empty(empty(st))
    .columns(move || columns.get())
    .estimated_item_size(px(CARD_H))
    .row_gap(px(CARD_GAP))
    .column_gap(px(CARD_GAP))
    .content_padding_x(px(CONTENT_PAD))
    .content_padding_bottom(px(16.))
    .flex_1()
    .into_element()
}

/// Reads the capture's image on a thread of its own; [`finish_copy`] puts it on the clipboard.
fn copy_capture(st: State, entry: &CaptureEntry) {
    st.preview_note.set(Some("コピーしています…".to_owned()));
    let path = entry.path.clone();
    let deliver = deliver();
    std::thread::spawn(move || {
        let result = image_uri(&path).map_err(|e| e.to_string());
        deliver(Loaded::ToCopy(path, result));
    });
}

fn image_uri(path: &Path) -> std::io::Result<String> {
    let mime = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        _ => "image/png",
    };
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(std::fs::read(path)?)))
}

/// Puts the image [`copy_capture`] read on the clipboard, and says so while its preview is open.
pub fn finish_copy(st: State, path: &Path, result: Result<String, String>) {
    let note = match result {
        Ok(uri) => {
            set_clipboard_image(uri);
            println!("library: copied {}", path.display());
            "クリップボードにコピーしました".to_owned()
        }
        Err(e) => {
            eprintln!("marin: library: {}: {e}", path.display());
            format!("コピーできません: {e}")
        }
    };
    if st.preview.with_untracked(|p| p.as_ref().is_some_and(|p| p.path == path)) {
        st.preview_note.set(Some(note));
    }
}

/// The capture picked, large, with its metadata and what can be done with it.
pub fn preview(st: State) -> AnyElement {
    dynamic(move || {
        let entry = st.preview.get()?;
        let m = &entry.meta;
        let fields = [
            ("作品", m.work.clone()),
            ("エピソード", m.episode.clone()),
            ("番組", m.program.clone()),
            ("放送局", m.service.clone()),
            ("撮影日時", m.captured_at.clone()),
            ("ファイル", Some(entry.file_name.clone())),
        ];
        let field_rows = fields
            .into_iter()
            .map(|(label, value)| {
                view()
                    .gap(px(2.))
                    .child(section_label(label))
                    .child(text(value.clone().unwrap_or_else(|| "—".into())).text_size(px(SMALL)).text_color(c(if value.is_some() { TEXT } else { TEXT_3 })))
            })
            .collect::<Vec<_>>();
        let entry = Rc::new(entry);
        let (copy, open, reveal) = (entry.clone(), entry.path.clone(), entry.path.clone());
        let side = view()
            .flex_none()
            .w(px(260.))
            .h_full()
            .p(px(18.))
            .gap(px(14.))
            .border_l_1()
            .border_color(c(BORDER))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(text(entry.series_title.clone()).flex_1().min_w_0().truncate().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
                    .child(icon_button(28., || Icon::Close, || false, move || st.preview.set(None))),
            )
            .child(scroll().flex_1().min_h(px(0.)).child(view().gap(px(12.)).child(field_rows)))
            .child(dynamic(move || st.preview_note.get().map(|n| text(n).text_size(px(CAPTION)).text_color(c(ACCENT)))))
            .child(
                view()
                    .gap(px(8.))
                    .child(button("クリップボードにコピー", Some(Icon::Copy), true, move || copy_capture(st, &copy)))
                    .child(button("開く", Some(Icon::Image), false, move || drop(open_path(open.clone()))))
                    .child(button("フォルダで表示", Some(Icon::FolderOpen), false, move || drop(reveal_path(reveal.clone())))),
            );
        let picture = view()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .p(px(16.))
            .bg(c(PICTURE_BG))
            .child(image(entry.path.display().to_string()).size_full().object_fit(ResizeMode::Contain));
        Some(
            view()
                .absolute()
                .inset_0()
                .p(px(36.))
                .bg(c(0x000000B3))
                .on_press(move || st.preview.set(None))
                .child(panel().bg(c(WINDOW_BG)).size_full().flex_row().on_press(|| {}).child(picture).child(side)),
        )
    })
    .into_element()
}

#[cfg(test)]
mod tests {
    use super::image_uri;

    #[test]
    fn a_capture_is_copied_as_the_image_type_its_file_holds() {
        let dir = std::env::temp_dir().join(format!("marin-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, uri) in [("a.JPG", "data:image/jpeg;base64,YWJj"), ("a.png", "data:image/png;base64,YWJj")] {
            std::fs::write(dir.join(name), b"abc").unwrap();
            assert_eq!(image_uri(&dir.join(name)).unwrap(), uri);
        }
        assert!(image_uri(&dir.join("gone.png")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
