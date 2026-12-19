//! Programme guide grid geometry and interaction state: the layout constants, the grid body for
//! a viewport, drag panning, and reservations indexed for the cells.

use std::collections::{BTreeSet, HashMap};

use marin_guide::{Guide, Millis, fold};
use marin_source::{Program, ProgramId, Reservation};

/// Row 1: title, band tabs, a wide drag region, and the "now" button.
pub const TITLE_BAR_H: f32 = 40.;
/// Row 2: presets, genre toggle, search, and the reservation count.
pub const FILTER_TOOLBAR_H: f32 = 40.;
/// Row 3, when open: one chip per genre.
pub const GENRE_BAR_H: f32 = 38.;
pub const HEADER_H: f32 = 32.;
pub const GUTTER_W: f32 = 46.;
pub const COL_W: f32 = 154.;
pub const PX_PER_MIN: f32 = 3.;
pub const DETAILS_W: f32 = 330.;
/// How far the pointer moves with the button held before a press becomes a pan.
pub const DRAG_THRESHOLD_PX: f32 = 5.0;
pub fn floor_to(t: Millis, step: Millis) -> Millis {
    t.div_euclid(step) * step
}

/// The grid's body (below the service headers, right of the hour gutter) in pixels, for a viewport of `(width, height)`.
pub fn body_size((width, height): (f32, f32), details: bool, genre_bar: bool) -> (f32, f32) {
    let top_chrome = TITLE_BAR_H + FILTER_TOOLBAR_H + if genre_bar { GENRE_BAR_H } else { 0. } + HEADER_H;
    let w = width - GUTTER_W - if details { DETAILS_W } else { 0. };
    let h = height - top_chrome;
    (w.max(COL_W), h.max(60.))
}

/// One left-button press on the grid, from mouse down to mouse up.
#[derive(Clone, Copy, Debug)]
pub struct DragPan {
    origin: (f32, f32),
    last: (f32, f32),
    /// The pointer has moved `DRAG_THRESHOLD_PX` from `origin`, so the press pans.
    moved: bool,
}

impl DragPan {
    pub fn start(at: (f32, f32)) -> Self {
        DragPan { origin: at, last: at, moved: false }
    }

    /// Follows the pointer to `at`. Returns the movement since the last call in pixels, or
    /// `None` while the pointer is still within the threshold of where it was pressed. The first
    /// movement past the threshold includes the distance travelled below it.
    pub fn follow(&mut self, at: (f32, f32)) -> Option<(f32, f32)> {
        if !self.moved {
            let (dx, dy) = (at.0 - self.origin.0, at.1 - self.origin.1);
            if dx.hypot(dy) < DRAG_THRESHOLD_PX {
                return None;
            }
            self.moved = true;
        }
        let delta = (at.0 - self.last.0, at.1 - self.last.1);
        self.last = at;
        Some(delta)
    }
}

/// Drag panning on the grid: a press that moves past the threshold pans, one that does not is a
/// click.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pan {
    drag: Option<DragPan>,
}

impl Pan {
    pub fn press(&mut self, at: (f32, f32)) {
        self.drag = Some(DragPan::start(at));
    }

    /// The held press moved to `at`. Returns the guide scroll as (minutes, pixels).
    pub fn moved(&mut self, at: (f32, f32)) -> Option<(f32, f32)> {
        self.drag.as_mut()?.follow(at).map(pan_scroll)
    }

    /// The press ended. Returns whether it was a click: it never panned.
    pub fn release(&mut self) -> bool {
        self.drag.take().is_some_and(|d| !d.moved)
    }

    pub fn panning(&self) -> bool {
        self.drag.is_some_and(|d| d.moved)
    }
}

/// The guide scroll for a pointer or wheel movement, as (minutes, pixels): the grid follows the
/// hand, so moving down shows earlier programmes and moving right shows the columns to the left.
pub fn pan_scroll((dx, dy): (f32, f32)) -> (f32, f32) {
    (-dy / PX_PER_MIN, -dx)
}

/// Reservations indexed for the cells: by Mirakurun programme id, else, for a reservation the
/// recorder could not map to a programme id, by start time and title.
#[derive(Debug, Default)]
pub struct ReserveIndex {
    list: Vec<Reservation>,
    by_program: HashMap<ProgramId, usize>,
    by_start: HashMap<i64, Vec<usize>>,
}

impl ReserveIndex {
    pub fn new(list: Vec<Reservation>) -> Self {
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

    pub fn find(&self, p: &Program) -> Option<&Reservation> {
        if let Some(&i) = self.by_program.get(&p.id) {
            return Some(&self.list[i]);
        }
        let candidates = self.by_start.get(&p.start_at)?;
        let folded_name = p.name.as_deref().map(fold);
        candidates.iter().map(|&i| &self.list[i]).find(|r| match r.service_id {
            Some(sid) if sid == p.service_item_id() => {
                r.title.is_empty()
                    || r.end_at == p.end_at()
                    || folded_name.as_deref().is_some_and(|n| fold(&r.title) == n)
            }
            Some(_) => false,
            None => folded_name.as_deref().is_some_and(|n| fold(&r.title) == n),
        })
    }

    pub fn list(&self) -> &[Reservation] {
        &self.list
    }

    /// Reservations ordered by start time, end time, channel, and id.
    pub fn sorted(&self) -> Vec<&Reservation> {
        let mut out: Vec<&Reservation> = self.list.iter().collect();
        out.sort_by(|a, b| {
            a.start_at
                .cmp(&b.start_at)
                .then_with(|| a.end_at.cmp(&b.end_at))
                .then_with(|| a.channel_name.cmp(&b.channel_name))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Finds the guide programme matching reservation `r`, if it is in `guide`.
    pub fn program_for<'g>(&self, guide: &'g Guide, r: &Reservation) -> Option<&'g Program> {
        if let Some(id) = r.program_id
            && let Some(p) = guide.find(id)
        {
            return Some(p);
        }
        if let Some(sid) = r.service_id {
            let folded = (!r.title.is_empty()).then(|| fold(&r.title));
            return guide
                .window(sid, r.start_at, r.start_at + 1)
                .iter()
                .find(|p| {
                    p.start_at == r.start_at
                        && (r.title.is_empty()
                            || r.end_at == p.end_at()
                            || p.name
                                .as_deref()
                                .zip(folded.as_deref())
                                .is_some_and(|(n, f)| fold(n) == f))
                });
        }
        if r.title.is_empty() {
            return None;
        }
        let want = fold(&r.title);
        guide.services().iter().find_map(|s| {
            guide
                .window(s.id, r.start_at, r.start_at + 1)
                .iter()
                .find(|p| {
                    p.start_at == r.start_at
                        && p.name.as_deref().is_some_and(|n| fold(n) == want)
                })
        })
    }

    /// All programme ids in `guide` (plus explicitly mapped ids) covered by the reservations.
    pub fn matched_program_ids(&self, guide: Option<&Guide>) -> BTreeSet<ProgramId> {
        let mut ids: BTreeSet<ProgramId> = self.by_program.keys().copied().collect();
        if let Some(guide) = guide {
            for r in self.list.iter().filter(|r| r.program_id.is_none()) {
                if let Some(p) = self.program_for(guide, r) {
                    ids.insert(p.id);
                }
            }
        }
        ids
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn insert(&mut self, r: Reservation) {
        let mut list = std::mem::take(&mut self.list);
        list.retain(|old| old.id != r.id);
        list.push(r);
        *self = Self::new(list);
    }

    pub fn remove(&mut self, id: &str) {
        let mut list = std::mem::take(&mut self.list);
        list.retain(|r| r.id != id);
        *self = Self::new(list);
    }
}

#[cfg(test)]
mod tests {
    use marin_source::{EventId, NetworkId, ServiceId};
    use serde_json::json;

    use super::*;
    use crate::jst::MINUTE;

    fn at(x: f32, y: f32) -> (f32, f32) {
        (x, y)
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
            service_id: None,
            channel_name: "NHK総合".into(),
            title: title.into(),
            start_at,
            end_at: start_at + 30 * MINUTE,
            is_rule: false,
        }
    }

    #[test]
    fn a_press_that_moves_less_than_the_threshold_is_a_click() {
        let mut pan = Pan::default();
        pan.press(at(100., 100.));
        assert_eq!(pan.moved(at(103., 103.)), None);
        assert!(!pan.panning());
        assert!(pan.release());
    }

    #[test]
    fn a_press_that_moves_past_the_threshold_pans_and_is_no_click() {
        let mut pan = Pan::default();
        pan.press(at(100., 100.));
        // Exactly the threshold: the first pan carries the distance moved below it.
        assert_eq!(pan.moved(at(104., 103.)), Some((-1., -4.)));
        assert!(pan.panning());
        // Down 6 px is 2 minutes earlier; right 9 px shows the columns 9 px to the left.
        assert_eq!(pan.moved(at(113., 109.)), Some((-2., -9.)));
        assert!(!pan.release());
        assert!(!pan.panning());
    }

    #[test]
    fn moves_without_a_press_do_nothing() {
        let mut pan = Pan::default();
        assert_eq!(pan.moved(at(10., 10.)), None);
        assert!(!pan.release());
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

        // Full-width EPG names match half-width recorder titles, and service_id scopes time slots.
        let fw = program(2, 1_060 * MINUTE, "［新］灯台守のマリン　＃０１");
        let hw = reservation("r3", None, fw.start_at, "[新]灯台守のマリン #01");
        let mut wrong_service = reservation("r4", None, fw.start_at, "");
        wrong_service.service_id = Some(marin_source::ServiceItemId::new(NetworkId(32736), ServiceId(1032)));
        let mut right_service = reservation("r5", None, fw.start_at, "");
        right_service.service_id = Some(fw.service_item_id());
        let index = ReserveIndex::new(vec![hw]);
        assert_eq!(index.find(&fw).map(|r| r.id.as_str()), Some("r3"));
        assert!(ReserveIndex::new(vec![wrong_service]).find(&fw).is_none());
        assert_eq!(ReserveIndex::new(vec![right_service]).find(&fw).map(|r| r.id.as_str()), Some("r5"));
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
        let viewport = (1200., 760.);
        let rows = TITLE_BAR_H + FILTER_TOOLBAR_H + HEADER_H;
        assert_eq!(body_size(viewport, false, false), (1200. - GUTTER_W, 760. - rows));
        assert_eq!(body_size(viewport, true, false), (1200. - GUTTER_W - DETAILS_W, 760. - rows));
        assert_eq!(body_size(viewport, false, true), (1200. - GUTTER_W, 760. - rows - GENRE_BAR_H));
        assert_eq!(body_size(viewport, true, true), (1200. - GUTTER_W - DETAILS_W, 760. - rows - GENRE_BAR_H));
        // The minimum window still leaves a column and some time.
        assert_eq!(body_size((300., 100.), true, true), (COL_W, 60.));
    }
}
