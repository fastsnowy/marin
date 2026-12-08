//! The UI-independent player: settings, playback state, tuning, timeshift, recording and the
//! programme feed.

pub mod app_state;
pub mod command;
pub mod enrich;
pub mod feed;
pub mod guide_grid;
pub mod jst;
pub mod keymap;
pub mod library;
pub mod meter;
pub mod model;
pub mod picker;
pub mod playback;
pub mod player;
pub mod plugin_bridge;
pub mod plugin_ui;
pub mod plugins;
pub mod prefs;
pub mod record;
pub mod state;
pub mod text;
pub mod timeshift;
pub mod tracks;
pub mod tune;
pub mod ui_plugins;

/// Process-wide Tokio runtime shared by Mirakurun REST, logo, guide feed, and stream tasks.
///
/// Keeping one long-lived runtime avoids dropping a temporary `current_thread` runtime while
/// `reqwest::Client`'s connection pool still holds idle keep-alive connections tied to that
/// runtime's I/O reactor (which caused intermittent first-launch stream failures and hangs).
pub fn tokio_runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("marin-tokio")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}
