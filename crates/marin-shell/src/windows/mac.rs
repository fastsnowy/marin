//! The macOS windows: AppKit windows with full-size content under a transparent title bar.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use nsh_platform_macos::{AppOptions, AppView};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameDarkAqua, NSApplication, NSApplicationActivationPolicy, NSBackingStoreType,
    NSButton, NSColor, NSCursor, NSEvent, NSEventModifierFlags, NSEventType, NSFloatingWindowLevel, NSImage, NSLayoutAttribute, NSMenu,
    NSMenuItem, NSNormalWindowLevel, NSOpenPanel, NSScreen, NSTitlebarAccessoryViewController, NSWindow, NSWindowDelegate,
    NSWindowLevel, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use super::place::{Desk, Frame};
use super::{ON_TOP_EVENT, Screen, floats, on_top, set_auto_on_top};

struct Entry {
    kind: &'static str,
    keeps_app: bool,
    window: Retained<NSWindow>,
    view: Rc<AppView>,
    screen: Box<dyn Screen>,
    font: u64,
    /// The pin button in a standard title bar.
    pin: Option<Retained<NSButton>>,
    _delegate: Retained<Delegate>,
}

thread_local! {
    static WINDOWS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static MENU_TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
}

pub fn init() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    // The screens are dark: in the light appearance selected text, context menus and file panels
    // would not match them.
    app.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
    app.setMainMenu(Some(&main_menu(mtm)));
}

/// The menu bar. A text field takes the editing keys (⌘C, ⌘V, ...) only as key equivalents of a
/// menu. Any other key here would shadow a shortcut the user can assign (`crate::keys`).
fn main_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let item = |title: &str, action: Option<Sel>, key: &str| unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), action, &NSString::from_str(key))
    };
    let submenu = |title: &str, items: &[Retained<NSMenuItem>]| {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
        items.iter().for_each(|i| menu.addItem(i));
        let head = item(title, None, "");
        head.setSubmenu(Some(&menu));
        head
    };
    let hide_others = item("ほかを隠す", Some(sel!(hideOtherApplications:)), "h");
    hide_others.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Option);
    let redo = item("やり直す", Some(sel!(redo:)), "Z");
    redo.setKeyEquivalentModifierMask(NSEventModifierFlags::Command | NSEventModifierFlags::Shift);
    let quit = item("marin を終了", Some(sel!(quitMarin:)), "q");
    let target = Target::new(mtm, "");
    unsafe { quit.setTarget(Some(&target)) };
    // A menu item holds its target weakly.
    MENU_TARGET.set(Some(target));

    let bar = NSMenu::new(mtm);
    bar.addItem(&submenu(
        "marin",
        &[
            item("marin を隠す", Some(sel!(hide:)), "h"),
            hide_others,
            item("すべてを表示", Some(sel!(unhideAllApplications:)), ""),
            NSMenuItem::separatorItem(mtm),
            quit,
        ],
    ));
    bar.addItem(&submenu(
        "編集",
        &[
            item("取り消す", Some(sel!(undo:)), "z"),
            redo,
            NSMenuItem::separatorItem(mtm),
            item("カット", Some(sel!(cut:)), "x"),
            item("コピー", Some(sel!(copy:)), "c"),
            item("ペースト", Some(sel!(paste:)), "v"),
            item("すべてを選択", Some(sel!(selectAll:)), "a"),
        ],
    ));
    bar
}

pub fn run() {
    NSApplication::sharedApplication(MainThreadMarker::new().expect("main thread")).run();
    close_all();
}

/// Opens `screen` in a new window and brings it forward. Main thread only.
pub fn open(screen: impl Screen + 'static) {
    let mtm = MainThreadMarker::new().expect("windows open on the main thread");
    let spec = screen.spec();
    let mut options = AppOptions { size: (spec.size.0 as i32, spec.size.1 as i32), ..AppOptions::default() };
    screen.options(&mut options);
    let host = options.host.clone();
    let view = AppView::new(mtm, options);
    screen.load(&view, &host);
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(spec.size.0, spec.size.1));
    let mut style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
    if !spec.standard_title_bar {
        style |= NSWindowStyleMask::FullSizeContentView;
    }
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false)
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitlebarAppearsTransparent(!spec.standard_title_bar);
    if spec.hidden_title {
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    }
    window.setTitle(&NSString::from_str(&spec.title));
    window.setContentMinSize(NSSize::new(spec.min_size.0, spec.min_size.1));
    window.setContentView(Some(&view.view()));
    match desk(spec.kind, floats) {
        Some(desk) if !spec.keeps_app => settle(spec.kind, &window, &desk),
        _ => window.center(),
    }
    let delegate = Delegate::new(mtm);
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    let pin = spec.standard_title_bar.then(|| add_pin_button(mtm, &window, spec.kind));
    window.setLevel(level(spec.kind));
    window.makeKeyAndOrderFront(None);
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
    WINDOWS.with_borrow_mut(|w| {
        w.push(Entry { kind: spec.kind, keeps_app: spec.keeps_app, window, view, screen: Box::new(screen), font: crate::theme::follow_ui_font(&host), pin, _delegate: delegate })
    });
}

fn with<R>(kind: &str, f: impl FnOnce(&NSWindow) -> R) -> Option<R> {
    let window = WINDOWS.with_borrow(|w| w.iter().find(|e| e.kind == kind).map(|e| e.window.clone()))?;
    Some(f(&window))
}

#[cfg_attr(not(feature = "js"), allow(dead_code))]
pub fn view_of(kind: &str) -> Option<Rc<AppView>> {
    WINDOWS.with_borrow(|w| w.iter().find(|e| e.kind == kind).map(|e| e.view.clone()))
}

/// Brings the window of `kind` forward, from under a floating window too; false when none is open.
pub fn raise(kind: &'static str) -> bool {
    with(kind, |w| {
        if let Some(desk) = desk(kind, floats)
            && !floats(kind)
            && desk.hides(frame(w.frame()))
        {
            settle(kind, w, &desk);
        }
        w.makeKeyAndOrderFront(None);
    })
    .is_some()
}

/// `rect` (AppKit's `y` grows upwards) as a [`Frame`].
fn frame(rect: NSRect) -> Frame {
    Frame { x: rect.origin.x, y: -(rect.origin.y + rect.size.height), w: rect.size.width, h: rect.size.height }
}

/// Whether a pinned window hides the window of `kind`.
pub(super) fn is_hidden(kind: &'static str) -> bool {
    with(kind, |w| desk(kind, on_top).is_some_and(|d| d.hides(frame(w.frame())))).unwrap_or(false)
}

/// The desktop the window of `kind` opens on, while the player's (or the setup's) is on it, with
/// the other windows `floating` says are above it.
fn desk(kind: &str, floating: impl Fn(&str) -> bool) -> Option<Desk> {
    let open = WINDOWS.with_borrow(|w| w.iter().filter(|e| e.kind != kind).map(|e| (e.kind, e.keeps_app, e.window.clone())).collect::<Vec<_>>());
    let shown = |w: &NSWindow| w.isVisible() && !w.isMiniaturized() && !w.styleMask().contains(NSWindowStyleMask::FullScreen);
    let open: Vec<_> = open.into_iter().filter(|(_, _, w)| shown(w)).collect();
    let (_, _, player) = open.iter().find(|(_, keeps_app, _)| *keeps_app)?;
    let screen = player.screen().or_else(|| NSScreen::mainScreen(MainThreadMarker::from(&**player)))?;
    Some(Desk {
        area: frame(screen.visibleFrame()),
        player: frame(player.frame()),
        floating: open.iter().filter(|(kind, _, _)| floating(kind)).map(|(_, _, w)| frame(w.frame())).collect(),
        others: open.iter().map(|(_, _, w)| frame(w.frame())).collect(),
        header: f64::from(super::TITLE_BAR),
    })
}

/// Moves `window` to its place on `desk`, or floats it where every place is under a floating one.
fn settle(kind: &'static str, window: &NSWindow, desk: &Desk) {
    let size = window.frame().size;
    let at = desk.place((size.width, size.height));
    window.setFrame_display(NSRect::new(NSPoint::new(at.x, -(at.y + at.h)), NSSize::new(at.w, at.h)), false);
    set_auto_on_top(kind, desk.hides(at));
}

/// Puts the pin button at the right end of `window`'s title bar.
fn add_pin_button(mtm: MainThreadMarker, window: &NSWindow, kind: &'static str) -> Retained<NSButton> {
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("pin"), Some(&NSString::from_str(PIN_LABEL)));
    let target = Target::new(mtm, kind);
    let button = match image {
        Some(image) => unsafe { NSButton::buttonWithImage_target_action(&image, Some(&target), Some(sel!(togglePin:)), mtm) },
        None => unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str("固定"), Some(&target), Some(sel!(togglePin:)), mtm) },
    };
    button.setBordered(false);
    button.setToolTip(Some(&NSString::from_str(PIN_LABEL)));
    button.setFrameSize(NSSize::new(32., f64::from(super::TITLE_BAR)));
    show_pin(&button, on_top(kind));
    let accessory = PinAccessory::new(mtm, target);
    accessory.setLayoutAttribute(NSLayoutAttribute::Right);
    accessory.setView(&button);
    window.addTitlebarAccessoryViewController(&accessory);
    button
}

const PIN_LABEL: &str = "最前面に固定";

fn show_pin(button: &NSButton, on: bool) {
    let symbol = NSString::from_str(if on { "pin.fill" } else { "pin" });
    if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&symbol, Some(&NSString::from_str(PIN_LABEL))) {
        button.setImage(Some(&image));
    }
    let [r, g, b, a] = (if on { crate::theme::ACCENT } else { crate::theme::TEXT_2 }).to_be_bytes().map(|v| f64::from(v) / 255.);
    button.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)));
}

pub fn close(kind: &'static str) {
    on_main(move || {
        with(kind, |w| w.close());
    });
}

pub fn on_main(f: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(f);
}

pub fn set_title(kind: &'static str, title: String) {
    on_main(move || {
        with(kind, |w| w.setTitle(&NSString::from_str(&title)));
    });
}

/// Gives the window of `kind` its level and shows it on its pin button.
pub(super) fn apply_on_top(kind: &'static str) {
    let on = on_top(kind);
    with(kind, |w| {
        if !w.styleMask().contains(NSWindowStyleMask::FullScreen) {
            w.setLevel(level(kind));
        }
    });
    WINDOWS.with_borrow(|w| {
        let Some(e) = w.iter().find(|e| e.kind == kind) else { return };
        match &e.pin {
            Some(button) => show_pin(button, on),
            None => {
                let _ = e.view.host().send(ON_TOP_EVENT, on.into());
            }
        }
    });
}

/// AppKit takes only windows at the normal level into full screen, so a floating window leaves
/// its level while there.
pub fn toggle_fullscreen(kind: &'static str) {
    on_main(move || {
        with(kind, |w| {
            if !w.styleMask().contains(NSWindowStyleMask::FullScreen) {
                w.setLevel(NSNormalWindowLevel);
            }
            w.toggleFullScreen(None);
        });
    });
}

fn level(kind: &str) -> NSWindowLevel {
    if floats(kind) { NSFloatingWindowLevel } else { NSNormalWindowLevel }
}

pub fn hide_cursor_until_moved() {
    on_main(|| NSCursor::setHiddenUntilMouseMoves(true));
}

/// Asks for a `.ts` file; `picked` hears it (on the main thread) unless the user cancels.
pub fn pick_ts_file(picked: impl FnOnce(PathBuf) + Send + 'static) {
    on_main(move || {
        let mtm = MainThreadMarker::new().expect("main queue");
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        let types = NSArray::from_retained_slice(&[NSString::from_str("ts"), NSString::from_str("m2ts")]);
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&types));
        panel.setMessage(Some(&NSString::from_str("MPEG-TS ファイルを選択")));
        if panel.runModal() != 1 {
            return;
        }
        if let Some(path) = panel.URLs().firstObject().and_then(|u| u.path()) {
            picked(path.to_string().into());
        }
    });
}

fn closing(window: &NSWindow) {
    let entry = WINDOWS.with_borrow_mut(|w| {
        let i = w.iter().position(|e| std::ptr::eq(&*e.window, window))?;
        Some(w.remove(i))
    });
    let Some(entry) = entry else { return };
    let keeps_app = entry.keeps_app;
    set_auto_on_top(entry.kind, false);
    teardown(entry);
    let running = WINDOWS.with_borrow(|w| w.iter().any(|e| e.keeps_app));
    if keeps_app && !running {
        close_all();
        let mtm = MainThreadMarker::from(window);
        let app = NSApplication::sharedApplication(mtm);
        app.stop(None);
        // `stop:` only exits `run()` after another event is dequeued; post a synthetic event so
        // `windows::run()` returns immediately for clean shutdown in `main()`.
        if let Some(event) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            0,
            0,
            0,
        ) {
            app.postEvent_atStart(&event, true);
        }
    }
}

fn teardown(entry: Entry) {
    crate::theme::unfollow_ui_font(entry.font);
    entry.view.stop();
    entry.screen.closed();
}

/// Closes every window still open, so that each screen stops before `run()` returns.
fn close_all() {
    let open = WINDOWS.with_borrow(|w| w.iter().map(|e| e.window.clone()).collect::<Vec<_>>());
    for window in open {
        // `windowWillClose:` arrives synchronously and removes the entry in `closing`.
        window.close();
    }
    for entry in WINDOWS.take() {
        teardown(entry);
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

        #[unsafe(method(windowDidExitFullScreen:))]
        fn did_exit_full_screen(&self, notification: &NSNotification) {
            if let Some(window) = notification.object().and_then(|o| o.downcast::<NSWindow>().ok())
                && let Some(kind) = WINDOWS.with_borrow(|w| w.iter().find(|e| std::ptr::eq(&*e.window, &*window)).map(|e| e.kind))
            {
                window.setLevel(level(kind));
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

define_class!(
    /// The target of the app's own menu items and of the pin button of the window of its kind.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MarinActionTarget"]
    #[ivars = &'static str]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(togglePin:))]
        fn toggle_pin(&self, _sender: Option<&AnyObject>) {
            super::toggle_on_top(self.ivars());
        }

        /// Quits by closing the windows, so that `run()` returns to `main()`; `terminate:` would
        /// exit the process there, cutting off a recording.
        #[unsafe(method(quitMarin:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            on_main(close_all);
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, _item: &NSMenuItem) -> bool {
            // A file panel's own loop would take the stop meant for `run()`.
            NSApplication::sharedApplication(self.mtm()).modalWindow().is_none()
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker, kind: &'static str) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(kind);
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    /// Holds the pin button's target, which the button does not retain.
    #[unsafe(super(NSTitlebarAccessoryViewController))]
    #[thread_kind = MainThreadOnly]
    #[name = "MarinPinAccessory"]
    #[ivars = Retained<Target>]
    struct PinAccessory;
);

impl PinAccessory {
    fn new(mtm: MainThreadMarker, target: Retained<Target>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(target);
        unsafe { msg_send![super(this), init] }
    }
}
