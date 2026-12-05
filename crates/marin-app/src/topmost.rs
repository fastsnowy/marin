//! Toggling always-on-top (floating / topmost) on the player window via its native handle.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Sets whether `window` floats above regular application windows.
pub fn set_always_on_top(window: &Window, on_top: bool) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    apply(handle.as_raw(), on_top);
}

#[cfg(target_os = "macos")]
fn apply(raw: RawWindowHandle, on_top: bool) {
    let RawWindowHandle::AppKit(handle) = raw else { return };
    // SAFETY: `ns_view` comes from GPUI's live `Window` on the main thread.
    let view = unsafe { handle.ns_view.as_ptr().cast::<objc2_app_kit::NSView>().as_ref() };
    if let Some(ns_window) = view.and_then(|v| v.window()) {
        let level = if on_top {
            objc2_app_kit::NSFloatingWindowLevel
        } else {
            objc2_app_kit::NSNormalWindowLevel
        };
        ns_window.setLevel(level);
    }
}

#[cfg(target_os = "windows")]
fn apply(raw: RawWindowHandle, on_top: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    let RawWindowHandle::Win32(handle) = raw else { return };
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);
    let insert_after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
    // SAFETY: `hwnd` is a live window handle owned by GPUI; flags prevent moving/resizing/focusing.
    let _ = unsafe { SetWindowPos(hwnd, Some(insert_after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn apply(_raw: RawWindowHandle, _on_top: bool) {}
