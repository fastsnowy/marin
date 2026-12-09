//! marin on Native Shell: the player and its windows drawn by nsh's AppKit backend, with the
//! video in a Metal native component.
//!
//! Usage: `marin-shell [--out DIR] [--file] FILE.ts`, or
//! `marin-shell [--out DIR] --mirakurun http://host:40772 [--service NAME_OR_ID]`. With neither, it
//! plays the saved Mirakurun, or opens the setup window when there is none or it does not answer.
//! `--kit` opens the component kit; `--bars FILE.ts` checks the video shader's colours.

mod start;

#[cfg(target_os = "macos")]
mod bars;
#[cfg(target_os = "macos")]
mod core;
#[cfg(target_os = "macos")]
mod icons;
#[cfg(target_os = "macos")]
mod keys;
#[cfg(target_os = "macos")]
mod kit;
#[cfg(target_os = "macos")]
mod kit_demo;
#[cfg(target_os = "macos")]
mod player;
#[cfg(target_os = "macos")]
mod present;
#[cfg(target_os = "macos")]
mod render;
#[cfg(target_os = "macos")]
mod setup;
#[cfg(target_os = "macos")]
mod theme;
#[cfg(target_os = "macos")]
mod video;
#[cfg(target_os = "macos")]
mod windows;

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("marin-shell runs on macOS only");
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::time::Instant;

    use marin_player_core::player::file_window_title;
    use marin_player_core::state;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    use start::{Mode, Start};

    let launched = Instant::now();
    let args = match start::parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("marin: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    if let Mode::Bars(path) = &args.mode {
        return bars::check(path);
    }
    marin_capture::cleanup_stale_sink_files(marin_capture::DEFAULT_SINK_TEMP_TTL);
    let settings = state::load_settings();
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    match args.mode {
        Mode::Kit => windows::open(mtm, kit_demo::KitScreen),
        _ => match start::start(&args, &settings, launched) {
            Ok(Start::Play(origin)) => {
                let title = match &origin {
                    core::Origin::File(path) => file_window_title(path),
                    core::Origin::Mirakurun(live) if !live.service.name.is_empty() => format!("{} - marin", live.service.name),
                    core::Origin::Mirakurun(_) => "marin".into(),
                };
                let core = core::spawn(origin, settings, launched);
                windows::open(mtm, player::PlayerScreen::new(core, title));
            }
            Ok(Start::Setup(error)) => windows::open(mtm, setup::SetupScreen::new(error, launched)),
            Err(e) => {
                eprintln!("marin: {e}");
                return std::process::ExitCode::FAILURE;
            }
        },
    }
    app.run();
    std::process::ExitCode::SUCCESS
}
