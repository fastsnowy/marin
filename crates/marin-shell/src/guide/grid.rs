//! The guide grid as plain data: where the view is, which cells, headers and hour labels a
//! view needs, and what a point of the grid hits. Cells sit in a plane anchored at `origin`; the
//! view scrolls by moving that plane, so the cell list only changes when the view crosses into
//! another hour or column ([`Span`]).

use std::ops::Range;

use marin_guide::{Band, Filter, Guide, Millis};
use marin_player_core::guide_grid::{COL_W, PX_PER_MIN, ReserveIndex, floor_to};
use marin_player_core::jst::{self, HOUR, MINUTE};
use marin_source::{Program, ProgramId, Reservation, Service, ServiceItemId};

/// ARIB content_nibble_level_1 cell colours.
const GENRE_COLORS: [u32; 16] = [
    0x27405CFF, // ニュース
    0x265233FF, // スポーツ
    0x4F4028FF, // 情報
    0x5E293FFF, // ドラマ
    0x412E66FF, // 音楽
    0x5C4D21FF, // バラエティ
    0x5E2929FF, // 映画
    0x8F2B5EFF, // アニメ/特撮
    0x204D4DFF, // ドキュメンタリー
    0x4F284FFF, // 劇場/公演
    0x2D5C3BFF, // 趣味/教育
    0x3D3D4FFF, // 福祉
    0x30323AFF, // 予備
    0x30323AFF, // 予備
    0x30323AFF, // 拡張
    0x30323AFF, // その他
];
const NO_GENRE: u32 = 0x262830FF;
pub const GRID_BG: u32 = 0x0E0F14FF;
const TEXT: u32 = crate::theme::TEXT;
/// The most of a sticky title's box that shows: two lines of text.
const STICKY_H: f32 = 34.;

pub fn genre_color(p: &Program) -> u32 {
    p.genres.first().map_or(NO_GENRE, |g| GENRE_COLORS[usize::from(g.lv1 & 0xF)])
}

pub fn next_band(band: Band) -> Band {
    Band::ALL[(Band::ALL.iter().position(|b| *b == band).unwrap_or(0) + 1) % Band::ALL.len()]
}

pub fn airing(p: &Program, now: Millis) -> bool {
    p.start_at <= now && now < p.end_at()
}

fn px_of(d: Millis) -> f32 {
    d as f32 / MINUTE as f32 * PX_PER_MIN
}

/// The time at the top edge of the grid and the horizontal scroll of its columns in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub top: Millis,
    pub left: f32,
}

impl View {
    /// Half an hour before now, with `column` in the middle of a body `width` wide.
    pub fn opening(now: Millis, column: usize, width: f32) -> Self {
        View { top: floor_to(now - 30 * MINUTE, 30 * MINUTE), left: (column as f32 * COL_W - (width - COL_W) / 2.).max(0.) }
    }

    /// Scrolled by `minutes` and `pixels`.
    pub fn by(self, minutes: f32, pixels: f32) -> Self {
        View { top: self.top + (minutes * MINUTE as f32) as Millis, left: self.left + pixels }
    }

    /// Kept inside the guide: from the hour of its first programme (or now) to its last
    /// programme (or an hour from now), and within its `columns`.
    pub fn clamped(self, guide: &Guide, columns: usize, body: (f32, f32), now: Millis) -> Self {
        let (start, end) = guide.span().unwrap_or((now, now));
        let visible = (body.1 / PX_PER_MIN) as Millis * MINUTE;
        let min = floor_to(start.min(now), HOUR);
        let max = (end.max(now + HOUR) - visible).max(min);
        View { top: self.top.clamp(min, max), left: self.left.clamp(0., (columns as f32 * COL_W - body.0).max(0.)) }
    }

    /// The plane's offset for this view: how far up and left it moves.
    pub fn offset(self, origin: Millis) -> (f32, f32) {
        (self.left, px_of(self.top - origin))
    }
}

/// The columns and times a view's cells are built for: the visible ones and a margin, rounded
/// out to whole hours so small scrolls keep the same span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub cols: Range<usize>,
    pub t0: Millis,
    pub t1: Millis,
}

impl Span {
    pub fn of(view: View, body: (f32, f32), columns: usize) -> Self {
        let first = ((view.left / COL_W).floor().max(0.) as usize).saturating_sub(1);
        let last = (((view.left + body.0) / COL_W).ceil().max(0.) as usize + 1).min(columns);
        let visible = (body.1 / PX_PER_MIN) as Millis * MINUTE;
        Span { cols: first.min(last)..last, t0: floor_to(view.top, HOUR) - HOUR, t1: floor_to(view.top + visible, HOUR) + 2 * HOUR }
    }
}

/// How a programme was reserved on the external recorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReservationMark {
    Manual,
    Rule,
}

impl ReservationMark {
    pub fn of(r: &Reservation) -> Self {
        if r.is_rule { Self::Rule } else { Self::Manual }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "予約",
            Self::Rule => "自動",
        }
    }

    pub fn badge_bg(self) -> u32 {
        match self {
            Self::Manual => 0xFF453AE6,
            Self::Rule => 0xD97706E6,
        }
    }

    pub fn border_color(self) -> u32 {
        match self {
            Self::Manual => 0xFF5A4FFF,
            Self::Rule => 0xF59E0BFF,
        }
    }
}

/// A programme's box in the plane.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub id: ProgramId,
    pub x: f32,
    pub y: f32,
    pub h: f32,
    pub text: String,
    pub color: u32,
    pub dim: f32,
    pub selected: bool,
    pub reservation: Option<ReservationMark>,
}

/// What the cells are drawn from besides the span.
pub struct Look<'a> {
    pub filter: &'a Filter,
    pub now: Millis,
    pub selected: Option<ProgramId>,
    pub reserves: Option<&'a ReserveIndex>,
}

/// How strongly a programme shows: faint when the filter leaves it out, half when it has ended.
fn dim(p: &Program, look: &Look) -> f32 {
    if look.filter.narrows() && !look.filter.matches(p, look.now) {
        0.22
    } else if p.end_at() <= look.now {
        0.5
    } else {
        1.0
    }
}

fn cell_text(p: &Program) -> String {
    format!("{} {}", jst::hhmm(p.start_at), p.name.as_deref().unwrap_or(""))
}

/// `a` over `b` at opacity `t`, opaque.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |v: u32, s: u32| (((v >> s) & 0xFF) as f32 * t + ((b >> s) & 0xFF) as f32 * (1. - t)).round() as u32;
    (ch(a, 24) << 24) | (ch(a, 16) << 16) | (ch(a, 8) << 8) | 0xFF
}

/// The cells of the programmes in `span`, from the guide's time window of each column.
pub fn cells(guide: &Guide, columns: &[&Service], span: &Span, origin: Millis, look: &Look) -> Vec<Cell> {
    let mut out = Vec::new();
    for c in span.cols.clone() {
        let Some(service) = columns.get(c) else { break };
        for p in guide.window(service.id, span.t0, span.t1) {
            out.push(Cell {
                id: p.id,
                x: c as f32 * COL_W,
                y: px_of(p.start_at - origin),
                h: px_of(p.duration),
                text: cell_text(p),
                color: genre_color(p),
                dim: dim(p, look),
                selected: look.selected == Some(p.id),
                reservation: look.reserves.and_then(|r| r.find(p)).map(ReservationMark::of),
            });
        }
    }
    out
}

/// The title of a programme that began above the top edge, shown at the top of its column so
/// it stays readable; `bg` and `fg` are the cell's colours with its dimming applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Sticky {
    pub id: ProgramId,
    pub x: f32,
    pub h: f32,
    pub text: String,
    pub bg: u32,
    pub fg: u32,
    pub reservation: Option<ReservationMark>,
}

/// The sticky titles of the columns visible in a body `width` wide.
pub fn sticky(guide: &Guide, columns: &[&Service], view: View, width: f32, look: &Look) -> Vec<Sticky> {
    let first = (view.left / COL_W).floor().max(0.) as usize;
    let last = (((view.left + width) / COL_W).ceil().max(0.) as usize).min(columns.len());
    (first..last)
        .filter_map(|c| {
            let p = guide.window(columns[c].id, view.top, view.top + 1).iter().find(|p| p.start_at < view.top && view.top < p.end_at())?;
            let left = px_of(p.end_at() - view.top) - 2.;
            (left >= 14.).then(|| {
                let d = dim(p, look);
                Sticky {
                    id: p.id,
                    x: c as f32 * COL_W,
                    h: left.min(STICKY_H).floor(),
                    text: cell_text(p),
                    bg: mix(genre_color(p), GRID_BG, d),
                    fg: mix(TEXT, GRID_BG, d),
                    reservation: look.reserves.and_then(|r| r.find(p)).map(ReservationMark::of),
                }
            })
        })
        .collect()
}

/// A service header over a column.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub id: ServiceItemId,
    pub x: f32,
    pub name: String,
    pub logo: Option<std::sync::Arc<str>>,
    pub current: bool,
}

pub fn headers(columns: &[&Service], cols: Range<usize>, current: Option<ServiceItemId>, logos: &crate::present::LogoUris) -> Vec<Header> {
    columns
        .iter()
        .enumerate()
        .take(cols.end)
        .skip(cols.start)
        .map(|(c, s)| Header { id: s.id, x: c as f32 * COL_W, name: s.name.clone(), logo: logos.get(&s.id).cloned(), current: Some(s.id) == current })
        .collect()
}

/// An hour mark in the gutter.
#[derive(Clone, Debug, PartialEq)]
pub struct Hour {
    pub at: Millis,
    pub y: f32,
    pub label: String,
}

pub fn hours(span: &Span, origin: Millis) -> Vec<Hour> {
    (0..)
        .map(|i| span.t0 + i * HOUR)
        .take_while(|t| *t < span.t1)
        .map(|t| Hour { at: t, y: px_of(t - origin), label: if jst::hour(t) == 0 { jst::date(t) } else { jst::hour(t).to_string() } })
        .collect()
}

/// The y of time `t` in the plane.
pub fn y_of(t: Millis, origin: Millis) -> f32 {
    px_of(t - origin)
}

/// The column and time at `(x, y)` of the body (below the headers, right of the gutter).
pub fn at(view: View, (x, y): (f32, f32)) -> (usize, Millis) {
    let column = ((view.left + x) / COL_W).floor().max(0.) as usize;
    (column, view.top + (y / PX_PER_MIN * MINUTE as f32) as Millis)
}

/// The programme at `(x, y)` of the body.
pub fn program_at<'g>(guide: &'g Guide, columns: &[&Service], view: View, point: (f32, f32)) -> Option<&'g Program> {
    let (c, t) = at(view, point);
    let service = columns.get(c)?;
    guide.window(service.id, t, t + 1).iter().find(|p| p.start_at <= t && t < p.end_at())
}

/// Switches to the programme's band and scrolls it into view: its column when it is outside the
/// body, and its start half an hour below the top.
pub fn reveal(guide: &Guide, filter: &mut Filter, view: View, p: &Program, body: (f32, f32), now: Millis) -> View {
    let Some(service) = guide.service(p.service_item_id()) else { return view };
    filter.band = Band::of(service);
    let columns = guide.columns(filter, now);
    let c = columns.iter().position(|s| s.id == service.id).unwrap_or(0) as f32;
    let mut left = view.left;
    if c * COL_W < left || (c + 1.) * COL_W > left + body.0 {
        left = c * COL_W - (body.0 - COL_W) / 2.;
    }
    View { top: floor_to(p.start_at - 30 * MINUTE, 30 * MINUTE), left }.clamped(guide, columns.len(), body, now)
}

/// Switches to `service_id`'s band (when known in `guide`) and scrolls to `start_at`, half an
/// hour below the top.
pub fn reveal_service_time(
    guide: &Guide,
    filter: &mut Filter,
    view: View,
    service_id: Option<ServiceItemId>,
    start_at: Millis,
    body: (f32, f32),
    now: Millis,
) -> View {
    let mut left = view.left;
    if let Some(service) = service_id.and_then(|id| guide.service(id)) {
        filter.band = Band::of(service);
        let columns = guide.columns(filter, now);
        let c = columns.iter().position(|s| s.id == service.id).unwrap_or(0) as f32;
        if c * COL_W < left || (c + 1.) * COL_W > left + body.0 {
            left = c * COL_W - (body.0 - COL_W) / 2.;
        }
        return View { top: floor_to(start_at - 30 * MINUTE, 30 * MINUTE), left }.clamped(guide, columns.len(), body, now);
    }
    let columns = guide.columns(filter, now);
    View { top: floor_to(start_at - 30 * MINUTE, 30 * MINUTE), left }.clamped(guide, columns.len(), body, now)
}
#[cfg(test)]
mod tests {
    use marin_source::{EventId, NetworkId, ServiceId};
    use serde_json::json;

    use super::*;

    const T0: Millis = 1_767_225_600_000; // 2026-01-01 00:00 UTC, on the hour

    fn service(sid: u16, name: &str) -> Service {
        serde_json::from_value(json!({
            "id": ServiceItemId::new(NetworkId(32736), ServiceId(sid)).0, "serviceId": sid, "networkId": 32736, "name": name, "type": 1,
            "channel": { "type": "GR", "channel": "27" },
        }))
        .unwrap()
    }

    fn program(sid: u16, event: u16, start_at: Millis, minutes: i64, name: &str) -> Program {
        serde_json::from_value(json!({
            "id": ProgramId::new(NetworkId(32736), ServiceId(sid), EventId(event)).0,
            "eventId": event, "serviceId": sid, "networkId": 32736,
            "startAt": start_at, "duration": minutes * MINUTE, "isFree": true, "name": name,
        }))
        .unwrap()
    }

    /// Ten services, each with half-hour programmes over a day from T0.
    fn guide() -> Guide {
        let services: Vec<Service> = (0..10).map(|i| service(1024 + i, &format!("局{i}"))).collect();
        let programs = (0..10u16)
            .flat_map(|i| (0..48u16).map(move |k| program(1024 + i, k + 1, T0 + i64::from(k) * 30 * MINUTE, 30, &format!("番組{k}"))))
            .collect();
        Guide::new(services, programs)
    }

    #[test]
    fn only_the_visible_columns_and_hours_get_cells() {
        let g = guide();
        let filter = Filter::default();
        let cols = g.columns(&filter, T0);
        assert_eq!(cols.len(), 10);
        // A body three columns wide and an hour tall, two columns and five hours in.
        let view = View { top: T0 + 5 * HOUR, left: 2. * COL_W };
        let body = (3. * COL_W, 60. * PX_PER_MIN);
        let span = Span::of(view, body, cols.len());
        assert_eq!(span.cols, 1..6);
        assert_eq!((span.t0, span.t1), (T0 + 4 * HOUR, T0 + 8 * HOUR));
        let look = Look { filter: &filter, now: T0, selected: None, reserves: None };
        let cells = cells(&g, &cols, &span, T0, &look);
        // 5 columns of 4 hours of half-hour programmes, not the 480 the guide holds.
        assert_eq!(cells.len(), 5 * 8);
        assert!(cells.iter().all(|c| c.x >= COL_W && c.x < 6. * COL_W));
        assert!(cells.iter().all(|c| c.y >= 4. * 60. * PX_PER_MIN && c.y < 8. * 60. * PX_PER_MIN));
    }

    #[test]
    fn small_scrolls_keep_the_span() {
        let view = View { top: T0 + 5 * HOUR + 10 * MINUTE, left: 2. * COL_W + 10. };
        let body = (3. * COL_W, 60. * PX_PER_MIN);
        let span = Span::of(view, body, 10);
        assert_eq!(Span::of(view.by(20., 30.), body, 10), span);
        assert_ne!(Span::of(view.by(60., 0.), body, 10), span);
        assert_ne!(Span::of(view.by(0., COL_W), body, 10), span);
    }

    #[test]
    fn the_view_stays_inside_the_guide() {
        let g = guide();
        let body = (3. * COL_W, 120. * PX_PER_MIN);
        let early = View { top: T0 - 5 * HOUR, left: -40. }.clamped(&g, 10, body, T0);
        assert_eq!(early, View { top: T0, left: 0. });
        let late = View { top: T0 + 100 * HOUR, left: 1e6 }.clamped(&g, 10, body, T0);
        assert_eq!(late, View { top: T0 + 22 * HOUR, left: 7. * COL_W });
    }

    #[test]
    fn a_point_hits_the_programme_under_it() {
        let g = guide();
        let cols = g.columns(&Filter::default(), T0);
        let view = View { top: T0 + HOUR, left: COL_W / 2. };
        // Half a column in, the first column shown is column 0; 45 minutes down is 01:45.
        let p = program_at(&g, &cols, view, (10., 45. * PX_PER_MIN)).unwrap();
        assert_eq!((p.service_item_id(), p.start_at), (cols[0].id, T0 + 90 * MINUTE));
        let p = program_at(&g, &cols, view, (COL_W, 0.)).unwrap();
        assert_eq!((p.service_item_id(), p.start_at), (cols[1].id, T0 + HOUR));
        assert!(program_at(&g, &cols, View { top: T0 + 30 * HOUR, left: 0. }, (0., 0.)).is_none());
    }

    #[test]
    fn programmes_begun_above_the_top_keep_their_title_in_view() {
        let g = guide();
        let filter = Filter::default();
        let cols = g.columns(&filter, T0);
        let look = Look { filter: &filter, now: T0, selected: None, reserves: None };
        // Ten minutes into the 01:00 programmes, two columns wide.
        let view = View { top: T0 + 70 * MINUTE, left: 0. };
        let titles = sticky(&g, &cols, view, 2. * COL_W, &look);
        assert_eq!(titles.len(), 2);
        let want = format!("{} 番組2", jst::hhmm(T0 + HOUR));
        assert!(titles.iter().all(|t| t.text == want && t.h == STICKY_H));
        assert_eq!(titles[1].x, COL_W);
        // On a programme's start there is nothing above the edge; near its end too little is left.
        assert!(sticky(&g, &cols, View { top: T0 + HOUR, left: 0. }, COL_W, &look).is_empty());
        assert!(sticky(&g, &cols, View { top: T0 + 88 * MINUTE, left: 0. }, COL_W, &look).is_empty());
    }

    #[test]
    fn filtered_out_and_ended_programmes_dim() {
        let g = guide();
        let mut filter = Filter::default();
        filter.set_text("番組3");
        let cols = g.columns(&filter, T0);
        let span = Span { cols: 0..1, t0: T0, t1: T0 + 3 * HOUR };
        let now = T0 + 70 * MINUTE;
        let look = Look { filter: &filter, now, selected: None, reserves: None };
        let dims: Vec<(String, f32)> = cells(&g, &cols, &span, T0, &look).into_iter().map(|c| (c.text, c.dim)).collect();
        let dim_of = |name: &str| dims.iter().find(|(t, _)| t.ends_with(name)).unwrap().1;
        assert_eq!(dim_of(" 番組3"), 1.0);
        assert_eq!(dim_of(" 番組1"), 0.22);
        filter.set_text("");
        let look = Look { filter: &filter, now, selected: None, reserves: None };
        let ended = cells(&g, &cols, &span, T0, &look);
        assert_eq!(ended[0].dim, 0.5);
        assert_eq!(ended[3].dim, 1.0);
    }

    #[test]
    fn manual_and_rule_reservations_carry_distinct_marks() {
        let g = guide();
        let filter = Filter::default();
        let cols = g.columns(&filter, T0);
        let p0 = g.programs(cols[0].id)[0].id;
        let p1 = g.programs(cols[0].id)[1].id;
        let reserves = ReserveIndex::new(vec![
            Reservation {
                id: "1".into(),
                program_id: Some(p0),
                service_id: Some(cols[0].id),
                channel_name: "局0".into(),
                title: "番組0".into(),
                start_at: T0,
                end_at: T0 + 30 * MINUTE,
                is_rule: false,
            },
            Reservation {
                id: "2".into(),
                program_id: Some(p1),
                service_id: Some(cols[0].id),
                channel_name: "局0".into(),
                title: "番組1".into(),
                start_at: T0 + 30 * MINUTE,
                end_at: T0 + HOUR,
                is_rule: true,
            },
        ]);
        let span = Span { cols: 0..1, t0: T0, t1: T0 + 2 * HOUR };
        let look = Look { filter: &filter, now: T0, selected: None, reserves: Some(&reserves) };
        let built = cells(&g, &cols, &span, T0, &look);
        assert_eq!(built[0].reservation, Some(ReservationMark::Manual));
        assert_eq!(built[1].reservation, Some(ReservationMark::Rule));
        assert_eq!(built[2].reservation, None);
    }

    #[test]
    fn revealing_a_programme_scrolls_to_it() {
        let g = guide();
        let mut filter = Filter::default();
        let body = (3. * COL_W, 120. * PX_PER_MIN);
        let p = g.programs(g.services()[8].id)[20].clone();
        let view = reveal(&g, &mut filter, View { top: T0, left: 0. }, &p, body, T0);
        assert_eq!(view.top, p.start_at - 30 * MINUTE);
        assert!(view.left <= 8. * COL_W && view.left + body.0 >= 9. * COL_W);
    }
}
