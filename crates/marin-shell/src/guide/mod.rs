//! The programme guide (番組表) in its own window, beside the player.
//!
//! Services run across as columns and time runs down, one band at a time. The cells of the
//! visible hours and columns (and a margin) sit in a plane that scrolling only moves, so a frame
//! of scrolling rebuilds nothing until the view reaches another hour or column. Clicks and hover
//! are hit-tested against the guide instead of giving every cell its own handlers.

mod feed;
mod grid;
mod parts;
mod perf;
mod recorder;

#[cfg(feature = "js")]
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use marin_guide::{Filter, Preset};
use marin_player_core::guide_grid::{
    self, COL_W, DATE_BAR_H, FILTER_TOOLBAR_H, GUTTER_W, HEADER_H, PX_PER_MIN, Pan, TITLE_BAR_H, floor_to, pan_scroll,
};
use marin_player_core::jst::{self, HOUR, MINUTE, now_ms};
use marin_player_core::keymap::{self, COMMANDS, Command as Key};
use marin_player_core::state::Settings;
use marin_source::{EventId, NetworkId, Program, ProgramId, Reservation, ServiceId, ServiceItemId};
use nsh_core::prelude::*;
use nsh_engine::{HostChannel, Root};

pub use feed::GuideFeed;
use feed::{Published, Status};
use grid::{Cell, GRID_BG, Header, Hour, Look, ReservationMark, Span, Sticky, View};
use parts::ReserveFilter;
use recorder::Recorder;

use crate::core::{CoreHandle, Msg};
use crate::theme::{ACCENT, BORDER, CAPTION, LIVE, SMALL, TEXT, TEXT_2, c};
use crate::windows::{self, AppView, Screen, WindowSpec};

pub const KIND: &str = "guide";
const TICK: Duration = Duration::from_millis(500);
const GUTTER_BG: u32 = 0x121318FF;

static CORE: OnceLock<CoreHandle> = OnceLock::new();
#[cfg(feature = "js")]
static VIEW_STATE: Mutex<Option<marin_plugins::api::GuideView>> = Mutex::new(None);

#[cfg(feature = "js")]
pub(crate) fn view_state() -> Option<marin_plugins::api::GuideView> {
    VIEW_STATE.lock().unwrap().clone()
}

#[cfg(feature = "js")]
fn set_view_state(state: Option<marin_plugins::api::GuideView>) {
    *VIEW_STATE.lock().unwrap() = state;
}

fn core() -> &'static CoreHandle {
    CORE.get().expect("guide::open sets the core")
}

/// Opens the guide window, or brings the open one forward.
pub fn open(core: &CoreHandle) {
    let _ = CORE.set(core.clone());
    windows::on_main(|| {
        if !windows::raise(KIND) {
            windows::open(GuideScreen);
        }
    });
}

struct GuideScreen;

impl Screen for GuideScreen {
    fn spec(&self) -> WindowSpec {
        WindowSpec { kind: KIND, title: "番組表".into(), size: (1200., 760.), min_size: (720., 480.), keeps_app: false, hidden_title: true, standard_title_bar: false, own_caption: false }
    }

    fn load(&self, view: &AppView, _host: &HostChannel) {
        perf::install(view);
        core().guide().watch(true);
        view.load(Root::of::<Guide>().into());
    }

    fn closed(&self) {
        #[cfg(feature = "js")]
        set_view_state(None);
        perf::remove();
        core().guide().watch(false);
        println!("guide: closed");
    }
}

/// The guide window's shortcuts from `settings`: those of marin's `Guide && !Search` context.
fn bindings(settings: &Settings) -> Vec<(String, Key)> {
    COMMANDS
        .iter()
        .filter(|s| s.context.starts_with("Guide"))
        .flat_map(|s| keymap::effective_keys(settings, s.command).into_iter().filter_map(|k| crate::keys::translate(&k)).map(move |k| (k, s.command)))
        .collect()
}

/// Frame timings, logged once a second while the guide changes.
struct Meter {
    since: Instant,
    updates: u32,
    update: (Duration, Duration),
    builds: u32,
    build: (Duration, Duration),
    cells: usize,
    by: &'static str,
}

impl Meter {
    fn new() -> Self {
        Meter { since: Instant::now(), updates: 0, update: Default::default(), builds: 0, build: Default::default(), cells: 0, by: "-" }
    }
}

fn add(acc: &mut (Duration, Duration), d: Duration) {
    acc.0 += d;
    acc.1 = acc.1.max(d);
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// The search field while it is open, and where Enter goes next.
#[derive(Default)]
struct Search {
    query: String,
    last_hit: Option<ProgramId>,
}

/// The guide window's state on its engine thread.
#[derive(Clone, Copy)]
pub(crate) struct G {
    data: Signal<Published>,
    filter: Signal<Filter>,
    view: Signal<View>,
    viewport: Signal<(f32, f32)>,
    selected: Signal<Option<ProgramId>>,
    reserves_open: Signal<bool>,
    reserve_kind: Signal<ReserveFilter>,
    confirm_cancel: Signal<Option<String>>,
    date_jump_open: Signal<bool>,
    jump_input: Signal<String>,
    jump_error: Signal<bool>,
    genre_bar: Signal<bool>,
    search_open: Signal<bool>,
    query: Signal<String>,
    missed: Signal<bool>,
    search: Stored<Search>,
    pan: Stored<Pan>,
    hover: Signal<Option<(f32, f32, f32)>>,
    recorder: Stored<Recorder>,
    /// Changes whenever `recorder` does.
    rec: Signal<u64>,
    now: Signal<i64>,
    /// The time at the plane's top edge.
    origin: i64,
    opened: Stored<bool>,
    meter: Stored<Meter>,
}

impl G {
    fn body(self) -> (f32, f32) {
        guide_grid::body_size(
            self.viewport.get(),
            self.selected.get().is_some() || self.reserves_open.get(),
            self.genre_bar.get(),
        )
    }

    /// Runs `f` with the guide and the filter's columns, when there is a guide.
    fn with_columns<R>(self, f: impl FnOnce(&marin_guide::Guide, &[&marin_source::Service]) -> R) -> Option<R> {
        let now = self.now.get();
        self.data.with(|d| {
            let guide = d.guide.as_deref()?;
            let columns = self.filter.with(|filter| guide.columns(filter, now));
            Some(f(guide, &columns))
        })
    }

    fn with_columns_untracked<R>(self, f: impl FnOnce(&marin_guide::Guide, &[&marin_source::Service]) -> R) -> Option<R> {
        untracked(|| self.with_columns(f))
    }

    /// Moves the view to `to`, kept inside the guide.
    fn go(self, to: View, by: &'static str) {
        let started = Instant::now();
        let body = untracked(|| self.body());
        let now = self.now.get_untracked();
        let to = self.with_columns_untracked(|g, cols| to.clamped(g, cols.len(), body, now)).unwrap_or(to);
        if to == self.view.get_untracked() {
            return;
        }
        self.view.set(to);
        let took = started.elapsed();
        self.meter.with(|m| {
            m.updates += 1;
            add(&mut m.update, took);
            m.by = by;
        });
        if by == "key" {
            println!("guide: scroll by=key top={} left={:.0}", to.top, to.left);
        }
    }

    fn scroll(self, minutes: f32, pixels: f32, by: &'static str) {
        self.go(self.view.get_untracked().by(minutes, pixels), by);
    }

    fn key(self, key: Key) {
        let body = untracked(|| self.body());
        match key {
            Key::CloseGuide => self.close(),
            Key::GuideUp => self.scroll(-30., 0., "key"),
            Key::GuideDown => self.scroll(30., 0., "key"),
            Key::GuidePageUp => self.scroll(-body.1 / PX_PER_MIN * 0.8, 0., "key"),
            Key::GuidePageDown => self.scroll(body.1 / PX_PER_MIN * 0.8, 0., "key"),
            Key::GuideLeft => self.scroll(0., -COL_W, "key"),
            Key::GuideRight => self.scroll(0., COL_W, "key"),
            Key::GuideNow => self.now_view(),
            Key::NextBand => self.set_band(grid::next_band(self.filter.with_untracked(|f| f.band))),
            Key::ToggleAnime => self.toggle_preset(Preset::Anime),
            Key::OpenSearch => self.open_search(),
            Key::GuidePrevDay => self.step_day(-1, "key"),
            Key::GuideNextDay => self.step_day(1, "key"),
            Key::OpenGuideDateJump => self.toggle_date_jump(),
            Key::ToggleGuideReserved => self.toggle_preset(Preset::Reserved),
            Key::ToggleGuideReservations => self.toggle_reservations(),
            _ => {}
        }
    }

    pub(crate) fn jump_to(self, at_ms: i64, by: &'static str) {
        let v = self.view.get_untracked();
        self.go(View { top: floor_to(at_ms, MINUTE), left: v.left }, by);
        if by == "jump" {
            println!("guide: jump top={}", self.view.get_untracked().top);
        }
    }

    pub(crate) fn step_day(self, days: i64, by: &'static str) {
        self.scroll((days * 24 * 60) as f32, 0., by);
    }

    pub(crate) fn open_date_jump(self) {
        let top = self.view.get_untracked().top;
        self.jump_input.set(jst::datetime_input(top));
        self.jump_error.set(false);
        if !self.date_jump_open.get_untracked() {
            self.date_jump_open.set(true);
            println!("guide: date jump open");
        }
    }

    pub(crate) fn close_date_jump(self) {
        if self.date_jump_open.get_untracked() {
            self.date_jump_open.set(false);
            self.jump_error.set(false);
            println!("guide: date jump close");
        }
    }

    pub(crate) fn toggle_date_jump(self) {
        if self.date_jump_open.get_untracked() {
            self.close_date_jump();
        } else {
            self.open_date_jump();
        }
    }

    pub(crate) fn submit_date_jump(self) {
        let raw = self.jump_input.get_untracked();
        let base = self.view.get_untracked().top;
        match jst::parse_jump(&raw, base, now_ms()) {
            Some(target) => {
                self.jump_error.set(false);
                self.jump_to(target, "jump");
                self.close_date_jump();
            }
            None => self.jump_error.set(true),
        }
    }

    pub(crate) fn toggle_reservations(self) {
        self.confirm_cancel.set(None);
        if self.reserves_open.get_untracked() {
            if self.selected.get_untracked().is_some() {
                self.selected.set(None);
            } else {
                self.reserves_open.set(false);
                println!("guide: reserves close");
            }
            return;
        }
        self.selected.set(None);
        self.reserves_open.set(true);
        let should_fetch = self.recorder.with(|r| r.configured() && matches!(r.state, recorder::ListState::Failed(_)));
        if should_fetch {
            self.recorder.with(|r| r.fetch());
            self.rec.update(|v| *v += 1);
        }
        println!("guide: reserves open");
    }

    pub(crate) fn select_reservation(self, r: &Reservation) {
        self.confirm_cancel.set(None);
        let now = now_ms();
        let body = guide_grid::body_size(self.viewport.get_untracked(), true, self.genre_bar.get_untracked());
        let view = self.view.get_untracked();
        let mut filter = self.filter.get_untracked();
        let found = self.data.with_untracked(|d| {
            let guide = d.guide.as_deref()?;
            let matched = self.recorder.with(|rec| rec.reserves.program_for(guide, r).cloned());
            match matched {
                Some(p) => {
                    let to = grid::reveal(guide, &mut filter, view, &p, body, now);
                    Some((Some(p.id), to))
                }
                None if r.start_at > 0 => {
                    let top_at = floor_to(r.start_at - 30 * MINUTE, 30 * MINUTE);
                    let to = grid::reveal_at(guide, &mut filter, view, r.service_id, top_at, body, now);
                    Some((None, to))
                }
                None => None,
            }
        });
        let Some((program_id, to)) = found else { return };
        self.filter.set(filter);
        self.selected.set(program_id);
        self.view.set(to);
        match program_id {
            Some(id) => println!("guide: select program {id} from reservation {}", r.id),
            None => println!("guide: jump to reservation {} start={}", r.id, r.start_at),
        }
    }

    fn seek_from_plugin(self, payload: &serde_json::Value) {
        let now = now_ms();
        let triple = (
            payload.get("networkId").and_then(serde_json::Value::as_u64).and_then(|v| u16::try_from(v).ok()),
            payload.get("serviceId").and_then(serde_json::Value::as_u64).and_then(|v| u16::try_from(v).ok()),
            payload.get("eventId").and_then(serde_json::Value::as_u64).and_then(|v| u16::try_from(v).ok()),
        );
        if let (Some(n), Some(s), Some(e)) = triple {
            let id = ProgramId::new(NetworkId(n), ServiceId(s), EventId(e));
            let body = guide_grid::body_size(self.viewport.get_untracked(), true, self.genre_bar.get_untracked());
            let view = self.view.get_untracked();
            let mut filter = self.filter.get_untracked();
            let hit = self.data.with_untracked(|d| {
                let guide = d.guide.as_deref()?;
                let p = guide.find(id)?.clone();
                let to = grid::reveal(guide, &mut filter, view, &p, body, now);
                Some((p.id, to))
            });
            if let Some((pid, to)) = hit {
                self.filter.set(filter);
                self.selected.set(Some(pid));
                self.view.set(to);
                return;
            }
        }
        if let Some(at_ms) = payload.get("atMs").and_then(serde_json::Value::as_f64).filter(|v| v.is_finite()) {
            let top_at = floor_to(at_ms as i64, MINUTE);
            let sid = match (triple.0, triple.1) {
                (Some(n), Some(s)) => Some(ServiceItemId::new(NetworkId(n), ServiceId(s))),
                _ => None,
            };
            if sid.is_some() {
                let body = untracked(|| self.body());
                let view = self.view.get_untracked();
                let mut filter = self.filter.get_untracked();
                if let Some(to) = self.data.with_untracked(|d| {
                    let guide = d.guide.as_deref()?;
                    Some(grid::reveal_at(guide, &mut filter, view, sid, top_at, body, now))
                }) {
                    self.filter.set(filter);
                    self.view.set(to);
                    println!("guide: jump top={}", to.top);
                    return;
                }
            }
            self.jump_to(top_at, "jump");
        }
    }

    fn now_view(self) {
        let v = self.view.get_untracked();
        self.go(View { top: floor_to(now_ms() - 30 * MINUTE, 30 * MINUTE), left: v.left }, "key");
    }

    fn set_band(self, band: marin_guide::Band) {
        self.filter.update(|f| f.band = band);
        let top = self.view.get_untracked().top;
        self.view.set(View { top, left: 0. });
        println!("guide: band {band:?}");
    }

    fn toggle_preset(self, preset: Preset) {
        self.filter.update(|f| f.toggle_preset(preset));
        match preset {
            Preset::Anime => {
                println!("guide: anime {}", if self.filter.with_untracked(|f| f.preset_on(Preset::Anime)) { "on" } else { "off" });
            }
            Preset::Reserved => {
                println!("guide: reserved {}", if self.filter.with_untracked(|f| f.preset_on(Preset::Reserved)) { "on" } else { "off" });
            }
            _ => {}
        }
    }

    fn open_search(self) {
        if !self.search_open.get_untracked() {
            self.search_open.set(true);
            println!("guide: search open");
        }
    }

    fn close_search(self) {
        if self.search_open.get_untracked() {
            self.search_open.set(false);
            self.query.set(String::new());
            self.missed.set(false);
            self.search.replace(Search::default());
            println!("guide: search close");
        }
    }

    /// Enter in the search field: selects the next matching programme in start order from now.
    fn search_next(self) {
        let query = self.query.get_untracked();
        let last = self.search.with(|s| {
            if s.query != query {
                s.query = query.clone();
                s.last_hit = None;
            }
            s.last_hit
        });
        let now = now_ms();
        let mut filter = self.filter.get_untracked();
        filter.set_text(&query);
        let body = guide_grid::body_size(self.viewport.get_untracked(), true, self.genre_bar.get_untracked());
        let view = self.view.get_untracked();
        let hit = self.data.with_untracked(|d| {
            let guide = d.guide.as_deref()?;
            let p = guide.search(&filter, now, last)?.clone();
            let to = grid::reveal(guide, &mut filter, view, &p, body, now);
            Some((p, to))
        });
        self.missed.set(hit.is_none());
        let Some((p, to)) = hit else {
            println!("guide: search {query:?} -> none");
            return;
        };
        println!("guide: search {query:?} -> program {} service {} start {}", p.id, p.service_item_id(), p.start_at);
        self.search.with(|s| s.last_hit = Some(p.id));
        self.filter.set(filter);
        self.selected.set(Some(p.id));
        self.view.set(to);
    }

    /// Esc: closes the date jump popover, then the details pane, then the reservation list,
    /// then the search, then the window.
    fn close(self) {
        if self.date_jump_open.get_untracked() {
            self.close_date_jump();
        } else if self.selected.get_untracked().is_some() {
            self.selected.set(None);
            println!("guide: details close");
        } else if self.reserves_open.get_untracked() {
            self.confirm_cancel.set(None);
            self.reserves_open.set(false);
            println!("guide: reserves close");
        } else if self.search_open.get_untracked() {
            self.close_search();
        } else {
            windows::close(KIND);
        }
    }

    fn tune(self, service: ServiceItemId) {
        core().send(Msg::SelectService(service));
    }

    /// A press on the grid at `(x, y)` that did not pan: a header tunes its service; a programme
    /// airing now tunes its service, any other shows its details.
    fn click(self, (x, y): (f32, f32)) {
        if x < GUTTER_W {
            return;
        }
        let view = self.view.get_untracked();
        let now = now_ms();
        let hit = self.with_columns_untracked(|guide, cols| {
            if y < HEADER_H {
                let (column, _) = grid::at(view, (x - GUTTER_W, 0.));
                return cols.get(column).map(|s| Err(s.id));
            }
            grid::program_at(guide, cols, view, (x - GUTTER_W, y - HEADER_H)).map(|p| Ok((p.id, grid::airing(p, now).then(|| p.service_item_id()))))
        });
        match hit.flatten() {
            Some(Err(service)) => {
                println!("guide: tune {service}");
                self.tune(service);
            }
            Some(Ok((id, Some(service)))) => {
                println!("guide: tune {service} from program {id}");
                if self.selected.get_untracked().is_some() {
                    self.selected.set(Some(id));
                }
                self.tune(service);
            }
            Some(Ok((id, None))) => {
                println!("guide: select program {id}");
                self.selected.set(Some(id));
            }
            None => {}
        }
    }

    /// Highlights the programme under the pointer at `(x, y)` of the grid.
    fn hover_at(self, (x, y): (f32, f32)) {
        let view = self.view.get_untracked();
        let origin = self.origin;
        let rect = (x >= GUTTER_W && y >= HEADER_H)
            .then(|| {
                self.with_columns_untracked(|guide, cols| {
                    let (column, _) = grid::at(view, (x - GUTTER_W, y - HEADER_H));
                    grid::program_at(guide, cols, view, (x - GUTTER_W, y - HEADER_H))
                        .map(|p| (column as f32 * COL_W, grid::y_of(p.start_at, origin), p.duration as f32 / MINUTE as f32 * PX_PER_MIN))
                })
                .flatten()
            })
            .flatten();
        if rect != self.hover.get_untracked() {
            self.hover.set(rect);
        }
    }

    /// Takes in what the core published and the recorder's replies, and moves the now line.
    fn tick(self) {
        self.now.set(now_ms());
        let feed = core().guide();
        if feed.version() != self.data.with_untracked(|d| d.version) {
            let published = feed.get();
            let settings = published.settings.clone();
            self.data.set(published);
            if self.recorder.with(|r| r.sync(&settings)) {
                self.rec.update(|v| *v += 1);
            }
        }
        if self.recorder.with(|r| r.poll()) {
            self.rec.update(|v| *v += 1);
        }
    }

    fn selected_program(self) -> Option<Program> {
        let id = self.selected.get()?;
        self.data.with(|d| d.guide.as_deref()?.find(id).cloned())
    }

    fn log_frames(self) {
        let line = self.meter.with(|m| {
            if m.updates == 0 && m.builds == 0 {
                m.since = Instant::now();
                return None;
            }
            let per = |acc: (Duration, Duration), n: u32| (if n == 0 { 0. } else { ms(acc.0) / f64::from(n) }, ms(acc.1));
            let (update_avg, update_max) = per(m.update, m.updates);
            let (build_avg, build_max) = per(m.build, m.builds);
            let line = format!(
                "updates={} by={} update_ms avg={update_avg:.3} max={update_max:.3} builds={} build_ms avg={build_avg:.3} max={build_max:.3} cells={}",
                m.updates, m.by, m.builds, m.cells
            );
            *m = Meter { cells: m.cells, ..Meter::new() };
            Some((line, update_avg))
        });
        let Some((line, update_avg)) = line else { return };
        let v = self.view.get_untracked();
        let band = self.filter.with_untracked(|f| f.band);
        println!("guide: frames {line} {} top={} left={:.0} band={band:?}", perf::line(update_avg), v.top, v.left);
    }
}

#[component]
pub fn Guide() -> impl IntoElement {
    let feed = core().guide().get();
    let now = now_ms();
    let g = G {
        data: signal(feed),
        filter: signal(Filter::default()),
        view: signal(View { top: floor_to(now - 30 * MINUTE, 30 * MINUTE), left: 0. }),
        viewport: signal((0., 0.)),
        selected: signal(None),
        reserves_open: signal(false),
        reserve_kind: signal(ReserveFilter::All),
        confirm_cancel: signal(None),
        date_jump_open: signal(false),
        jump_input: signal(String::new()),
        jump_error: signal(false),
        genre_bar: signal(false),
        search_open: signal(false),
        query: signal(String::new()),
        missed: signal(false),
        search: stored(Search::default()),
        pan: stored(Pan::default()),
        hover: signal(None),
        recorder: stored(Recorder::default()),
        rec: signal(0),
        now: signal(now),
        origin: floor_to(now, HOUR) - 24 * HOUR,
        opened: stored(false),
        meter: stored(Meter::new()),
    };
    let settings = g.data.with_untracked(|d| d.settings.clone());
    g.recorder.with(|r| r.sync(&settings));
    set_interval(TICK, move || g.tick());
    set_interval(Duration::from_secs(1), move || g.log_frames());

    // The search text narrows the guide as it is typed.
    effect(move || {
        let q = g.query.get();
        g.filter.update(|f| {
            if f.text() != q {
                f.set_text(&q);
            }
        });
    });

    // Keeps the filter's known reservation ids aligned with the recorder and the guide.
    effect(move || {
        g.rec.get();
        let (configured, ids) = g.data.with(|d| {
            g.recorder.with(|r| {
                let configured = r.configured();
                let ids = if configured {
                    r.reserves.matched_program_ids(d.guide.as_deref())
                } else {
                    Default::default()
                };
                (configured, ids)
            })
        });
        let needs_update = g.filter.with_untracked(|f| {
            *f.reserved() != ids || (!configured && f.reserved_only)
        });
        if needs_update {
            g.filter.update(|f| {
                f.set_reserved(ids);
                if !configured {
                    f.reserved_only = false;
                }
            });
        }
    });

    // Publishes the open guide window's current state to plugins (`State.guide`).
    #[cfg(feature = "js")]
    effect(move || {
        let (band, reserved_only) = g.filter.with(|f| {
            let band = match f.band {
                marin_guide::Band::GR => "GR",
                marin_guide::Band::BS => "BS",
                marin_guide::Band::CS => "CS",
            };
            (band.to_owned(), f.reserved_only)
        });
        let top_ms = g.view.get().top as f64;
        let reservations_open = g.reserves_open.get();
        let date_jump_open = g.date_jump_open.get();
        let parts = g.selected.get().map(ProgramId::parts);
        set_view_state(Some(marin_plugins::api::GuideView {
            band,
            top_ms,
            reserved_only,
            reservations_open,
            date_jump_open,
            selected_network_id: parts.map(|(n, _, _)| u32::from(n.0)),
            selected_service_id: parts.map(|(_, s, _)| u32::from(s.0)),
            selected_event_id: parts.map(|(_, _, e)| u32::from(e.0)),
        }));
    });

    let columns = computed(move || g.with_columns(|_, cols| cols.len()).unwrap_or(0));
    let body = computed(move || g.body());

    // Opens on the service playing, then keeps the view inside the guide as it changes.
    effect(move || {
        let (count, body, viewport) = (columns.get(), body.get(), g.viewport.get());
        if viewport.0 <= 0. || !g.data.with(|d| d.guide.is_some()) {
            return;
        }
        let now = now_ms();
        if !g.opened.get() {
            g.opened.replace(true);
            let current = g.data.with_untracked(|d| d.service);
            if let Some(band) = g.data.with_untracked(|d| d.guide.as_deref().and_then(|gd| current.and_then(|id| gd.service(id)).map(marin_guide::Band::of))) {
                g.filter.update(|f| f.band = band);
            }
            let at = g.with_columns_untracked(|_, cols| cols.iter().position(|s| Some(s.id) == current).unwrap_or(0)).unwrap_or(0);
            let v = View::opening(now, at, body.0);
            let v = g.with_columns_untracked(|gd, cols| v.clamped(gd, cols.len(), body, now)).unwrap_or(v);
            g.view.set(v);
            println!(
                "guide: open band={:?} top={} left={:.0} viewport={:.0}x{:.0} body_y={} gutter={GUTTER_W} col_w={COL_W} px_per_min={PX_PER_MIN} columns={}",
                g.filter.with_untracked(|f| f.band),
                v.top,
                v.left,
                viewport.0,
                viewport.1,
                TITLE_BAR_H + FILTER_TOOLBAR_H + DATE_BAR_H + HEADER_H,
                untracked(|| columns.get())
            );
            return;
        }
        let v = g.view.get_untracked();
        let clamped = g.with_columns_untracked(|gd, _| v.clamped(gd, count, body, now)).unwrap_or(v);
        if clamped != v {
            g.view.set(clamped);
        }
    });

    let keys = computed(move || g.data.with(|d| bindings(&d.settings)));

    crate::theme::with_ui_font(view())
        .size_full()
        .bg(c(GRID_BG))
        .on_layout(move |b: &Bounds<Points>| {
            let size = (b.size.width.0, b.size.height.0);
            if size != g.viewport.get_untracked() {
                g.viewport.set(size);
            }
        })
        .on_mouse_up(move |e: &MouseEvent| {
            if let Some(key) = keys.with_untracked(|k| crate::keys::mouse_up(k, e)) {
                g.key(key);
            }
        })
        .child(dynamic(move || {
            keys.with(|k| crate::keys::bind(k, move |key| g.key(key)));
            view()
        }))
        .child({
            on_host_event("run", move |e| {
                if let Ok(key) = serde_json::from_value::<Key>(e.clone()) {
                    g.key(key);
                }
            });
            on_host_event("reserves", move |_| {
                g.recorder.with(|r| r.fetch());
                g.rec.update(|v| *v += 1);
            });
            on_host_event("seek", move |e| g.seek_from_plugin(e));
            view()
        })
        .child(parts::title_row(g))
        .child(parts::toolbar(g))
        .child(when(move || g.data.with(|d| d.status != Status::NotConnected), move || parts::date_bar(g)))
        .child(when(move || g.genre_bar.get(), move || parts::genre_bar(g)))
        .child(dynamic(move || {
            let status = g.data.with(|d| d.status.clone());
            if status == Status::NotConnected {
                return view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(text("Mirakurun / EDCB に接続していないため番組表を表示できません").text_size(px(13.)).text_color(c(TEXT_2)))
                    .into_element();
            }
            view()
                .flex_1()
                .min_h(px(0.))
                .flex_row()
                .child(grid_view(g, columns, body))
                .child(dynamic(move || {
                    if let Some(p) = g.selected_program() {
                        parts::details(g, p).into_element()
                    } else if g.reserves_open.get() {
                        parts::reservations_pane(g).into_element()
                    } else {
                        view().into_element()
                    }
                }))
                .into_element()
        }))
        .child(when(move || g.date_jump_open.get(), move || parts::date_jump_popover(g)))
}

/// The grid: service headers, the hour gutter, the cells, the hover box and the now line.
fn grid_view(g: G, columns: Memo<usize>, body: Memo<(f32, f32)>) -> impl IntoElement {
    let span = computed(move || Span::of(g.view.get(), body.get(), columns.get()));
    let now_min = computed(move || g.now.get() / MINUTE);
    let cells = computed(move || {
        let started = Instant::now();
        let span = span.get();
        let now = now_min.get() * MINUTE;
        let selected = g.selected.get();
        g.rec.get();
        let cells = g
            .recorder
            .with(|r| {
                let reserves = r.configured().then_some(&r.reserves);
                g.filter.with(|filter| {
                    let look = Look { filter, now, selected, reserves };
                    g.with_columns(|guide, cols| grid::cells(guide, cols, &span, g.origin, &look))
                })
            })
            .unwrap_or_default();
        let took = started.elapsed();
        g.meter.with(|m| {
            m.builds += 1;
            add(&mut m.build, took);
            m.cells = cells.len();
        });
        cells
    });
    let headers = computed(move || {
        let span = span.get();
        let (current, logos) = g.data.with(|d| (d.service, d.logos.clone()));
        g.with_columns(|_, cols| grid::headers(cols, span.cols.clone(), current, &logos)).unwrap_or_default()
    });
    let hours = computed(move || grid::hours(&span.get(), g.origin));
    let sticky = computed(move || {
        let (view, width, now, selected) = (g.view.get(), body.get().0, now_min.get() * MINUTE, g.selected.get());
        g.rec.get();
        g.recorder
            .with(|r| {
                let reserves = r.configured().then_some(&r.reserves);
                g.filter.with(|filter| {
                    let look = Look { filter, now, selected, reserves };
                    g.with_columns(|guide, cols| grid::sticky(guide, cols, view, width, &look))
                })
            })
            .unwrap_or_default()
    });
    let offset = computed(move || g.view.get().offset(g.origin));
    let ox = computed(move || offset.get().0);
    let oy = computed(move || offset.get().1);
    let plane_w = computed(move || columns.get() as f32 * COL_W);

    let cell_layer = view()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .w(px(0.))
        .h(px(0.))
        .style_with(move |s| {
            let (x, y) = offset.get();
            s.translate_x(px(-x)).translate_y(px(-y))
        })
        .child(each(move || cells.get(), cell_key, move |cell, _| cell_view(cell.get_untracked())))
        .child(
            view()
                .absolute()
                .rounded(px(4.))
                .bg(c(0xFFFFFF1F))
                .pointer_events(PointerEvents::None)
                .style_with(move |s| match g.hover.get() {
                    Some((x, y, h)) => s.left(px(x)).top(px(y)).w(px(COL_W - 2.)).h(px((h - 2.).max(1.))),
                    None => s.w(px(0.)).h(px(0.)),
                }),
        )
        .child(view().absolute().left(px(0.)).h(px(2.)).bg(c(LIVE)).style_with(move |s| {
            let y = grid::y_of(g.now.get(), g.origin);
            s.top(px(y - 1.)).w(px(plane_w.get()))
        }));

    let sticky_layer = view()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .style_with(move |s| s.translate_x(px(-ox.get())))
        .child(each(move || sticky.get(), |t: &Sticky| (t.id.0, t.x.to_bits(), t.h.to_bits(), t.bg, t.reservation), move |t, _| sticky_view(t.get_untracked())));

    let header_layer = view()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .style_with(move |s| s.translate_x(px(-ox.get())))
        .child(each(move || headers.get(), |h: &Header| (h.id, h.x.to_bits(), h.current, h.name.clone(), h.logo.is_some()), move |h, _| header_view(h.get_untracked())));

    let hour_layer = view()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .w(px(GUTTER_W))
        .style_with(move |s| s.translate_y(px(-oy.get())))
        .child(each(move || hours.get(), |h: &Hour| h.at, move |h, _| hour_view(h.get_untracked())))
        .child(view().absolute().left(px(0.)).w(px(GUTTER_W)).h(px(2.)).bg(c(LIVE)).style_with(move |s| s.top(px(grid::y_of(g.now.get(), g.origin) - 1.))));

    view()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_hidden()
        .bg(c(GRID_BG))
        // The responder holds the press until it ends, wherever the pointer goes, on both
        // platforms; mouse moves alone lose the held button on Windows.
        .pointer_events(PointerEvents::BoxOnly)
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| g.pan.with(|p| p.press((e.page.x.0, e.page.y.0))))
        .on_responder_move(move |e: &ResponderEvent| {
            if let Some((minutes, pixels)) = g.pan.with(|p| p.moved((e.page.x.0, e.page.y.0))) {
                g.scroll(minutes, pixels, "drag");
                if g.hover.get_untracked().is_some() {
                    g.hover.set(None);
                }
            }
        })
        .on_responder_release(move |e: &ResponderEvent| {
            if g.pan.with(|p| p.release()) {
                g.click((e.location.x.0, e.location.y.0));
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            g.pan.with(|p| p.release());
        })
        .on_mouse_move(move |e: &MouseEvent| {
            if !g.pan.with(|p| p.panning()) {
                g.hover_at((e.position.x.0, e.position.y.0));
            }
        })
        .on_mouse_leave(move |_: &MouseEvent| g.hover.set(None))
        .on_wheel(move |e: &WheelEvent| {
            let d = e.delta.points(Points(20.));
            let (dx, dy) = (d.x.0, d.y.0);
            let (dx, dy) = if e.modifiers.shift && dx == 0. { (dy, 0.) } else { (dx, dy) };
            // nsh's delta is the DOM's (positive scrolls toward later times and columns to
            // the right); pan_scroll takes the hand's movement, the opposite.
            let (minutes, pixels) = pan_scroll((-dx, -dy));
            g.scroll(minutes, pixels, "wheel");
        })
        .child(view().absolute().left(px(GUTTER_W)).top(px(HEADER_H)).right(px(0.)).bottom(px(0.)).overflow_hidden().child(cell_layer).child(sticky_layer))
        .child(
            view()
                .absolute()
                .left(px(GUTTER_W))
                .top(px(0.))
                .right(px(0.))
                .h(px(HEADER_H))
                .overflow_hidden()
                .bg(c(0x16171CFF))
                .border_b_1()
                .border_color(c(BORDER))
                .child(header_layer),
        )
        .child(view().absolute().left(px(0.)).top(px(HEADER_H)).w(px(GUTTER_W)).bottom(px(0.)).overflow_hidden().bg(c(GUTTER_BG)).child(hour_layer))
        .child(view().absolute().left(px(0.)).top(px(0.)).w(px(GUTTER_W)).h(px(HEADER_H)).bg(c(GUTTER_BG)).border_b_1().border_color(c(BORDER)))
}

type CellKey = (u64, u32, u32, u32, bool, u32, Option<ReservationMark>, String);

/// A cell's row is made again when anything it shows changes.
fn cell_key(cell: &Cell) -> CellKey {
    (cell.id.0, cell.x.to_bits(), cell.y.to_bits(), cell.h.to_bits(), cell.selected, cell.dim.to_bits(), cell.reservation, cell.text.clone())
}

fn reserve_badge(mark: ReservationMark) -> nsh_core::element::View {
    view()
        .absolute()
        .top(px(3.))
        .right(px(4.))
        .h(px(15.))
        .px(px(4.))
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .bg(c(mark.badge_bg()))
        .child(text(mark.label()).text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).text_color(c(0xFFFFFFFF)))
}

/// A programme's box.
fn cell_view(cell: Cell) -> impl IntoElement {
    view()
        .absolute()
        .left(px(cell.x))
        .top(px(cell.y))
        .w(px(COL_W - 2.))
        .h(px((cell.h - 2.).max(1.)))
        .rounded(px(4.))
        .overflow_hidden()
        .px(px(6.))
        .pt(px(2.))
        .bg(c(cell.color))
        .opacity(cell.dim)
        .map(|v| {
            if cell.selected {
                v.border_2().border_color(c(ACCENT))
            } else if let Some(mark) = cell.reservation {
                v.border_2().border_color(c(mark.border_color()))
            } else {
                v
            }
        })
        .map(|v| if cell.reservation.is_some() { v.pr(px(36.)) } else { v })
        .child(text(cell.text).text_size(px(CAPTION)).text_color(c(TEXT)))
        .child(cell.reservation.map(reserve_badge))
}

/// A sticky title over the top of its cell, inside the cell's border.
fn sticky_view(t: Sticky) -> impl IntoElement {
    view()
        .absolute()
        .left(px(t.x + 2.))
        .top(px(0.))
        .w(px(COL_W - 6.))
        .h(px(t.h))
        .overflow_hidden()
        .px(px(4.))
        .pt(px(2.))
        .bg(c(t.bg))
        .map(|v| if t.reservation.is_some() { v.pr(px(34.)) } else { v })
        .child(text(t.text).text_size(px(CAPTION)).text_color(c(t.fg)))
        .child(t.reservation.map(reserve_badge))
}

fn header_view(h: Header) -> impl IntoElement {
    view()
        .absolute()
        .left(px(h.x))
        .top(px(0.))
        .w(px(COL_W - 1.))
        .h(px(HEADER_H))
        .px(px(6.))
        .flex_row()
        .items_center()
        .gap(px(6.))
        .bg(c(if h.current { 0x1F3D66FF } else { 0x16171CFF }))
        .child(h.logo.map(|uri| crate::kit::logo_box(uri, 24., 15.)))
        .child(
            text(h.name)
                .truncate()
                .text_size(px(SMALL))
                .font_weight(if h.current { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .text_color(c(TEXT)),
        )
}

fn hour_view(h: Hour) -> impl IntoElement {
    view()
        .absolute()
        .left(px(0.))
        .top(px(h.y))
        .w(px(GUTTER_W))
        .h(px(60. * PX_PER_MIN))
        .border_t_1()
        .border_color(c(BORDER))
        .items_center()
        .child(text(h.label).text_size(px(CAPTION)).text_color(c(TEXT_2)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guide_binds_its_own_shortcuts_and_follows_overrides() {
        let mut settings = Settings::default();
        let keys = bindings(&settings);
        for want in [
            ("down", Key::GuideDown),
            ("home", Key::GuideNow),
            ("tab", Key::NextBand),
            ("a", Key::ToggleAnime),
            ("d", Key::OpenGuideDateJump),
            ("r", Key::ToggleGuideReserved),
            ("l", Key::ToggleGuideReservations),
            ("escape", Key::CloseGuide),
        ] {
            assert!(keys.contains(&(want.0.into(), want.1)), "{want:?} in {keys:?}");
        }
        assert!(keys.iter().any(|(_, k)| *k == Key::OpenSearch));
        assert!(!keys.iter().any(|(_, k)| *k == Key::TogglePause));
        keymap::set_keys(&mut settings, Key::GuideDown, vec!["j".into()]);
        let keys = bindings(&settings);
        assert!(keys.contains(&("j".into(), Key::GuideDown)));
        assert!(!keys.contains(&("down".into(), Key::GuideDown)));
    }
}
