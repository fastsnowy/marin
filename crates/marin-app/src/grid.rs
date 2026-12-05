//! The guide view (番組表): services as columns, time running down, one band (GR/BS/CS) at a
//! time, with typed filtering (band, presets, genres, free text, matching-only columns).
//! Only the cells inside the viewport are built each frame, from the Guide's window query,
//! so the cost follows the window size, not the 17k programmes behind it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, Context, Entity, FontWeight, Hsla, ScrollEvent, SharedString, Size, Window, canvas, div, prelude::*, px, rgb,
};
use marin_guide::{Band, Filter, Genre, Guide, Millis, Preset};
use marin_source::{Program, ProgramId, Service};

use crate::chrome::logo_box;
use crate::icons::Icon;
use crate::jst::{self, HOUR, MINUTE, now_ms};
use crate::search::SearchField;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, LIVE, R_SM, SMALL, SURFACE, TEXT, TEXT_2, TEXT_3, TITLE, WARN};
use crate::{GuideState, Live, Marin, Mode, Origin};

pub const TOOLBAR_H: f32 = 48.;
pub const FILTER_BAR_H: f32 = 40.;
pub const HEADER_H: f32 = 32.;
pub const GUTTER_W: f32 = 46.;
pub const COL_W: f32 = 154.;
pub const PX_PER_MIN: f32 = 3.;
const DETAILS_W: f32 = 330.;

trait NextBand {
    fn next(self) -> Band;
}

impl NextBand for Band {
    fn next(self) -> Band {
        Band::ALL[(Band::ALL.iter().position(|b| *b == self).unwrap_or(0) + 1) % Band::ALL.len()]
    }
}

pub struct GuideView {
    /// The time at the top edge of the grid.
    top: Millis,
    /// Horizontal scroll of the columns, in pixels.
    left: f32,
    /// The programme whose details are shown.
    selected: Option<ProgramId>,
    /// Whether the secondary genre-chips row is expanded.
    genre_bar_open: bool,
    search: Option<Search>,
    meter: FrameMeter,
}

/// The search field while it is open, and where Enter goes next.
struct Search {
    field: Entity<SearchField>,
    query: String,
    last_hit: Option<ProgramId>,
    missed: bool,
}

/// Main-thread time from the start of `Marin::render` to the end of painting the window, while
/// the guide is up. Logged once a second, as `guide: frames=...`.
pub struct FrameMeter {
    painted: Rc<Cell<(u32, f64, f64)>>,
    cells: usize,
    since: Instant,
}

impl FrameMeter {
    fn new() -> Self {
        Self { painted: Rc::default(), cells: 0, since: Instant::now() }
    }
}

/// ARIB content_nibble_level_1 cell colours.
const GENRE_COLORS: [u32; 16] = [
    0x27405c, // ニュース
    0x265233, // スポーツ
    0x4f4028, // 情報
    0x5e293f, // ドラマ
    0x412e66, // 音楽
    0x5c4d21, // バラエティ
    0x5e2929, // 映画
    0x8f2b5e, // アニメ/特撮
    0x204d4d, // ドキュメンタリー
    0x4f284f, // 劇場/公演
    0x2d5c3b, // 趣味/教育
    0x3d3d4f, // 福祉
    0x30323a, // 予備
    0x30323a, // 予備
    0x30323a, // 拡張
    0x30323a, // その他
];
const NO_GENRE: u32 = 0x262830;

fn genre_color(p: &Program) -> u32 {
    p.genres.first().map_or(NO_GENRE, |g| GENRE_COLORS[usize::from(g.lv1 & 0xF)])
}

fn body_size(viewport: Size<gpui::Pixels>, details: bool, genre_bar: bool) -> (f32, f32) {
    let top_chrome = TOOLBAR_H + if genre_bar { FILTER_BAR_H } else { 0. } + HEADER_H;
    let w = f32::from(viewport.width) - GUTTER_W - if details { DETAILS_W } else { 0. };
    let h = f32::from(viewport.height) - top_chrome;
    (w.max(COL_W), h.max(60.))
}

fn floor_to(t: Millis, step: Millis) -> Millis {
    t.div_euclid(step) * step
}

impl GuideView {
    fn new(live: &Live, filter: &Filter, viewport: Size<gpui::Pixels>) -> Self {
        let now = now_ms();
        let cols = live.guide.columns(filter, now);
        let at = cols.iter().position(|s| s.id == live.service.id).unwrap_or(0);
        let (w, _) = body_size(viewport, false, false);
        let left = (at as f32 * COL_W - (w - COL_W) / 2.).max(0.);
        Self {
            top: floor_to(now - 30 * MINUTE, 30 * MINUTE),
            left,
            selected: None,
            genre_bar_open: false,
            search: None,
            meter: FrameMeter::new(),
        }
    }

    fn clamp(&mut self, guide: &Guide, columns: usize, body: (f32, f32)) {
        let now = now_ms();
        let (start, end) = guide.span().unwrap_or((now, now));
        let visible = (body.1 / PX_PER_MIN) as Millis * MINUTE;
        let min = floor_to(start.min(now), HOUR);
        let max = (end.max(now + HOUR) - visible).max(min);
        self.top = self.top.clamp(min, max);
        self.left = self.left.clamp(0., (columns as f32 * COL_W - body.0).max(0.));
    }

    fn scroll(&mut self, minutes: f32, pixels: f32) {
        self.top += (minutes * MINUTE as f32) as Millis;
        self.left += pixels;
    }

    fn reveal(&mut self, guide: &Guide, filter: &mut Filter, p: &Program, body: (f32, f32)) {
        let Some(service) = guide.service(p.service_item_id()) else { return };
        filter.band = Band::of(service);
        let cols = guide.columns(filter, now_ms());
        let c = cols.iter().position(|s| s.id == service.id).unwrap_or(0) as f32;
        if c * COL_W < self.left || (c + 1.) * COL_W > self.left + body.0 {
            self.left = c * COL_W - (body.0 - COL_W) / 2.;
        }
        self.top = floor_to(p.start_at - 30 * MINUTE, 30 * MINUTE);
        self.clamp(guide, cols.len(), body);
    }

    fn log_scroll(&self) {
        println!("guide: scroll top={} left={:.0}", self.top, self.left);
    }
}

/// How a key moves the guide.
pub enum Scroll {
    Minutes(f32),
    Columns(f32),
    Page(f32),
    Now,
}

impl Marin {
    pub fn live(&self) -> Option<&Live> {
        match &self.origin {
            Origin::Mirakurun(live) => Some(live),
            Origin::File(_) => None,
        }
    }

    fn guide_view(&mut self) -> Option<&mut GuideView> {
        match &mut self.mode {
            Mode::Guide(view) => Some(view),
            _ => None,
        }
    }

    pub fn open_guide(&mut self, window: &mut Window) {
        if !matches!(self.mode, Mode::Watching) {
            return;
        }
        let Origin::Mirakurun(live) = &self.origin else { return };
        self.channels_open = false;
        self.settings_panel = None;
        self.guide_filter.band = Band::of(&live.service);
        let viewport = window.viewport_size();
        let view = GuideView::new(live, &self.guide_filter, viewport);
        let now = now_ms();
        let cols = live.guide.columns(&self.guide_filter, now).len();
        println!(
            "guide: open band={:?} viewport={:.0}x{:.0} top={} now={} left={:.0} body_y={} gutter={GUTTER_W} col_w={COL_W} px_per_min={PX_PER_MIN} columns={cols}",
            self.guide_filter.band,
            f32::from(viewport.width),
            f32::from(viewport.height),
            view.top,
            now,
            view.left,
            TOOLBAR_H + HEADER_H,
        );
        self.mode = Mode::Guide(view);
    }

    pub fn close_guide(&mut self) {
        if matches!(self.mode, Mode::Guide(_)) {
            self.mode = Mode::Watching;
            println!("guide: close");
        }
    }

    pub fn guide_scroll(&mut self, by: Scroll, window: &mut Window) {
        let (Origin::Mirakurun(live), Mode::Guide(view)) = (&self.origin, &mut self.mode) else { return };
        let body = body_size(window.viewport_size(), view.selected.is_some(), view.genre_bar_open);
        let page = body.1 / PX_PER_MIN;
        match by {
            Scroll::Minutes(m) => view.scroll(m, 0.),
            Scroll::Columns(c) => view.scroll(0., c * COL_W),
            Scroll::Page(n) => view.scroll(n * page * 0.8, 0.),
            Scroll::Now => view.top = floor_to(now_ms() - 30 * MINUTE, 30 * MINUTE),
        }
        let cols = live.guide.columns(&self.guide_filter, now_ms()).len();
        view.clamp(&live.guide, cols, body);
        view.log_scroll();
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.guide_view() else { return };
        let field = view.search.get_or_insert_with(|| Search { field: cx.new(SearchField::new), query: String::new(), last_hit: None, missed: false }).field.clone();
        let focus = field.read(cx).focus_handle();
        window.focus(&focus, cx);
        println!("guide: search open");
    }

    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.guide_view()
            && view.search.take().is_some()
        {
            self.guide_filter.set_text("");
            window.focus(&self.focus, cx);
            println!("guide: search close");
        }
    }

    /// Enter in the search field: selects the next matching programme in start order from now.
    pub fn search_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Origin::Mirakurun(live), Mode::Guide(view)) = (&self.origin, &mut self.mode) else { return };
        let Some(search) = &mut view.search else { return };
        let query = search.field.read(cx).query().to_owned();
        if query != search.query {
            search.query = query.clone();
            search.last_hit = None;
        }
        self.guide_filter.set_text(&query);
        let hit = live.guide.search(&self.guide_filter, now_ms(), search.last_hit);
        search.missed = hit.is_none();
        search.last_hit = hit.map(|p| p.id);
        let Some(p) = hit else {
            println!("guide: search {query:?} -> none");
            return;
        };
        println!("guide: search {query:?} -> program {} service {} start {} {}", p.id, p.service_item_id(), p.start_at, p.name.as_deref().unwrap_or(""));
        view.selected = Some(p.id);
        let body = body_size(window.viewport_size(), true, view.genre_bar_open);
        view.reveal(&live.guide, &mut self.guide_filter, p, body);
    }

    pub fn next_band(&mut self) {
        if let Mode::Guide(view) = &mut self.mode {
            self.guide_filter.band = self.guide_filter.band.next();
            view.left = 0.;
            println!("guide: band {:?}", self.guide_filter.band);
        }
    }

    fn set_band(&mut self, band: Band) {
        if let Mode::Guide(view) = &mut self.mode {
            self.guide_filter.band = band;
            view.left = 0.;
            println!("guide: band {band:?}");
        }
    }

    pub fn toggle_preset(&mut self, preset: Preset) {
        if !matches!(self.mode, Mode::Guide(_)) {
            return;
        }
        self.guide_filter.toggle_preset(preset);
        if preset == Preset::Anime {
            let on = self.guide_filter.preset_on(Preset::Anime);
            println!("guide: anime emphasis {}", if on { "on" } else { "off" });
        }
    }

    pub fn toggle_anime(&mut self) {
        self.toggle_preset(Preset::Anime);
    }

    /// A programme airing now tunes its service and returns to the player; any other shows its
    /// details.
    fn guide_click(&mut self, id: ProgramId, window: &mut Window, cx: &App) {
        let Some(live) = self.live() else { return };
        let Some(p) = live.guide.find(id) else { return };
        let now = now_ms();
        if p.start_at <= now && now < p.end_at() {
            let Some(service) = live.guide.service(p.service_item_id()).cloned() else { return };
            println!("guide: tune {} from program {}", service.id, id);
            self.watch(service, window, cx);
        } else {
            println!("guide: select program {} {}", id, p.name.as_deref().unwrap_or(""));
            if let Some(view) = self.guide_view() {
                view.selected = Some(id);
            }
        }
    }

    /// Tunes a service and goes back to the player.
    fn watch(&mut self, service: Service, window: &mut Window, cx: &App) {
        self.mode = Mode::Watching;
        self.select_service(service, window, cx);
    }

    /// The guide view, filling the window.
    pub fn render_guide(&mut self, frame_start: Instant, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (Origin::Mirakurun(live), Mode::Guide(view)) = (&self.origin, &mut self.mode) else { return None };
        // Keep the filter's text live-synced with the search field while typing.
        if let Some(s) = &view.search {
            let q = s.field.read(cx).query();
            if q != self.guide_filter.text() {
                self.guide_filter.set_text(q);
            }
        }
        let filter = self.guide_filter.clone();
        let narrows = filter.narrows();
        let guide = &live.guide;
        let now = now_ms();
        let selected = view.selected.and_then(|id| guide.find(id));
        let viewport = window.viewport_size();
        let body = body_size(viewport, selected.is_some(), view.genre_bar_open);
        let cols = guide.columns(&filter, now);
        view.clamp(guide, cols.len(), body);
        let (top, left) = (view.top, view.left);
        let t1 = top + (body.1 / PX_PER_MIN) as Millis * MINUTE + MINUTE;
        let y_of = |t: Millis| HEADER_H + (t - top) as f32 / MINUTE as f32 * PX_PER_MIN;
        let first_col = (left / COL_W).floor() as usize;
        let last_col = (((left + body.0) / COL_W).ceil() as usize).min(cols.len());

        let mut layer: Vec<AnyElement> = Vec::new();
        let mut cells = 0;
        for (c, service) in cols.iter().enumerate().take(last_col).skip(first_col) {
            let x = GUTTER_W + c as f32 * COL_W - left;
            for p in guide.window(service.id, top, t1) {
                cells += 1;
                let y = y_of(p.start_at);
                let h = p.duration as f32 / MINUTE as f32 * PX_PER_MIN;
                let id = p.id;
                let matched = !narrows || filter.matches(p, now);
                let dim = if !matched {
                    0.22
                } else if p.end_at() <= now {
                    0.50
                } else {
                    1.0
                };
                let text: SharedString = format!("{} {}", jst::hhmm(p.start_at), p.name.as_deref().unwrap_or("")).into();
                let is_selected = view.selected == Some(id);
                layer.push(
                    div()
                        .id(("cell", id.0 as usize))
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(COL_W - 2.))
                        .h(px((h - 2.).max(1.)))
                        .rounded(px(4.))
                        .overflow_hidden()
                        .px(px(6.))
                        .pt(px((HEADER_H - y).max(0.) + 2.))
                        .bg(rgb(genre_color(p)))
                        .opacity(dim)
                        .when(is_selected, |d| d.border_2().border_color(theme::c(ACCENT)))
                        .text_size(px(CAPTION))
                        .text_color(theme::c(TEXT))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(0x465570)))
                        .on_click(cx.listener(move |this, _, window, cx| this.guide_click(id, window, cx)))
                        .child(text)
                        .into_any_element(),
                );
            }
        }
        view.meter.cells = cells;

        // Now line
        let now_y = y_of(now);
        if now_y > HEADER_H {
            layer.push(
                div()
                    .absolute()
                    .left(px(GUTTER_W))
                    .top(px(now_y - 1.))
                    .w(px(body.0.min(cols.len() as f32 * COL_W - left).max(0.)))
                    .h(px(2.))
                    .bg(theme::c(LIVE))
                    .into_any_element(),
            );
        }
        // Service headers
        for (c, service) in cols.iter().enumerate().take(last_col).skip(first_col) {
            let x = GUTTER_W + c as f32 * COL_W - left;
            let current = service.id == live.service.id;
            let logo = self.logos.get(service.id);
            let target = (*service).clone();
            layer.push(
                div()
                    .id(("service", c))
                    .absolute()
                    .left(px(x))
                    .top(px(0.))
                    .w(px(COL_W - 1.))
                    .h(px(HEADER_H))
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .bg(theme::c(if current { 0x1F3D66FF } else { 0x16171CFF }))
                    .border_b_1()
                    .border_color(theme::c(BORDER))
                    .text_size(px(SMALL))
                    .font_weight(if current { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::c(FILL_HOVER)))
                    .on_click(cx.listener(move |this, _, window, cx| this.watch(target.clone(), window, cx)))
                    .children(logo.map(|img| logo_box(img, 24., 15.)))
                    .child(div().flex_1().min_w_0().truncate().child(SharedString::from(service.name.clone())))
                    .into_any_element(),
            );
        }
        // Hour gutter
        layer.push(div().absolute().left(px(0.)).top(px(HEADER_H)).w(px(GUTTER_W)).h(px(body.1)).bg(theme::c(0x121318FF)).into_any_element());
        let mut hour = floor_to(top, HOUR);
        while hour < t1 {
            let y = y_of(hour).max(HEADER_H);
            let label: SharedString = if jst::hour(hour) == 0 { jst::date(hour) } else { jst::hour(hour).to_string() }.into();
            layer.push(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(y))
                    .w(px(GUTTER_W))
                    .border_t_1()
                    .border_color(theme::c(BORDER))
                    .text_size(px(CAPTION))
                    .text_color(theme::c(TEXT_2))
                    .flex()
                    .justify_center()
                    .child(label)
                    .into_any_element(),
            );
            hour += HOUR;
        }
        if now_y > HEADER_H {
            layer.push(div().absolute().left(px(0.)).top(px(now_y - 1.)).w(px(GUTTER_W)).h(px(2.)).bg(theme::c(LIVE)).into_any_element());
        }
        layer.push(
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w(px(GUTTER_W))
                .h(px(HEADER_H))
                .bg(theme::c(0x121318FF))
                .border_b_1()
                .border_color(theme::c(BORDER))
                .into_any_element(),
        );

        let grid = div()
            .id("grid")
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            .bg(theme::c(0x0E0F14FF))
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, _| {
                let d = e.delta.pixel_delta(px(20.));
                let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                let (dx, dy) = if e.modifiers.shift && dx == 0. { (dy, 0.) } else { (dx, dy) };
                if let Some(view) = this.guide_view() {
                    view.scroll(-dy / PX_PER_MIN, -dx);
                }
            }))
            .children(layer);

        let genre_bar_open = view.genre_bar_open;
        let toolbar = self.guide_toolbar(window, cx);
        let genre_bar = genre_bar_open.then(|| self.guide_genre_bar(cx));
        let details = selected.map(|p| self.details(p, cx));
        let painted = match &self.mode {
            Mode::Guide(view) => view.meter.painted.clone(),
            _ => return None,
        };
        let meter = canvas(
            |_, _, _| {},
            move |_, (), _, _| {
                let ms = frame_start.elapsed().as_secs_f64() * 1e3;
                let (n, sum, max) = painted.get();
                painted.set((n + 1, sum + ms, max.max(ms)));
            },
        )
        .absolute()
        .size_0();
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .bg(theme::c(0x0E0F14FF))
                .text_color(theme::c(TEXT))
                .child(toolbar)
                .children(genre_bar)
                .child(div().flex_1().min_h_0().flex().flex_row().child(grid).children(details))
                .child(meter)
                .into_any_element(),
        )
    }

    /// Logs the frame meter once a second while the guide is up.
    pub fn tick_guide_meter(&mut self) {
        let anime = self.guide_filter.preset_on(Preset::Anime);
        let band = self.guide_filter.band;
        let Some(view) = self.guide_view() else { return };
        let m = &mut view.meter;
        if m.since.elapsed().as_secs_f64() < 1. {
            return;
        }
        let (n, sum, max) = m.painted.take();
        println!(
            "guide: frames={n} frame_ms avg={:.2} max={:.2} cells={} top={} left={:.0} band={band:?} anime={}",
            if n == 0 { 0. } else { sum / f64::from(n) },
            max,
            m.cells,
            view.top,
            view.left,
            if anime { "on" } else { "off" }
        );
        m.since = Instant::now();
    }

    fn guide_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let band = self.guide_filter.band;
        let top = match &self.mode {
            Mode::Guide(v) => v.top,
            _ => now_ms(),
        };
        let genre_open = matches!(&self.mode, Mode::Guide(v) if v.genre_bar_open);
        let genre_count = self.guide_filter.genres.len();
        let (field, missed) = match &self.mode {
            Mode::Guide(GuideView { search: Some(s), .. }) => (Some(s.field.clone()), s.missed),
            _ => (None, false),
        };
        let state: Option<SharedString> = match self.live().map(|l| &l.guide_state) {
            Some(GuideState::Loading) => Some("番組表を読み込み中".into()),
            Some(GuideState::Failed(e)) => Some(format!("番組表エラー: {e}").into()),
            _ => None,
        };

        let band_tabs = theme::segmented(Band::ALL.into_iter().map(|b| {
            (
                div()
                    .id(SharedString::from(format!("band-{b:?}")))
                    .on_click(cx.listener(move |this, _, _, _| this.set_band(b)))
                    .child(b.label()),
                b == band,
            )
        }));

        let presets = Preset::ALL.into_iter().map(|preset| {
            let on = self.guide_filter.preset_on(preset);
            theme::chip(SharedString::from(format!("preset-{preset:?}")), preset.label(), on)
                .on_click(cx.listener(move |this, _, _, _| this.toggle_preset(preset)))
        });

        let genre_label: SharedString = if genre_count > 0 { format!("ジャンル ({genre_count})").into() } else { "ジャンル".into() };
        let genre_btn = theme::chip("toggle-genres", genre_label, genre_open || genre_count > 0)
            .on_click(cx.listener(|this, _, _, _| {
                if let Some(v) = this.guide_view() {
                    v.genre_bar_open = !v.genre_bar_open;
                }
            }));

        let leading = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(band_tabs)
            .children(presets)
            .child(genre_btn)
            .when_some(field, |d, f| {
                d.child(f)
                    .child(theme::icon_button("search-next-btn", Icon::ChevronDown, 28.).on_click(cx.listener(|this, _, window, cx| {
                        this.search_next(window, cx);
                    })))
                    .child(theme::icon_button("search-clear-btn", Icon::Close, 26.).on_click(cx.listener(|this, _, window, cx| {
                        this.close_search(window, cx);
                    })))
            })
            .when(matches!(&self.mode, Mode::Guide(GuideView { search: None, .. })), |d| {
                d.child(theme::icon_button("open-search-btn", Icon::Search, 30.).on_click(cx.listener(|this, _, window, cx| {
                    this.open_search(window, cx);
                })))
            })
            .when(missed, |d| d.child(div().text_size(px(SMALL)).text_color(theme::c(WARN)).child("見つかりません")));
        let content = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .justify_end()
            .children(state.map(|s| div().min_w_0().text_size(px(SMALL)).text_color(theme::c(WARN)).truncate().child(s)));
        let trailing = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("guide-now-btn")
                    .px(px(10.))
                    .h(px(28.))
                    .rounded(px(R_SM))
                    .bg(theme::c(FILL))
                    .hover(|d| d.bg(theme::c(FILL_HOVER)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .text_size(px(SMALL))
                    .text_color(theme::c(TEXT_2))
                    .on_click(cx.listener(|this, _, window, _| this.guide_scroll(Scroll::Now, window)))
                    .child(SharedString::from(format!("{} {}", jst::date(top), jst::hhmm(now_ms())))),
            )
            .child(theme::icon_button("guide-close", Icon::Close, 30.).on_click(cx.listener(|this, _, _, _| this.close_guide())));

        theme::title_bar("guide-toolbar", window, Some(leading.into_any_element()), content, Some(trailing.into_any_element()))
            .h(px(TOOLBAR_H))
            .bg(theme::c(SURFACE))
            .border_b_1()
            .border_color(theme::c(BORDER))
    }

    fn guide_genre_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let genres = Genre::ALL.into_iter().map(|g| {
            let on = self.guide_filter.genres.contains(g);
            theme::chip(SharedString::from(format!("genre-{g:?}")), g.label(), on).on_click(cx.listener(move |this, _, _, _| {
                this.guide_filter.genres.toggle(g);
            }))
        });
        let matching_only = self.guide_filter.matching_only;
        let narrows = self.guide_filter.narrows();
        div()
            .id("genre-bar")
            .flex_none()
            .h(px(FILTER_BAR_H))
            .px(px(14.))
            .bg(theme::c(0x121318FF))
            .border_b_1()
            .border_color(theme::c(BORDER))
            .overflow_x_scroll()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .children(genres)
            .child(div().w(px(8.)))
            .child(theme::chip("matching-only", "一致局のみ", matching_only).on_click(cx.listener(|this, _, _, _| {
                this.guide_filter.matching_only = !this.guide_filter.matching_only;
            })))
            .when(narrows, |d| {
                d.child(theme::chip("clear-filter", "クリア", false).on_click(cx.listener(|this, _, window, cx| {
                    this.guide_filter.clear();
                    this.close_search(window, cx);
                })))
            })
    }

    fn details(&self, p: &Program, cx: &mut Context<Self>) -> AnyElement {
        let live = self.live().expect("guide shows only for a Mirakurun");
        let service = live.guide.service(p.service_item_id()).cloned();
        let now = now_ms();
        let airing = p.start_at <= now && now < p.end_at();
        let muted = |s: String| div().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).child(SharedString::from(s));
        let when = format!("{} {}–{} ({}分)", jst::date(p.start_at), jst::hhmm(p.start_at), jst::hhmm(p.end_at()), p.duration / MINUTE);
        let extended = p.extended.iter().flatten().map(|(k, v)| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(div().text_size(px(CAPTION)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT_3)).child(SharedString::from(k.clone())))
                .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(SharedString::from(v.clone())))
        });
        let watch = service.clone().filter(|_| airing).map(|s| {
            theme::button("watch", "視聴する", Some(Icon::Play), true).on_click(cx.listener(move |this, _, window, cx| this.watch(s.clone(), window, cx)))
        });
        let accent: Hsla = rgb(genre_color(p)).into();
        div()
            .id("details")
            .w(px(DETAILS_W))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .bg(theme::c(SURFACE))
            .border_l_4()
            .border_color(accent)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().flex_1().text_size(px(BODY)).font_weight(FontWeight::MEDIUM).text_color(theme::c(ACCENT)).child(SharedString::from(service.map(|s| s.name).unwrap_or_default())))
                    .child(theme::icon_button("close-details", Icon::Close, 26.).on_click(cx.listener(|this, _, _, _| {
                        if let Some(v) = this.guide_view() {
                            v.selected = None;
                        }
                    }))),
            )
            .child(muted(when))
            .child(div().text_size(px(TITLE)).font_weight(FontWeight::BOLD).child(SharedString::from(p.name.clone().unwrap_or_default())))
            .children(Genre::of(p).map(|g| muted(g.label().to_owned())))
            .children(watch)
            .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(SharedString::from(p.description.clone().unwrap_or_default())))
            .children(extended)
            .into_any_element()
    }
}
