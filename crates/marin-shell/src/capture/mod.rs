//! The capture window (キャプチャ): a large preview of the selected field, a filmstrip timeline
//! with a playhead, the timeshift buffer around it, and save and copy. It opens when the player's
//! capture session is ready, and a new session replaces the one it shows.

mod model;
#[cfg(target_os = "macos")]
mod preview;
#[cfg(windows)]
#[path = "preview_win.rs"]
mod preview;
mod refilter;
mod scrub;
mod view;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use marin_buffer::RingBuffer;
use marin_player_core::player::CaptureReady;
use nsh_core::JsonValue;
use nsh_engine::{HostChannel, Root};

use crate::core::CoreHandle;
use crate::windows::{self, AppView, Screen, WindowSpec};
use model::Scene;
use preview::Preview;

pub const KIND: &str = "capture";

static CORE: OnceLock<CoreHandle> = OnceLock::new();
/// `--out`: the capture folder for this run.
static OUT: OnceLock<Option<PathBuf>> = OnceLock::new();
/// The scene the window takes next.
static INBOX: Mutex<Option<Scene>> = Mutex::new(None);
/// The open window's channel and preview.
static OPEN: Mutex<Option<(HostChannel, Arc<Preview>)>> = Mutex::new(None);
/// Bumped by every scene load the window starts; a load delivers only while it is the latest.
static LOADS: AtomicU64 = AtomicU64::new(0);
/// Stops the decode of the latest load the window started.
static LOAD_STOP: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
/// The selected frame while the window is open, for plugins (`State.capture`).
#[cfg(feature = "js")]
static SELECTION: Mutex<Option<marin_plugins::api::CaptureSelection>> = Mutex::new(None);
/// Plugins waiting for the selected frame (`Marin.captureImage`).
#[cfg(feature = "js")]
static IMAGE_WAITERS: Mutex<Vec<marin_plugins::CaptureImageReply>> = Mutex::new(Vec::new());

/// Supersedes the load under way, which stops decoding and delivers nothing. Returns the new
/// load's number and its stop flag.
fn supersede() -> (u64, Arc<AtomicBool>) {
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(old) = LOAD_STOP.lock().unwrap().replace(stop.clone()) {
        old.store(true, Ordering::Release);
    }
    (LOADS.fetch_add(1, Ordering::AcqRel) + 1, stop)
}

fn core() -> &'static CoreHandle {
    CORE.get().expect("capture::open sets the core")
}

fn out() -> Option<PathBuf> {
    OUT.get().cloned().flatten()
}

fn preview() -> Option<Arc<Preview>> {
    OPEN.lock().unwrap().as_ref().map(|(_, p)| p.clone())
}

/// The timeshift bar's keyframe preview, shown in the open window.
fn scrubber() -> &'static scrub::Scrub<RingBuffer> {
    static SCRUB: OnceLock<scrub::Scrub<RingBuffer>> = OnceLock::new();
    SCRUB.get_or_init(|| {
        scrub::Scrub::spawn(
            |buffer: &RingBuffer, offset, stop| marin_capture::decode_keyframe_preview(buffer, offset, stop).ok().map(|f| (offset, f)),
            |(offset, frame)| {
                let Some(p) = preview() else { return };
                println!("capture: scrub preview offset={offset} pts={}", frame.pts.ticks());
                p.show(&frame, None);
            },
        )
    })
}

/// Sends `name` to the open window's engine.
fn send(name: &str, data: JsonValue) {
    if let Some((host, _)) = OPEN.lock().unwrap().as_ref() {
        let _ = host.send(name, data);
    }
}

/// Sets the folder captures go to for this run, over the saved one.
pub fn set_out(out: Option<PathBuf>) {
    let _ = OUT.set(out);
}

/// Shows `ready` in the capture window, opening it or bringing the open one forward.
pub fn open(core: &CoreHandle, ready: CaptureReady) {
    let _ = CORE.set(core.clone());
    supersede();
    deliver(Scene::from_ready(ready, core.filter_generation()));
}

/// Answers `reply` with the selected frame, rendered as a save would render it, or `None` while
/// the window is closed.
#[cfg(feature = "js")]
pub fn request_image(reply: marin_plugins::CaptureImageReply) {
    let open = OPEN.lock().unwrap();
    let Some((host, _)) = open.as_ref() else {
        drop(open);
        return reply(Ok(None));
    };
    IMAGE_WAITERS.lock().unwrap().push(reply);
    let _ = host.send("image", JsonValue::Null);
}

/// The open window's selected frame.
#[cfg(feature = "js")]
pub fn selection() -> Option<marin_plugins::api::CaptureSelection> {
    SELECTION.lock().unwrap().clone()
}

#[cfg(feature = "js")]
fn set_selection(selection: Option<marin_plugins::api::CaptureSelection>) {
    *SELECTION.lock().unwrap() = selection;
}

/// Whether a plugin is waiting for the selected frame.
#[cfg(feature = "js")]
fn images_waiting() -> bool {
    !IMAGE_WAITERS.lock().unwrap().is_empty()
}

/// Answers every plugin waiting for the selected frame.
#[cfg(feature = "js")]
fn answer_image(image: Result<Option<marin_plugins::api::CaptureImage>, String>) {
    match &image {
        Ok(Some(i)) => println!("capture: image for plugins {} {}x{}", i.name, i.width, i.height),
        Ok(None) => println!("capture: image for plugins none"),
        Err(e) => println!("capture: image for plugins failed: {e}"),
    }
    for reply in std::mem::take(&mut *IMAGE_WAITERS.lock().unwrap()) {
        reply(image.clone());
    }
}

/// A plugin changed the native filters: the open window shows its frame through them again.
#[cfg(feature = "js")]
pub fn filters_changed() {
    send("filters", JsonValue::Null);
}

/// Puts `scene` in the window: the open one takes it, or a new one opens on it.
fn deliver(scene: Scene) {
    *INBOX.lock().unwrap() = Some(scene);
    windows::on_main(|| {
        if windows::raise(KIND) {
            send("scene", JsonValue::Null);
        } else {
            windows::open(CaptureScreen);
        }
    });
}

struct CaptureScreen;

impl Screen for CaptureScreen {
    fn spec(&self) -> WindowSpec {
        WindowSpec { kind: KIND, title: "キャプチャ".into(), size: (1140., 740.), min_size: (760., 520.), keeps_app: false, hidden_title: true, standard_title_bar: false, own_caption: false }
    }

    fn load(&self, view: &AppView, host: &HostChannel) {
        let preview = Preview::attach(view);
        *OPEN.lock().unwrap() = Some((host.clone(), preview));
        #[cfg(feature = "js")]
        if let Some(plugins) = crate::plugins::host() {
            plugins.subscribe(KIND, host.clone());
        }
        static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
        SUBSCRIBED.call_once(|| core().subscribe(|| send("core", JsonValue::Null)));
        view.load(Root::of::<view::Capture>().into());
    }

    fn closed(&self) {
        supersede();
        OPEN.lock().unwrap().take();
        INBOX.lock().unwrap().take();
        #[cfg(feature = "js")]
        {
            set_selection(None);
            answer_image(Ok(None));
            crate::plugins::close_panel(marin_plugins::api::Place::Capture);
        }
        println!("capture: closed");
    }
}
