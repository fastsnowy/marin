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
    /// Windows the caption bar always shows it.
    #[cfg_attr(windows, allow(dead_code))]
    pub hidden_title: bool,
    /// The content starts below an opaque title bar instead of running under a transparent one
    /// (macOS), for content that does not keep clear of it, such as a plugin's.
    #[cfg_attr(windows, allow(dead_code))]
    pub standard_title_bar: bool,
}

/// The height of the transparent title bar every screen's content runs under on macOS (nsh lays
/// out and hit-tests the view as filling the whole window). Screens keep their controls below it.
pub const TITLE_BAR: f32 = if cfg!(target_os = "macos") { 28. } else { 0. };

/// Marks `header` as where a press moves the window on macOS, where nsh's view takes every press
/// under the title bar. Its buttons and fields stay interactive. On Windows the caption strip
/// above the view moves the window.
pub fn moves_window(header: View) -> View {
    header.window_drag(cfg!(target_os = "macos"))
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
