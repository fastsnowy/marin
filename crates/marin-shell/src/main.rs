//! marin on Native Shell: the player and its windows drawn by nsh's AppKit (macOS) or Win32
//! (Windows) backend, with the video in a native component (Metal on macOS, Direct2D on Windows).
//!
//! Usage: `marin [--out DIR] [--file] FILE.ts`, or
//! `marin [--out DIR] --mirakurun URL [--service NAME_OR_ID]`, where URL is a Mirakurun
//! (`http://host:40772`) or an EDCB (`tcp://host:4510`). With neither, it plays the saved server,
//! or opens the setup window when there is none or it does not answer.
//! `--settings PAGE` opens a settings page over the player; `--install-plugin DIR|OWNER/REPO`
//! installs a built plugin folder (developer mode) or opens the GitHub release install prompt;
//! `--no-plugins` starts in safe mode without loading plugins; `--kit` opens the component kit;
//! `--bars FILE.ts` checks the video shader's colours (macOS); `--filters FILE.json` turns on
//! native filters (`FilterSpec[]`) without a plugin.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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
mod log;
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
#[cfg(all(any(target_os = "macos", windows), feature = "js"))]
mod update;
#[cfg(any(target_os = "macos", windows))]
mod windows;

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    eprintln!("marin runs on macOS and Windows only");
}

#[cfg(any(target_os = "macos", windows))]
fn main() -> std::process::ExitCode {
    use std::time::Instant;

    use marin_player_core::player::file_window_title;
    use marin_player_core::state;

    use start::{Mode, Start};

    let _log = log::init();
    let launched = Instant::now();
    let args = match start::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            log::fatal(&e);
            return std::process::ExitCode::FAILURE;
        }
    };
    match &args.mode {
        #[cfg(target_os = "macos")]
        Mode::Bars(path) => return bars::check(path),
        #[cfg(not(target_os = "macos"))]
        Mode::Bars(_) => {
            log::fatal("--bars runs on macOS only");
            return std::process::ExitCode::FAILURE;
        }
        _ => {}
    }
    #[cfg(feature = "js")]
    std::thread::spawn(update::remove_leftovers);
    let settings = state::load_settings();
    theme::set_ui_font(settings.ui_font.as_deref());
    capture::set_out(args.out.clone());
    windows::init();
    #[cfg(feature = "js")]
    {
        plugins::set_disabled(args.no_plugins);
        if !args.no_plugins {
            plugins::init_views();
        }
    }
    match args.mode {
        Mode::Kit => windows::open(kit_demo::KitScreen),
        _ => match start::start(&args, &settings, launched) {
            Ok(Start::Play(origin)) => {
                let title = match &origin {
                    core::Origin::File(path) => file_window_title(path),
                    core::Origin::Recorded(program) => format!("{} - marin", program.title),
                    core::Origin::Live(live) if !live.service.name.is_empty() => format!("{} - marin", live.service.name),
                    core::Origin::Live(_) => "marin".into(),
                };
                let core = core::spawn(origin, settings, launched);
                #[cfg(feature = "js")]
                if let Some(path) = &args.filters
                    && let Err(e) = filters::load(path).and_then(|specs| core.set_filters("cli", specs).map_err(|e| e.join("; ")))
                {
                    log::fatal(&format!("--filters: {e}"));
                    return std::process::ExitCode::FAILURE;
                }
                #[cfg(feature = "js")]
                if !args.no_plugins {
                    plugins::init(core.clone(), args.install_plugin.as_deref());
                }
                #[cfg(feature = "js")]
                update::check_at_start(core.clone());
                #[cfg(feature = "js")]
                let repo = (!args.no_plugins && args.install_plugin.as_deref().is_some_and(plugins::is_repo))
                    .then_some(crate::settings::model::Category::Plugins);
                #[cfg(not(feature = "js"))]
                let repo = None;
                if let Some(page) = args.settings.as_deref().and_then(crate::settings::model::Category::parse).or(repo) {
                    crate::settings::open(core.clone(), page);
                }
                windows::open(player::PlayerScreen::new(core, title));
            }
            Ok(Start::Setup(error)) => windows::open(setup::SetupScreen::new(error, launched)),
            Err(e) => {
                log::fatal(&e);
                return std::process::ExitCode::FAILURE;
            }
        },
    }
    windows::run();
    core::shutdown();
    state::flush();
    #[cfg(feature = "js")]
    update::finish();
    std::process::ExitCode::SUCCESS
}

