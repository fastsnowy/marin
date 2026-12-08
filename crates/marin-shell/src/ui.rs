//! The nsh side: the window hosting an `AppView`, and the Rust root that lays the video out with an
//! overlay bar above it. nsh calls stay in this module.

use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Duration;

use nsh_core::prelude::*;
use nsh_platform_macos::objc2::{MainThreadMarker, MainThreadOnly};
use nsh_platform_macos::objc2::rc::Retained;
use nsh_platform_macos::objc2_app_kit::{NSBackingStoreType, NSWindow, NSWindowStyleMask};
use nsh_platform_macos::objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use nsh_platform_macos::{AppOptions, AppView, Root};

use crate::video::{Screen, VideoComponent};

pub const VIDEO: &str = "marin-video";

/// Runs on the main thread when the overlay button is pressed (handlers run on nsh's engine thread).
static ON_BUTTON: OnceLock<fn()> = OnceLock::new();

#[component]
pub fn Shell() -> impl IntoElement {
    let ticks = signal(0u64);
    set_interval(Duration::from_millis(16), move || ticks.update(|t| *t += 1));
    view()
        .size_full()
        .bg(rgb(0x000000))
        .child(native(VIDEO).absolute().inset_0())
        .child(
            view()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .bottom(px(0.0))
                .h(px(56.0))
                .bg(rgba(0x00000099))
                .flex_row()
                .items_center()
                .gap_4()
                .px(px(16.0))
                .child(
                    view()
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(6.0))
                        .bg(rgba(0xffffff33))
                        .on_press(move |_: &PressEvent| {
                            println!("overlay: button pressed");
                            if let Some(f) = ON_BUTTON.get().copied() {
                                dispatch2::DispatchQueue::main().exec_async(f);
                            }
                        })
                        .child(text("一時停止").text_color(rgb(0xffffff))),
                )
                .child(text(move || format!("counter {}", ticks.get())).text_color(rgb(0xffffff))),
        )
}

/// Opens the window with the nsh view and the video component. Keep both alive while it shows.
pub fn open(mtm: MainThreadMarker, screen: std::sync::Arc<Screen>, on_button: fn()) -> (Retained<NSWindow>, Rc<AppView>) {
    let _ = ON_BUTTON.set(on_button);
    let view = AppView::new(mtm, AppOptions::default());
    view.register_component(VIDEO, Rc::new(move |_| Box::new(VideoComponent::new(mtm, screen.clone()))));
    view.load(Root::of::<Shell>().into());
    let rect = NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(1280.0, 720.0));
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false)
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("marin-shell"));
    window.setContentView(Some(&view.view()));
    window.makeKeyAndOrderFront(None);
    (window, view)
}
