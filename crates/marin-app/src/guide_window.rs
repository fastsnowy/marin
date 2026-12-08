//! The programme guide (番組表) in its own window, so the player keeps playing beside it.
//!
//! Services run across as columns and time runs down, one band (GR/BS/CS) at a time, with the
//! same filters as before (presets, genres, free text, matching-only columns). Only the cells
//! inside the viewport are built each frame. The guide data stays in `Marin`; this window polls
//! its feed and logos on a ticker, so the guide stays live even while the player is hidden.
//!
//! The grid pans with the scroll wheel or trackpad, Shift+wheel, the keyboard, and a left-button
//! drag. A drag pans only after the pointer moves `DRAG_THRESHOLD_PX`, and a drag that panned
//! never ends in a cell click.
//!
//! With an external recorder (EPGStation / KonomiTV) configured, reserved programmes carry a
//! badge and the details pane can add or cancel a reservation.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, FocusHandle, FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Render, ScrollEvent, SharedString, Size, Subscription, Task, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle,
    WindowOptions, div, point, prelude::*, px, rgb, size,
};
use marin_guide::{Band, Filter, Genre, Guide, Millis, Preset};
use marin_source::{Program, ProgramId, RecorderClient, Reservation, Service};

use crate::chrome::logo_box;
use crate::icons::Icon;
use crate::jst::{self, HOUR, MINUTE, now_ms};
use crate::logos::Logos;
use crate::prefs::{self, Prefs};
use crate::search::SearchField;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, LIVE, R_SM, SMALL, SURFACE, TEXT, TEXT_2, TEXT_3, TITLE, WARN};
use crate::{
    CloseGuide, CloseSearch, GuideDown, GuideLeft, GuideNow, GuidePageDown, GuidePageUp, GuideRight, GuideState, GuideUp, Live, Marin, NextBand,
    OpenSearch, SearchNext, ToggleAnime,
};

/// Row 1: title, band tabs, a wide drag region, and the "now" button.
pub const TITLE_BAR_H: f32 = 40.;
/// Row 2: presets, genre toggle, search, and the reservation count.
pub const FILTER_TOOLBAR_H: f32 = 40.;
/// Row 3, when open: one chip per genre.
pub const GENRE_BAR_H: f32 = 38.;
const HEADER_H: f32 = 32.;
const GUTTER_W: f32 = 46.;
const COL_W: f32 = 154.;
const PX_PER_MIN: f32 = 3.;
const DETAILS_W: f32 = 330.;
/// How far the pointer moves with the button held before a press becomes a pan.
pub const DRAG_THRESHOLD_PX: f32 = 5.0;
/// How often the window takes in guide events, logos and recorder replies, and moves the now line.
const TICK: Duration = Duration::from_millis(500);
const GRID_BG: u32 = 0x0E0F14FF;
const GUTTER_BG: u32 = 0x121318FF;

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

fn next_band(band: Band) -> Band {
    Band::ALL[(Band::ALL.iter().position(|b| *b == band).unwrap_or(0) + 1) % Band::ALL.len()]
}

fn floor_to(t: Millis, step: Millis) -> Millis {
    t.div_euclid(step) * step
}

/// The grid's body (below the service headers, right of the hour gutter) in pixels.
fn body_size(viewport: Size<Pixels>, details: bool, genre_bar: bool) -> (f32, f32) {
    let top_chrome = TITLE_BAR_H + FILTER_TOOLBAR_H + if genre_bar { GENRE_BAR_H } else { 0. } + HEADER_H;
    let w = f32::from(viewport.width) - GUTTER_W - if details { DETAILS_W } else { 0. };
    let h = f32::from(viewport.height) - top_chrome;
    (w.max(COL_W), h.max(60.))
}

fn airing(p: &Program, now: Millis) -> bool {
    p.start_at <= now && now < p.end_at()
}

/// One left-button press on the grid, from mouse down to mouse up.
#[derive(Clone, Copy, Debug)]
struct DragPan {
    origin: Point<Pixels>,
    last: Point<Pixels>,
    /// The pointer has moved `DRAG_THRESHOLD_PX` from `origin`, so the press pans.
    moved: bool,
}

impl DragPan {
    fn start(at: Point<Pixels>) -> Self {
        DragPan { origin: at, last: at, moved: false }
    }

    /// Follows the pointer to `at`. Returns the movement since the last call in pixels, or
    /// `None` while the pointer is still within the threshold of where it was pressed. The first
    /// movement past the threshold includes the distance travelled below it.
    fn follow(&mut self, at: Point<Pixels>) -> Option<(f32, f32)> {
        if !self.moved {
            let (dx, dy) = (f32::from(at.x - self.origin.x), f32::from(at.y - self.origin.y));
            if dx.hypot(dy) < DRAG_THRESHOLD_PX {
                return None;
            }
            self.moved = true;
        }
        let delta = (f32::from(at.x - self.last.x), f32::from(at.y - self.last.y));
        self.last = at;
        Some(delta)
    }
}

/// Drag panning on the grid, and whether the click that ends a drag must be ignored.
#[derive(Clone, Copy, Debug, Default)]
struct Pan {
    drag: Option<DragPan>,
    /// Set when a press pans; the cell or header click fired by the same mouse up checks and
    /// clears it. A new press clears it too, so an unconsumed flag never eats a later click.
    suppress_click: bool,
}

impl Pan {
    fn press(&mut self, at: Point<Pixels>) {
        self.drag = Some(DragPan::start(at));
        self.suppress_click = false;
    }

    /// A pointer move anywhere in the window. Returns the guide scroll as (minutes, pixels).
    /// A move without the left button held ends the drag: on Windows the button can be
    /// released outside the window, and its mouse up never arrives.
    fn pointer_moved(&mut self, at: Point<Pixels>, pressed: Option<MouseButton>) -> Option<(f32, f32)> {
        let drag = self.drag.as_mut()?;
        if pressed != Some(MouseButton::Left) {
            self.drag = None;
            return None;
        }
        let delta = drag.follow(at)?;
        self.suppress_click = true;
        Some(pan_scroll(delta))
    }

    fn release(&mut self) {
        self.drag = None;
    }

    /// Whether a click fired now should act. Consumes the suppression.
    fn take_click(&mut self) -> bool {
        !std::mem::take(&mut self.suppress_click)
    }

    fn panning(&self) -> bool {
        self.drag.is_some_and(|d| d.moved)
    }
}

/// The guide scroll for a pointer or wheel movement, as (minutes, pixels): the grid follows the
/// hand, so moving down shows earlier programmes and moving right shows the columns to the left.
fn pan_scroll((dx, dy): (f32, f32)) -> (f32, f32) {
    (-dy / PX_PER_MIN, -dx)
}

/// How a key moves the guide.
enum Scroll {
    Minutes(f32),
    Columns(f32),
    Page(f32),
    Now,
}

/// Reservations indexed for the cells: by Mirakurun programme id, else, for a reservation the
/// recorder could not map to a programme id, by start time and title.
#[derive(Debug, Default)]
struct ReserveIndex {
    list: Vec<Reservation>,
    by_program: HashMap<ProgramId, usize>,
    by_start: HashMap<i64, Vec<usize>>,
}

impl ReserveIndex {
    fn new(list: Vec<Reservation>) -> Self {
        let mut by_program = HashMap::new();
        let mut by_start: HashMap<i64, Vec<usize>> = HashMap::new();
        for (i, r) in list.iter().enumerate() {
            match r.program_id {
                Some(id) => {
                    by_program.insert(id, i);
                }
                None => by_start.entry(r.start_at).or_default().push(i),
            }
        }
        ReserveIndex { list, by_program, by_start }
    }

    fn find(&self, p: &Program) -> Option<&Reservation> {
        if let Some(&i) = self.by_program.get(&p.id) {
            return Some(&self.list[i]);
        }
        let name = p.name.as_deref()?;
        self.by_start.get(&p.start_at)?.iter().map(|&i| &self.list[i]).find(|r| r.title == name)
    }

    fn len(&self) -> usize {
        self.list.len()
    }

    fn insert(&mut self, r: Reservation) {
        let mut list = std::mem::take(&mut self.list);
        list.retain(|old| old.id != r.id);
        list.push(r);
        *self = Self::new(list);
    }

    fn remove(&mut self, id: &str) {
        let mut list = std::mem::take(&mut self.list);
        list.retain(|r| r.id != id);
        *self = Self::new(list);
    }
}

/// What a recorder request thread reports back. `generation` ties it to the recorder settings
/// it was sent under, so a reply from a server that is no longer configured is dropped.
enum RecorderMsg {
    Reserves { generation: u64, result: Result<Vec<Reservation>, String> },
    Added { generation: u64, program: ProgramId, result: Result<Reservation, String> },
    Deleted { generation: u64, program: ProgramId, reserve: String, result: Result<(), String> },
}

#[derive(Debug, PartialEq, Eq)]
enum ListState {
    Loading,
    Loaded,
    Failed(String),
}

/// The result of the last add or cancel, shown under the button of that programme.
struct Note {
    program: ProgramId,
    text: String,
    error: bool,
}

struct Recorder {
    /// The EPGStation and KonomiTV URLs `client` was built from, to notice when they change.
    key: Option<(Option<String>, Option<String>)>,
    /// `None` when no recorder is set up, or its URL is not valid.
    client: Option<RecorderClient>,
    reserves: ReserveIndex,
    state: ListState,
    generation: u64,
    /// The programme an add or cancel is in flight for. One request at a time.
    busy: Option<ProgramId>,
    note: Option<Note>,
    tx: mpsc::Sender<RecorderMsg>,
    rx: mpsc::Receiver<RecorderMsg>,
}

impl Recorder {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Recorder { key: None, client: None, reserves: ReserveIndex::default(), state: ListState::Loading, generation: 0, busy: None, note: None, tx, rx }
    }

    /// Runs one request on its own thread, on the shared Tokio runtime, and posts the reply.
    /// Returns false when nothing was sent.
    fn request<F, Fut>(&self, f: F) -> bool
    where
        F: FnOnce(RecorderClient) -> Fut + Send + 'static,
        Fut: Future<Output = RecorderMsg>,
    {
        let Some(client) = self.client.clone() else { return false };
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new().name("marin-recorder".into()).spawn(move || {
            let msg = crate::tokio_runtime().block_on(f(client));
            let _ = tx.send(msg);
        });
        if let Err(e) = &spawned {
            eprintln!("marin: recorder thread: {e}");
        }
        spawned.is_ok()
    }

    fn fetch(&mut self) {
        let generation = self.generation;
        if self.request(move |c| async move { RecorderMsg::Reserves { generation, result: c.reserves().await.map_err(|e| e.to_string()) } }) {
            self.state = ListState::Loading;
        }
    }

    fn add(&mut self, program: ProgramId) {
        self.busy = Some(program);
        self.note = None;
        let generation = self.generation;
        let sent = self.request(move |c| async move {
            RecorderMsg::Added { generation, program, result: c.add_reserve(program).await.map_err(|e| e.to_string()) }
        });
        if !sent {
            self.busy = None;
        }
    }

    fn delete(&mut self, program: ProgramId, reserve: String) {
        self.busy = Some(program);
        self.note = None;
        let generation = self.generation;
        let sent = self.request(move |c| async move {
            let result = c.delete_reserve(&reserve).await.map_err(|e| e.to_string());
            RecorderMsg::Deleted { generation, program, reserve, result }
        });
        if !sent {
            self.busy = None;
        }
    }

    /// Takes in the replies so far. After an add or cancel goes through, fetches the list again
    /// so it shows what the server made of it.
    fn poll(&mut self) {
        let mut refetch = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                RecorderMsg::Reserves { generation, result } if generation == self.generation => match result {
                    Ok(list) => {
                        println!("guide: {} reservations", list.len());
                        self.reserves = ReserveIndex::new(list);
                        self.state = ListState::Loaded;
                    }
                    Err(e) => {
                        eprintln!("marin: reservations: {e}");
                        self.state = ListState::Failed(e);
                    }
                },
                RecorderMsg::Added { generation, program, result } if generation == self.generation => {
                    self.busy = None;
                    let (text, error) = match result {
                        Ok(r) => {
                            println!("guide: reserved program {program} as {}", r.id);
                            self.reserves.insert(r);
                            refetch = true;
                            ("録画予約しました".to_owned(), false)
                        }
                        Err(e) => {
                            eprintln!("marin: reserve {program}: {e}");
                            (format!("予約できませんでした: {e}"), true)
                        }
                    };
                    self.note = Some(Note { program, text, error });
                }
                RecorderMsg::Deleted { generation, program, reserve, result } if generation == self.generation => {
                    self.busy = None;
                    let (text, error) = match result {
                        Ok(()) => {
                            println!("guide: cancelled reservation {reserve}");
                            self.reserves.remove(&reserve);
                            refetch = true;
                            ("予約を取り消しました".to_owned(), false)
                        }
                        Err(e) => {
                            eprintln!("marin: cancel reservation {reserve}: {e}");
                            (format!("取り消せませんでした: {e}"), true)
                        }
                    };
                    self.note = Some(Note { program, text, error });
                }
                _ => {}
            }
        }
        if refetch {
            self.fetch();
        }
    }
}

/// The search field while it is open, and where Enter goes next.
struct Search {
    field: gpui::Entity<SearchField>,
    query: String,
    last_hit: Option<ProgramId>,
    missed: bool,
}

pub struct GuideWindow {
    marin: WeakEntity<Marin>,
    focus: FocusHandle,
    filter: Filter,
    /// The time at the top edge of the grid.
    top: Millis,
    /// Horizontal scroll of the columns, in pixels.
    left: f32,
    /// The programme whose details are shown.
    selected: Option<ProgramId>,
    genre_bar_open: bool,
    search: Option<Search>,
    pan: Pan,
    recorder: Recorder,
    _observers: Vec<Subscription>,
    _ticker: Task<()>,
}

impl GuideWindow {
    /// Opens the programme guide window, or activates the existing one if already open.
    pub fn open(marin: WeakEntity<Marin>, cx: &mut App) -> Option<WindowHandle<Self>> {
        if let Some(open) = cx.windows().into_iter().find_map(|w| w.downcast::<GuideWindow>()) {
            let _ = open.update(cx, |_, window, _| window.activate_window());
            return Some(open);
        }
        let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("番組表".into()), appears_transparent: true, traffic_light_position: Some(point(px(14.), px(14.))) }),
            window_min_size: Some(size(px(720.), px(480.))),
            ..Default::default()
        };
        match cx.open_window(options, |window, cx| cx.new(|cx| GuideWindow::new(marin, window, cx))) {
            Ok(handle) => {
                cx.activate(true);
                println!("guide: window open");
                Some(handle)
            }
            Err(e) => {
                eprintln!("marin: open guide window failed: {e}");
                None
            }
        }
    }

    fn new(marin: WeakEntity<Marin>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let now = now_ms();
        let mut filter = Filter::default();
        let mut left = 0.;
        let mut observers = vec![cx.observe_global::<Prefs>(|this, cx| {
            this.sync_recorder(cx);
            cx.notify();
        })];
        if let Some(entity) = marin.upgrade() {
            if let Some(live) = entity.read(cx).live() {
                filter.band = Band::of(&live.service);
                let cols = live.guide.columns(&filter, now);
                let at = cols.iter().position(|s| s.id == live.service.id).unwrap_or(0);
                let (w, _) = body_size(window.viewport_size(), false, false);
                left = (at as f32 * COL_W - (w - COL_W) / 2.).max(0.);
            }
            observers.push(cx.observe(&entity, |_, _, cx| cx.notify()));
        }
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        });
        let mut this = GuideWindow {
            marin,
            focus,
            filter,
            top: floor_to(now - 30 * MINUTE, 30 * MINUTE),
            left,
            selected: None,
            genre_bar_open: false,
            search: None,
            pan: Pan::default(),
            recorder: Recorder::new(),
            _observers: observers,
            _ticker: ticker,
        };
        this.sync_recorder(cx);
        this
    }

    /// Takes in what arrived since the last tick and redraws, which also moves the now line.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if let Some(marin) = self.marin.upgrade() {
            marin.update(cx, |m, _| {
                m.logos.poll();
                if let Some(live) = m.core.live_mut() {
                    live.poll_feed();
                }
            });
        }
        self.recorder.poll();
        cx.notify();
    }

    /// Follows the recorder settings: a new server clears what the old one reported and fetches
    /// its reservations; no server clears everything. Reservations go to EPGStation when it is
    /// set up, else to KonomiTV.
    fn sync_recorder(&mut self, cx: &App) {
        let s = prefs::get(cx);
        let key = (s.effective_epgstation_url().map(str::to_owned), s.effective_konomitv_url().map(str::to_owned));
        if self.recorder.key.as_ref() == Some(&key) {
            return;
        }
        let r = &mut self.recorder;
        r.key = Some(key);
        r.client = prefs::reservation_client(cx);
        r.generation += 1;
        r.reserves = ReserveIndex::default();
        r.busy = None;
        r.note = None;
        r.fetch();
    }

    fn add_reserve(&mut self, program: ProgramId, cx: &mut Context<Self>) {
        if self.recorder.busy.is_none() {
            self.recorder.add(program);
            cx.notify();
        }
    }

    fn cancel_reserve(&mut self, program: ProgramId, reserve: String, cx: &mut Context<Self>) {
        if self.recorder.busy.is_none() {
            self.recorder.delete(program, reserve);
            cx.notify();
        }
    }

    fn scroll(&mut self, minutes: f32, pixels: f32) {
        self.top += (minutes * MINUTE as f32) as Millis;
        self.left += pixels;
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

    /// Scrolls by a key. The next frame clamps the result to the guide.
    fn key_scroll(&mut self, by: Scroll, window: &Window, cx: &mut Context<Self>) {
        let body = body_size(window.viewport_size(), self.selected.is_some(), self.genre_bar_open);
        match by {
            Scroll::Minutes(m) => self.scroll(m, 0.),
            Scroll::Columns(c) => self.scroll(0., c * COL_W),
            Scroll::Page(n) => self.scroll(n * body.1 / PX_PER_MIN * 0.8, 0.),
            Scroll::Now => self.top = floor_to(now_ms() - 30 * MINUTE, 30 * MINUTE),
        }
        cx.notify();
    }

    fn set_band(&mut self, band: Band, cx: &mut Context<Self>) {
        self.filter.band = band;
        self.left = 0.;
        println!("guide: band {band:?}");
        cx.notify();
    }

    fn toggle_preset(&mut self, preset: Preset, cx: &mut Context<Self>) {
        self.filter.toggle_preset(preset);
        cx.notify();
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self
            .search
            .get_or_insert_with(|| Search { field: cx.new(SearchField::new), query: String::new(), last_hit: None, missed: false })
            .field
            .clone();
        let focus = field.read(cx).focus_handle();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.take().is_some() {
            self.filter.set_text("");
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// Enter in the search field: selects the next matching programme in start order from now.
    fn search_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(marin) = self.marin.upgrade() else { return };
        let Some(live) = marin.read(cx).live() else { return };
        let Some(search) = &mut self.search else { return };
        let query = search.field.read(cx).query().to_owned();
        if query != search.query {
            search.query = query.clone();
            search.last_hit = None;
        }
        self.filter.set_text(&query);
        let hit = live.guide.search(&self.filter, now_ms(), search.last_hit);
        search.missed = hit.is_none();
        search.last_hit = hit.map(|p| p.id);
        if let Some(p) = hit {
            println!("guide: search {query:?} -> program {}", p.id);
            self.selected = Some(p.id);
            let body = body_size(window.viewport_size(), true, self.genre_bar_open);
            self.reveal(&live.guide, p, body);
        }
        cx.notify();
    }

    /// Switches to the programme's band and scrolls it into view.
    fn reveal(&mut self, guide: &Guide, p: &Program, body: (f32, f32)) {
        let Some(service) = guide.service(p.service_item_id()) else { return };
        self.filter.band = Band::of(service);
        let cols = guide.columns(&self.filter, now_ms());
        let c = cols.iter().position(|s| s.id == service.id).unwrap_or(0) as f32;
        if c * COL_W < self.left || (c + 1.) * COL_W > self.left + body.0 {
            self.left = c * COL_W - (body.0 - COL_W) / 2.;
        }
        self.top = floor_to(p.start_at - 30 * MINUTE, 30 * MINUTE);
        self.clamp(guide, cols.len(), body);
    }

    /// Esc: closes the details pane, then the search, then the window.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.take().is_some() {
            cx.notify();
        } else if self.search.is_some() {
            self.close_search(window, cx);
        } else {
            window.remove_window();
        }
    }

    /// A programme airing now tunes the player to its service; any other shows its details.
    /// The guide stays open either way.
    fn cell_click(&mut self, id: ProgramId, cx: &mut Context<Self>) {
        if !self.pan.take_click() {
            return;
        }
        let Some(marin) = self.marin.upgrade() else { return };
        let Some(live) = marin.read(cx).live() else { return };
        let Some(p) = live.guide.find(id) else { return };
        let tune = airing(p, now_ms()).then(|| live.guide.service(p.service_item_id()).cloned()).flatten();
        match tune {
            Some(service) => {
                println!("guide: tune {} from program {id}", service.id);
                if self.selected.is_some() {
                    self.selected = Some(id);
                }
                crate::watch_service_in_player(service, cx);
            }
            None => self.selected = Some(id),
        }
        cx.notify();
    }

    fn header_click(&mut self, service: Service, cx: &mut Context<Self>) {
        if self.pan.take_click() {
            println!("guide: tune {}", service.id);
            crate::watch_service_in_player(service, cx);
            cx.notify();
        }
    }

    fn pointer_moved(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let had_drag = self.pan.drag.is_some();
        if let Some((minutes, pixels)) = self.pan.pointer_moved(ev.position, ev.pressed_button) {
            self.scroll(minutes, pixels);
            cx.notify();
        } else if had_drag && self.pan.drag.is_none() {
            cx.notify();
        }
    }

    fn render_grid(&mut self, live: &Live, logos: &Logos, body: (f32, f32), cx: &Context<Self>) -> AnyElement {
        let filter = &self.filter;
        let narrows = filter.narrows();
        let guide = &live.guide;
        let now = now_ms();
        let cols = guide.columns(filter, now);
        let column_count = cols.len();
        let (top, left) = (self.top, self.left);
        let t1 = top + (body.1 / PX_PER_MIN) as Millis * MINUTE + MINUTE;
        let y_of = |t: Millis| HEADER_H + (t - top) as f32 / MINUTE as f32 * PX_PER_MIN;
        let first_col = (left / COL_W).floor() as usize;
        let last_col = (((left + body.0) / COL_W).ceil() as usize).min(column_count);
        let panning = self.pan.panning();
        let cell_cursor = if panning { CursorStyle::ClosedHand } else { CursorStyle::PointingHand };
        let reserves = self.recorder.client.is_some().then_some(&self.recorder.reserves);

        let mut layer: Vec<AnyElement> = Vec::new();
        for (c, service) in cols.iter().enumerate().take(last_col).skip(first_col) {
            let x = GUTTER_W + c as f32 * COL_W - left;
            for p in guide.window(service.id, top, t1) {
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
                let clip = (HEADER_H - y).max(0.);
                let text: SharedString = format!("{} {}", jst::hhmm(p.start_at), p.name.as_deref().unwrap_or("")).into();
                let reserved = reserves.is_some_and(|r| r.find(p).is_some());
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
                        .pt(px(clip + 2.))
                        .when(reserved, |d| d.pr(px(36.)))
                        .bg(rgb(genre_color(p)))
                        .opacity(dim)
                        .when(self.selected == Some(id), |d| d.border_2().border_color(theme::c(ACCENT)))
                        .text_size(px(CAPTION))
                        .text_color(theme::c(TEXT))
                        .cursor(cell_cursor)
                        .when(!panning, |d| d.hover(|d| d.bg(rgb(0x465570))))
                        .on_click(cx.listener(move |this, _, _, cx| this.cell_click(id, cx)))
                        .child(text)
                        .when(reserved, |d| d.child(reserve_badge(clip)))
                        .into_any_element(),
                );
            }
        }

        let now_y = y_of(now);
        if now_y > HEADER_H {
            layer.push(
                div()
                    .absolute()
                    .left(px(GUTTER_W))
                    .top(px(now_y - 1.))
                    .w(px(body.0.min(column_count as f32 * COL_W - left).max(0.)))
                    .h(px(2.))
                    .bg(theme::c(LIVE))
                    .into_any_element(),
            );
        }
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
                    .cursor(cell_cursor)
                    .when(!panning, |d| d.hover(|d| d.bg(theme::c(FILL_HOVER))))
                    .on_click(cx.listener(move |this, _, _, cx| this.header_click(target.clone(), cx)))
                    .children(logos.get(service.id).map(|img| logo_box(img, 24., 15.)))
                    .child(div().flex_1().min_w_0().truncate().child(SharedString::from(service.name.clone())))
                    .into_any_element(),
            );
        }
        layer.push(div().absolute().left(px(0.)).top(px(HEADER_H)).w(px(GUTTER_W)).h(px(body.1)).bg(theme::c(GUTTER_BG)).into_any_element());
        let mut hour = floor_to(top, HOUR);
        while hour < t1 {
            let label: SharedString = if jst::hour(hour) == 0 { jst::date(hour) } else { jst::hour(hour).to_string() }.into();
            layer.push(
                div()
                    .absolute()
                    .left(px(0.))
                    .top(px(y_of(hour).max(HEADER_H)))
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
                .bg(theme::c(GUTTER_BG))
                .border_b_1()
                .border_color(theme::c(BORDER))
                .into_any_element(),
        );

        div()
            .id("grid")
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            .bg(theme::c(GRID_BG))
            .cursor(if panning { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, window, cx| {
                this.pan.press(e.position);
                if !this.search.as_ref().is_some_and(|s| s.field.read(cx).focus_handle().is_focused(window)) {
                    window.focus(&this.focus, cx);
                }
            }))
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                let d = e.delta.pixel_delta(px(20.));
                let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                let (dx, dy) = if e.modifiers.shift && dx == 0. { (dy, 0.) } else { (dx, dy) };
                let (minutes, pixels) = pan_scroll((dx, dy));
                this.scroll(minutes, pixels);
                cx.notify();
            }))
            .children(layer)
            .into_any_element()
    }

    fn render_title_bar(&self, live: Option<&Live>, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let band = self.filter.band;
        let band_tabs = theme::segmented(Band::ALL.into_iter().map(|b| {
            (div().id(SharedString::from(format!("band-{b:?}"))).on_click(cx.listener(move |this, _, _, cx| this.set_band(b, cx))).child(b.label()), b == band)
        }));
        let leading = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).child("番組表"))
            .child(band_tabs);
        let (status, warn): (SharedString, bool) = match live.map(|l| &l.guide_state) {
            Some(GuideState::Loading) => ("番組表を読み込み中".into(), false),
            Some(GuideState::Failed(e)) => (format!("番組表エラー: {e}").into(), true),
            _ => (jst::date(self.top).into(), false),
        };
        // Nothing clickable here: this is the window's drag handle (see `theme::title_bar`).
        let drag_content = div()
            .flex_1()
            .min_w(px(120.))
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .child(div().min_w_0().truncate().text_size(px(SMALL)).text_color(theme::c(if warn { WARN } else { TEXT_3 })).child(status));
        let trailing = div()
            .id("guide-now-btn")
            .flex_none()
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
            .on_click(cx.listener(|this, _, window, cx| this.key_scroll(Scroll::Now, window, cx)))
            .child("現在時刻");
        theme::title_bar("guide-titlebar", window, Some(leading.into_any_element()), drag_content, Some(trailing.into_any_element()))
            .h(px(TITLE_BAR_H))
            .bg(theme::c(SURFACE))
            .border_b_1()
            .border_color(theme::c(BORDER))
    }

    fn render_filter_toolbar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let presets = Preset::ALL.into_iter().map(|preset| {
            theme::chip(SharedString::from(format!("preset-{preset:?}")), preset.label(), self.filter.preset_on(preset))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_preset(preset, cx)))
        });
        let genre_count = self.filter.genres.len();
        let genre_label: SharedString = if genre_count > 0 { format!("ジャンル ({genre_count})").into() } else { "ジャンル".into() };
        let genre_btn = theme::chip("toggle-genres", genre_label, self.genre_bar_open || genre_count > 0).on_click(cx.listener(|this, _, _, cx| {
            this.genre_bar_open = !this.genre_bar_open;
            cx.notify();
        }));
        let search: AnyElement = match &self.search {
            Some(s) => div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(s.field.clone())
                .child(theme::icon_button("search-next-btn", Icon::ChevronDown, 28.).on_click(cx.listener(|this, _, window, cx| this.search_next(window, cx))))
                .child(theme::icon_button("search-clear-btn", Icon::Close, 26.).on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))))
                .when(s.missed, |d| d.child(div().flex_none().text_size(px(SMALL)).text_color(theme::c(WARN)).child("見つかりません")))
                .into_any_element(),
            None => theme::icon_button("open-search-btn", Icon::Search, 30.).on_click(cx.listener(|this, _, window, cx| this.open_search(window, cx))).into_any_element(),
        };
        let chips = div()
            .id("guide-filter-chips")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .children(presets)
            .child(genre_btn)
            .child(search);
        div()
            .flex_none()
            .h(px(FILTER_TOOLBAR_H))
            .px(px(14.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .bg(theme::c(SURFACE))
            .border_b_1()
            .border_color(theme::c(BORDER))
            .child(chips)
            .children(self.render_reserve_pill(cx))
    }

    /// The reservation count, when a recorder is set up. Clicking it fetches the list again.
    fn render_reserve_pill(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        self.recorder.client.as_ref()?;
        let (label, warn): (SharedString, bool) = match &self.recorder.state {
            ListState::Loaded => (format!("予約 {}件", self.recorder.reserves.len()).into(), false),
            ListState::Loading => ("予約 取得中".into(), false),
            ListState::Failed(_) => ("予約 取得失敗".into(), true),
        };
        Some(
            div()
                .id("reserve-pill")
                .flex_none()
                .h(px(24.))
                .px(px(10.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .rounded_full()
                .border_1()
                .border_color(theme::c(BORDER))
                .bg(theme::c(FILL))
                .text_size(px(SMALL))
                .text_color(theme::c(if warn { WARN } else { TEXT_2 }))
                .cursor_pointer()
                .hover(|d| d.bg(theme::c(FILL_HOVER)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.recorder.fetch();
                    cx.notify();
                }))
                .child(theme::icon(Icon::Record, 12., if warn { WARN } else { LIVE }))
                .child(label),
        )
    }

    fn render_genre_bar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let genres = Genre::ALL.into_iter().map(|g| {
            theme::chip(SharedString::from(format!("genre-{g:?}")), g.label(), self.filter.genres.contains(g)).on_click(cx.listener(move |this, _, _, cx| {
                this.filter.genres.toggle(g);
                cx.notify();
            }))
        });
        div()
            .id("genre-bar")
            .flex_none()
            .h(px(GENRE_BAR_H))
            .px(px(14.))
            .bg(theme::c(GUTTER_BG))
            .border_b_1()
            .border_color(theme::c(BORDER))
            .overflow_x_scroll()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .children(genres)
            .child(div().flex_none().w(px(8.)))
            .child(theme::chip("matching-only", "一致局のみ", self.filter.matching_only).on_click(cx.listener(|this, _, _, cx| {
                this.filter.matching_only = !this.filter.matching_only;
                cx.notify();
            })))
            .when(self.filter.narrows(), |d| {
                d.child(theme::chip("clear-filter", "クリア", false).on_click(cx.listener(|this, _, window, cx| {
                    this.filter.clear();
                    this.close_search(window, cx);
                    cx.notify();
                })))
            })
    }

    fn render_details(&self, p: &Program, live: &Live, cx: &Context<Self>) -> AnyElement {
        let service = live.guide.service(p.service_item_id()).cloned();
        let now = now_ms();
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
        let watch = service.clone().filter(|_| airing(p, now)).map(|s| {
            theme::button("watch", "視聴する", Some(Icon::Play), true).on_click(cx.listener(move |_, _, _, cx| crate::watch_service_in_player(s.clone(), cx)))
        });
        let recorder = (self.recorder.client.is_some() && p.end_at() > now).then(|| self.render_reserve_action(p, cx));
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::c(ACCENT))
                            .child(SharedString::from(service.map(|s| s.name).unwrap_or_default())),
                    )
                    .child(theme::icon_button("close-details", Icon::Close, 26.).on_click(cx.listener(|this, _, _, cx| {
                        this.selected = None;
                        cx.notify();
                    }))),
            )
            .child(muted(when))
            .child(div().text_size(px(TITLE)).font_weight(FontWeight::BOLD).child(SharedString::from(p.name.clone().unwrap_or_default())))
            .children(Genre::of(p).map(|g| muted(g.label().to_owned())))
            .children(watch)
            .children(recorder)
            .child(div().text_size(px(BODY)).text_color(theme::c(TEXT)).child(SharedString::from(p.description.clone().unwrap_or_default())))
            .children(extended)
            .into_any_element()
    }

    /// "録画予約" or "予約を取り消す" for a programme that has not ended, with the result of the
    /// last request for it underneath.
    fn render_reserve_action(&self, p: &Program, cx: &Context<Self>) -> impl IntoElement + use<> {
        let id = p.id;
        let reserved = self.recorder.reserves.find(p).map(|r| r.id.clone());
        let busy = self.recorder.busy.is_some();
        let label = match (&reserved, self.recorder.busy == Some(id)) {
            (_, true) => "送信中...",
            (Some(_), false) => "予約を取り消す",
            (None, false) => "録画予約",
        };
        let button = theme::button("reserve", label, Some(Icon::Record), reserved.is_none())
            .when(busy, |d| d.opacity(0.5).cursor_default())
            .when(!busy, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| match reserved.clone() {
                    Some(reserve) => this.cancel_reserve(id, reserve, cx),
                    None => this.add_reserve(id, cx),
                }))
            });
        let note = self.recorder.note.as_ref().filter(|n| n.program == id).map(|n| {
            div().text_size(px(SMALL)).text_color(theme::c(if n.error { WARN } else { TEXT_2 })).child(SharedString::from(n.text.clone()))
        });
        div().flex().flex_col().gap(px(6.)).child(button).children(note)
    }
}

/// The badge on a reserved cell, kept below the service headers when the cell starts above them.
fn reserve_badge(clip: f32) -> impl IntoElement {
    div()
        .absolute()
        .top(px(clip + 3.))
        .right(px(4.))
        .h(px(15.))
        .px(px(4.))
        .flex()
        .items_center()
        .rounded(px(3.))
        .bg(theme::c(0xFF453AD9))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::c(0xFFFFFFFF))
        .child("予約")
}

impl Render for GuideWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.recorder.poll();
        // A press that left the window before it panned has nothing left to do; one that panned
        // ends on the next move or mouse up, which reports whether the button is still held.
        if self.pan.drag.is_some() && !self.pan.panning() && !window.is_window_hovered() {
            self.pan.release();
        }
        if let Some(s) = &self.search {
            let q = s.field.read(cx).query();
            if q != self.filter.text() {
                self.filter.set_text(q);
            }
        }
        let font = prefs::get(cx).ui_font.clone();
        let marin = self.marin.upgrade();
        let m = marin.as_ref().map(|m| m.read(cx));
        let live = m.and_then(|m| m.live());

        let title_bar = self.render_title_bar(live, window, cx);
        let toolbar = self.render_filter_toolbar(cx);
        let genre_bar = self.genre_bar_open.then(|| self.render_genre_bar(cx));
        let body: AnyElement = match (m, live) {
            (Some(m), Some(live)) => {
                let selected = self.selected.and_then(|id| live.guide.find(id));
                let size = body_size(window.viewport_size(), selected.is_some(), self.genre_bar_open);
                let columns = live.guide.columns(&self.filter, now_ms()).len();
                self.clamp(&live.guide, columns, size);
                let grid = self.render_grid(live, &m.logos, size, cx);
                let details = selected.map(|p| self.render_details(p, live, cx));
                div().flex_1().min_h_0().flex().flex_row().child(grid).children(details).into_any_element()
            }
            _ => div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(BODY))
                .text_color(theme::c(TEXT_2))
                .child("Mirakurun に接続していないため番組表を表示できません")
                .into_any_element(),
        };

        div()
            .id("guide-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::c(GRID_BG))
            .text_color(theme::c(TEXT))
            .when_some(font, |d, f| d.font_family(f))
            .track_focus(&self.focus)
            .key_context("Guide")
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.pointer_moved(ev, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                if this.pan.drag.is_some() {
                    this.pan.release();
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseGuide, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|this, _: &GuideUp, window, cx| this.key_scroll(Scroll::Minutes(-30.), window, cx)))
            .on_action(cx.listener(|this, _: &GuideDown, window, cx| this.key_scroll(Scroll::Minutes(30.), window, cx)))
            .on_action(cx.listener(|this, _: &GuidePageUp, window, cx| this.key_scroll(Scroll::Page(-1.), window, cx)))
            .on_action(cx.listener(|this, _: &GuidePageDown, window, cx| this.key_scroll(Scroll::Page(1.), window, cx)))
            .on_action(cx.listener(|this, _: &GuideLeft, window, cx| this.key_scroll(Scroll::Columns(-1.), window, cx)))
            .on_action(cx.listener(|this, _: &GuideRight, window, cx| this.key_scroll(Scroll::Columns(1.), window, cx)))
            .on_action(cx.listener(|this, _: &GuideNow, window, cx| this.key_scroll(Scroll::Now, window, cx)))
            .on_action(cx.listener(|this, _: &NextBand, _, cx| this.set_band(next_band(this.filter.band), cx)))
            .on_action(cx.listener(|this, _: &ToggleAnime, _, cx| this.toggle_preset(Preset::Anime, cx)))
            .on_action(cx.listener(|this, _: &OpenSearch, window, cx| this.open_search(window, cx)))
            .on_action(cx.listener(|this, _: &SearchNext, window, cx| this.search_next(window, cx)))
            .on_action(cx.listener(|this, _: &CloseSearch, window, cx| this.close_search(window, cx)))
            .child(title_bar)
            .child(toolbar)
            .children(genre_bar)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use marin_source::{EventId, NetworkId, ServiceId};
    use serde_json::json;

    use super::*;

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    fn program(event: u16, start_at: i64, name: &str) -> Program {
        serde_json::from_value(json!({
            "id": ProgramId::new(NetworkId(32736), ServiceId(1024), EventId(event)).0,
            "eventId": event, "serviceId": 1024, "networkId": 32736,
            "startAt": start_at, "duration": 30 * MINUTE, "isFree": true, "name": name,
        }))
        .unwrap()
    }

    fn reservation(id: &str, program_id: Option<ProgramId>, start_at: i64, title: &str) -> Reservation {
        Reservation {
            id: id.into(),
            program_id,
            channel_name: "NHK総合".into(),
            title: title.into(),
            start_at,
            end_at: start_at + 30 * MINUTE,
            is_rule: false,
        }
    }

    #[test]
    fn a_press_that_moves_less_than_the_threshold_still_clicks() {
        let mut pan = Pan::default();
        pan.press(at(100., 100.));
        assert_eq!(pan.pointer_moved(at(103., 103.), Some(MouseButton::Left)), None);
        assert!(!pan.panning());
        pan.release();
        assert!(pan.take_click());
    }

    #[test]
    fn a_press_that_moves_past_the_threshold_pans_and_eats_the_click() {
        let mut pan = Pan::default();
        pan.press(at(100., 100.));
        // Exactly the threshold: the first pan carries the distance moved below it.
        assert_eq!(pan.pointer_moved(at(104., 103.), Some(MouseButton::Left)), Some((-1., -4.)));
        assert!(pan.panning());
        // Down 6 px is 2 minutes earlier; right 9 px shows the columns 9 px to the left.
        assert_eq!(pan.pointer_moved(at(113., 109.), Some(MouseButton::Left)), Some((-2., -9.)));
        pan.release();
        assert!(!pan.take_click());
        // The suppression is consumed once.
        assert!(pan.take_click());
    }

    #[test]
    fn a_new_press_clears_an_unconsumed_suppression() {
        let mut pan = Pan::default();
        pan.press(at(0., 0.));
        pan.pointer_moved(at(0., 30.), Some(MouseButton::Left));
        pan.release();
        pan.press(at(50., 50.));
        pan.release();
        assert!(pan.take_click());
    }

    #[test]
    fn a_move_without_the_button_ends_the_drag() {
        let mut pan = Pan::default();
        pan.press(at(0., 0.));
        pan.pointer_moved(at(20., 0.), Some(MouseButton::Left));
        assert_eq!(pan.pointer_moved(at(40., 0.), None), None);
        assert!(pan.drag.is_none());
        assert_eq!(pan.pointer_moved(at(60., 0.), Some(MouseButton::Left)), None);
    }

    #[test]
    fn moves_without_a_press_do_nothing() {
        let mut pan = Pan::default();
        assert_eq!(pan.pointer_moved(at(10., 10.), Some(MouseButton::Left)), None);
        assert!(pan.take_click());
    }

    #[test]
    fn reservations_match_by_program_id() {
        let p = program(1, 1_000 * MINUTE, "ニュース");
        let other = program(2, 1_030 * MINUTE, "天気");
        let index = ReserveIndex::new(vec![reservation("r1", Some(p.id), 0, "別の名前")]);
        assert_eq!(index.find(&p).map(|r| r.id.as_str()), Some("r1"));
        assert!(index.find(&other).is_none());
    }

    #[test]
    fn reservations_without_a_program_id_match_by_start_and_title() {
        let p = program(1, 1_000 * MINUTE, "ニュース");
        let index = ReserveIndex::new(vec![
            reservation("other-title", None, p.start_at, "天気"),
            reservation("r1", None, p.start_at, "ニュース"),
            reservation("other-start", None, p.start_at + MINUTE, "ニュース"),
        ]);
        assert_eq!(index.find(&p).map(|r| r.id.as_str()), Some("r1"));
        // A reservation mapped to another programme is not matched by its slot.
        let mapped = ReserveIndex::new(vec![reservation("r2", Some(ProgramId(1)), p.start_at, "ニュース")]);
        assert!(mapped.find(&p).is_none());
    }

    #[test]
    fn inserting_and_removing_reservations_reindexes() {
        let p = program(1, 1_000 * MINUTE, "ニュース");
        let mut index = ReserveIndex::default();
        index.insert(reservation("r1", Some(p.id), p.start_at, "ニュース"));
        index.insert(reservation("r1", Some(p.id), p.start_at, "ニュース"));
        assert_eq!(index.len(), 1);
        assert!(index.find(&p).is_some());
        index.remove("r1");
        assert_eq!(index.len(), 0);
        assert!(index.find(&p).is_none());
    }

    #[test]
    fn body_size_leaves_out_the_chrome_details_and_genre_bar() {
        let viewport = size(px(1200.), px(760.));
        let rows = TITLE_BAR_H + FILTER_TOOLBAR_H + HEADER_H;
        assert_eq!(body_size(viewport, false, false), (1200. - GUTTER_W, 760. - rows));
        assert_eq!(body_size(viewport, true, false), (1200. - GUTTER_W - DETAILS_W, 760. - rows));
        assert_eq!(body_size(viewport, false, true), (1200. - GUTTER_W, 760. - rows - GENRE_BAR_H));
        assert_eq!(body_size(viewport, true, true), (1200. - GUTTER_W - DETAILS_W, 760. - rows - GENRE_BAR_H));
        // The minimum window still leaves a column and some time.
        assert_eq!(body_size(size(px(300.), px(100.)), true, true), (COL_W, 60.));
    }
}
