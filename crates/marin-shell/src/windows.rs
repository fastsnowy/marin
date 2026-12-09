//! The app's windows: each an AppKit window holding one nsh `AppView` that runs a [`Screen`].
//! A screen lives in its own module and opens with [`open`]; the run ends when the last window
//! that keeps the app ([`WindowSpec::keeps_app`]) closes.

use std::cell::RefCell;
use std::rc::Rc;

use nsh_engine::HostChannel;
use nsh_platform_macos::{AppOptions, AppView};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

/// How a screen's window opens.
pub struct WindowSpec {
    /// Names the screen, so it can be found again ([`with`]).
    pub kind: &'static str,
    pub title: String,
    pub size: (f64, f64),
    pub min_size: (f64, f64),
    /// The run ends when the last such window closes.
    pub keeps_app: bool,
    /// The title is not drawn: the screen shows what plays there itself, as the player does.
    pub hidden_title: bool,
}

/// The height of the transparent title bar every screen's content runs under (nsh lays out and
/// hit-tests the view as filling the whole window). Screens keep their controls below it.
pub const TITLE_BAR: f32 = 28.;

/// What a window shows.
pub trait Screen {
    fn spec(&self) -> WindowSpec;

    /// Registers native components and loads the root into `view`. `host` is the view's channel
    /// to its engine: events sent on it reach the root's `on_host_event` listeners.
    fn load(&self, view: &AppView, host: &HostChannel);

    /// The window closed.
    fn closed(&self) {}
}

struct Entry {
    kind: &'static str,
    keeps_app: bool,
    window: Retained<NSWindow>,
    view: Rc<AppView>,
    screen: Box<dyn Screen>,
    _delegate: Retained<Delegate>,
}

thread_local! {
    static WINDOWS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

/// Opens `screen` in a new window and brings it forward.
pub fn open(mtm: MainThreadMarker, screen: impl Screen + 'static) {
    let spec = screen.spec();
    let host = HostChannel::new();
    let view = AppView::new(mtm, AppOptions { host: host.clone(), size: (spec.size.0 as i32, spec.size.1 as i32), ..AppOptions::default() });
    screen.load(&view, &host);
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(spec.size.0, spec.size.1));
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false)
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitlebarAppearsTransparent(true);
    if spec.hidden_title {
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    }
    window.setTitle(&NSString::from_str(&spec.title));
    window.setContentMinSize(NSSize::new(spec.min_size.0, spec.min_size.1));
    window.setContentView(Some(&view.view()));
    window.center();
    let delegate = Delegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    window.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    WINDOWS.with_borrow_mut(|w| {
        w.push(Entry { kind: spec.kind, keeps_app: spec.keeps_app, window, view, screen: Box::new(screen), _delegate: delegate })
    });
}

/// Runs `f` with the window of `kind`, if one is open.
pub fn with<R>(kind: &str, f: impl FnOnce(&NSWindow) -> R) -> Option<R> {
    let window = WINDOWS.with_borrow(|w| w.iter().find(|e| e.kind == kind).map(|e| e.window.clone()))?;
    Some(f(&window))
}

/// Closes the window of `kind`, if one is open.
pub fn close(kind: &str) {
    with(kind, |w| w.close());
}

/// Runs `f` on the main thread, from any thread.
pub fn on_main(f: impl FnOnce(MainThreadMarker) + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(move || f(MainThreadMarker::new().expect("main queue")));
}

fn closing(window: &NSWindow) {
    let entry = WINDOWS.with_borrow_mut(|w| {
        let i = w.iter().position(|e| std::ptr::eq(&*e.window, window))?;
        Some(w.remove(i))
    });
    let Some(entry) = entry else { return };
    entry.view.stop();
    entry.screen.closed();
    let running = WINDOWS.with_borrow(|w| w.iter().any(|e| e.keeps_app));
    if entry.keeps_app && !running {
        let mtm = MainThreadMarker::from(window);
        NSApplication::sharedApplication(mtm).terminate(None);
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MarinWindowDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, notification: &NSNotification) {
            if let Some(window) = notification.object().and_then(|o| o.downcast::<NSWindow>().ok()) {
                closing(&window);
            }
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}
