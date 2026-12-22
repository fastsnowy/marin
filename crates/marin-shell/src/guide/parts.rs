//! The guide window's rows above the grid and the details pane.

use marin_guide::{Band, Genre, Preset};
use marin_player_core::guide_grid::{DATE_BAR_H, DETAILS_W, FILTER_TOOLBAR_H, GENRE_BAR_H, TITLE_BAR_H};
use marin_player_core::jst::{self, HOUR, MINUTE, now_ms};
use marin_source::{Program, Reservation};
use nsh_core::prelude::*;

use super::feed::Status;
use super::grid::ReservationMark;
use super::recorder::ListState;
use super::{G, GUTTER_BG, grid};
use crate::icons::{Icon, icon};
use crate::kit;
use crate::theme::{ACCENT, ACCENT_SOFT, BODY, BORDER, CAPTION, FILL, FILL_ACTIVE, FILL_HOVER, LIVE, R_MD, SMALL, SURFACE, TEXT, TEXT_2, TEXT_3, TITLE, WARN, c};

/// Which reservations the reservation list pane shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReserveFilter {
    #[default]
    All,
    Manual,
    Rule,
}

impl ReserveFilter {
    const ALL: [Self; 3] = [Self::All, Self::Manual, Self::Rule];

    fn label(self) -> &'static str {
        match self {
            Self::All => "すべて",
            Self::Manual => "手動",
            Self::Rule => "自動",
        }
    }

    fn matches(self, r: &Reservation) -> bool {
        match self {
            Self::All => true,
            Self::Manual => !r.is_rule,
            Self::Rule => r.is_rule,
        }
    }
}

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

/// Row 1: the title, the band tabs, the guide's state, and 現在時刻.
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
    let status = computed(move || -> Option<(String, bool)> {
        match g.data.with(|d| d.status.clone()) {
            Status::Loading => Some(("番組表を読み込み中".into(), false)),
            Status::Failed(e) => Some((format!("番組表エラー: {e}"), true)),
            _ => None,
        }
    });

    crate::windows::moves_window(view(), super::KIND)
        .flex_none()
        .flex_row()
        .h(px(TITLE_BAR_H))
        .pl(px(LEADING))
        .pr(px(14.))
        .gap(px(10.))
        .items_center()
        .bg(c(SURFACE))
        .border_b_1()
        .border_color(c(BORDER))
        .child(text("番組表").text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
        .child(tabs)
        .child(
            view().flex_1().min_w(px(0.)).flex_row().justify_end().child(dynamic(move || match status.get() {
                Some((msg, warn)) => text(msg).min_w_0().truncate().text_size(px(SMALL)).text_color(c(if warn { WARN } else { TEXT_3 })).into_element(),
                None => view().into_element(),
            })),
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

/// Row 2: the presets, the genre bar's toggle, the search field and the reservation list toggle.
pub fn toolbar(g: G) -> impl IntoElement {
    let base_presets: Vec<View> = [Preset::AiringNow, Preset::Anime, Preset::NewSeries]
        .into_iter()
        .map(|preset| chip(preset.label(), move || g.filter.with(|f| f.preset_on(preset)), move || g.toggle_preset(preset)))
        .collect();
    let reserved_preset = dynamic(move || {
        g.rec.get();
        let show = g.recorder.with(|r| r.configured()) || g.filter.with(|f| f.preset_on(Preset::Reserved));
        if !show {
            return view().into_element();
        }
        chip(
            Preset::Reserved.label(),
            move || g.filter.with(|f| f.preset_on(Preset::Reserved)),
            move || g.toggle_preset(Preset::Reserved),
        )
        .into_element()
    });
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
        .child(base_presets)
        .child(reserved_preset)
        .child(genres)
        .child(view().flex_1().min_w(px(0.)).flex_row().items_center().child(search))
        .child(dynamic(move || reserve_pill(g)))
}

/// The reservation count, when a recorder is set up. Pressing it toggles the reservation list pane.
fn reserve_pill(g: G) -> AnyElement {
    g.rec.get();
    let (configured, state, count) = g.recorder.with(|r| (r.configured(), r.state.clone(), r.reserves.len()));
    if !configured {
        return view().into_element();
    }
    let active = g.reserves_open.get() && g.selected.get().is_none();
    let (label, warn) = match state {
        ListState::Loaded => (format!("予約 {count}件"), false),
        ListState::Loading => ("予約 取得中".to_owned(), false),
        ListState::Failed(_) => ("予約 取得失敗".to_owned(), true),
    };
    view()
        .flex_none()
        .flex_row()
        .h(px(26.))
        .px(px(10.))
        .gap(px(5.))
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(c(if active { ACCENT } else { BORDER }))
        .bg(c(if active { ACCENT_SOFT } else { FILL }))
        .hover(|s| s.bg(c(FILL_HOVER)))
        .cursor(Cursor::Pointer)
        .on_press(move || g.toggle_reservations())
        .child(icon(Icon::Record, 12., if warn { WARN } else if active { ACCENT } else { LIVE }))
        .child(text(label).text_size(px(SMALL)).text_color(c(if warn { WARN } else if active { ACCENT } else { TEXT_2 })))
        .into_element()
}

/// Splits a `jst::date_choices` label (`今日 12/20(日)`, `12/22(火)`) into the main tab text and weekday suffix (`(日)`).
fn date_tab_parts(label: &str) -> (String, String, u32) {
    let head = match label.split_once(' ') {
        Some((rel @ ("昨日" | "今日" | "明日"), rest)) => {
            let suffix = rest.find('(').map(|i| &rest[i..]).unwrap_or_default();
            let color = weekday_color(suffix);
            return (rel.to_owned(), suffix.to_owned(), color);
        }
        _ => label,
    };
    match head.find('(') {
        Some(i) => {
            let suffix = &head[i..];
            (head[..i].to_owned(), suffix.to_owned(), weekday_color(suffix))
        }
        None => (head.to_owned(), String::new(), TEXT_2),
    }
}

fn weekday_color(suffix: &str) -> u32 {
    if suffix.contains('土') {
        0x6CB8FFFF
    } else if suffix.contains('日') {
        0xFF7A70FF
    } else {
        TEXT_2
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DaySlot {
    Morning,
    Noon,
    Night,
    Late,
}

impl DaySlot {
    const ALL: [Self; 4] = [Self::Morning, Self::Noon, Self::Night, Self::Late];

    fn label(self) -> &'static str {
        match self {
            Self::Morning => "朝",
            Self::Noon => "昼",
            Self::Night => "夜",
            Self::Late => "深夜",
        }
    }

    fn of_hour(hour: i64) -> Self {
        match hour {
            0..=4 => Self::Late,
            5..=10 => Self::Morning,
            11..=15 => Self::Noon,
            _ => Self::Night,
        }
    }

    fn target_ms(self, top: i64) -> i64 {
        let day = jst::start_of_day(top);
        match self {
            Self::Morning => day + 7 * HOUR,
            Self::Noon => day + 12 * HOUR,
            Self::Night => day + 21 * HOUR,
            // Treat 深夜 as the upcoming 24:00 when viewing daytime/evening, and 00:00 when already after midnight.
            Self::Late if jst::hour(top) < 5 => day,
            Self::Late => day + 24 * HOUR,
        }
    }
}

/// Row 3: always-visible day tabs with quick time-of-day jumps (朝 / 昼 / 夜 / 深夜).
pub fn date_bar(g: G) -> impl IntoElement {
    let active_day = computed(move || jst::start_of_day(g.view.get().top));
    let active_slot = computed(move || DaySlot::of_hour(jst::hour(g.view.get().top)));
    let today = computed(move || jst::start_of_day(g.now.get()));
    let day_tabs = dynamic(move || {
        let now = today.get();
        let span = g.data.with(|d| d.guide.as_deref().and_then(|gd| gd.span()));
        let active_day = active_day.get();
        let items: Vec<View> = jst::date_choices(span, now)
            .into_iter()
            .map(|(day_start, label)| {
                let on = active_day == day_start;
                let (main, dow, dow_color) = date_tab_parts(&label);
                view()
                    .flex_none()
                    .flex_row()
                    .h(px(25.))
                    .px(px(9.))
                    .items_center()
                    .justify_center()
                    .rounded(px(R_MD - 4.))
                    .border_1()
                    .border_color(c(if on { 0x3DB2FF8C } else { 0x00000000 }))
                    .bg(c(if on { ACCENT_SOFT } else { 0x00000000 }))
                    .hover(|s| s.bg(c(FILL_HOVER)))
                    .cursor(Cursor::Pointer)
                    .on_press(move || {
                        let target = day_start + jst::minute_of_day(g.view.get_untracked().top) * MINUTE;
                        g.jump_to(target, "jump");
                    })
                    .child(
                        text(main)
                            .text_size(px(CAPTION))
                            .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(c(if on { ACCENT } else { TEXT_2 })),
                    )
                    .child(
                        text(dow)
                            .text_size(px(CAPTION))
                            .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(c(if on { ACCENT } else { dow_color })),
                    )
            })
            .collect();
        view().flex_row().h_full().gap(px(3.)).items_center().child(items)
    });

    let slots = view()
        .flex_none()
        .flex_row()
        .pl(px(8.))
        .gap(px(2.))
        .items_center()
        .border_l_1()
        .border_color(c(BORDER))
        .child(
            DaySlot::ALL
                .into_iter()
                .map(|slot| {
                    let on = move || active_slot.get() == slot;
                    view()
                        .flex_none()
                        .h(px(24.))
                        .px(px(8.))
                        .items_center()
                        .justify_center()
                        .rounded(px(R_MD - 5.))
                        .bg(move || c(if on() { FILL_ACTIVE } else { 0x00000000 }))
                        .hover(|s| s.bg(c(FILL_HOVER)))
                        .cursor(Cursor::Pointer)
                        .on_press(move || {
                            let target = slot.target_ms(g.view.get_untracked().top);
                            g.jump_to(target, "jump");
                        })
                        .child(text(slot.label()).text_size(px(CAPTION)).text_color(move || c(if on() { TEXT } else { TEXT_2 })))
                })
                .collect::<Vec<_>>(),
        );

    view()
        .flex_none()
        .flex_row()
        .h(px(DATE_BAR_H))
        .px(px(14.))
        .gap(px(8.))
        .items_center()
        .bg(c(GUTTER_BG))
        .border_b_1()
        .border_color(c(BORDER))
        .child(nsh_core::element::scroll().horizontal().flex_1().min_w(px(0.)).h_full().child(day_tabs))
        .child(slots)
}

/// Row 4, when open: one chip per genre, 一致局のみ and クリア.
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
    let back_to_list = g.reserves_open.get_untracked().then(|| {
        view()
            .flex_row()
            .h(px(26.))
            .px(px(8.))
            .gap(px(4.))
            .items_center()
            .self_start()
            .rounded(px(R_MD - 4.))
            .bg(c(FILL))
            .hover(|s| s.bg(c(FILL_HOVER)))
            .cursor(Cursor::Pointer)
            .on_press(move || g.selected.set(None))
            .child(icon(Icon::ChevronLeft, 13., TEXT_2))
            .child(text("予約一覧に戻る").text_size(px(SMALL)).text_color(c(TEXT_2)))
    });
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
                    .child(back_to_list)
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
        let (configured, reserved, any_busy, this_busy, note) = g.recorder.with(|r| {
            (
                r.configured(),
                r.reserves.find(&p).map(|x| (x.id.clone(), x.is_rule)),
                r.is_busy(),
                r.busy_for_program(id),
                r.note.clone().filter(|n| n.program == Some(id)),
            )
        });
        if !configured {
            return view().into_element();
        }
        let status_badge = reserved.as_ref().map(|(_, is_rule)| {
            let (label, bg) = if *is_rule {
                ("自動予約（ルール）", ReservationMark::Rule.badge_bg())
            } else {
                ("録画予約済み", ReservationMark::Manual.badge_bg())
            };
            view()
                .flex_row()
                .self_start()
                .h(px(20.))
                .px(px(7.))
                .items_center()
                .rounded(px(4.))
                .bg(c(bg))
                .child(text(label).text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(0xFFFFFFFF)))
        });
        let label = match (&reserved, this_busy) {
            (_, true) => "送信中...",
            (Some(_), false) => "予約を取り消す",
            (None, false) => "録画予約",
        };
        let primary = reserved.is_none();
        let reserve_id = reserved.map(|(rid, _)| rid);
        let button = kit::button(label, Some(Icon::Record), primary, move || {
            if any_busy {
                return;
            }
            g.recorder.with(|r| match reserve_id.clone() {
                Some(reserve) => r.delete(Some(id), reserve),
                None => r.add(id),
            });
            g.rec.update(|v| *v += 1);
        })
        .opacity(if any_busy { 0.5 } else { 1. });
        view()
            .gap(px(6.))
            .child(status_badge)
            .child(button)
            .child(note.map(|n| text(n.text).text_size(px(SMALL)).text_color(c(if n.error { WARN } else { TEXT_2 }))))
            .into_element()
    })
    .into_element()
}

/// Compact single-line popover opened by the `d` shortcut / `open-guide-date-jump` command.
pub fn date_jump_popover(g: G) -> View {
    view()
        .absolute()
        .inset_0()
        .on_press(move || g.close_date_jump())
        .child(
            kit::panel()
                .absolute()
                .top(px(TITLE_BAR_H + FILTER_TOOLBAR_H + DATE_BAR_H + 6.))
                .right(px(14.))
                .w(px(290.))
                .p(px(10.))
                .gap(px(6.))
                .on_press(|| {})
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            kit::text_input(g.jump_input, "例: 12/22 21:00 / 25:30", move || g.submit_date_jump())
                                .flex_1()
                                .min_w(px(0.))
                                .h(px(28.))
                                .auto_focus(true)
                                .submit_behavior(SubmitBehavior::Submit)
                                .on_key_press(move |k: &str| {
                                    if k == "Escape" {
                                        g.close_date_jump();
                                    }
                                }),
                        )
                        .child(
                            view()
                                .flex_none()
                                .h(px(28.))
                                .px(px(10.))
                                .items_center()
                                .justify_center()
                                .rounded(px(R_MD - 3.))
                                .bg(c(ACCENT))
                                .hover(|s| s.bg(c(0x62C2FFFF)))
                                .cursor(Cursor::Pointer)
                                .on_press(move || g.submit_date_jump())
                                .child(text("移動").text_size(px(SMALL)).font_weight(FontWeight::MEDIUM).text_color(c(0x04121EFF))),
                        )
                        .child(kit::icon_button(24., || Icon::Close, || false, move || g.close_date_jump())),
                )
                .child(when(
                    move || g.jump_error.get(),
                    || text("日時を確認してください（例: 12/22 21:00）").text_size(px(CAPTION)).text_color(c(WARN)),
                )),
        )
}

/// Right-side pane listing all recording reservations in chronological order.
pub fn reservations_pane(g: G) -> View {
    let header = dynamic(move || {
        g.rec.get();
        let (configured, loading, count) = g.recorder.with(|r| (r.configured(), r.state == ListState::Loading, r.reserves.len()));
        view()
            .flex_none()
            .flex_row()
            .px(px(14.))
            .py(px(10.))
            .items_center()
            .gap(px(6.))
            .border_b_1()
            .border_color(c(BORDER))
            .child(text("録画予約一覧").text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT)))
            .child(configured.then(|| text(format!("{count}件")).text_size(px(SMALL)).text_color(c(TEXT_2))))
            .child(view().flex_1())
            .child(configured.then(|| {
                kit::icon_button(26., || Icon::Forward, move || loading, move || {
                    g.recorder.with(|r| r.fetch());
                    g.rec.update(|v| *v += 1);
                })
            }))
            .child(kit::icon_button(26., || Icon::Close, || false, move || {
                g.confirm_cancel.set(None);
                g.reserves_open.set(false);
                println!("guide: reserves close");
            }))
    });

    let kind_bar = dynamic(move || {
        g.rec.get();
        if !g.recorder.with(|r| r.configured()) {
            return view().into_element();
        }
        let chips: Vec<View> = ReserveFilter::ALL
            .into_iter()
            .map(|kind| {
                chip(
                    kind.label(),
                    move || g.reserve_kind.get() == kind,
                    move || {
                        g.confirm_cancel.set(None);
                        g.reserve_kind.set(kind);
                    },
                )
            })
            .collect();
        view()
            .flex_none()
            .flex_row()
            .px(px(14.))
            .py(px(8.))
            .gap(px(6.))
            .items_center()
            .border_b_1()
            .border_color(c(BORDER))
            .child(chips)
            .into_element()
    });

    let note_bar = dynamic(move || {
        g.rec.get();
        let Some(note) = g.recorder.with(|r| r.note.clone()) else {
            return view().into_element();
        };
        view()
            .flex_none()
            .px(px(14.))
            .py(px(6.))
            .border_b_1()
            .border_color(c(BORDER))
            .child(text(note.text).text_size(px(CAPTION)).text_color(c(if note.error { WARN } else { TEXT_2 })))
            .into_element()
    });

    let body = dynamic(move || {
        g.rec.get();
        let now = g.now.get();
        let kind = g.reserve_kind.get();
        let (configured, state, any_busy, busy_reserve, items) = g.recorder.with(|r| {
            let busy_reserve = r.busy_reserve_id().map(str::to_owned);
            let list: Vec<Reservation> = r.reserves.sorted().into_iter().filter(|x| kind.matches(x)).cloned().collect();
            (r.configured(), r.state.clone(), r.is_busy(), busy_reserve, list)
        });

        if !configured {
            return view()
                .p(px(16.))
                .gap(px(10.))
                .child(text("録画予約サーバー（EPGStation / KonomiTV）が設定されていません").text_size(px(SMALL)).text_color(c(TEXT_2)))
                .child(kit::button("接続設定を開く", Some(Icon::Settings), false, || {
                    crate::settings::open(super::core().clone(), crate::settings::model::Category::Connection);
                }))
                .into_element();
        }

        if let ListState::Failed(err) = &state
            && items.is_empty()
        {
            return view()
                .p(px(16.))
                .gap(px(10.))
                .child(text(format!("予約一覧を取得できませんでした: {err}")).text_size(px(SMALL)).text_color(c(WARN)))
                .child(kit::button("再試行", Some(Icon::Forward), false, move || {
                    g.recorder.with(|r| r.fetch());
                    g.rec.update(|v| *v += 1);
                }))
                .into_element();
        }

        if state == ListState::Loading && items.is_empty() {
            return view()
                .p(px(16.))
                .child(text("録画予約を取得中...").text_size(px(SMALL)).text_color(c(TEXT_2)))
                .into_element();
        }

        if items.is_empty() {
            let msg = if kind == ReserveFilter::All { "録画予約はありません" } else { "該当する予約はありません" };
            return view().p(px(16.)).child(text(msg).text_size(px(SMALL)).text_color(c(TEXT_2))).into_element();
        }

        let confirming = g.confirm_cancel.get();
        let rows: Vec<View> = items
            .into_iter()
            .map(|r| {
                let is_confirming = confirming.as_deref() == Some(r.id.as_str());
                reservation_row(g, r, now, any_busy, busy_reserve.as_deref(), is_confirming)
            })
            .collect();
        view().p(px(10.)).gap(px(8.)).child(rows).into_element()
    });

    view()
        .flex_none()
        .w(px(DETAILS_W))
        .h_full()
        .bg(c(SURFACE))
        .border_l_1()
        .border_color(c(BORDER))
        .child(header)
        .child(kind_bar)
        .child(note_bar)
        .child(nsh_core::element::scroll().flex_1().child(body))
}

fn reservation_row(
    g: G,
    r: Reservation,
    now: i64,
    any_busy: bool,
    busy_reserve: Option<&str>,
    confirming: bool,
) -> View {
    let mark = ReservationMark::of(&r);
    let recording_now = r.start_at > 0 && r.start_at <= now && now < r.end_at;
    let (fallback_channel, fallback_title) = g
        .data
        .with_untracked(|d| {
            let guide = d.guide.as_deref()?;
            let matched = g.recorder.with(|rec| rec.reserves.program_for(guide, &r).cloned());
            let service = matched
                .as_ref()
                .map(Program::service_item_id)
                .or(r.service_id)
                .and_then(|sid| guide.service(sid))
                .map(|s| s.name.clone());
            let title = matched.and_then(|p| p.name);
            Some((service, title))
        })
        .unwrap_or((None, None));
    let channel = if !r.channel_name.is_empty() {
        r.channel_name.clone()
    } else {
        fallback_channel.unwrap_or_default()
    };
    let title = if !r.title.is_empty() {
        r.title.clone()
    } else {
        fallback_title.unwrap_or_else(|| "（番組名なし）".to_owned())
    };
    let when_label = if r.start_at > 0 && r.end_at > r.start_at {
        format!(
            "{} {}–{} ({}分)",
            jst::date(r.start_at),
            jst::hhmm(r.start_at),
            jst::hhmm(r.end_at),
            (r.end_at - r.start_at) / MINUTE
        )
    } else if r.start_at > 0 {
        format!("{} {}", jst::date(r.start_at), jst::hhmm(r.start_at))
    } else {
        "日時不明".to_owned()
    };
    let this_busy = busy_reserve == Some(r.id.as_str());
    let target = r.clone();
    let cancel_id = r.id.clone();
    let cancel_program = r.program_id;

    view()
        .rounded(px(R_MD))
        .border_1()
        .border_color(c(BORDER))
        .bg(c(FILL))
        .overflow_hidden()
        .flex_row()
        .items_stretch()
        .child(view().flex_none().w(px(3.)).bg(c(mark.border_color())))
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .p(px(10.))
                .gap(px(5.))
                .child(
                    // Info block: clicking jumps to and selects the programme in the guide.
                    view()
                        .gap(px(4.))
                        .rounded(px(4.))
                        .hover(|s| s.bg(c(FILL_HOVER)))
                        .cursor(Cursor::Pointer)
                        .on_press(move || g.select_reservation(&target))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(5.))
                                .child(text(when_label).flex_1().min_w_0().truncate().text_size(px(CAPTION)).text_color(c(TEXT_2)))
                                .child(recording_now.then(|| {
                                    view()
                                        .h(px(16.))
                                        .px(px(5.))
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(3.))
                                        .bg(c(LIVE))
                                        .child(text("録画中").text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).text_color(c(0xFFFFFFFF)))
                                }))
                                .child(
                                    view()
                                        .h(px(16.))
                                        .px(px(5.))
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(3.))
                                        .bg(c(mark.badge_bg()))
                                        .child(text(mark.label()).text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).text_color(c(0xFFFFFFFF))),
                                ),
                        )
                        .child((!channel.is_empty()).then(|| {
                            text(channel).min_w_0().truncate().text_size(px(CAPTION)).font_weight(FontWeight::MEDIUM).text_color(c(ACCENT))
                        }))
                        .child(text(title).text_size(px(SMALL)).font_weight(FontWeight::MEDIUM).text_color(c(TEXT))),
                )
                .child(
                    // Sibling action row so pressing 予約取消 never triggers `select_reservation`.
                    // Cancelling requires a second confirmation press (`取り消す`) to avoid misclicks.
                    view().flex_row().justify_end().gap(px(6.)).child(if this_busy {
                        vec![
                            view()
                                .h(px(24.))
                                .px(px(9.))
                                .items_center()
                                .justify_center()
                                .rounded(px(R_MD - 4.))
                                .border_1()
                                .border_color(c(BORDER))
                                .bg(c(SURFACE))
                                .opacity(0.5)
                                .child(text("送信中...").text_size(px(CAPTION)).text_color(c(TEXT_2))),
                        ]
                    } else if confirming {
                        let exec_id = cancel_id.clone();
                        vec![
                            view()
                                .h(px(24.))
                                .px(px(9.))
                                .items_center()
                                .justify_center()
                                .rounded(px(R_MD - 4.))
                                .border_1()
                                .border_color(c(BORDER))
                                .bg(c(SURFACE))
                                .hover(|s| s.bg(c(FILL_HOVER)))
                                .cursor(Cursor::Pointer)
                                .on_press(move || g.confirm_cancel.set(None))
                                .child(text("戻る").text_size(px(CAPTION)).text_color(c(TEXT_2))),
                            view()
                                .h(px(24.))
                                .px(px(9.))
                                .items_center()
                                .justify_center()
                                .rounded(px(R_MD - 4.))
                                .bg(c(LIVE))
                                .hover(|s| s.opacity(0.88))
                                .cursor(Cursor::Pointer)
                                .opacity(if any_busy { 0.5 } else { 1. })
                                .on_press(move || {
                                    if any_busy {
                                        return;
                                    }
                                    g.confirm_cancel.set(None);
                                    g.recorder.with(|rec| rec.delete(cancel_program, exec_id.clone()));
                                    g.rec.update(|v| *v += 1);
                                })
                                .child(text("取り消す").text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(c(0xFFFFFFFF))),
                        ]
                    } else {
                        let ask_id = cancel_id.clone();
                        vec![
                            view()
                                .h(px(24.))
                                .px(px(9.))
                                .items_center()
                                .justify_center()
                                .rounded(px(R_MD - 4.))
                                .border_1()
                                .border_color(c(BORDER))
                                .bg(c(SURFACE))
                                .hover(|s| s.bg(c(FILL_HOVER)))
                                .cursor(Cursor::Pointer)
                                .opacity(if any_busy { 0.5 } else { 1. })
                                .on_press(move || {
                                    if !any_busy {
                                        g.confirm_cancel.set(Some(ask_id.clone()));
                                    }
                                })
                                .child(text("予約取消").text_size(px(CAPTION)).text_color(c(TEXT_2))),
                        ]
                    }),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_tab_parts_shortens_relative_days_and_colors_weekends() {
        assert_eq!(date_tab_parts("今日 12/20(日)"), ("今日".into(), "(日)".into(), 0xFF7A70FF));
        assert_eq!(date_tab_parts("明日 12/21(月)"), ("明日".into(), "(月)".into(), TEXT_2));
        assert_eq!(date_tab_parts("12/26(土)"), ("12/26".into(), "(土)".into(), 0x6CB8FFFF));
        assert_eq!(date_tab_parts("12/22(火)"), ("12/22".into(), "(火)".into(), TEXT_2));
    }

    #[test]
    fn day_slot_maps_hours_and_targets_late_night() {
        assert_eq!(DaySlot::of_hour(0), DaySlot::Late);
        assert_eq!(DaySlot::of_hour(4), DaySlot::Late);
        assert_eq!(DaySlot::of_hour(7), DaySlot::Morning);
        assert_eq!(DaySlot::of_hour(12), DaySlot::Noon);
        assert_eq!(DaySlot::of_hour(18), DaySlot::Night);
        assert_eq!(DaySlot::of_hour(23), DaySlot::Night);

        let day = jst::start_of_day(1_797_768_000_000);
        assert_eq!(DaySlot::Late.target_ms(day + 21 * HOUR), day + 24 * HOUR);
        assert_eq!(DaySlot::Late.target_ms(day + 2 * HOUR), day);
        assert_eq!(DaySlot::Morning.target_ms(day + 21 * HOUR), day + 7 * HOUR);
    }
}
