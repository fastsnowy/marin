//! A marin window with a TSX plugin's panel beside the video and its overlay above it, each in an
//! nsh `AppView` on the QuickJS engine; the video is marin-shell's `marin-video` component.
//!
//! `cargo run -p marin-plugins --example shell_demo -- <file.ts> <built plugin dir> [screenshot.png]`

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
#[path = "../../marin-shell/src/render.rs"]
mod render;
#[cfg(target_os = "macos")]
#[path = "../../marin-shell/src/video.rs"]
mod video;

/// One file's frames, as the shell's video component takes them.
#[cfg(target_os = "macos")]
struct Tap(marin_media::FrameTap<marin_media::VideoFrame>);

#[cfg(target_os = "macos")]
impl video::VideoFeed for Tap {
    fn source(&self) -> (u64, Option<marin_media::FrameTap<marin_media::VideoFrame>>) {
        (0, Some(self.0.clone()))
    }

    fn generation(&self) -> u64 {
        0
    }

    fn captions(&self) -> Option<Option<String>> {
        None
    }

    fn presented(&self, _: marin_media::Due<()>, _: std::time::Duration) {}
}

#[cfg(target_os = "macos")]
fn main() {
    use std::fs::File;
    use std::io::BufReader;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use marin_media::{Player, Selection, Startup, VideoFrame};
    use marin_plugins::{Outgoing, Plugin, State, Surface};
    use nsh_core::prelude::*;
    use nsh_platform_macos::objc2::rc::Retained;
    use nsh_platform_macos::objc2::{MainThreadMarker, MainThreadOnly};
    use nsh_platform_macos::objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSBackingStoreType, NSView, NSWindow,
        NSWindowStyleMask,
    };
    use nsh_platform_macos::objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use nsh_platform_macos::{AppOptions, AppView, Root, set_ui_sets};

    #[component]
    fn VideoRoot() -> impl IntoElement {
        view().size_full().bg(rgb(0x000000)).child(native("marin-video").absolute().inset_0())
    }

    let origin = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, plugin_dir, rest @ ..] = args.as_slice() else {
        panic!("usage: shell_demo <file.ts> <built plugin dir> [screenshot.png]");
    };
    let screenshot = rest.first().cloned();

    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    set_ui_sets(marin_plugins::ui_sets());

    let plugin = Arc::new(Plugin::open(plugin_dir.as_ref()).expect("plugin"));
    let _logic = plugin.start_headless().expect("plugin main");

    let (w, h, panel_w) = (1280.0, 720.0, 320.0);
    let frame = |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
    let content = NSView::initWithFrame(NSView::alloc(mtm), frame(0.0, 0.0, w + panel_w, h));

    let video_view = AppView::new(mtm, AppOptions::default());

    let surface_view = |surface: Surface| {
        let mount = plugin.open_view(surface).expect("view");
        let view = AppView::new(
            mtm,
            AppOptions {
                transparent: mount.transparent,
                host: mount.host.clone(),
                limits: mount.limits,
                data_dir: mount.data_dir.clone(),
                ..AppOptions::default()
            },
        );
        view.load(mount.bundle.clone().into());
        (view, mount)
    };
    let (overlay_view, _overlay_mount) = surface_view(Surface::Overlay("title".into()));
    let (panel_view, _panel_mount) = surface_view(Surface::Panel("main".into()));

    let stage = NSView::initWithFrame(NSView::alloc(mtm), frame(0.0, 0.0, w, h));
    stage.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    for v in [video_view.view(), overlay_view.view()] {
        v.setFrame(frame(0.0, 0.0, w, h));
        stage.addSubview(&v);
    }
    let panel = panel_view.view();
    panel.setFrame(frame(w, 0.0, panel_w, h));
    panel.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewHeightSizable);
    content.addSubview(&stage);
    content.addSubview(&panel);

    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable;
    let window: Retained<NSWindow> = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame(120.0, 120.0, w + panel_w, h), style, NSBackingStoreType::Buffered, false)
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("marin plugins"));
    window.setContentView(Some(&content));
    window.makeKeyAndOrderFront(None);

    let input = BufReader::new(File::open(file).expect("open input"));
    let player: Player<VideoFrame> = Player::open(input, Startup::new(origin), Selection::default(), |f| f).expect("open player");
    let _link = video::attach(&video_view, Tap(player.tap()));
    video_view.load(Root::of::<VideoRoot>().into());

    let feed = plugin.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        loop {
            feed.set_state(State {
                service: Some(marin_plugins::api::Service { name: "TEST MX1".into(), ..Default::default() }),
                title: "テスト番組 #1「はじまり」".into(),
                position_ms: Some(started.elapsed().as_millis() as f64),
                ..State::default()
            });
            for out in feed.take_outgoing() {
                if let Outgoing::Notify { plugin, text, level } = out {
                    println!("notify [{plugin}] {level:?}: {text}");
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });

    if let Some(path) = screenshot {
        let number = window.windowNumber();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            let status = std::process::Command::new("screencapture").args(["-x", "-o", &format!("-l{number}"), &path]).status();
            println!("screenshot {path}: {status:?}");
            std::process::exit(0);
        });
    }

    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    app.run();
    drop((video_view, overlay_view, panel_view, player));
}
