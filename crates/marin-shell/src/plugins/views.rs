//! Plugin panels and overlays, each its own nsh `AppView` and VM (`Plugin::open_view`), placed by
//! the shell over a window's view: a panel in the body of the player's or the capture window's
//! drawer, the overlays over the player's whole video. Main thread only, except the
//! `open`/`close`/`reload` entry points, which hop there.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use marin_plugins::api::Place;
use marin_plugins::{Plugin, Surface, View};

use super::host;
use crate::windows::{self, AppView};

/// Where a drawer's body is, in points from its window view's edges.
#[derive(Clone, Copy)]
pub struct Body {
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
    pub width: f64,
}

/// The player's drawer floats over the video; its header is drawn by the player above `top`.
pub const PLAYER_BODY: Body = Body { right: 13., top: 64. + 53., bottom: 89., width: 338. };
/// The capture window's drawer is a column on its right, under the top bar and the drawer's
/// header.
pub const CAPTURE_BODY: Body = Body { right: 0., top: 45. + 53., bottom: 0., width: 340. };

pub(super) fn kind(place: Place) -> &'static str {
    match place {
        Place::Player => crate::player::KIND,
        Place::Capture => crate::capture::KIND,
    }
}

fn body(place: Place) -> Body {
    match place {
        Place::Player => PLAYER_BODY,
        Place::Capture => CAPTURE_BODY,
    }
}

struct Mount {
    plugin: Arc<Plugin>,
    view: View,
    /// The window it is in.
    place: Place,
    app: Rc<AppView>,
    #[cfg_attr(windows, allow(dead_code))]
    frame: platform::Frame,
}

impl Mount {
    fn open(plugin: &Arc<Plugin>, surface: Surface, place: Place) -> Result<Mount, String> {
        let view = plugin.open_view(surface)?;
        let options = platform::AppOptions {
            transparent: view.transparent,
            host: view.host.clone(),
            limits: view.limits,
            data_dir: view.data_dir.clone(),
            ..platform::AppOptions::default()
        };
        let (app, frame) = platform::make(options, &view, kind(place))?;
        if let Err(e) = app.set_theme_overrides(Some(&theme())) {
            println!("plugins: theme: {e}");
        }
        app.load(view.bundle.clone().into());
        Ok(Mount { plugin: plugin.clone(), view, place, app, frame })
    }

    fn id(&self) -> &str {
        &self.plugin.manifest.id
    }

    fn close(self) {
        self.app.stop();
        platform::remove(&self);
        println!("plugins: closed {} {:?}", self.id(), self.view.surface);
    }
}

#[derive(Default)]
struct Mounted {
    panels: Vec<Mount>,
    overlays: Vec<Mount>,
}

thread_local! {
    static MOUNTED: RefCell<Mounted> = RefCell::default();
}

/// Lets plugin views import `@marin/host` next to `nsh/base`. Before the first view loads.
pub fn init() {
    platform::set_ui_sets(marin_plugins::ui_sets());
}

/// Opens panel `panel` of plugin `plugin` in the drawer of the window at `place`, in place of the
/// one open there.
pub fn open_panel(place: Place, plugin: String, panel: String) {
    windows::on_main(move || {
        close_panel_now(place);
        if windows::view_of(kind(place)).is_none() {
            return;
        }
        let Some(p) = host().and_then(|h| h.plugin(&plugin)) else { return };
        match Mount::open(&p, Surface::Panel(panel.clone()), place) {
            Ok(mount) => {
                platform::place_panel(&mount, body(place));
                println!("plugins: opened {plugin} panel {panel} in {place:?}");
                MOUNTED.with_borrow_mut(|m| m.panels.push(mount));
                #[cfg(windows)]
                follow();
            }
            Err(e) => {
                println!("plugins: panel {plugin}/{panel} does not open: {e}");
                p.record_error(format!("panel {panel}: {e}"));
            }
        }
    });
}

pub fn close_panel(place: Place) {
    windows::on_main(move || close_panel_now(place));
}

fn close_panel_now(place: Place) {
    let gone = MOUNTED.with_borrow_mut(|m| m.panels.extract_if(.., |p| p.place == place).collect::<Vec<_>>());
    gone.into_iter().for_each(Mount::close);
    #[cfg(windows)]
    follow();
}

/// Runs the bundle of the panel open at `place` again, read from disk, in the same view.
pub fn reload_panel(place: Place) {
    windows::on_main(move || {
        MOUNTED.with_borrow(|m| {
            let Some(mount) = m.panels.iter().find(|p| p.place == place) else { return };
            match mount.plugin.bundle(&mount.view.surface) {
                Ok(bundle) => {
                    mount.app.load(bundle.into());
                    println!("plugins: reloaded {} {:?}", mount.id(), mount.view.surface);
                }
                Err(e) => {
                    println!("plugins: reload {}: {e}", mount.id());
                    mount.plugin.record_error(format!("reload {:?}: {e}", mount.view.surface));
                }
            }
        });
    });
}

/// Follows the plugin list: views of plugins turned off or removed close, the panels of a replaced
/// plugin open again from its new bundle, and each enabled plugin's overlays show.
pub fn sync() {
    let Some(host) = host() else { return };
    let listing = host.listing();
    let live = |mount: &Mount| {
        listing.plugins.iter().any(|p| p.enabled && p.id == mount.id()) && host.plugin(mount.id()).is_some_and(|p| Arc::ptr_eq(&p, &mount.plugin))
    };
    let (stale_panels, stale_overlays) = MOUNTED.with_borrow_mut(|m| {
        let panels: Vec<_> = m.panels.extract_if(.., |p| !live(p)).collect();
        let overlays: Vec<_> = m.overlays.extract_if(.., |o| !live(o)).collect();
        (panels, overlays)
    });
    let reopen: Vec<_> = stale_panels
        .iter()
        .filter_map(|mount| match &mount.view.surface {
            Surface::Panel(panel) => listing
                .plugins
                .iter()
                .any(|p| p.enabled && p.id == mount.id() && p.panels.iter().any(|v| &v.id == panel))
                .then(|| (mount.place, mount.id().to_owned(), panel.clone())),
            _ => None,
        })
        .collect();
    stale_panels.into_iter().chain(stale_overlays).for_each(Mount::close);
    #[cfg(windows)]
    follow();
    for (place, plugin, panel) in reopen {
        open_panel(place, plugin, panel);
    }
    if windows::view_of(crate::player::KIND).is_none() {
        return;
    }
    for item in listing.plugins.iter().filter(|p| p.enabled) {
        let Some(plugin) = host.plugin(&item.id) else { continue };
        for (id, _) in &item.overlays {
            let surface = Surface::Overlay(id.clone());
            if MOUNTED.with_borrow(|m| m.overlays.iter().any(|o| o.id() == item.id && o.view.surface == surface)) {
                continue;
            }
            match Mount::open(&plugin, surface, Place::Player) {
                Ok(mount) => {
                    platform::place_overlay(&mount);
                    println!("plugins: overlay {} {id} over the video", item.id);
                    MOUNTED.with_borrow_mut(|m| m.overlays.push(mount));
                }
                Err(e) => {
                    println!("plugins: overlay {}/{id} does not open: {e}", item.id);
                    plugin.record_error(format!("overlay {id}: {e}"));
                }
            }
        }
    }
}

/// Places the views again after a window changed size, moved or changed its z-order band, or a
/// panel opened or closed (Windows; AppKit keeps them in place itself).
#[cfg(windows)]
pub fn follow() {
    MOUNTED.with_borrow(|m| {
        m.panels.iter().for_each(|p| platform::place_panel(p, body(p.place)));
        m.overlays.iter().for_each(platform::place_overlay);
    });
}

/// marin's look as shadcn `cssVars`, so a view's `bg-background`, `text-foreground` and
/// `bg-primary` match the player's panels.
pub(super) fn theme() -> String {
    use crate::theme::{ACCENT, BORDER, FILL, FILL_ACTIVE, LIVE, SURFACE, TEXT, TEXT_2};
    let hex = |c: u32| format!("#{c:08x}");
    let vars = serde_json::json!({
        "background": hex(SURFACE), "foreground": hex(TEXT),
        "card": hex(SURFACE), "card-foreground": hex(TEXT),
        "popover": hex(SURFACE), "popover-foreground": hex(TEXT),
        "primary": hex(ACCENT), "primary-foreground": hex(0x0B0C10FF),
        "secondary": hex(FILL_ACTIVE), "secondary-foreground": hex(TEXT),
        "muted": hex(FILL), "muted-foreground": hex(TEXT_2),
        "accent": hex(FILL_ACTIVE), "accent-foreground": hex(TEXT),
        "destructive": hex(LIVE), "border": hex(BORDER), "input": hex(BORDER), "ring": hex(ACCENT),
    });
    serde_json::json!({ "cssVars": { "theme": { "radius": "0.625rem" }, "light": vars, "dark": vars } }).to_string()
}

#[cfg(target_os = "macos")]
mod platform {
    use std::rc::Rc;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSView, NSWindowOrderingMode};
    use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize};

    pub use nsh_platform_macos::{AppOptions, set_ui_sets};

    /// What the view is placed with: its own view, or for an overlay the holder around it.
    pub type Frame = Retained<NSView>;

    use super::{Body, Mount, View};
    use crate::windows::{self, AppView};

    define_class!(
        /// Holds an overlay: never the target of a click, so the player's chrome under it keeps
        /// the mouse. Overlays are for showing; their controls get no input on macOS.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "MarinPluginOverlay"]
        struct PassThrough;

        unsafe impl NSObjectProtocol for PassThrough {}

        impl PassThrough {
            #[unsafe(method(hitTest:))]
            fn hit_test(&self, _point: NSPoint) -> *mut AnyObject {
                std::ptr::null_mut()
            }
        }
    );

    pub fn make(options: AppOptions, view: &View, _owner: &str) -> Result<(Rc<AppView>, Frame), String> {
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let app = AppView::new(mtm, options);
        let frame: Retained<NSView> = if view.transparent {
            let this = PassThrough::alloc(mtm).set_ivars(());
            let holder: Retained<PassThrough> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
            let inner = app.view();
            inner.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
            holder.addSubview(&inner);
            Retained::into_super(holder)
        } else {
            app.view()
        };
        Ok((app, frame))
    }

    fn parent(mount: &Mount) -> Option<Retained<NSView>> {
        windows::view_of(super::kind(mount.place)).map(|v| v.view())
    }

    /// In the drawer's body, under its header, following the window's size.
    pub fn place_panel(mount: &Mount, body: Body) {
        let Some(parent) = parent(mount) else { return };
        let size = parent.bounds().size;
        let height = (size.height - body.top - body.bottom).max(0.);
        mount.frame.setFrame(NSRect::new(NSPoint::new(size.width - body.right - body.width, body.bottom), NSSize::new(body.width, height)));
        mount.frame.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewHeightSizable);
        parent.addSubview(&mount.frame);
    }

    /// Over the whole video, under an open panel.
    pub fn place_overlay(mount: &Mount) {
        let Some(parent) = parent(mount) else { return };
        let bounds = parent.bounds();
        mount.frame.setFrame(bounds);
        mount.frame.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        if let Some(inner) = mount.frame.subviews().firstObject() {
            inner.setFrame(NSRect::new(NSPoint::new(0., 0.), bounds.size));
        }
        let panel = super::MOUNTED.with_borrow(|m| m.panels.iter().find(|p| p.place == mount.place).map(|p| p.frame.clone()));
        match panel {
            Some(panel) => parent.addSubview_positioned_relativeTo(&mount.frame, NSWindowOrderingMode::Below, Some(&panel)),
            None => parent.addSubview(&mount.frame),
        }
    }

    pub fn remove(mount: &Mount) {
        mount.frame.removeFromSuperview();
    }
}

#[cfg(windows)]
mod platform {
    use std::rc::Rc;

    use nsh_platform_windows::windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
    use nsh_platform_windows::windows::Win32::Graphics::Gdi::{ClientToScreen, CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, RGN_ERROR, SetWindowRgn};
    use nsh_platform_windows::windows::Win32::UI::HiDpi::GetDpiForWindow;
    use nsh_platform_windows::windows::Win32::UI::WindowsAndMessaging::{
        DestroyWindow, GWL_EXSTYLE, GWLP_HWNDPARENT, GetClientRect, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IsIconic, LWA_ALPHA,
        MoveWindow, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    };

    pub use nsh_platform_windows::{AppOptions, set_ui_sets};

    /// Windows places the view's own window.
    pub type Frame = ();

    use super::{Body, Mount, View};
    use crate::windows::{self, AppView};

    fn owner(mount: &Mount) -> Option<HWND> {
        windows::hwnd_of(super::kind(mount.place))
    }

    /// A panel is a child window of the player's; an overlay a borderless, see-through popup the
    /// player's window owns (nsh composes transparency for top-level windows only), which takes
    /// no input and never activates.
    pub fn make(mut options: AppOptions, view: &View, owner: &str) -> Result<(Rc<AppView>, ()), String> {
        let owner = windows::hwnd_of(owner).ok_or("no window to place it in")?;
        if view.transparent {
            options.skip_taskbar = true;
            let app = AppView::new(None, options).map_err(|e| e.to_string())?;
            let hwnd = app.hwnd();
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
                let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                // `WS_EX_TRANSPARENT` passes the mouse to the player only on a layered window, and a
                // layered window draws nothing until it is given an opacity.
                let add = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | add.0 as isize);
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA).map_err(|e| e.to_string())?;
            }
            Ok((app, ()))
        } else {
            Ok((AppView::new(Some(owner), options).map_err(|e| e.to_string())?, ()))
        }
    }

    fn client(window: HWND) -> Option<(RECT, f64)> {
        let mut rect = RECT::default();
        unsafe { GetClientRect(window, &mut rect) }.ok()?;
        Some((rect, f64::from(unsafe { GetDpiForWindow(window) }) / 96.0))
    }

    /// Where a panel is in `owner`'s client area.
    fn panel_rect(owner: HWND, body: Body) -> Option<RECT> {
        let (rect, scale) = client(owner)?;
        let px = |pt: f64| (pt * scale).round() as i32;
        let left = rect.right - px(body.right + body.width);
        let top = windows::content_top(owner) + px(body.top);
        Some(RECT { left, top, right: left + px(body.width), bottom: (rect.bottom - px(body.bottom)).max(top) })
    }

    pub fn place_panel(mount: &Mount, body: Body) {
        let Some(owner) = owner(mount) else { return };
        let Some(r) = panel_rect(owner, body) else { return };
        unsafe {
            let _ = MoveWindow(mount.app.hwnd(), r.left, r.top, r.right - r.left, r.bottom - r.top, true);
            let _ = SetWindowPos(mount.app.hwnd(), Some(HWND_TOP), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
        }
    }

    /// Over the owner's content, in its z-order band. The popup is above every child window of its
    /// owner, so an open panel is cut out of it. Hidden while the player is minimized; its restore
    /// (`WM_SIZE`) places it again.
    pub fn place_overlay(mount: &Mount) {
        let Some(owner) = owner(mount) else { return };
        let hwnd = mount.app.hwnd();
        if unsafe { IsIconic(owner) }.as_bool() {
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            return;
        }
        let Some((rect, _)) = client(owner) else { return };
        let top = windows::content_top(owner);
        let mut origin = POINT { x: 0, y: top };
        if !unsafe { ClientToScreen(owner, &mut origin) }.as_bool() {
            return;
        }
        let (w, h) = (rect.right - rect.left, (rect.bottom - rect.top - top).max(0));
        let panel = super::MOUNTED.with_borrow(|m| m.panels.iter().any(|p| p.place == mount.place));
        let hole = panel.then(|| panel_rect(owner, super::body(mount.place))).flatten();
        let topmost = windows::is_topmost(super::kind(mount.place));
        unsafe {
            // Only on a change of band: entering it again would lift the overlay over the other
            // floating windows on every move.
            let was = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
            let (after, order) = match (was, topmost) {
                (false, true) => (Some(HWND_TOPMOST), SWP_NOACTIVATE),
                (true, false) => (Some(HWND_NOTOPMOST), SWP_NOACTIVATE),
                _ => (None, SWP_NOACTIVATE | SWP_NOZORDER),
            };
            let _ = SetWindowPos(hwnd, after, origin.x, origin.y, w, h, order);
            cut_out(hwnd, (w, h), hole.map(|r| RECT { top: r.top - top, bottom: r.bottom - top, ..r }));
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    /// Leaves `hole` out of the window of `size`; `None` shows all of it.
    fn cut_out(hwnd: HWND, size: (i32, i32), hole: Option<RECT>) {
        unsafe {
            let Some(r) = hole else {
                SetWindowRgn(hwnd, None, true);
                return;
            };
            let region = CreateRectRgn(0, 0, size.0, size.1);
            let cut = CreateRectRgn(r.left, r.top, r.right, r.bottom);
            let combined = CombineRgn(Some(region), Some(region), Some(cut), RGN_DIFF);
            let _ = DeleteObject(cut.into());
            // The window owns the region once it is set.
            if combined == RGN_ERROR || SetWindowRgn(hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }

    pub fn remove(mount: &Mount) {
        let _ = unsafe { DestroyWindow(mount.app.hwnd()) };
    }
}
