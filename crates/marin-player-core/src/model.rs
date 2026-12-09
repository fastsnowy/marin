//! The window's state as types, free of UI code so it can be tested: whether the hover controls
//! show, how their opacity eases, and whether playback follows the live edge.

use std::time::{Duration, Instant};

/// How long the controls stay after the pointer stops moving (default).
#[cfg(test)]
pub const IDLE_HIDE: Duration = Duration::from_millis(2500);
/// How long the controls stay after the pointer leaves the window, to absorb transient
/// client/non-client boundary transitions on Windows without flickering.
pub const LEAVE_HIDE: Duration = Duration::from_millis(180);
/// How long the controls take to fade in or out.
const FADE: Duration = Duration::from_millis(200);

/// Per-region hover state for the player chrome and floating drawers so unmounting one region
/// or crossing between two regions cannot leave hover stuck on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HoverZones {
    pub top: bool,
    pub bottom: bool,
    pub channels: bool,
    pub tracks: bool,
    pub overlay_menu: bool,
    pub plugin_panel: bool,
    pub program_info: bool,
}

impl HoverZones {
    pub fn any(&self) -> bool {
        self.top || self.bottom || self.channels || self.tracks || self.overlay_menu || self.plugin_panel || self.program_info
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The hover controls (top and bottom bars, traffic lights, cursor). Pointer movement shows them;
/// they hide after `idle_hide` unless something holds them up.
#[derive(Clone, Copy, Debug)]
pub struct Chrome {
    state: Visibility,
    fade: Fade,
    idle_hide: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Visibility {
    Hidden,
    /// Shown, and due to hide at `until` unless held or moved again.
    Shown { until: Instant },
}

impl Chrome {
    #[cfg(test)]
    pub fn hidden(now: Instant) -> Self {
        Self::hidden_with(now, IDLE_HIDE)
    }

    pub fn hidden_with(now: Instant, idle_hide: Duration) -> Self {
        Chrome { state: Visibility::Hidden, fade: Fade::at(0.0, now), idle_hide }
    }

    pub fn set_idle_hide(&mut self, idle_hide: Duration) {
        self.idle_hide = idle_hide;
    }

    pub fn pointer_moved(&mut self, now: Instant) {
        if self.state == Visibility::Hidden {
            self.fade.to(1.0, now);
        }
        self.state = Visibility::Shown { until: now + self.idle_hide };
    }

    pub fn hide(&mut self, now: Instant) {
        if self.state != Visibility::Hidden {
            self.state = Visibility::Hidden;
            self.fade.to(0.0, now);
        }
    }

    /// Advances the timer. While `held` (the pointer is on the controls, a slider is being
    /// dragged, playback is paused) the deadline keeps moving. Returns true on the frame the
    /// controls start hiding, when the cursor should hide too.
    pub fn tick(&mut self, now: Instant, held: bool) -> bool {
        let Visibility::Shown { until } = self.state else { return false };
        if held {
            self.state = Visibility::Shown { until: until.max(now + self.idle_hide) };
            return false;
        }
        if now < until {
            return false;
        }
        self.hide(now);
        true
    }

    /// Hides the controls shortly after the pointer leaves the window, unless a modal control
    /// (pause, drag, or open panel) holds them open.
    pub fn tick_leave(&mut self, now: Instant, unhovered_since: Option<Instant>, modal_held: bool) -> bool {
        if self.state == Visibility::Hidden || modal_held {
            return false;
        }
        let Some(since) = unhovered_since else { return false };
        if now.saturating_duration_since(since) < LEAVE_HIDE {
            return false;
        }
        self.hide(now);
        true
    }

    pub fn shown(&self) -> bool {
        self.state != Visibility::Hidden
    }

    /// 0 when hidden, 1 when shown, eased in between.
    pub fn opacity(&self, now: Instant) -> f32 {
        self.fade.value(now)
    }
}

/// A value easing from one level to another over [`FADE`], ease-out cubic.
#[derive(Clone, Copy, Debug)]
pub struct Fade {
    from: f32,
    to: f32,
    start: Instant,
}

impl Fade {
    pub fn at(value: f32, now: Instant) -> Self {
        Fade { from: value, to: value, start: now }
    }

    /// Starts easing from wherever the value is now.
    pub fn to(&mut self, to: f32, now: Instant) {
        *self = Fade { from: self.value(now), to, start: now };
    }

    pub fn value(&self, now: Instant) -> f32 {
        let t = (now.saturating_duration_since(self.start).as_secs_f32() / FADE.as_secs_f32()).min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }
}

/// Where playback sits against the newest data in the buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Playback {
    /// Following the newest data, as broadcast.
    Live,
    /// Behind the live edge: after a seek back or a pause. Playback runs on at normal speed, so
    /// the distance holds until the user returns to live.
    Shifted,
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn moving_shows_and_idling_hides_after_the_timeout() {
        let t0 = Instant::now();
        let mut c = Chrome::hidden(t0);
        assert!(!c.shown());
        c.pointer_moved(t0);
        assert!(c.shown());
        assert!(!c.tick(t0 + IDLE_HIDE - MS, false));
        assert!(c.shown());
        assert!(c.tick(t0 + IDLE_HIDE, false));
        assert!(!c.shown());
        // Only the frame it hides on reports it.
        assert!(!c.tick(t0 + IDLE_HIDE + MS, false));
    }

    #[test]
    fn each_movement_restarts_the_timer() {
        let t0 = Instant::now();
        let mut c = Chrome::hidden(t0);
        c.pointer_moved(t0);
        c.pointer_moved(t0 + 2000 * MS);
        assert!(!c.tick(t0 + 4000 * MS, false));
        assert!(c.tick(t0 + 4500 * MS, false));
    }

    #[test]
    fn holding_keeps_the_controls_until_released_and_idle() {
        let t0 = Instant::now();
        let mut c = Chrome::hidden(t0);
        c.pointer_moved(t0);
        assert!(!c.tick(t0 + 10 * IDLE_HIDE, true));
        assert!(c.shown());
        let released = t0 + 10 * IDLE_HIDE;
        assert!(!c.tick(released + IDLE_HIDE - MS, false));
        assert!(c.tick(released + IDLE_HIDE, false));
    }

    #[test]
    fn holding_does_not_show_hidden_controls() {
        let t0 = Instant::now();
        let mut c = Chrome::hidden(t0);
        assert!(!c.tick(t0, true));
        assert!(!c.shown());
    }

    #[test]
    fn opacity_eases_in_and_reverses_from_where_it_is() {
        let t0 = Instant::now();
        let mut c = Chrome::hidden(t0);
        assert_eq!(c.opacity(t0), 0.0);
        c.pointer_moved(t0);
        let half = c.opacity(t0 + FADE / 2);
        assert!(half > 0.5 && half < 1.0, "{half}");
        assert_eq!(c.opacity(t0 + FADE), 1.0);
        // Hiding halfway through a fade-in starts from the current value, without a jump.
        let mut d = Chrome::hidden(t0);
        d.pointer_moved(t0);
        d.hide(t0 + FADE / 2);
        assert!((d.opacity(t0 + FADE / 2) - half).abs() < 1e-6);
        assert_eq!(d.opacity(t0 + FADE / 2 + FADE), 0.0);
    }

    #[test]
    fn custom_idle_hide_duration_controls_timeout() {
        let t0 = Instant::now();
        let hide = Duration::from_millis(800);
        let mut c = Chrome::hidden_with(t0, hide);
        c.pointer_moved(t0);
        assert!(!c.tick(t0 + hide - MS, false));
        assert!(c.tick(t0 + hide, false));
    }

    #[test]
    fn leaving_the_window_hides_after_grace_period_unless_modal_held() {
        let t0 = Instant::now();
        let mut c = Chrome::hidden(t0);
        c.pointer_moved(t0);
        let left = t0 + 100 * MS;
        assert!(!c.tick_leave(left + LEAVE_HIDE - MS, Some(left), false));
        assert!(c.shown());
        assert!(!c.tick_leave(left + LEAVE_HIDE, Some(left), true));
        assert!(c.shown());
        assert!(c.tick_leave(left + LEAVE_HIDE, Some(left), false));
        assert!(!c.shown());
    }

    #[test]
    fn hover_zones_tracks_regions_independently() {
        let mut z = HoverZones::default();
        assert!(!z.any());
        z.top = true;
        z.bottom = true;
        z.top = false;
        assert!(z.any());
        z.clear();
        assert!(!z.any());
    }
}
