//! The app's windows: each a native window holding one nsh `AppView` that runs a [`Screen`]. A
//! screen lives in its own module and opens with [`open`]; the run ends when the last window that
//! keeps the app ([`WindowSpec::keeps_app`]) closes. The window operations a screen needs
//! (title, always-on-top, full screen, a file to open) are here too, from any thread.

#[cfg(target_os = "macos")]
mod mac;
mod place;
#[cfg(windows)]
mod win;

#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(target_os = "macos")]
pub use nsh_platform_macos::{AppOptions, AppView};
#[cfg(windows)]
pub use nsh_platform_windows::{AppOptions, AppView};
#[cfg(windows)]
pub use win::*;

use std::collections::BTreeMap;
use std::sync::Mutex;

use nsh_core::prelude::*;
use nsh_engine::HostChannel;

/// How a screen's window opens.
pub struct WindowSpec {
    /// Names the screen, so the window operations can find its window.
    pub kind: &'static str,
    pub title: String,
    pub size: (f64, f64),
    pub min_size: (f64, f64),
    /// The run ends when the last such window closes.
    pub keeps_app: bool,
    /// The title is not drawn: the screen shows what plays there itself, as the player does. On
    /// Windows the caption strip shows it unless the screen has [`WindowSpec::own_caption`].
    #[cfg_attr(windows, allow(dead_code))]
    pub hidden_title: bool,
    /// The content starts below an opaque title bar instead of running under a transparent one
    /// (macOS), for content that does not keep clear of it, such as a plugin's. The title bar (the
    /// caption strip on Windows) holds the pin button, which other screens show with [`pin_button`].
    pub standard_title_bar: bool,
    /// No caption strip on Windows: the screen shows its own window buttons
    /// ([`window_buttons`]) and moves the window from a header ([`moves_window`]).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub own_caption: bool,
}

/// Whether the windows of a kind float above others. What was chosen outlives the window, so one
/// opened again (a plugin's from a new bundle, too) keeps it.
#[derive(Clone, Copy, Default)]
struct Pin {
    default: bool,
    chosen: Option<bool>,
    /// Floated by marin because a pinned window hides every place for it, until none does or it
    /// closes.
    auto: bool,
}

impl Pin {
    fn on_top(self) -> bool {
        self.chosen.unwrap_or(self.default)
    }

    fn floats(self) -> bool {
        self.on_top() || self.auto
    }

    fn choose(&mut self, on_top: bool) {
        self.chosen = Some(on_top);
        self.auto = false;
    }
}

static PINS: Mutex<BTreeMap<&'static str, Pin>> = Mutex::new(BTreeMap::new());

fn pin(kind: &str) -> Pin {
    PINS.lock().unwrap().get(kind).copied().unwrap_or_default()
}

/// Whether the window of `kind` floats while nothing was chosen for it. Set before it opens.
#[cfg_attr(not(feature = "js"), allow(dead_code))]
pub fn set_default_on_top(kind: &'static str, on_top: bool) {
    PINS.lock().unwrap().entry(kind).or_default().default = on_top;
}

/// Whether the window of `kind` is pinned above others outside full screen. From any thread.
pub fn on_top(kind: &str) -> bool {
    pin(kind).on_top()
}

/// Whether the window of `kind` floats above others outside full screen: pinned, or
/// [`set_auto_on_top`].
fn floats(kind: &str) -> bool {
    pin(kind).floats()
}

/// What [`set_on_top`] last chose for `kind`, if anything. From any thread.
#[cfg_attr(not(feature = "js"), allow(dead_code))]
pub fn chosen_on_top(kind: &str) -> Option<bool> {
    pin(kind).chosen
}

/// Floats the window of `kind` above others outside full screen, or stops it. While none is open,
/// the next one opens so. From any thread.
pub fn set_on_top(kind: &'static str, on_top: bool) {
    PINS.lock().unwrap().entry(kind).or_default().choose(on_top);
    on_main(move || {
        apply_on_top(kind);
        release_auto(is_hidden);
    });
}

/// Floats the window of `kind` for as long as a pinned window would hide it, or stops it.
fn set_auto_on_top(kind: &'static str, auto: bool) {
    let was = std::mem::replace(&mut PINS.lock().unwrap().entry(kind).or_default().auto, auto);
    if was != auto {
        println!("window: auto float {kind}={auto}");
        on_main(move || apply_on_top(kind));
    }
}

/// Stops floating the windows marin floated that no pinned window hides any more.
fn release_auto(is_hidden: impl Fn(&'static str) -> bool) {
    let auto: Vec<&'static str> = PINS.lock().unwrap().iter().filter(|(_, pin)| pin.auto).map(|(kind, _)| *kind).collect();
    for kind in auto.into_iter().filter(|kind| !is_hidden(kind)) {
        set_auto_on_top(kind, false);
    }
}

/// What a press on the pin button of the window of `kind` does.
fn toggle_on_top(kind: &'static str) {
    let next = !on_top(kind);
    println!("window: pin {kind}={next}");
    set_on_top(kind, next);
}

const ON_TOP_EVENT: &str = "on-top";

/// The button that floats the window of `kind` above others, highlighted while it does.
pub fn pin_button(kind: &'static str) -> View {
    let on = signal(false);
    on_host_event(ON_TOP_EVENT, move |_| on.set(on_top(kind)));
    // Read once the listener is there: a change before it sent its event to nobody.
    on.set(on_top(kind));
    crate::kit::icon_button(28., || crate::icons::Icon::Pin, move || on.get(), move || toggle_on_top(kind))
}

/// The height of the transparent title bar every screen's content runs under on macOS (nsh lays
/// out and hit-tests the view as filling the whole window). Screens keep their controls below it.
pub const TITLE_BAR: f32 = if cfg!(target_os = "macos") { 28. } else { 0. };

/// Marks `header` as where a press moves the window of `kind` and a double click maximizes it.
/// Its buttons and fields stay interactive. On Windows nsh hit-tests drag regions only in its own
/// top-level windows, not in a view hosted in ours, so a press there starts the system's move.
pub fn moves_window(header: View, kind: &'static str) -> View {
    #[cfg(windows)]
    return header.on_press_down(move |e: &PressEvent| drag_window(kind, e.clicks));
    #[cfg(not(windows))]
    {
        let _ = kind;
        header.window_drag(true)
    }
}

/// Minimize, maximize and close buttons for the window of `kind` on Windows, for a screen with
/// [`WindowSpec::own_caption`]; macOS shows the traffic lights.
pub fn window_buttons(kind: &'static str) -> Option<View> {
    #[cfg(windows)]
    {
        use crate::icons::Icon;
        use crate::kit::icon_button;
        Some(
            view()
                .flex_row()
                .flex_none()
                .gap(px(4.))
                .child(icon_button(30., || Icon::Minimize, || false, move || minimize(kind)))
                .child(icon_button(30., || Icon::Square, || false, move || toggle_maximize(kind)))
                .child(icon_button(30., || Icon::Close, || false, move || close(kind))),
        )
    }
    #[cfg(not(windows))]
    {
        let _ = kind;
        None
    }
}

/// A strip over the top edge of a screen that keeps its content below [`TITLE_BAR`]: it moves the
/// window as the title bar would.
pub fn title_bar_strip() -> View {
    view().absolute().top(px(0.)).left(px(0.)).right(px(0.)).h(px(TITLE_BAR)).window_drag(true)
}

/// What a window shows.
pub trait Screen {
    fn spec(&self) -> WindowSpec;

    /// Adjusts the options its view is made with; the view's channel is `options.host`.
    fn options(&self, _options: &mut AppOptions) {}

    /// Registers native components and loads the root into `view`. `host` is the view's channel
    /// to its engine: events sent on it reach the root's `on_host_event` listeners.
    fn load(&self, view: &AppView, host: &HostChannel);

    /// The window closed.
    fn closed(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_marin_floated_is_not_shown_as_pinned_and_stops_when_nothing_hides_it() {
        set_auto_on_top("test-guide", true);
        set_auto_on_top("test-library", true);
        assert!(floats("test-guide") && !on_top("test-guide"));
        assert_eq!(chosen_on_top("test-guide"), None);
        release_auto(|kind| kind != "test-guide");
        assert!(!floats("test-guide"));
        assert!(floats("test-library"), "a pinned window still hides it");
    }

    #[test]
    fn a_pinned_window_keeps_floating_when_the_automatic_float_ends() {
        set_default_on_top("test-plugin", true);
        set_auto_on_top("test-plugin", true);
        set_auto_on_top("test-plugin", false);
        assert!(floats("test-plugin") && on_top("test-plugin"));
    }

    #[test]
    fn a_choice_replaces_the_automatic_float() {
        set_auto_on_top("test-settings", true);
        set_on_top("test-settings", true);
        assert!(on_top("test-settings"));
        set_on_top("test-settings", false);
        assert!(!floats("test-settings"));
    }
}
