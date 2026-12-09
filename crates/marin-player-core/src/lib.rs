//! The UI-independent player: settings, playback state, tuning, timeshift, recording and the
//! programme feed.

/// Whether the rquickjs plugin host (`legacy-plugins`) is compiled in. A binary that links nsh's
/// QuickJS must not have it: both export the same `JS_*` symbols.
pub const LEGACY_PLUGINS: bool = cfg!(feature = "legacy-plugins");

#[cfg(feature = "legacy-plugins")]
pub mod app_state;
pub mod command;
#[cfg(feature = "legacy-plugins")]
pub mod enrich;
pub mod feed;
pub mod guide_grid;
pub mod jst;
pub mod keymap;
pub mod library;
pub mod logos;
pub mod meter;
pub mod model;
pub mod picker;
pub mod playback;
pub mod player;
#[cfg(feature = "legacy-plugins")]
pub mod plugin_bridge;
#[cfg(feature = "legacy-plugins")]
pub mod plugin_ui;
#[cfg(feature = "legacy-plugins")]
pub mod plugins;
pub mod prefs;
pub mod record;
pub mod state;
pub mod text;
pub mod timeshift;
pub mod tracks;
pub mod tune;
#[cfg(feature = "legacy-plugins")]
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
