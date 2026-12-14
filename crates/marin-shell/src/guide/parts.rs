//! The guide window's rows above the grid and the details pane.

use marin_guide::{Band, Genre, Preset};
use marin_player_core::guide_grid::{DETAILS_W, FILTER_TOOLBAR_H, GENRE_BAR_H, TITLE_BAR_H};
use marin_player_core::jst::{self, MINUTE, now_ms};
use marin_source::Program;
use nsh_core::prelude::*;

use super::feed::Status;
use super::recorder::ListState;
use super::{G, GUTTER_BG, grid};
use crate::icons::{Icon, icon};
use crate::kit;
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, LIVE, R_MD, SMALL, SURFACE, TEXT, TEXT_2, TEXT_3, TITLE, WARN, c};

/// Room for the traffic lights, which sit in this row on macOS.
const LEADING: f32 = if cfg!(target_os = "macos") { 80. } else { 14. };

/// A toggle pill; `on` may change.
fn chip(label: impl Into<SharedString>, on: impl Fn() -> bool + 'static, press: impl Fn() + 'static) -> View {
    let on = std::rc::Rc::new(on);
    let fg = on.clone();
    view()
        .flex_none()
        .h(px(26.))
        .px(px(10.))
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(c(BORDER))
        .bg(move || c(if on() { ACCENT_SOFT } else { FILL }))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(press)
        .child(text(label.into()).text_size(px(SMALL)).text_color(move || c(if fg() { ACCENT } else { TEXT_2 })))
}

/// Row 1: the title, the band tabs, the guide's state or date, and 現在時刻.
pub fn title_row(g: G) -> impl IntoElement {
    let tabs = view().flex_none().flex_row().p(px(3.)).gap(px(2.)).rounded(px(R_MD)).bg(c(FILL)).child(
        Band::ALL
            .into_iter()
            .map(|b| {
                let on = move || g.filter.with(|f| f.band) == b;
                view()
                    .flex_none()
                    .h(px(26.))
                    .px(px(12.))
                    .justify_center()
                    .rounded(px(R_MD - 3.))
                    .bg(move || c(if on() { FILL_ACTIVE } else { 0x00000000 }))
                    .cursor(Cursor::Pointer)
                    .on_press(move || g.set_band(b))
                    .child(text(b.label()).text_size(px(BODY)).text_color(move || c(if on() { TEXT } else { TEXT_2 })))
            })
            .collect::<Vec<_>>(),
    );
    let status = move || -> (String, bool) {
        match g.data.with(|d| d.status.clone()) {
            Status::Loading => ("番組表を読み込み中".into(), false),
            Status::Failed(e) => (format!("番組表エラー: {e}"), true),
            _ => (jst::date(g.view.get().top), false),
        }
    };
    let status = computed(status);
    crate::windows::moves_window(view(), super::KIND)
        .flex_none()
        .flex_row()
        .h(px(TITLE_BAR_H))
        .pl(px(LEADING))
        .pr(px(14.))
        .gap(px(12.))
        .items_center()
        .bg(c(SURFACE))
        .border_b_1()
        .border_color(c(BORDER))
        .child(text("番組表").text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
        .child(tabs)
        .child(
            view().flex_1().min_w(px(0.)).flex_row().justify_end().child(
                text(move || SharedString::from(status.get().0))
                    .min_w_0()
                    .truncate()
                    .text_size(px(SMALL))
                    .text_color(move || c(if status.get().1 { WARN } else { TEXT_3 })),
            ),
        )
        .child(
            view()
                .flex_none()
                .h(px(28.))
                .px(px(10.))
                .justify_center()
                .rounded(px(R_MD - 4.))
                .bg(c(FILL))
                .hover(|s| s.bg(c(FILL_HOVER)))
                .cursor(Cursor::Pointer)
                .on_press(move || g.now_view())
                .child(text("現在時刻").text_size(px(SMALL)).text_color(c(TEXT_2))),
        )
}

/// Row 2: the presets, the genre bar's toggle, the search field and the reservation count.
pub fn toolbar(g: G) -> impl IntoElement {
    let presets: Vec<View> = Preset::ALL
        .into_iter()
        .map(|preset| chip(preset.label(), move || g.filter.with(|f| f.preset_on(preset)), move || g.toggle_preset(preset)))
        .collect();
    let genre_label = move || {
        let n = g.filter.with(|f| f.genres.len());
        SharedString::from(if n > 0 { format!("ジャンル ({n})") } else { "ジャンル".to_owned() })
    };
    let genres = dynamic(move || {
        chip(genre_label(), move || g.genre_bar.get() || g.filter.with(|f| !f.genres.is_empty()), move || g.genre_bar.update(|o| *o = !*o))
    });
    let search = dynamic(move || {
        if !g.search_open.get() {
            return kit::icon_button(30., || Icon::Search, || false, move || g.open_search()).into_element();
        }
        view()
            .flex_1()
            .min_w(px(0.))
            .max_w(px(380.))
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(
                kit::text_input(g.query, "番組名で検索", move || g.search_next())
                    .flex_1()
                    .min_w(px(80.))
                    .max_w(px(220.))
                    .h(px(28.))
                    .auto_focus(true)
                    .submit_behavior(SubmitBehavior::Submit)
                    .on_key_press(move |k: &str| {
                        if k == "Escape" {
                            g.close_search();
                        }
                    }),
            )
            .child(kit::icon_button(28., || Icon::ChevronsRight, || false, move || g.search_next()))
            .child(kit::icon_button(26., || Icon::Close, || false, move || g.close_search()))
            .child(when(move || g.missed.get(), || text("見つかりません").min_w_0().truncate().text_size(px(SMALL)).text_color(c(WARN))))
            .into_element()
    });
    view()
        .flex_none()
        .flex_row()
        .h(px(FILTER_TOOLBAR_H))
        .px(px(14.))
        .gap(px(6.))
        .items_center()
        .bg(c(SURFACE))
        .border_b_1()
        .border_color(c(BORDER))
        .child(presets)
        .child(genres)
        .child(view().flex_1().min_w(px(0.)).flex_row().items_center().child(search))
        .child(dynamic(move || reserve_pill(g)))
}

/// The reservation count, when a recorder is set up. Pressing it fetches the list again.
fn reserve_pill(g: G) -> AnyElement {
    g.rec.get();
    let (configured, state, count) = g.recorder.with(|r| (r.configured(), r.state.clone(), r.reserves.len()));
    if !configured {
        return view().into_element();
    }
    let (label, warn) = match state {
        ListState::Loaded => (format!("予約 {count}件"), false),
        ListState::Loading => ("予約 取得中".to_owned(), false),
        ListState::Failed(_) => ("予約 取得失敗".to_owned(), true),
    };
    view()
        .flex_none()
        .flex_row()
        .h(px(24.))
        .px(px(10.))
        .gap(px(5.))
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(c(BORDER))
        .bg(c(FILL))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(move || {
            g.recorder.with(|r| r.fetch());
            g.rec.update(|v| *v += 1);
        })
        .child(icon(Icon::Record, 12., if warn { WARN } else { LIVE }))
        .child(text(label).text_size(px(SMALL)).text_color(c(if warn { WARN } else { TEXT_2 })))
        .into_element()
}

/// Row 3, when open: one chip per genre, 一致局のみ and クリア.
pub fn genre_bar(g: G) -> impl IntoElement {
    let chips: Vec<View> = Genre::ALL
        .into_iter()
        .map(|genre| chip(genre.label(), move || g.filter.with(|f| f.genres.contains(genre)), move || g.filter.update(|f| f.genres.toggle(genre))))
        .collect();
    let row = view()
        .flex_row()
        .h_full()
        .px(px(14.))
        .gap(px(6.))
        .items_center()
        .child(chips)
        .child(view().flex_none().w(px(8.)))
        .child(chip("一致局のみ", move || g.filter.with(|f| f.matching_only), move || g.filter.update(|f| f.matching_only = !f.matching_only)))
        .child(when(
            move || g.filter.with(|f| f.narrows()),
            move || {
                chip(
                    "クリア",
                    || false,
                    move || {
                        g.filter.update(|f| f.clear());
                        g.close_search();
                    },
                )
            },
        ));
    view()
        .flex_none()
        .h(px(GENRE_BAR_H))
        .bg(c(GUTTER_BG))
        .border_b_1()
        .border_color(c(BORDER))
        .child(nsh_core::element::scroll().horizontal().size_full().child(row))
}

/// The selected programme: its service, time, title, genre, 視聴する while it airs, the
/// reservation action while it has not ended, its description and extended items.
pub fn details(g: G, p: Program) -> impl IntoElement {
    let now = now_ms();
    let (service, service_id) = g
        .data
        .with_untracked(|d| d.guide.as_deref().and_then(|gd| gd.service(p.service_item_id())).map(|s| (s.name.clone(), s.id)))
        .unzip();
    let when = format!("{} {}–{} ({}分)", jst::date(p.start_at), jst::hhmm(p.start_at), jst::hhmm(p.end_at()), p.duration / MINUTE);
    let muted = |s: String| text(s).text_size(px(SMALL)).text_color(c(TEXT_2));
    let watch = service_id.filter(|_| grid::airing(&p, now)).map(|id| {
        kit::button("視聴する", Some(Icon::Play), true, move || {
            println!("guide: tune {id} from details");
            g.tune(id);
        })
    });
    let reserve = (p.end_at() > now).then(|| reserve_action(g, &p));
    let extended: Vec<View> = p
        .extended
        .iter()
        .flatten()
        .map(|(k, v)| {
            view()
                .gap(px(3.))
                .child(text(k.clone()).text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_3)))
                .child(text(v.clone()).text_size(px(BODY)).text_color(c(TEXT)))
        })
        .collect();
    view()
        .flex_none()
        .w(px(DETAILS_W))
        .h_full()
        .flex_row()
        .bg(c(SURFACE))
        .child(view().flex_none().w(px(4.)).h_full().bg(c(grid::genre_color(&p))))
        .child(
            nsh_core::element::scroll().flex_1().child(
                view()
                    .p(px(16.))
                    .gap(px(10.))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .child(text(service.unwrap_or_default()).flex_1().min_w_0().truncate().text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(c(ACCENT)))
                            .child(kit::icon_button(26., || Icon::Close, || false, move || g.selected.set(None))),
                    )
                    .child(muted(when))
                    .child(text(p.name.clone().unwrap_or_default()).text_size(px(TITLE)).font_weight(FontWeight::BOLD).text_color(c(TEXT)))
                    .child(Genre::of(&p).map(|genre| muted(genre.label().to_owned())))
                    .child(watch)
                    .child(reserve)
                    .child(text(p.description.clone().unwrap_or_default()).text_size(px(BODY)).text_color(c(TEXT)))
                    .child(extended),
            ),
        )
}

/// 録画予約 or 予約を取り消す, with the result of the last request for this programme.
fn reserve_action(g: G, p: &Program) -> AnyElement {
    let p = p.clone();
    dynamic(move || {
        g.rec.get();
        let id = p.id;
        let (configured, reserved, busy, note) = g.recorder.with(|r| {
            (r.configured(), r.reserves.find(&p).map(|x| x.id.clone()), r.busy, r.note.clone().filter(|n| n.program == id))
        });
        if !configured {
            return view().into_element();
        }
        let label = match (&reserved, busy == Some(id)) {
            (_, true) => "送信中...",
            (Some(_), false) => "予約を取り消す",
            (None, false) => "録画予約",
        };
        let primary = reserved.is_none();
        let button = kit::button(label, Some(Icon::Record), primary, move || {
            if busy.is_some() {
                return;
            }
            g.recorder.with(|r| match reserved.clone() {
                Some(reserve) => r.delete(id, reserve),
                None => r.add(id),
            });
            g.rec.update(|v| *v += 1);
        })
        .opacity(if busy.is_some() { 0.5 } else { 1. });
        view()
            .gap(px(6.))
            .child(button)
            .child(note.map(|n| text(n.text).text_size(px(SMALL)).text_color(c(if n.error { WARN } else { TEXT_2 }))))
            .into_element()
    })
    .into_element()
}
