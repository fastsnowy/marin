//! Hiding the pointer while the controls are hidden. GPUI does this itself only for typing, so
//! this calls the same platform function it uses: the cursor returns on the next mouse move.

#[cfg(target_os = "macos")]
pub fn hide_until_mouse_moves() {
    objc2_app_kit::NSCursor::setHiddenUntilMouseMoves(true);
}

#[cfg(target_os = "windows")]
pub fn hide_until_mouse_moves() {
    // SAFETY: SetCursor takes no pointers; a null cursor hides it until the next WM_SETCURSOR,
    // which a mouse move sends.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetCursor(None);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn hide_until_mouse_moves() {}
