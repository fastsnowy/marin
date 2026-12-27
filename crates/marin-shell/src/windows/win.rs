//! The Windows windows: top-level Win32 windows without the system's title bar. Each draws its
//! own caption strip (title, minimize, maximize, close) across the top of its client area and
//! holds the nsh view as a child below it; a screen with its own caption gets no strip. Work
//! from other threads reaches the UI thread through a hidden message-only window.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicPtr, Ordering};

use nsh_platform_windows::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use nsh_platform_windows::windows::Win32::Foundation::COLORREF;
use nsh_platform_windows::windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FW_NORMAL, FillRect, GetMonitorInfoW, HDC, HFONT, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, OUT_DEFAULT_PRECIS, PAINTSTRUCT, ScreenToClient, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};
use nsh_platform_windows::windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use nsh_platform_windows::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use nsh_platform_windows::windows::Win32::System::Ole::OleInitialize;
use nsh_platform_windows::windows::Win32::UI::Controls::WM_MOUSELEAVE;
use nsh_platform_windows::windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
};
use nsh_platform_windows::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_LBUTTON,
};
use nsh_platform_windows::windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use nsh_platform_windows::windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use nsh_platform_windows::windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_STYLE, GetClientRect, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, HTCAPTION, HTCLIENT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_MESSAGE, HWND_NOTOPMOST, HWND_TOP,
    HWND_TOPMOST, IDC_ARROW, IsChild, IsIconic, IsWindowVisible, IsZoomed, LoadCursorW, LoadIconW, MINMAXINFO, MSG, MoveWindow, NCCALCSIZE_PARAMS, PostMessageW,
    PostQuitMessage, RegisterClassW, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOVE, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCHITTEST,
    WM_NCLBUTTONDOWN, WM_PAINT, WM_SIZE, WNDCLASSW, WS_CAPTION, WS_CLIPCHILDREN, WS_MAXIMIZE, WS_OVERLAPPEDWINDOW, WindowFromPoint,
};
use nsh_platform_windows::windows::core::{HSTRING, PCWSTR, w};
use nsh_platform_windows::{AppOptions, AppView};

use super::place::{Desk, Frame};
use super::{ON_TOP_EVENT, Screen, floats, on_top, set_auto_on_top};

const CLASS: PCWSTR = w!("MarinShell");
const MSG_CLASS: PCWSTR = w!("MarinShellMsg");

/// The caption strip's height and a caption button's width, in points.
const CAPTION_H: f64 = 32.;
const BUTTON_W: f64 = 46.;

/// The caption's colors, as `0x00BBGGRR`.
const CAPTION_BG: COLORREF = COLORREF(0x00100C0B);
const CAPTION_TEXT: COLORREF = COLORREF(0x00F7F5F5);
const CAPTION_TEXT_INACTIVE: COLORREF = COLORREF(0x00908A8A);
const BUTTON_HOVER: COLORREF = COLORREF(0x002A2524);
const BUTTON_PRESSED: COLORREF = COLORREF(0x00363130);
const CLOSE_HOVER: COLORREF = COLORREF(0x001C2BC4);
const CLOSE_PRESSED: COLORREF = COLORREF(0x001824A8);
const WHITE: COLORREF = COLORREF(0x00FFFFFF);
/// `theme::ACCENT`.
const PINNED: COLORREF = COLORREF(0x00FFB23D);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Pin,
    Minimize,
    Maximize,
    Close,
}

impl Button {
    /// Ordered from the right edge. The pin is only on a [`super::WindowSpec::standard_title_bar`].
    const ALL: [Button; 4] = [Button::Close, Button::Maximize, Button::Minimize, Button::Pin];

    /// Segoe MDL2 Assets glyph.
    fn glyph(self, zoomed: bool, pinned: bool) -> u16 {
        match self {
            Button::Pin if pinned => 0xE840,
            Button::Pin => 0xE718,
            Button::Minimize => 0xE921,
            Button::Maximize if zoomed => 0xE923,
            Button::Maximize => 0xE922,
            Button::Close => 0xE8BB,
        }
    }
}

static MSG_WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

struct Entry {
    kind: &'static str,
    keeps_app: bool,
    window: HWND,
    view: Rc<AppView>,
    screen: Box<dyn Screen>,
    font: u64,
    /// Minimum client area, in points.
    min_size: (f64, f64),
    own_caption: bool,
    /// Whether the caption strip has the pin button.
    pin: bool,
    /// Style and frame restored when leaving full screen.
    restore: Option<(isize, RECT)>,
    hover: Option<Button>,
    pressed: Option<Button>,
    active: bool,
}

thread_local! {
    static WINDOWS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

/// Prepares the process before its first window: DPI awareness, OLE, the window classes, and the
/// message-only window used by [`on_main`].
pub fn init() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        OleInitialize(None).expect("OleInitialize");
        let instance = GetModuleHandleW(None).expect("module handle").into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            // Resource 1 of the exe (assets/marin.rc), shown by the taskbar and Alt+Tab.
            hIcon: LoadIconW(Some(instance), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).expect("cursor"),
            lpszClassName: CLASS,
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&wc), 0, "RegisterClassW");
        let msg_wc = WNDCLASSW {
            lpfnWndProc: Some(msg_window_proc),
            hInstance: instance,
            lpszClassName: MSG_CLASS,
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&msg_wc), 0, "RegisterClassW(msg)");
        // Message-only window ensures `on_main` callbacks are dispatched even during Win32 modal
        // loops (window move/resize, menus, file dialogs), which drop thread messages.
        let msg_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            MSG_CLASS,
            PCWSTR::null(),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
        .expect("CreateWindowExW(msg)");
        MSG_WINDOW.store(msg_hwnd.0, Ordering::Release);
    }
}

/// Runs the message loop until the last window that keeps the app closes.
pub fn run() {
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    close_all();
    let raw = MSG_WINDOW.swap(std::ptr::null_mut(), Ordering::AcqRel);
    if !raw.is_null() {
        let _ = unsafe { DestroyWindow(HWND(raw)) };
    }
}

/// Runs `f` on the UI thread, from any thread.
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    let hwnd = MSG_WINDOW.load(Ordering::Acquire);
    if hwnd.is_null() {
        return;
    }
    let f: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
    let raw = Box::into_raw(f);
    let sent = unsafe { PostMessageW(Some(HWND(hwnd)), WM_APP, WPARAM(0), LPARAM(raw as isize)) };
    if sent.is_err() {
        drop(unsafe { Box::from_raw(raw) });
    }
}

unsafe extern "system" fn msg_window_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_APP {
        let f = unsafe { Box::from_raw(lparam.0 as *mut Box<dyn FnOnce() + Send>) };
        f();
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(window, msg, wparam, lparam) }
}

/// Opens `screen` in a new window and shows it. UI thread only.
pub fn open(screen: impl Screen + 'static) {
    let spec = screen.spec();
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            &HSTRING::from(spec.title.as_str()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            spec.size.0 as i32,
            spec.size.1 as i32,
            None,
            None,
            Some(GetModuleHandleW(None).expect("module handle").into()),
            None,
        )
        .expect("CreateWindowExW")
    };
    let mut options = AppOptions { size: (spec.size.0 as i32, spec.size.1 as i32), ..AppOptions::default() };
    screen.options(&mut options);
    let host = options.host.clone();
    let view = AppView::new(Some(window), options).expect("AppView");
    screen.load(&view, &host);
    WINDOWS.with_borrow_mut(|w| {
        w.push(Entry {
            kind: spec.kind,
            keeps_app: spec.keeps_app,
            window,
            view,
            screen: Box::new(screen),
            font: crate::theme::follow_ui_font(&host),
            min_size: spec.min_size,
            own_caption: spec.own_caption,
            pin: spec.standard_title_bar,
            restore: None,
            hover: None,
            pressed: None,
            active: true,
        })
    });
    let desk = desk(spec.kind, floats).filter(|_| !spec.keeps_app);
    if let Some(desk) = &desk {
        // On the player's monitor first: the size below is at the DPI of the window's monitor.
        let _ = unsafe { SetWindowPos(window, None, desk.area.x as i32, desk.area.y as i32, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
    }
    let (w, h) = frame_size(window, spec.size);
    let _ = unsafe { SetWindowPos(window, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED) };
    if let Some(desk) = &desk {
        settle(spec.kind, window, desk);
    }
    fill(window);
    apply_on_top(spec.kind);
    let _ = unsafe { ShowWindow(window, SW_SHOW) };
}

fn kind_of(window: HWND) -> Option<&'static str> {
    WINDOWS.with_borrow(|w| w.iter().find(|e| e.window == window).map(|e| e.kind))
}

fn window_of(kind: &str) -> Option<HWND> {
    WINDOWS.with_borrow(|w| w.iter().find(|e| e.kind == kind).map(|e| e.window))
}

/// The view of the window of `kind`, if one is open. UI thread only.
#[cfg_attr(not(feature = "js"), allow(dead_code))]
pub fn view_of(kind: &str) -> Option<Rc<AppView>> {
    WINDOWS.with_borrow(|w| w.iter().find(|e| e.kind == kind).map(|e| e.view.clone()))
}

/// The window of `kind`, if one is open. UI thread only.
#[cfg_attr(not(feature = "js"), allow(dead_code))]
pub fn hwnd_of(kind: &str) -> Option<HWND> {
    window_of(kind)
}

fn frame(rect: RECT) -> Frame {
    Frame { x: rect.left.into(), y: rect.top.into(), w: (rect.right - rect.left).into(), h: (rect.bottom - rect.top).into() }
}

fn frame_of(window: HWND) -> Option<Frame> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    Some(frame(rect))
}

/// Whether the window of `kind` is in the topmost band now: full screen leaves it.
#[cfg_attr(not(feature = "js"), allow(dead_code))]
pub fn is_topmost(kind: &str) -> bool {
    floats(kind) && WINDOWS.with_borrow(|w| w.iter().any(|e| e.kind == kind && e.restore.is_none()))
}

/// Whether a pinned window hides the window of `kind`.
pub(super) fn is_hidden(kind: &'static str) -> bool {
    let Some(at) = window_of(kind).and_then(frame_of) else { return false };
    desk(kind, on_top).is_some_and(|d| d.hides(at))
}

/// The desktop the window of `kind` opens on, in pixels, while the player's (or the setup's) is
/// on it, with the other windows `floating` says are above it.
fn desk(kind: &str, floating: impl Fn(&str) -> bool) -> Option<Desk> {
    let open = WINDOWS.with_borrow(|w| {
        w.iter().filter(|e| e.kind != kind && e.restore.is_none()).map(|e| (e.kind, e.keeps_app, e.window)).collect::<Vec<_>>()
    });
    let shown = |w: HWND| unsafe { IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() };
    let open: Vec<_> = open.into_iter().filter(|(_, _, w)| shown(*w)).filter_map(|(kind, keeps, w)| Some((kind, keeps, w, frame_of(w)?))).collect();
    let (_, _, window, player) = *open.iter().find(|(_, keeps_app, _, _)| *keeps_app)?;
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut monitor) }.as_bool() {
        return None;
    }
    Some(Desk {
        area: frame(monitor.rcWork),
        player,
        floating: open.iter().filter(|(kind, ..)| floating(kind)).map(|(.., f)| *f).collect(),
        others: open.iter().map(|(.., f)| *f).collect(),
        header: (CAPTION_H * scale(window)).round(),
    })
}

/// Moves `window` to its place on `desk`, or floats it where every place is under a floating one.
fn settle(kind: &'static str, window: HWND, desk: &Desk) {
    let Some(now) = frame_of(window) else { return };
    let at = desk.place((now.w, now.h));
    let _ = unsafe { SetWindowPos(window, None, at.x as i32, at.y as i32, at.w as i32, at.h as i32, SWP_NOZORDER | SWP_NOACTIVATE) };
    set_auto_on_top(kind, desk.hides(at));
}

/// Brings the window of `kind` forward, from under a floating window too; false when none is open.
/// Main thread only.
pub fn raise(kind: &'static str) -> bool {
    let Some(window) = window_of(kind) else { return false };
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        if let Some(desk) = desk(kind, floats)
            && !floats(kind)
            && frame_of(window).is_some_and(|f| desk.hides(f))
        {
            settle(kind, window, &desk);
        }
        let _ = SetForegroundWindow(window);
    }
    true
}

/// Closes the window of `kind`, if one is open.
pub fn close(kind: &'static str) {
    on_main(move || {
        if let Some(window) = window_of(kind) {
            let _ = unsafe { DestroyWindow(window) };
        }
    });
}

pub fn set_title(kind: &'static str, title: String) {
    on_main(move || {
        if let Some(window) = window_of(kind) {
            let _ = unsafe { SetWindowTextW(window, &HSTRING::from(title.as_str())) };
            invalidate_caption(window);
        }
    });
}

/// Puts the window of `kind` in its band and shows it on its pin button.
pub(super) fn apply_on_top(kind: &'static str) {
    let on = on_top(kind);
    let Some((window, full, pin, view)) =
        WINDOWS.with_borrow(|w| w.iter().find(|e| e.kind == kind).map(|e| (e.window, e.restore.is_some(), e.pin, e.view.clone())))
    else {
        return;
    };
    // Full screen leaves the topmost band; leaving it comes back to the one chosen.
    if !full {
        let after = if floats(kind) { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = unsafe { SetWindowPos(window, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
        #[cfg(feature = "js")]
        crate::plugins::follow();
    }
    if pin {
        invalidate_caption(window);
    } else {
        let _ = view.host().send(ON_TOP_EVENT, on.into());
    }
}

/// Switches the window of `kind` between its frame and a borderless window over its monitor.
/// Its entry changes before the window does, so that the caption follows the new size.
pub fn toggle_fullscreen(kind: &'static str) {
    on_main(move || {
        let Some((window, restore)) = WINDOWS.with_borrow_mut(|w| w.iter_mut().find(|e| e.kind == kind).map(|e| (e.window, e.restore.take()))) else {
            return;
        };
        let always_on_top = floats(kind);
        unsafe {
            match restore {
                Some((style, frame)) => {
                    SetWindowLongPtrW(window, GWL_STYLE, style);
                    let (after, flags) = if always_on_top {
                        (Some(HWND_TOPMOST), SWP_FRAMECHANGED)
                    } else {
                        (None, SWP_NOZORDER | SWP_FRAMECHANGED)
                    };
                    let _ = SetWindowPos(
                        window,
                        after,
                        frame.left,
                        frame.top,
                        frame.right - frame.left,
                        frame.bottom - frame.top,
                        flags,
                    );
                }
                None => {
                    let style = GetWindowLongPtrW(window, GWL_STYLE);
                    let mut frame = RECT::default();
                    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                    if GetWindowRect(window, &mut frame).is_err()
                        || !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool()
                    {
                        return;
                    }
                    WINDOWS.with_borrow_mut(|w| {
                        if let Some(e) = w.iter_mut().find(|e| e.window == window) {
                            e.restore = Some((style, frame));
                        }
                    });
                    // Without `WS_MAXIMIZE` a maximized window covers the monitor with no border inset.
                    SetWindowLongPtrW(window, GWL_STYLE, style & !((WS_OVERLAPPEDWINDOW.0 | WS_MAXIMIZE.0) as isize));
                    let m = monitor.rcMonitor;
                    let after = if always_on_top { HWND_NOTOPMOST } else { HWND_TOP };
                    let _ = SetWindowPos(window, Some(after), m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_FRAMECHANGED);
                }
            }
        }
        // `WM_SIZE` came while the window was still changing bands.
        #[cfg(feature = "js")]
        crate::plugins::follow();
    });
}

/// Hides the cursor while it rests over one of the app's windows. The next move asks the window
/// for its cursor again (`WM_SETCURSOR`), which shows it.
pub fn hide_cursor_until_moved() {
    on_main(|| unsafe {
        let mut at = POINT::default();
        if GetCursorPos(&mut at).is_err() {
            return;
        }
        let under = WindowFromPoint(at);
        let ours = WINDOWS.with_borrow(|w| w.iter().any(|e| e.window == under || IsChild(e.window, under).as_bool()));
        if ours {
            let _ = SetCursor(None);
        }
    });
}

/// Starts the system's move of the window of `kind` while the primary button is down, as a press
/// on a caption does; a double click maximizes or restores it instead. Not in full screen.
pub fn drag_window(kind: &'static str, clicks: u32) {
    on_main(move || {
        let Some(window) = WINDOWS.with_borrow(|w| w.iter().find(|e| e.kind == kind && e.restore.is_none()).map(|e| e.window)) else {
            return;
        };
        if clicks >= 2 {
            toggle_zoom(window);
            return;
        }
        unsafe {
            if GetKeyState(i32::from(VK_LBUTTON.0)) >= 0 {
                return;
            }
            // The nsh view holds the capture from the press; the move loop takes it.
            let _ = ReleaseCapture();
            let mut at = POINT::default();
            if GetCursorPos(&mut at).is_err() {
                return;
            }
            let lparam = LPARAM(((at.y as u16 as isize) << 16) | at.x as u16 as isize);
            SendMessageW(window, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(lparam));
        }
    });
}

pub fn minimize(kind: &'static str) {
    on_main(move || {
        if let Some(window) = window_of(kind) {
            let _ = unsafe { ShowWindow(window, SW_MINIMIZE) };
        }
    });
}

pub fn toggle_maximize(kind: &'static str) {
    on_main(move || {
        if let Some(window) = window_of(kind) {
            toggle_zoom(window);
        }
    });
}

fn toggle_zoom(window: HWND) {
    let _ = unsafe { ShowWindow(window, if IsZoomed(window).as_bool() { SW_RESTORE } else { SW_MAXIMIZE }) };
}

/// Asks for a `.ts` file; `picked` hears it (on the UI thread) unless the user cancels.
pub fn pick_ts_file(picked: impl FnOnce(PathBuf) + Send + 'static) {
    on_main(move || {
        let path = unsafe {
            let Ok(dialog) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else { return };
            let filter = [COMDLG_FILTERSPEC { pszName: w!("MPEG-TS"), pszSpec: w!("*.ts;*.m2ts") }];
            let _ = dialog.SetFileTypes(&filter);
            if dialog.Show(None).is_err() {
                return;
            }
            let Ok(name) = dialog.GetResult().and_then(|item| item.GetDisplayName(SIGDN_FILESYSPATH)) else { return };
            let path = name.to_string();
            CoTaskMemFree(Some(name.0 as *const _));
            path
        };
        if let Ok(path) = path {
            picked(path.into());
        }
    });
}

fn scale(window: HWND) -> f64 {
    f64::from(unsafe { GetDpiForWindow(window) }) / 96.0
}

/// The resize border's thickness, in pixels.
fn border(window: HWND) -> i32 {
    let dpi = unsafe { GetDpiForWindow(window) };
    unsafe { GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) }
}

/// The caption strip's height in points: none for a screen with its own caption.
fn caption_points(window: HWND) -> f64 {
    let own = WINDOWS.with_borrow(|w| w.iter().find(|e| e.window == window).is_none_or(|e| e.own_caption));
    if own { 0. } else { CAPTION_H }
}

/// The caption strip's height in pixels: none in full screen.
fn caption(window: HWND) -> i32 {
    let full = WINDOWS.with_borrow(|w| w.iter().find(|e| e.window == window).is_none_or(|e| e.restore.is_some()));
    if full { 0 } else { (caption_points(window) * scale(window)).round() as i32 }
}

/// Where the screen's view starts in `window`'s client area, in pixels: below the caption strip.
pub fn content_top(window: HWND) -> i32 {
    caption(window)
}

fn client_rect(window: HWND) -> RECT {
    let mut rect = RECT::default();
    let _ = unsafe { GetClientRect(window, &mut rect) };
    rect
}

/// The buttons in `window`'s caption strip, from the right edge.
fn buttons(window: HWND) -> &'static [Button] {
    let pin = WINDOWS.with_borrow(|w| w.iter().any(|e| e.window == window && e.pin));
    if pin { &Button::ALL } else { &Button::ALL[..3] }
}

/// The caption button at client pixel `(x, y)`.
fn button_at(window: HWND, x: i32, y: i32) -> Option<Button> {
    if !(0..caption(window)).contains(&y) {
        return None;
    }
    let from_right = client_rect(window).right - 1 - x;
    let width = (BUTTON_W * scale(window)).round() as i32;
    if from_right < 0 || width <= 0 {
        return None;
    }
    buttons(window).get((from_right / width) as usize).copied()
}

/// The outer size of `window` with `size` points below its caption, at its DPI and in its style.
/// The frame has no top border: the caption is in the client area.
fn frame_size(window: HWND, size: (f64, f64)) -> (i32, i32) {
    unsafe {
        let dpi = GetDpiForWindow(window);
        let scale = f64::from(dpi) / 96.0;
        let bottom = ((size.1 + caption_points(window)) * scale).round() as i32;
        let mut rect = RECT { left: 0, top: 0, right: (size.0 * scale).round() as i32, bottom };
        let style = WINDOW_STYLE(GetWindowLongPtrW(window, GWL_STYLE) as u32 & !WS_CAPTION.0);
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE::default(), dpi);
        (rect.right - rect.left, rect.bottom)
    }
}

/// Sizes the nsh view to the client area below the caption.
fn fill(window: HWND) {
    let rect = client_rect(window);
    let top = caption(window);
    let view = WINDOWS.with_borrow(|w| w.iter().find(|e| e.window == window).map(|e| e.view.hwnd()));
    if let Some(view) = view {
        let _ = unsafe { MoveWindow(view, 0, top, rect.right - rect.left, (rect.bottom - top).max(0), true) };
    }
    invalidate_caption(window);
}

fn invalidate_caption(window: HWND) {
    let rect = RECT { bottom: caption(window), ..client_rect(window) };
    let _ = unsafe { InvalidateRect(Some(window), Some(&rect as *const RECT), false) };
}

/// Changes the entry of `window`, repainting the caption when `f` says it changed.
fn update(window: HWND, f: impl FnOnce(&mut Entry) -> bool) {
    let changed = WINDOWS.with_borrow_mut(|w| w.iter_mut().find(|e| e.window == window).is_some_and(f));
    if changed {
        invalidate_caption(window);
    }
}

/// `WM_NCCALCSIZE`: the client area reaches the window's top, so the caption strip is drawn by
/// the app. A maximized window hangs off its monitor by its border, which the top keeps out;
/// a full-screen window has none.
fn calc_size(window: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let full = WINDOWS.with_borrow(|w| w.iter().any(|e| e.window == window && e.restore.is_some()));
    unsafe {
        let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
        let top = params.rgrc[0].top;
        DefWindowProcW(window, WM_NCCALCSIZE, wparam, lparam);
        params.rgrc[0].top = top + if !full && IsZoomed(window).as_bool() { border(window) } else { 0 };
    }
    LRESULT(0)
}

/// `WM_NCHITTEST`: the system's side and bottom borders, the top border, the caption buttons
/// (handled as client clicks) and the caption, which moves, snaps and maximizes the window.
fn hit_test(window: HWND, lparam: LPARAM) -> LRESULT {
    let system = unsafe { DefWindowProcW(window, WM_NCHITTEST, WPARAM(0), lparam) };
    if system.0 as u32 != HTCLIENT {
        return system;
    }
    let mut p = POINT { x: (lparam.0 & 0xFFFF) as i16 as i32, y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32 };
    let _ = unsafe { ScreenToClient(window, &mut p) };
    let caption = caption(window);
    let code = if caption == 0 || p.y >= caption || button_at(window, p.x, p.y).is_some() {
        HTCLIENT
    } else if !unsafe { IsZoomed(window) }.as_bool() && p.y < border(window) {
        let b = border(window) * 2;
        if p.x < b {
            HTTOPLEFT
        } else if p.x >= client_rect(window).right - b {
            HTTOPRIGHT
        } else {
            HTTOP
        }
    } else {
        HTCAPTION
    };
    LRESULT(code as isize)
}

fn press(window: HWND, button: Button) {
    update(window, |e| {
        e.hover = None;
        true
    });
    unsafe {
        match button {
            Button::Pin => {
                if let Some(kind) = kind_of(window) {
                    super::toggle_on_top(kind);
                }
            }
            Button::Minimize => {
                let _ = ShowWindow(window, SW_MINIMIZE);
            }
            Button::Maximize => toggle_zoom(window),
            Button::Close => {
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn font(height: i32, face: PCWSTR) -> HFONT {
    unsafe {
        CreateFontW(
            -height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            face,
        )
    }
}

fn fill_rect(dc: HDC, rect: &RECT, color: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(dc, rect, brush);
        let _ = DeleteObject(brush.into());
    }
}

/// Draws the caption strip: the window's title, then the buttons at the right.
fn paint_caption(window: HWND, dc: HDC) {
    let height = caption(window);
    if height == 0 {
        return;
    }
    let pinned = kind_of(window).is_some_and(on_top);
    let buttons = buttons(window);
    let Some((hover, pressed, active)) = WINDOWS.with_borrow(|w| w.iter().find(|e| e.window == window).map(|e| (e.hover, e.pressed, e.active)))
    else {
        return;
    };
    let scale = scale(window);
    let width = client_rect(window).right;
    let button_w = (BUTTON_W * scale).round() as i32;
    let text = if active { CAPTION_TEXT } else { CAPTION_TEXT_INACTIVE };
    let zoomed = unsafe { IsZoomed(window) }.as_bool();
    fill_rect(dc, &RECT { left: 0, top: 0, right: width, bottom: height }, CAPTION_BG);
    unsafe {
        SetBkMode(dc, TRANSPARENT);
        let title_font = font((12. * scale).round() as i32, w!("Segoe UI"));
        let glyph_font = font((10. * scale).round() as i32, w!("Segoe MDL2 Assets"));
        let old = SelectObject(dc, title_font.into());
        let mut title = [0u16; 512];
        let len = GetWindowTextW(window, &mut title).max(0) as usize;
        let mut rect = RECT { left: (12. * scale).round() as i32, top: 0, right: width - buttons.len() as i32 * button_w - (8. * scale).round() as i32, bottom: height };
        SetTextColor(dc, text);
        DrawTextW(dc, &mut title[..len], &mut rect, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(dc, glyph_font.into());
        for (i, button) in buttons.iter().copied().enumerate() {
            let i = i as i32;
            let mut rect = RECT { left: width - (i + 1) * button_w, top: 0, right: width - i * button_w, bottom: height };
            let close = button == Button::Close;
            let (held, over) = (pressed == Some(button), hover == Some(button));
            let bg = match (close, held, over) {
                (true, true, _) => Some(CLOSE_PRESSED),
                (true, _, true) => Some(CLOSE_HOVER),
                (false, true, _) => Some(BUTTON_PRESSED),
                (false, _, true) => Some(BUTTON_HOVER),
                _ => None,
            };
            if let Some(bg) = bg {
                fill_rect(dc, &rect, bg);
            }
            SetTextColor(
                dc,
                match button {
                    Button::Close if held || over => WHITE,
                    Button::Pin if pinned => PINNED,
                    _ => text,
                },
            );
            DrawTextW(dc, &mut [button.glyph(zoomed, pinned)], &mut rect, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
        }
        SelectObject(dc, old);
        let _ = DeleteObject(title_font.into());
        let _ = DeleteObject(glyph_font.into());
    }
}

/// The client pixel a mouse message's `lparam` holds.
fn client_point(lparam: LPARAM) -> (i32, i32) {
    ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn closing(window: HWND) {
    let entry = WINDOWS.with_borrow_mut(|w| {
        let i = w.iter().position(|e| e.window == window)?;
        Some(w.remove(i))
    });
    let Some(entry) = entry else { return };
    let keeps_app = entry.keeps_app;
    set_auto_on_top(entry.kind, false);
    teardown(entry);
    let running = WINDOWS.with_borrow(|w| w.iter().any(|e| e.keeps_app));
    if keeps_app && !running {
        close_all();
        unsafe { PostQuitMessage(0) };
    }
}

fn teardown(entry: Entry) {
    crate::theme::unfollow_ui_font(entry.font);
    entry.view.stop();
    entry.screen.closed();
}

/// Closes every window still open while the UI thread runs, so that no view, engine thread or
/// D2D resource outlives `run()`: dropping them in `ExitProcess`'s TLS destructors deadlocks
/// under the loader lock.
fn close_all() {
    let open = WINDOWS.with_borrow(|w| w.iter().map(|e| e.window).collect::<Vec<_>>());
    for window in open {
        // `WM_DESTROY` arrives synchronously and removes the entry in `closing`.
        let _ = unsafe { DestroyWindow(window) };
    }
    for entry in WINDOWS.take() {
        teardown(entry);
    }
}

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            fill(window);
            #[cfg(feature = "js")]
            crate::plugins::follow();
            LRESULT(0)
        }
        WM_MOVE => {
            #[cfg(feature = "js")]
            crate::plugins::follow();
            LRESULT(0)
        }
        WM_DESTROY => {
            closing(window);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let min = WINDOWS.with_borrow(|w| w.iter().find(|e| e.window == window).map(|e| e.min_size));
            if let Some(min) = min {
                let (w, h) = frame_size(window, min);
                let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                info.ptMinTrackSize.x = w;
                info.ptMinTrackSize.y = h;
            }
            LRESULT(0)
        }
        WM_NCCALCSIZE if wparam.0 != 0 => calc_size(window, wparam, lparam),
        WM_NCHITTEST => hit_test(window, lparam),
        WM_NCACTIVATE => {
            update(window, |e| {
                e.active = wparam.0 != 0;
                true
            });
            // -1: the system draws no frame of its own over the caption.
            unsafe { DefWindowProcW(window, msg, wparam, LPARAM(-1)) }
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = unsafe { BeginPaint(window, &mut ps) };
            paint_caption(window, dc);
            let _ = unsafe { EndPaint(window, &ps) };
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = client_point(lparam);
            let at = button_at(window, x, y);
            update(window, |e| std::mem::replace(&mut e.hover, at) != at);
            let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: window, dwHoverTime: 0 };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            update(window, |e| e.hover.take().is_some());
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = client_point(lparam);
            if let Some(button) = button_at(window, x, y) {
                update(window, |e| {
                    e.pressed = Some(button);
                    true
                });
                unsafe { SetCapture(window) };
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let pressed = WINDOWS.with_borrow_mut(|w| w.iter_mut().find(|e| e.window == window).and_then(|e| e.pressed.take()));
            if let Some(button) = pressed {
                let _ = unsafe { ReleaseCapture() };
                invalidate_caption(window);
                let (x, y) = client_point(lparam);
                if button_at(window, x, y) == Some(button) {
                    press(window, button);
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            update(window, |e| e.pressed.take().is_some());
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = unsafe { &*(lparam.0 as *const RECT) };
            let _ = unsafe { SetWindowPos(window, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}
