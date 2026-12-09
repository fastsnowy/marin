//! Spike: marin's player drawn by a Metal native component inside a Native Shell window.
//!
//! `marin-shell <file.ts>` plays the file; `marin-shell --bars <file.ts>` checks the shader's
//! colours against yuvutils on the file's first frame; `marin-shell --plugins <dir>` enables the
//! plugins in `<dir>` with marin-plugin-host's QuickJS, in the same process as nsh. On Windows the
//! video is drawn with Direct2D by the same component name, and only `marin-shell <file.ts>` runs.

#[cfg(target_os = "macos")]
mod bars;
#[cfg(any(target_os = "macos", windows))]
mod meter;
#[cfg(target_os = "macos")]
mod render;
#[cfg(any(target_os = "macos", windows))]
mod ui;
#[cfg(target_os = "macos")]
mod video;
#[cfg(windows)]
mod win;

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    eprintln!("marin-shell runs on macOS and Windows only");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    win::host::main()
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::cell::RefCell;
    use std::fs::File;
    use std::io::BufReader;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    use marin_media::{Player, Selection, Startup, VideoFrame};
    use nsh_platform_macos::objc2::MainThreadMarker;
    use nsh_platform_macos::objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    let origin = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--bars") {
        return bars::check(args.get(1).expect("usage: marin-shell --bars <file.ts>"));
    }
    #[cfg(feature = "legacy-plugins")]
    if args.first().map(String::as_str) == Some("--plugins") {
        return plugins(args.get(1).expect("usage: marin-shell --plugins <dir>"));
    }
    let Some(path) = args.first() else {
        eprintln!("usage: marin-shell <file.ts>");
        return std::process::ExitCode::FAILURE;
    };

    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

    let screen = video::screen().expect("Metal");
    let (_window, _view) = ui::open(mtm, screen.clone(), toggle_pause);

    let input = BufReader::new(File::open(path).expect("open input"));
    let player: Player<VideoFrame> =
        Player::open(input, Startup::new(origin), Selection::default(), |frame| frame).expect("open player");
    let paused = Arc::new(AtomicBool::new(false));
    let link = video::start(player.tap(), paused.clone(), screen);

    thread_local! {
        static PLAYER: RefCell<Option<(Player<VideoFrame>, Arc<AtomicBool>)>> = const { RefCell::new(None) };
    }
    fn toggle_pause() {
        PLAYER.with_borrow(|p| {
            if let Some((player, paused)) = p {
                let now = !player.is_paused();
                player.set_paused(now);
                paused.store(now, Ordering::Relaxed);
                println!("overlay: paused={now}");
            }
        });
    }
    PLAYER.set(Some((player, paused)));

    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    app.run();
    drop(link);
    std::process::ExitCode::SUCCESS
}

#[cfg(all(target_os = "macos", feature = "legacy-plugins"))]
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
