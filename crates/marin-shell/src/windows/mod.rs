//! The app's windows: each a native window holding one nsh `AppView` that runs a [`Screen`]. A
//! screen lives in its own module and opens with [`open`]; the run ends when the last window that
//! keeps the app ([`WindowSpec::keeps_app`]) closes. The window operations a screen needs
//! (title, always-on-top, full screen, a file to open) are here too, from any thread.

#[cfg(target_os = "macos")]
mod mac;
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
    /// (macOS), for content that does not keep clear of it, such as a plugin's.
    #[cfg_attr(windows, allow(dead_code))]
    pub standard_title_bar: bool,
    /// No caption strip on Windows: the screen shows its own window buttons
    /// ([`window_buttons`]) and moves the window from a header ([`moves_window`]).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub own_caption: bool,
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
