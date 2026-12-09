//! The Windows windows: top-level Win32 windows with the nsh view as their child, filling the
//! client area. Work from other threads reaches the UI thread as a thread message.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use nsh_engine::HostChannel;
use nsh_platform_windows::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use nsh_platform_windows::windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use nsh_platform_windows::windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use nsh_platform_windows::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use nsh_platform_windows::windows::Win32::System::Ole::OleInitialize;
use nsh_platform_windows::windows::Win32::System::Threading::GetCurrentThreadId;
use nsh_platform_windows::windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use nsh_platform_windows::windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use nsh_platform_windows::windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use nsh_platform_windows::windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_STYLE, GetClientRect, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IDC_ARROW, IsChild, LoadCursorW, MINMAXINFO, MSG, MoveWindow,
    PostQuitMessage, PostThreadMessageW, RegisterClassW, SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetCursor, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_APP,
    WINDOW_STYLE, WM_DESTROY, WM_DPICHANGED, WM_GETMINMAXINFO, WM_MOVE, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
    WindowFromPoint,
};
use nsh_platform_windows::windows::core::{HSTRING, PCWSTR, w};
use nsh_platform_windows::{AppOptions, AppView};

use super::Screen;

const CLASS: PCWSTR = w!("MarinShell");

/// The UI thread, which thread messages go to.
static UI_THREAD: AtomicU32 = AtomicU32::new(0);

struct Entry {
    kind: &'static str,
    keeps_app: bool,
    window: HWND,
    view: Rc<AppView>,
    screen: Box<dyn Screen>,
    /// Its subscription to the UI font.
    font: u64,
    /// The smallest client area, in points.
    min_size: (f64, f64),
    /// The style and frame to go back to when full screen ends.
    restore: Option<(isize, RECT)>,
}

thread_local! {
    static WINDOWS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

/// Prepares the process before its first window: DPI awareness, OLE, the window class.
pub fn init() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        OleInitialize(None).expect("OleInitialize");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: GetModuleHandleW(None).expect("module handle").into(),
            hCursor: LoadCursorW(None, IDC_ARROW).expect("cursor"),
            lpszClassName: CLASS,
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&wc), 0, "RegisterClassW");
        UI_THREAD.store(GetCurrentThreadId(), Ordering::Release);
    }
}

/// Runs the message loop until the last window that keeps the app closes.
pub fn run() {
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        if msg.hwnd.is_invalid() && msg.message == WM_APP {
            let f = unsafe { Box::from_raw(msg.lParam.0 as *mut Box<dyn FnOnce() + Send>) };
            f();
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Runs `f` on the UI thread, from any thread.
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    let f: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
    let raw = Box::into_raw(f);
    let sent = unsafe { PostThreadMessageW(UI_THREAD.load(Ordering::Acquire), WM_APP, WPARAM(0), LPARAM(raw as isize)) };
    if sent.is_err() {
        drop(unsafe { Box::from_raw(raw) });
    }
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
    let host = HostChannel::new();
    let options = AppOptions { host: host.clone(), size: (spec.size.0 as i32, spec.size.1 as i32), ..AppOptions::default() };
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
            restore: None,
        })
    });
    let (w, h) = frame_size(window, spec.size);
    let _ = unsafe { SetWindowPos(window, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) };
    fill(window);
    let _ = unsafe { ShowWindow(window, SW_SHOW) };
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

/// Brings the window of `kind` forward; false when none is open. Main thread only.
pub fn raise(kind: &str) -> bool {
    let Some(window) = window_of(kind) else { return false };
    let _ = unsafe { SetForegroundWindow(window) };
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
        }
    });
}

pub fn set_on_top(kind: &'static str, on_top: bool) {
    on_main(move || {
        if let Some(window) = window_of(kind) {
            let after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
            let _ = unsafe { SetWindowPos(window, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
        }
    });
}

/// Switches the window of `kind` between its frame and a borderless window over its monitor.
pub fn toggle_fullscreen(kind: &'static str) {
    on_main(move || {
        WINDOWS.with_borrow_mut(|w| {
            let Some(entry) = w.iter_mut().find(|e| e.kind == kind) else { return };
            let window = entry.window;
            unsafe {
                match entry.restore.take() {
                    Some((style, frame)) => {
                        SetWindowLongPtrW(window, GWL_STYLE, style);
                        let _ = SetWindowPos(
                            window,
                            None,
                            frame.left,
                            frame.top,
                            frame.right - frame.left,
                            frame.bottom - frame.top,
                            SWP_NOZORDER | SWP_FRAMECHANGED,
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
                        entry.restore = Some((style, frame));
                        SetWindowLongPtrW(window, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW.0 as isize));
                        let m = monitor.rcMonitor;
                        let _ = SetWindowPos(window, Some(HWND_TOP), m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_FRAMECHANGED);
                    }
                }
            }
        });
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

/// The outer size of `window` with a client area of `size` points, at its DPI and in its style.
fn frame_size(window: HWND, size: (f64, f64)) -> (i32, i32) {
    unsafe {
        let dpi = GetDpiForWindow(window);
        let scale = f64::from(dpi) / 96.0;
        let mut rect = RECT { left: 0, top: 0, right: (size.0 * scale).round() as i32, bottom: (size.1 * scale).round() as i32 };
        let style = WINDOW_STYLE(GetWindowLongPtrW(window, GWL_STYLE) as u32);
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE::default(), dpi);
        (rect.right - rect.left, rect.bottom - rect.top)
    }
}

/// Sizes the nsh view to the window's client area.
fn fill(window: HWND) {
    let mut rect = RECT::default();
    if unsafe { GetClientRect(window, &mut rect) }.is_err() {
        return;
    }
    let view = WINDOWS.with_borrow(|w| w.iter().find(|e| e.window == window).map(|e| e.view.hwnd()));
    if let Some(view) = view {
        let _ = unsafe { MoveWindow(view, 0, 0, rect.right - rect.left, rect.bottom - rect.top, true) };
    }
}

fn closing(window: HWND) {
    let entry = WINDOWS.with_borrow_mut(|w| {
        let i = w.iter().position(|e| e.window == window)?;
        Some(w.remove(i))
    });
    let Some(entry) = entry else { return };
    crate::theme::unfollow_ui_font(entry.font);
    entry.view.stop();
    entry.screen.closed();
    let running = WINDOWS.with_borrow(|w| w.iter().any(|e| e.keeps_app));
    if entry.keeps_app && !running {
        unsafe { PostQuitMessage(0) };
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
        WM_DPICHANGED => {
            let r = unsafe { &*(lparam.0 as *const RECT) };
            let _ = unsafe { SetWindowPos(window, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}
