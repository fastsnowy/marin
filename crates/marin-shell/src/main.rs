//! marin on Native Shell: the player and its windows drawn by nsh's AppKit (macOS) or Win32
//! (Windows) backend, with the video in a native component (Metal on macOS, Direct2D on Windows).
//!
//! Usage: `marin-shell [--out DIR] [--file] FILE.ts`, or
//! `marin-shell [--out DIR] --mirakurun http://host:40772 [--service NAME_OR_ID]`. With neither, it
//! plays the saved Mirakurun, or opens the setup window when there is none or it does not answer.
//! `--settings PAGE` opens a settings page over the player; `--install-plugin DIR|FILE.nshpkg`
//! installs a built plugin folder (developer mode) or a signed package; `--kit` opens the component
//! kit; `--bars FILE.ts` checks the video shader's colours (macOS). `--filters FILE.json` turns on
//! native filters (`FilterSpec[]`) without a plugin.
//! Built with `legacy-plugins` (and without `js`), `--plugins DIR` enables the plugins in `DIR`
//! with marin-plugin-host's QuickJS.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// rquickjs and nsh's QuickJS export the same unprefixed `JS_*` symbols, and the linker silently
// keeps one of each, so the two must never be linked into one binary.
#[cfg(feature = "js")]
const _: () = assert!(
    !marin_player_core::LEGACY_PLUGINS && !cfg!(feature = "legacy-plugins"),
    "marin-shell's `js` cannot be built with `legacy-plugins` (marin-player-core's or its own): \
     build marin-shell in its own cargo invocation, e.g. `cargo build -p marin-shell`"
);

mod start;

#[cfg(target_os = "macos")]
mod bars;
#[cfg(any(target_os = "macos", windows))]
mod capture;
#[cfg(any(target_os = "macos", windows))]
mod core;
#[cfg(all(any(target_os = "macos", windows), feature = "js"))]
mod filters;
#[cfg(any(target_os = "macos", windows))]
mod guide;
#[cfg(any(target_os = "macos", windows))]
mod icons;
#[cfg(any(target_os = "macos", windows))]
mod keys;
#[cfg(any(target_os = "macos", windows))]
mod kit;
#[cfg(any(target_os = "macos", windows))]
mod kit_demo;
#[cfg(any(target_os = "macos", windows))]
mod library;
#[cfg(any(target_os = "macos", windows))]
mod player;
#[cfg(all(any(target_os = "macos", windows), feature = "js"))]
mod plugins;
#[cfg(any(target_os = "macos", windows))]
mod present;
#[cfg(target_os = "macos")]
mod render;
#[cfg(any(target_os = "macos", windows))]
mod settings;
#[cfg(any(target_os = "macos", windows))]
mod setup;
#[cfg(any(target_os = "macos", windows))]
mod theme;
#[cfg(target_os = "macos")]
mod video;
#[cfg(windows)]
#[path = "win/video.rs"]
mod video;
#[cfg(any(target_os = "macos", windows))]
mod windows;

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    eprintln!("marin-shell runs on macOS and Windows only");
}

#[cfg(any(target_os = "macos", windows))]
fn main() -> std::process::ExitCode {
    use std::time::Instant;

    use marin_player_core::player::file_window_title;
    use marin_player_core::state;

    use start::{Mode, Start};

    let launched = Instant::now();
    let args = match start::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("marin: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    match &args.mode {
        #[cfg(target_os = "macos")]
        Mode::Bars(path) => return bars::check(path),
        #[cfg(not(target_os = "macos"))]
        Mode::Bars(_) => {
            eprintln!("marin: --bars runs on macOS only");
            return std::process::ExitCode::FAILURE;
        }
        #[cfg(feature = "legacy-plugins")]
        Mode::Plugins(dir) => return plugins(dir),
        _ => {}
    }
    marin_capture::cleanup_stale_sink_files(marin_capture::DEFAULT_SINK_TEMP_TTL);
    let settings = state::load_settings();
    theme::set_ui_font(settings.ui_font.as_deref());
    capture::set_out(args.out.clone());
    windows::init();
    #[cfg(feature = "js")]
    plugins::init_views();
    match args.mode {
        Mode::Kit => windows::open(kit_demo::KitScreen),
        _ => match start::start(&args, &settings, launched) {
            Ok(Start::Play(origin)) => {
                let title = match &origin {
                    core::Origin::File(path) => file_window_title(path),
                    core::Origin::Mirakurun(live) if !live.service.name.is_empty() => format!("{} - marin", live.service.name),
                    core::Origin::Mirakurun(_) => "marin".into(),
                };
                let core = core::spawn(origin, settings, launched);
                #[cfg(feature = "js")]
                if let Some(path) = &args.filters
                    && let Err(e) = filters::load(path).and_then(|specs| core.set_filters("cli", specs).map_err(|e| e.join("; ")))
                {
                    eprintln!("marin: --filters: {e}");
                    return std::process::ExitCode::FAILURE;
                }
                #[cfg(feature = "js")]
                plugins::init(core.clone(), args.install_plugin.as_deref());
                #[cfg(feature = "js")]
                let package = args.install_plugin.as_deref().is_some_and(plugins::is_package).then_some(crate::settings::model::Category::Plugins);
                #[cfg(not(feature = "js"))]
                let package = None;
                if let Some(page) = args.settings.as_deref().and_then(crate::settings::model::Category::parse).or(package) {
                    crate::settings::open(core.clone(), page);
                }
                windows::open(player::PlayerScreen::new(core, title));
            }
            Ok(Start::Setup(error)) => windows::open(setup::SetupScreen::new(error, launched)),
            Err(e) => {
                eprintln!("marin: {e}");
                return std::process::ExitCode::FAILURE;
            }
        },
    }
    windows::run();
    std::process::ExitCode::SUCCESS
}

#[cfg(feature = "legacy-plugins")]
fn plugins(dir: &str) -> std::process::ExitCode {
    use marin_plugin_host::{Host, HostConfig};

    let data = std::env::temp_dir().join("marin-shell-plugin-data");
    let (host, errors) = Host::load(HostConfig::new(dir.into(), data)).expect("plugin host");
    for e in errors {
        println!("plugins: load error {e}");
    }
    let ids: Vec<_> = host.manifests().map(|m| m.id.clone()).collect();
    let mut ok = true;
    for id in ids {
        let result = host.enable(&id);
        ok &= result.is_ok();
        println!("plugins: enable {id} running={} {result:?}", host.is_running(&id));
    }
    if ok { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE }
}
