//! Where a window opens beside the player's, so that a player floating above it does not hide it.

/// A window or work area on the desktop, `y` growing downwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Frame {
    fn overlap(self, other: Frame) -> f64 {
        let w = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let h = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        w.max(0.) * h.max(0.)
    }
}

/// The desktop a window opens on.
pub struct Desk {
    /// The part of the player's monitor windows use.
    pub area: Frame,
    pub player: Frame,
    /// The windows floating above the one that opens; the player's may be among them.
    pub floating: Vec<Frame>,
    /// Every other window of the app.
    pub others: Vec<Frame>,
    /// The height of a title bar.
    pub header: f64,
}

impl Desk {
    fn header_of(&self, window: Frame) -> Frame {
        Frame { h: self.header, ..window }
    }

    /// Where a window of `size` opens: inside the work area, beside the player if there is room,
    /// else in the corner where its title bar, then the rest of it, is covered least. One that
    /// would open right on another window steps away from it.
    pub fn place(&self, size: (f64, f64)) -> Frame {
        let Desk { area, player, .. } = *self;
        let (w, h) = (size.0.min(area.w), size.1.min(area.h));
        let (left, right) = (area.x, area.x + area.w - w);
        let (top, bottom) = (area.y, area.y + area.h - h);
        let (x, y) = (player.x.clamp(left, right), player.y.clamp(top, bottom));
        let covered = |f: Frame| self.floating.iter().chain([&player]).map(|o| f.overlap(*o)).sum::<f64>();
        let spots = [
            (player.x + player.w, y),
            (player.x - w, y),
            (x, player.y - h),
            (x, player.y + player.h),
            (right, top),
            (left, top),
            (right, bottom),
            (left, bottom),
        ];
        let mut at = spots
            .into_iter()
            .filter(|(x, y)| (left..=right).contains(x) && (top..=bottom).contains(y))
            .map(|(x, y)| Frame { x, y, w, h })
            .min_by(|a, b| {
                let header = |f: &Frame| covered(self.header_of(*f));
                header(a).total_cmp(&header(b)).then(covered(*a).total_cmp(&covered(*b)))
            })
            .expect("a corner of the work area is inside it");
        let inward = |at: f64, from: f64, to: f64| if at > (from + to) / 2. { -self.header } else { self.header };
        let (dx, dy) = (inward(at.x, left, right), inward(at.y, top, bottom));
        let taken = |f: Frame| self.others.iter().any(|o| (o.x - f.x).abs() < self.header / 2. && (o.y - f.y).abs() < self.header / 2.);
        while taken(at) {
            let next = Frame { x: (at.x + dx).clamp(left, right), y: (at.y + dy).clamp(top, bottom), ..at };
            if next == at {
                break;
            }
            at = next;
        }
        at
    }

    /// Whether a window floating above `window` covers its whole title bar.
    pub fn hides(&self, window: Frame) -> bool {
        let header = self.header_of(window);
        self.floating.iter().any(|f| header.overlap(*f) >= header.w * header.h - 1.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: (f64, f64) = (880., 648.);

    fn frame(x: f64, y: f64, w: f64, h: f64) -> Frame {
        Frame { x, y, w, h }
    }

    fn desk(area: Frame, player: Frame) -> Desk {
        Desk { area, player, floating: vec![player], others: vec![player], header: 28. }
    }

    fn inside(area: Frame, f: Frame) -> bool {
        f.x >= area.x && f.y >= area.y && f.x + f.w <= area.x + area.w && f.y + f.h <= area.y + area.h
    }

    #[test]
    fn a_window_opens_beside_the_player_when_there_is_room() {
        let d = desk(frame(0., 25., 2560., 1415.), frame(100., 300., 1120., 658.));
        let at = d.place(SETTINGS);
        assert_eq!((at.x, at.y), (1220., 300.));
        assert!(!d.hides(at));
    }

    #[test]
    fn on_a_laptop_screen_the_title_bar_clears_a_centered_player() {
        let area = frame(0., 33., 1512., 875.);
        let d = desk(area, frame(196., 120., 1120., 658.));
        let at = d.place(SETTINGS);
        assert!(inside(area, at), "{at:?}");
        assert!(at.overlap(d.player) > 0., "there is no room beside it");
        assert_eq!(d.header_of(at).overlap(d.player), 0.);
    }

    #[test]
    fn a_window_larger_than_the_work_area_is_cut_to_it() {
        let area = frame(-1280., 0., 1280., 700.);
        let d = desk(area, frame(-1200., 40., 1120., 658.));
        assert_eq!(d.place((2000., 2000.)), area);
    }

    #[test]
    fn windows_opened_one_after_another_do_not_cover_each_other() {
        let area = frame(0., 33., 1512., 875.);
        let mut d = desk(area, frame(196., 120., 1120., 658.));
        for _ in 0..3 {
            let at = d.place((420., 560.));
            assert!(inside(area, at), "{at:?}");
            assert!(d.others.iter().all(|o| (o.x, o.y) != (at.x, at.y)), "{at:?}");
            d.others.push(at);
        }
    }

    #[test]
    fn a_window_keeps_clear_of_another_that_floats() {
        let area = frame(0., 33., 1512., 875.);
        let mut d = desk(area, frame(196., 160., 1120., 658.));
        let tone = d.place((360., 320.));
        d.floating.push(tone);
        d.others.push(tone);
        let at = d.place(SETTINGS);
        assert_eq!(d.header_of(at).overlap(tone), 0., "{at:?} under {tone:?}");
    }

    #[test]
    fn a_floating_player_over_the_whole_work_area_hides_every_place() {
        let area = frame(0., 33., 1512., 875.);
        let mut d = desk(area, area);
        assert!(d.hides(d.place(SETTINGS)));
        d.floating.clear();
        assert!(!d.hides(d.place(SETTINGS)));
    }
}
