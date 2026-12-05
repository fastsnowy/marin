//! The guide view (番組表): services as columns, time running down, one band (GR/BS/CS) at a
//! time. Only the cells inside the viewport are built each frame, from the Guide's window query,
//! so the cost follows the window size, not the 17k programmes behind it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, Context, Entity, FontWeight, Hsla, ScrollEvent, SharedString, Size, Window, canvas, div, prelude::*, px, rgb,
};
use marin_guide::{Filter, Guide, Millis};
use marin_source::{ChannelType, Program, ProgramId, Service};

use crate::jst::{self, HOUR, MINUTE, now_ms};
use crate::search::SearchField;
use crate::{GuideState, Live, Marin, Mode, Origin};

pub const TOOLBAR_H: f32 = 40.;
pub const HEADER_H: f32 = 28.;
pub const GUTTER_W: f32 = 44.;
pub const COL_W: f32 = 150.;
pub const PX_PER_MIN: f32 = 3.;
const DETAILS_W: f32 = 320.;

/// One tab of the guide.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Band {
    GR,
    BS,
    CS,
}

impl Band {
    const ALL: [Band; 3] = [Band::GR, Band::BS, Band::CS];

    fn of(service: &Service) -> Band {
        match service.channel.as_ref().map(|c| c.kind) {
            Some(ChannelType::BS) => Band::BS,
            Some(ChannelType::CS | ChannelType::SKY) => Band::CS,
            Some(ChannelType::GR) | None => Band::GR,
        }
    }

    fn next(self) -> Band {
        Band::ALL[(Band::ALL.iter().position(|b| *b == self).unwrap_or(0) + 1) % Band::ALL.len()]
    }
}

pub struct GuideView {
    band: Band,
    /// The time at the top edge of the grid.
    top: Millis,
    /// Horizontal scroll of the columns, in pixels.
    left: f32,
    /// The programme whose details are shown.
    selected: Option<ProgramId>,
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

/// ARIB content_nibble_level_1 names and cell colours.
const GENRES: [(&str, u32); 16] = [
    ("ニュース/報道", 0x2f4a6b),
    ("スポーツ", 0x2f5d3a),
    ("情報/ワイドショー", 0x5b4a2f),
    ("ドラマ", 0x6b3048),
    ("音楽", 0x4a3570),
    ("バラエティ", 0x6b5a26),
    ("映画", 0x6b3030),
    ("アニメ/特撮", 0xa8326e),
    ("ドキュメンタリー/教養", 0x255a5a),
    ("劇場/公演", 0x5b2f5b),
    ("趣味/教育", 0x356b45),
    ("福祉", 0x48485b),
    ("予備", 0x3a3a3a),
    ("予備", 0x3a3a3a),
    ("拡張", 0x3a3a3a),
    ("その他", 0x3a3a3a),
];
const NO_GENRE: u32 = 0x333333;

fn genre(p: &Program) -> Option<(&'static str, u32)> {
    p.genres.first().map(|g| GENRES[usize::from(g.lv1 & 0xF)])
}

fn columns(guide: &Guide, band: Band) -> Vec<&Service> {
    guide.services().iter().filter(|s| Band::of(s) == band).collect()
}

/// The grid body's size in pixels: the window minus toolbar, header, gutter and details panel.
fn body_size(viewport: Size<gpui::Pixels>, details: bool) -> (f32, f32) {
    let w = f32::from(viewport.width) - GUTTER_W - if details { DETAILS_W } else { 0. };
    let h = f32::from(viewport.height) - TOOLBAR_H - HEADER_H;
    (w.max(COL_W), h.max(60.))
}

fn floor_to(t: Millis, step: Millis) -> Millis {
    t.div_euclid(step) * step
}

impl GuideView {
    fn new(live: &Live, viewport: Size<gpui::Pixels>) -> Self {
        let band = Band::of(&live.service);
        let at = columns(&live.guide, band).iter().position(|s| s.id == live.service.id).unwrap_or(0);
        let (w, _) = body_size(viewport, false);
        let left = (at as f32 * COL_W - (w - COL_W) / 2.).max(0.);
        Self { band, top: floor_to(now_ms() - 30 * MINUTE, 30 * MINUTE), left, selected: None, search: None, meter: FrameMeter::new() }
    }

    /// Keeps the view inside the guide: from the first programme (or now) to the last.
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

    /// Scrolls so the programme sits half an hour below the top edge and its column is in view.
    fn reveal(&mut self, guide: &Guide, p: &Program, body: (f32, f32)) {
        let Some(service) = guide.service(p.service_item_id()) else { return };
        self.band = Band::of(service);
        let cols = columns(guide, self.band);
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
    fn live(&self) -> Option<&Live> {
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
        let (Mode::Watching, Some(live)) = (&self.mode, self.live()) else { return };
        let viewport = window.viewport_size();
        let view = GuideView::new(live, viewport);
        println!(
            "guide: open band={:?} viewport={:.0}x{:.0} top={} now={} left={:.0} body_y={} gutter={GUTTER_W} col_w={COL_W} px_per_min={PX_PER_MIN} columns={}",
            view.band,
            f32::from(viewport.width),
            f32::from(viewport.height),
            view.top,
            now_ms(),
            view.left,
            TOOLBAR_H + HEADER_H,
            columns(&live.guide, view.band).len()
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
        let body = body_size(window.viewport_size(), view.selected.is_some());
        let page = body.1 / PX_PER_MIN;
        match by {
            Scroll::Minutes(m) => view.scroll(m, 0.),
            Scroll::Columns(c) => view.scroll(0., c * COL_W),
            Scroll::Page(n) => view.scroll(n * page * 0.8, 0.),
            Scroll::Now => view.top = floor_to(now_ms() - 30 * MINUTE, 30 * MINUTE),
        }
        view.clamp(&live.guide, columns(&live.guide, view.band).len(), body);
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
            window.focus(&self.focus, cx);
            println!("guide: search close");
        }
    }

    /// Enter in the search field: selects the next programme whose name holds the text, in start
    /// order from now, and scrolls to it. With アニメのみ強調 on, only anime match, so an empty
    /// field steps through the anime still to come.
    pub fn search_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let anime_only = self.anime_emphasis;
        let (Origin::Mirakurun(live), Mode::Guide(view)) = (&self.origin, &mut self.mode) else { return };
        let Some(search) = &mut view.search else { return };
        let query = search.field.read(cx).query().to_owned();
        if query != search.query {
            search.query = query.clone();
            search.last_hit = None;
        }
        let hit = live.guide.search(Filter { text: &query, anime_only }, now_ms(), search.last_hit);
        search.missed = hit.is_none();
        search.last_hit = hit.map(|p| p.id);
        let Some(p) = hit else {
            println!("guide: search {query:?} -> none");
            return;
        };
        println!("guide: search {query:?} -> program {} service {} start {} {}", p.id, p.service_item_id(), p.start_at, p.name.as_deref().unwrap_or(""));
        view.selected = Some(p.id);
        view.reveal(&live.guide, p, body_size(window.viewport_size(), true));
    }

    pub fn next_band(&mut self) {
        if let Some(view) = self.guide_view() {
            view.band = view.band.next();
            view.left = 0.;
            println!("guide: band {:?}", view.band);
        }
    }

    fn set_band(&mut self, band: Band) {
        if let Some(view) = self.guide_view() {
            view.band = band;
            view.left = 0.;
            println!("guide: band {band:?}");
        }
    }

    pub fn toggle_anime(&mut self) {
        if matches!(self.mode, Mode::Guide(_)) {
            self.anime_emphasis = !self.anime_emphasis;
            println!("guide: anime emphasis {}", if self.anime_emphasis { "on" } else { "off" });
        }
    }

    /// A programme airing now tunes its service and returns to the player; any other shows its
    /// details.
    fn guide_click(&mut self, id: ProgramId, window: &mut Window) {
        let Some(live) = self.live() else { return };
        let Some(p) = live.guide.find(id) else { return };
        let now = now_ms();
        if p.start_at <= now && now < p.end_at() {
            let Some(service) = live.guide.service(p.service_item_id()).cloned() else { return };
            println!("guide: tune {} from program {}", service.id, id);
            self.watch(service, window);
        } else {
            println!("guide: select program {} {}", id, p.name.as_deref().unwrap_or(""));
            if let Some(view) = self.guide_view() {
                view.selected = Some(id);
            }
        }
    }

    /// Tunes a service and goes back to the player.
    fn watch(&mut self, service: Service, window: &mut Window) {
        self.mode = Mode::Watching;
        self.select_service(service, window);
    }

    /// The guide view, filling the window.
    pub fn render_guide(&mut self, frame_start: Instant, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (Origin::Mirakurun(live), Mode::Guide(view)) = (&self.origin, &mut self.mode) else { return None };
        let anime = self.anime_emphasis;
        let guide = &live.guide;
        let now = now_ms();
        let selected = view.selected.and_then(|id| guide.find(id));
        let viewport = window.viewport_size();
        let body = body_size(viewport, selected.is_some());
        let cols = columns(guide, view.band);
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
                let dim = if anime && !p.is_anime() {
                    0.25
                } else if p.end_at() <= now {
                    0.55
                } else {
                    1.
                };
                let text: SharedString = format!("{} {}", jst::hhmm(p.start_at), p.name.as_deref().unwrap_or("")).into();
                let is_selected = view.selected == Some(id);
                layer.push(
                    div()
                        .id(("cell", id.0 as usize))
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(COL_W - 1.))
                        .h(px((h - 1.).max(1.)))
                        .overflow_hidden()
                        .px_1()
                        // Keep the title in view when the programme started above the top edge.
                        .pt(px((HEADER_H - y).max(0.) + 1.))
                        .bg(rgb(genre(p).map_or(NO_GENRE, |g| g.1)))
                        .opacity(dim)
                        .when(is_selected, |d| d.border_2().border_color(rgb(0xffffff)))
                        .text_xs()
                        .text_color(rgb(0xf0f0f0))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(0x50607a)))
                        .on_click(cx.listener(move |this, _, window, _| this.guide_click(id, window)))
                        .child(text)
                        .into_any_element(),
                );
            }
        }
        view.meter.cells = cells;

        // The now line, under the header and gutter.
        let now_y = y_of(now);
        if now_y > HEADER_H {
            layer.push(div().absolute().left(px(GUTTER_W)).top(px(now_y - 1.)).w(px(body.0.min(cols.len() as f32 * COL_W - left))).h(px(2.)).bg(rgb(0xff4040)).into_any_element());
        }
        // Service names across the top.
        for (c, service) in cols.iter().enumerate().take(last_col).skip(first_col) {
            let x = GUTTER_W + c as f32 * COL_W - left;
            let current = service.id == live.service.id;
            let target = (*service).clone();
            layer.push(
                div()
                    .id(("service", c))
                    .absolute()
                    .left(px(x))
                    .top(px(0.))
                    .w(px(COL_W - 1.))
                    .h(px(HEADER_H))
                    .px_1()
                    .flex()
                    .items_center()
                    .bg(rgb(if current { 0x1f3d66 } else { 0x202020 }))
                    .text_xs()
                    .truncate()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, _| this.watch(target.clone(), window)))
                    .child(SharedString::from(service.name.clone()))
                    .into_any_element(),
            );
        }
        // Hours down the left.
        layer.push(div().absolute().left(px(0.)).top(px(HEADER_H)).w(px(GUTTER_W)).h(px(body.1)).bg(rgb(0x181818)).into_any_element());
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
                    .border_color(rgb(0x3a3a3a))
                    .text_xs()
                    .text_color(rgb(0xc0c0c0))
                    .flex()
                    .justify_center()
                    .child(label)
                    .into_any_element(),
            );
            hour += HOUR;
        }
        if now_y > HEADER_H {
            layer.push(div().absolute().left(px(0.)).top(px(now_y - 1.)).w(px(GUTTER_W)).h(px(2.)).bg(rgb(0xff4040)).into_any_element());
        }
        layer.push(div().absolute().left(px(0.)).top(px(0.)).w(px(GUTTER_W)).h(px(HEADER_H)).bg(rgb(0x181818)).into_any_element());

        let grid = div()
            .id("grid")
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(0x111111))
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, _| {
                let d = e.delta.pixel_delta(px(20.));
                let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                let (dx, dy) = if e.modifiers.shift && dx == 0. { (dy, 0.) } else { (dx, dy) };
                if let Some(view) = this.guide_view() {
                    view.scroll(-dy / PX_PER_MIN, -dx);
                }
            }))
            .children(layer);

        let toolbar = self.guide_toolbar(cx);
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
                .bg(rgb(0x111111))
                .text_color(rgb(0xf0f0f0))
                .child(toolbar)
                .child(div().flex_1().min_h_0().flex().flex_row().child(grid).children(details))
                .child(meter)
                .into_any_element(),
        )
    }

    /// Logs the frame meter once a second while the guide is up.
    pub fn tick_guide_meter(&mut self) {
        let anime = self.anime_emphasis;
        let Some(view) = self.guide_view() else { return };
        let m = &mut view.meter;
        if m.since.elapsed().as_secs_f64() < 1. {
            return;
        }
        let (n, sum, max) = m.painted.take();
        println!(
            "guide: frames={n} frame_ms avg={:.2} max={:.2} cells={} top={} left={:.0} band={:?} anime={}",
            if n == 0 { 0. } else { sum / f64::from(n) },
            max,
            m.cells,
            view.top,
            view.left,
            view.band,
            if anime { "on" } else { "off" }
        );
        m.since = Instant::now();
    }

    fn guide_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (band, top) = match &self.mode {
            Mode::Guide(v) => (v.band, v.top),
            _ => (Band::GR, now_ms()),
        };
        let live = self.live();
        let tabs = Band::ALL.into_iter().map(|b| {
            let count = live.map_or(0, |l| columns(&l.guide, b).len());
            div()
                .id(SharedString::from(format!("band-{b:?}")))
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .bg(rgb(if b == band { 0x1f3d66 } else { 0x262626 }))
                .text_color(rgb(if count == 0 { 0x707070 } else { 0xf0f0f0 }))
                .on_click(cx.listener(move |this, _, _, _| this.set_band(b)))
                .child(SharedString::from(format!("{b:?}")))
        });
        let anime = self.anime_emphasis;
        let (field, missed) = match &self.mode {
            Mode::Guide(GuideView { search: Some(s), .. }) => (Some(s.field.clone()), s.missed),
            _ => (None, false),
        };
        let state: Option<SharedString> = match live.map(|l| &l.guide_state) {
            Some(GuideState::Loading) => Some("番組表を読み込み中".into()),
            Some(GuideState::Failed(e)) => Some(format!("番組表を更新できません: {e}").into()),
            _ => None,
        };
        div()
            .flex_none()
            .h(px(TOOLBAR_H))
            .px_3()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .bg(rgb(0x1a1a1a))
            .text_sm()
            .children(tabs)
            .child(
                div()
                    .id("anime")
                    .ml_4()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgb(if anime { GENRES[7].1 } else { 0x262626 }))
                    .on_click(cx.listener(|this, _, _, _| this.toggle_anime()))
                    .child(if anime { "✓ アニメのみ強調" } else { "アニメのみ強調" }),
            )
            .children(field)
            .when(missed, |d| d.child(div().text_color(rgb(0xffb060)).child("見つかりません")))
            .child(div().flex_1())
            .children(state.map(|s| div().text_color(rgb(0xffb060)).truncate().child(s)))
            .child(div().text_color(rgb(0xc0c0c0)).child(SharedString::from(format!("{} {}", jst::date(top), jst::hhmm(now_ms())))))
            .child(div().text_xs().text_color(rgb(0x808080)).child("/ 検索  A 強調  Tab 切替  Esc 戻る"))
    }

    fn details(&self, p: &Program, cx: &mut Context<Self>) -> AnyElement {
        let live = self.live().expect("guide shows only for a Mirakurun");
        let service = live.guide.service(p.service_item_id()).cloned();
        let now = now_ms();
        let airing = p.start_at <= now && now < p.end_at();
        let muted = |s: String| div().text_xs().text_color(rgb(0xa0a0a0)).child(SharedString::from(s));
        let when = format!("{} {}–{} ({}分)", jst::date(p.start_at), jst::hhmm(p.start_at), jst::hhmm(p.end_at()), p.duration / MINUTE);
        let extended = p.extended.iter().flatten().map(|(k, v)| {
            div().flex().flex_col().gap_1().child(muted(k.clone())).child(div().text_sm().child(SharedString::from(v.clone())))
        });
        let watch = service.clone().filter(|_| airing).map(|s| {
            div()
                .id("watch")
                .px_3()
                .py_1()
                .rounded_md()
                .bg(rgb(0x1f3d66))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, _| this.watch(s.clone(), window)))
                .child("視聴する")
        });
        let accent: Hsla = rgb(genre(p).map_or(NO_GENRE, |g| g.1)).into();
        div()
            .id("details")
            .w(px(DETAILS_W))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(0x1a1a1a))
            .border_l_4()
            .border_color(accent)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .child(div().flex_1().text_sm().text_color(rgb(0x8ab4f8)).child(SharedString::from(service.map(|s| s.name).unwrap_or_default())))
                    .child(div().id("close-details").cursor_pointer().on_click(cx.listener(|this, _, _, _| {
                        if let Some(v) = this.guide_view() {
                            v.selected = None;
                        }
                    })).child("×")),
            )
            .child(muted(when))
            .child(div().text_lg().font_weight(FontWeight::BOLD).child(SharedString::from(p.name.clone().unwrap_or_default())))
            .children(genre(p).map(|g| muted(g.0.to_owned())))
            .children(watch)
            .child(div().text_sm().child(SharedString::from(p.description.clone().unwrap_or_default())))
            .children(extended)
            .into_any_element()
    }
}
