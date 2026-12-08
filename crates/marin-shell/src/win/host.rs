//! The spike window on Windows: a top-level Win32 window with the nsh view as its child, filled by
//! the same overlay root as on macOS, playing the file given on the command line.

use std::cell::RefCell;
use std::fs::File;
use std::io::BufReader;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use marin_media::{Player, Selection, Startup};
use nsh_platform_windows::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use nsh_platform_windows::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use nsh_platform_windows::windows::Win32::System::Ole::OleInitialize;
use nsh_platform_windows::windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use nsh_platform_windows::windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW, IDC_ARROW,
    LoadCursorW, MSG, MoveWindow, PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOW, ShowWindow,
    TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_DESTROY, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};
use nsh_platform_windows::windows::core::w;
use nsh_platform_windows::{AppOptions, AppView, Root};

use super::video::{self, Picture, Screen, VideoComponent};
use crate::ui::{ON_BUTTON, Shell, VIDEO};

/// The top-level window, for posting work to the UI thread from others.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static VIEW: RefCell<Option<Rc<AppView>>> = const { RefCell::new(None) };
    static PLAYER: RefCell<Option<(Player<Picture>, Arc<AtomicBool>)>> = const { RefCell::new(None) };
}

/// Runs `f` on the UI thread.
pub fn on_main(f: fn()) {
    let window = HWND(WINDOW.load(Ordering::Acquire) as *mut _);
    let _ = unsafe { PostMessageW(Some(window), WM_APP, WPARAM(f as usize), LPARAM(0)) };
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

pub fn main() -> ExitCode {
    let origin = Instant::now();
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: marin-shell <file.ts>");
        return ExitCode::FAILURE;
    };

    let window = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        OleInitialize(None).expect("OleInitialize");
        let instance = GetModuleHandleW(None).expect("module handle").into();
        let class = w!("MarinShell");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).expect("cursor"),
            lpszClassName: class,
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&wc), 0, "RegisterClassW");
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("marin-shell"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            720,
            None,
            None,
            Some(instance),
            None,
        )
        .expect("CreateWindowExW")
    };
    WINDOW.store(window.0 as isize, Ordering::Release);
    let _ = ON_BUTTON.set(toggle_pause);

    let screen = Arc::new(Screen::default());
    let view = AppView::new(Some(window), AppOptions::default()).expect("AppView");
    view.register_component(VIDEO, {
        let screen = screen.clone();
        Rc::new(move |context| Box::new(VideoComponent::new(screen.clone(), context)))
    });
    view.load(Root::of::<Shell>().into());
    VIEW.set(Some(view));
    fill(window);
    let _ = unsafe { ShowWindow(window, SW_SHOW) };

    let input = BufReader::new(File::open(&path).expect("open input"));
    let player = Player::open(input, Startup::new(origin), Selection::default(), video::picture_of).expect("open player");
    let paused = Arc::new(AtomicBool::new(false));
    let pacer = video::start(player.tap(), paused.clone(), screen);
    PLAYER.set(Some((player, paused)));

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    drop(pacer);
    PLAYER.set(None);
    ExitCode::SUCCESS
}

/// Sizes the nsh view to the window's client area.
fn fill(window: HWND) {
    let mut rect = RECT::default();
    if unsafe { GetClientRect(window, &mut rect) }.is_err() {
        return;
    }
    VIEW.with_borrow(|view| {
        if let Some(view) = view {
            let _ = unsafe { MoveWindow(view.hwnd(), 0, 0, rect.right - rect.left, rect.bottom - rect.top, true) };
        }
    });
}

unsafe extern "system" fn window_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            fill(window);
            LRESULT(0)
        }
        WM_APP => {
            let f: fn() = unsafe { std::mem::transmute::<usize, fn()>(wparam.0) };
            f();
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}
