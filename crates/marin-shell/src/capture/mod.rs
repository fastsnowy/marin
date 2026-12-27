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
mod thumbs;
mod timeline;
mod view;

#[cfg(test)]
pub(crate) use thumbs::tests::{captioned_sample_ts, captioned_sample_ts_with};

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use marin_player_core::player::CaptureReady;
use nsh_core::JsonValue;
use nsh_engine::{HostChannel, Root};

use crate::core::CoreHandle;
use crate::windows::{self, AppView, Screen, WindowSpec};
use model::{Scene, SceneKind};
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
#[cfg(feature = "js")]
struct ImageWaiter {
    caption: Option<marin_plugins::api::CaptureCaption>,
    single: bool,
    reply: marin_plugins::CaptureImagesReply,
}

/// Plugins waiting for the selected frame (`Marin.captureImage` / `Marin.captureImages`).
#[cfg(feature = "js")]
static IMAGE_WAITERS: Mutex<Vec<ImageWaiter>> = Mutex::new(Vec::new());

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

pub(crate) fn out() -> Option<PathBuf> {
    OUT.get().cloned().flatten()
}

fn preview() -> Option<Arc<Preview>> {
    OPEN.lock().unwrap().as_ref().map(|(_, p)| p.clone())
}

/// A keyframe decoded from a recording, by source, probe, byte offset and video.
type ShownRecording = ((usize, u64, u64, u64, Option<marin_ts::Pid>), marin_core::VideoFrame);
/// The last keyframe a scrub decoded from a recording: a drag that comes back to it in another
/// 200 ms bucket reuses its picture. Cleared by [`stop_scrub`].
static SCRUB_SHOWN: Mutex<Option<ShownRecording>> = Mutex::new(None);
static SCRUB: OnceLock<scrub::Scrub<scrub::ScrubSource>> = OnceLock::new();

/// The timeshift bar's keyframe preview, shown in the open window.
fn scrubber() -> &'static scrub::Scrub<scrub::ScrubSource> {
    SCRUB.get_or_init(|| {
        scrub::Scrub::spawn(
            |source: &scrub::ScrubSource, key, stop| match source {
                scrub::ScrubSource::Buffer { buffer, video_pid } => marin_capture::decode_keyframe_preview_with_video(buffer, key, *video_pid, stop).ok().map(|f| (key, f)),
                scrub::ScrubSource::Recording { source, probe, target_ms, video_pid } => {
                    let seek = marin_ts::seek::seek_keyframe(&**source, probe, *target_ms).ok()?;
                    let identity = (Arc::as_ptr(source) as *const () as usize, probe.total_bytes, probe.start_pts.ticks(), seek.byte_offset, *video_pid);
                    if let Some((cached, frame)) = SCRUB_SHOWN.lock().unwrap().as_ref()
                        && *cached == identity
                    {
                        return Some((seek.byte_offset, frame.clone()));
                    }
                    let reader = scrub::RecordingReader::new(source.clone(), seek.byte_offset, seek.psi_packets, 4 << 20, stop.clone());
                    let frame = marin_capture::decode_keyframe_preview_reader_with_video(reader, *video_pid, stop.clone()).ok()?;
                    // Under the lock, so a `stop_scrub` that set `stop` also clears what this stores.
                    let mut shown = SCRUB_SHOWN.lock().unwrap();
                    if !stop.load(Ordering::Acquire) {
                        *shown = Some((identity, frame.clone()));
                    }
                    Some((seek.byte_offset, frame))
                }
            },
            |(offset, frame)| {
                let Some(p) = preview() else { return };
                println!("capture: scrub preview offset={offset} pts={}", frame.pts.ticks());
                p.show(&frame, None);
            },
        )
    })
}

/// Ends a scrub: its decode stops, nothing it asked for shows, and its cached picture goes.
fn stop_scrub() {
    if let Some(scrub) = SCRUB.get() {
        scrub.stop();
    }
    SCRUB_SHOWN.lock().unwrap().take();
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

/// Reports `"expand_failed"` on drop unless disarmed right before delivering
/// `SceneKind::Expansion`, so a failed or cancelled background expansion never leaves
/// `Scene::expanding_window_ms` set.
pub(super) struct ExpandGuard {
    pub load: u64,
    pub armed: bool,
    pub error: Option<String>,
}

impl Drop for ExpandGuard {
    fn drop(&mut self) {
        if !self.armed || LOADS.load(Ordering::Acquire) != self.load {
            return;
        }
        let load = self.load;
        let error = self.error.take();
        {
            let mut inbox = INBOX.lock().unwrap();
            if let Some(s) = inbox.as_mut()
                && s.load_id == load
            {
                s.expanding_window_ms = None;
            }
        }
        let payload = JsonValue::Array(vec![
            JsonValue::from(load),
            error.map(JsonValue::from).unwrap_or(JsonValue::Null),
        ]);
        windows::on_main(move || {
            if LOADS.load(Ordering::Acquire) == load {
                send("expand_failed", payload);
            }
        });
    }
}

/// Shows `ready` in the capture window, opening it or bringing the open one forward.
/// When `ready.expand` is set, delivers the target frame first and decodes the surrounding window
/// on a background thread.
pub fn open(core: &CoreHandle, ready: CaptureReady) {
    let _ = CORE.set(core.clone());
    let (load, cancel) = supersede();
    let expand = ready.expand;
    let scene = Scene::from_ready(ready, core.filter_generation(), SceneKind::Fresh, load);
    let (buffer, meta, video_pid, caption, recording) = (
        scene.buffer.clone(),
        scene.meta.clone(),
        scene.video_pid,
        scene.caption_track,
        scene.recording.clone(),
    );
    deliver(scene);
    if let Some(exp) = expand {
        std::thread::Builder::new()
            .name("marin-capture-expand".into())
            .spawn(move || {
                let mut expand_guard = ExpandGuard { load, armed: true, error: None };
                let filters = self::core().filter_generation();
                let filter = self::core().capture_filter();
                let result = if exp.wait_after {
                    marin_capture::open_preview_session_cancelable_with_tracks(
                        &buffer,
                        exp.target,
                        exp.window,
                        cancel,
                        video_pid,
                        caption.0,
                        caption.1,
                        filter.as_ref(),
                    )
                } else {
                    marin_capture::open_preview_session_immediate_with_tracks(
                        &buffer,
                        exp.target,
                        exp.window,
                        cancel,
                        video_pid,
                        caption.0,
                        caption.1,
                        filter.as_ref(),
                    )
                };
                if LOADS.load(Ordering::Acquire) != load {
                    expand_guard.armed = false;
                    return;
                }
                match result {
                    Ok(session) => {
                        let f = &session.frames;
                        println!(
                            "capture: session frames={} first={} last={} selected={} pts={}",
                            f.len(),
                            f[0].pts.ticks(),
                            f[f.len() - 1].pts.ticks(),
                            session.selected,
                            f[session.selected].pts.ticks()
                        );
                        let read_before = session.read_before();
                        expand_guard.armed = false;
                        deliver(Scene {
                            session,
                            meta,
                            buffer,
                            read_before,
                            video_pid,
                            caption_track: caption,
                            filters,
                            recording,
                            kind: SceneKind::Expansion,
                            load_id: load,
                            expanding_window_ms: None,
                        });
                    }
                    Err(marin_capture::Error::Cancelled) => {}
                    Err(e) => eprintln!("marin: capture expand: {e}"),
                }
            })
            .expect("spawn capture expand thread");
    }
}

/// Answers `reply` with the selected frame rendered per `caption` (or the window's current
/// setting when `None`), or `[]` while the window is closed.
#[cfg(feature = "js")]
pub fn request_images(caption: Option<marin_plugins::api::CaptureCaption>, single: bool, reply: marin_plugins::CaptureImagesReply) {
    let open = OPEN.lock().unwrap();
    let Some((host, _)) = open.as_ref() else {
        drop(open);
        return reply(Ok(Vec::new()));
    };
    IMAGE_WAITERS.lock().unwrap().push(ImageWaiter { caption, single, reply });
    let _ = host.send("image", JsonValue::Null);
}

/// The open window's selected frame.
#[cfg(feature = "js")]
pub fn selection() -> Option<marin_plugins::api::CaptureSelection> {
    let selection = SELECTION.lock().unwrap().clone()?;
    Some(marin_plugins::api::CaptureSelection { always_on_top: windows::on_top(KIND), ..selection })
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

/// Takes every queued image waiter.
#[cfg(feature = "js")]
fn take_waiters() -> Vec<ImageWaiter> {
    std::mem::take(&mut *IMAGE_WAITERS.lock().unwrap())
}

/// Answers every waiting plugin with an empty list when the capture window closes.
#[cfg(feature = "js")]
fn close_waiters() {
    for waiter in take_waiters() {
        (waiter.reply)(Ok(Vec::new()));
    }
}

/// A plugin changed the native filters: the open window shows its frame through them again.
#[cfg(feature = "js")]
pub fn filters_changed() {
    send("filters", JsonValue::Null);
}

/// Puts `scene` in the window: the open one takes it, or a new one opens on it.
fn deliver(mut scene: Scene) {
    if scene.load_id != LOADS.load(Ordering::Acquire) {
        return;
    }
    let mut inbox = INBOX.lock().unwrap();
    if scene.load_id != LOADS.load(Ordering::Acquire) {
        return;
    }
    if scene.kind == SceneKind::Expansion
        && let Some(prev) = inbox.as_ref()
        && prev.load_id == scene.load_id
        && matches!(prev.kind, SceneKind::Fresh | SceneKind::Jump)
    {
        scene.kind = prev.kind;
    }
    *inbox = Some(scene);
    drop(inbox);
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
        stop_scrub();
        refilter::cancel();
        thumbs::clear();
        OPEN.lock().unwrap().take();
        INBOX.lock().unwrap().take();
        #[cfg(feature = "js")]
        {
            set_selection(None);
            close_waiters();
            crate::plugins::close_panel(marin_plugins::api::Place::Capture);
        }
        println!("capture: closed");
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;
    use std::path::PathBuf;
    use std::time::Duration;

    use marin_player_core::playback::ms_to_ticks;
    use marin_player_core::timeshift::resolve_capture_target;

    use super::*;

    #[test]
    fn expand_guard_clears_inbox_expanding_window_for_active_load_only() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
        let ts = std::fs::read(&path).expect("sample.ts fixture");
        let buf_path = std::env::temp_dir().join(format!("marin-expand-guard-{}.buf", std::process::id()));
        let packets = NonZeroU64::new((ts.len() / 188 + 1) as u64).unwrap();
        let (mut writer, buffer) = marin_buffer::create(&buf_path, packets).unwrap();
        writer.append(&ts).unwrap();
        let target = resolve_capture_target(&buffer, ms_to_ticks(2_000)).unwrap();
        let session = marin_capture::open_preview_session_immediate(
            &buffer,
            target,
            Duration::from_millis(250),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let read_before = session.read_before();

        // 1. Active load: dropping an armed ExpandGuard clears expanding_window_ms in INBOX.
        let (load, _stop) = supersede();
        *INBOX.lock().unwrap() = Some(Scene {
            session,
            meta: marin_capture::Meta::default(),
            buffer: buffer.clone(),
            read_before,
            video_pid: None,
            caption_track: (None, 0),
            filters: 0,
            recording: None,
            kind: SceneKind::Fresh,
            load_id: load,
            expanding_window_ms: Some(2000.0),
        });
        drop(ExpandGuard { load, armed: true, error: Some("test failure".into()) });
        let first_scene = INBOX.lock().unwrap().take().expect("scene still in INBOX");
        assert_eq!(first_scene.expanding_window_ms, None);

        // 2. Superseded load: dropping an older ExpandGuard must not clear a newer load's INBOX.
        let (newer_load, _stop2) = supersede();
        *INBOX.lock().unwrap() = Some(Scene {
            session: first_scene.session,
            meta: marin_capture::Meta::default(),
            buffer,
            read_before,
            video_pid: None,
            caption_track: (None, 0),
            filters: 0,
            recording: None,
            kind: SceneKind::Jump,
            load_id: newer_load,
            expanding_window_ms: Some(1500.0),
        });
        drop(ExpandGuard { load, armed: true, error: Some("stale failure".into()) });
        let newer_expanding = INBOX.lock().unwrap().as_ref().and_then(|s| s.expanding_window_ms);
        assert_eq!(newer_expanding, Some(1500.0));

        INBOX.lock().unwrap().take();
        let _ = std::fs::remove_file(&buf_path);
    }
}
