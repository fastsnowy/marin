//! The core thread: it owns the `PlayerCore`, takes [`Msg`]s from the windows and the video
//! thread, ticks at display rate, and publishes a [`Snapshot`] to every subscribed window after a
//! tick that changed it. The video thread reads the current frame source from [`Feed`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use marin_guide::Band;
use marin_media::{Due, FrameTap};
use marin_player_core::logos::Logos;
use marin_player_core::player::{Command, CoreEvent, Live, PlayerCore};
use marin_player_core::prefs::effective_caption_font;
use marin_player_core::state::{self, Settings};
use marin_source::ServiceItemId;

use crate::present::{self, LogoUris, Pick, Snapshot};

pub type YuvFrame = crate::video::Frame;

#[cfg(target_os = "macos")]
fn present(frame: marin_media::VideoFrame) -> YuvFrame {
    frame
}

#[cfg(windows)]
use crate::video::present;

const TICK: Duration = Duration::from_micros(16_667);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

static ACTIVE: Mutex<Option<Sender<Msg>>> = Mutex::new(None);

pub enum Msg {
    Command(Command),
    /// Captures the frame on screen without waiting for live frames after it.
    CaptureImmediate,
    /// Saves or copies the frame on screen without opening the capture window.
    QuickCapture { copy_only: bool },
    /// `upload` is the time the video thread spent drawing the frame.
    Presented { due: Due<()>, upload: Duration },
    Pick(Pick),
    SelectService(ServiceItemId),
    Band(Band),
    SeekChapter(usize),
    Settings { edit: Box<dyn FnOnce(&mut Settings) + Send>, save: bool },
    SaveSettings,
    /// Stops the core thread so `PlayerCore` drops cleanly, signaling when done.
    Shutdown(mpsc::SyncSender<()>),
}

#[derive(Default)]
pub struct Feed {
    source: Mutex<Option<FrameTap<YuvFrame>>>,
    generation: AtomicU64,
    captions: AtomicBool,
    caption_font: Mutex<Option<String>>,
}

impl Feed {
    /// The current source and a number that changes whenever it does.
    pub fn source(&self) -> (u64, Option<FrameTap<YuvFrame>>) {
        let source = self.source.lock().unwrap().clone();
        (self.generation.load(Ordering::Acquire), source)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// The caption font while captions show (`Some(None)`: the default font).
    pub fn captions(&self) -> Option<Option<String>> {
        self.captions.load(Ordering::Relaxed).then(|| self.caption_font.lock().unwrap().clone())
    }

    fn set_source(&self, source: Option<FrameTap<YuvFrame>>) {
        *self.source.lock().unwrap() = source;
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    fn set_captions(&self, settings: &Settings) {
        *self.caption_font.lock().unwrap() = effective_caption_font(settings).map(str::to_owned);
        self.captions.store(settings.captions, Ordering::Relaxed);
    }
}

/// What the settings window shows of the core: the settings, the Mirakurun playing, the timeshift
/// buffer's retained seconds and size in MB while live TV plays, and what plays.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsView {
    pub settings: Settings,
    pub playing: Option<String>,
    pub buffer: Option<(u64, u32)>,
    /// The service, programme and broadcast time playing, for the file name preview.
    pub meta: (Option<String>, Option<String>, Option<marin_capture::Timestamp>),
}

impl SettingsView {
    /// The view of `core` when it differs from `current`; the settings are copied only when
    /// `settings_changed`.
    fn refresh(current: &SettingsView, core: &PlayerCore<YuvFrame>, settings_changed: bool) -> Option<Self> {
        let buffer = core.current_timeline().map(|t| {
            let retained = ((t.live - t.oldest).max(0) / marin_player_core::timeshift::SECOND) as u64;
            let mb = core.tuned().map_or(core.settings().clamped_timeshift_buffer_mb(), |t| (t.buffer.capacity() / (1 << 20)) as u32);
            (retained, mb)
        });
        let meta = core.capture_meta();
        let meta = (meta.service, meta.program, meta.broadcast_time);
        let playing = core.live().map(|l| l.client.base().to_string());
        if !settings_changed && (&playing, &buffer, &meta) == (&current.playing, &current.buffer, &current.meta) {
            return None;
        }
        let settings = if settings_changed { core.settings().clone() } else { current.settings.clone() };
        Some(SettingsView { settings, playing, buffer, meta })
    }
}

/// The service logos fetched for the Mirakurun connected, as `data:` URIs.
#[derive(Default)]
struct LogoCache {
    fetch: Logos,
    uris: LogoUris,
}

impl LogoCache {
    fn refetch(&mut self, core: &PlayerCore<YuvFrame>) {
        if let Some(live) = core.live() {
            self.fetch = Logos::fetch(live.client.clone(), live.guide.services());
        }
    }

    fn poll(&mut self) {
        use base64::Engine;
        let arrived = self.fetch.poll();
        if arrived.is_empty() {
            return;
        }
        let mut uris = (*self.uris).clone();
        let mut encoded: Vec<(*const u8, Arc<str>)> = Vec::new();
        for (id, png) in arrived {
            let uri = match encoded.iter().find(|(p, _)| *p == png.as_ptr()) {
                Some((_, uri)) => uri.clone(),
                None => {
                    let uri: Arc<str> = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png)).into();
                    encoded.push((png.as_ptr(), uri.clone()));
                    uri
                }
            };
            uris.insert(id, uri);
        }
        self.uris = Arc::new(uris);
    }
}

type Listener = Box<dyn Fn() + Send>;

struct Shared {
    snapshot: Mutex<Arc<Snapshot>>,
    settings: Mutex<Arc<SettingsView>>,
    guide: crate::guide::GuideFeed,
    listeners: Mutex<Vec<(Option<&'static str>, Listener)>>,
    feed: Arc<Feed>,
    #[cfg(feature = "js")]
    filters: Arc<crate::filters::Filters>,
}

impl Shared {
    fn notify(&self) {
        for (_, listener) in self.listeners.lock().unwrap().iter() {
            listener();
        }
    }
}

/// The windows' side of the core thread. Cheap to clone; usable from any thread.
#[derive(Clone)]
pub struct CoreHandle {
    tx: Sender<Msg>,
    shared: Arc<Shared>,
}

impl CoreHandle {
    pub fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
    }

    pub fn command(&self, command: Command) {
        self.send(Msg::Command(command));
    }

    pub fn edit(&self, save: bool, edit: impl FnOnce(&mut Settings) + Send + 'static) {
        self.send(Msg::Settings { edit: Box::new(edit), save });
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.shared.snapshot.lock().unwrap().clone()
    }

    pub fn settings(&self) -> Arc<SettingsView> {
        self.shared.settings.lock().unwrap().clone()
    }

    pub fn guide(&self) -> &crate::guide::GuideFeed {
        &self.shared.guide
    }

    /// Replaces `plugin`'s native filters; the specs left out come back as errors.
    #[cfg(feature = "js")]
    pub fn set_filters(&self, plugin: &str, specs: Vec<marin_plugins::api::FilterSpec>) -> Result<(), Vec<String>> {
        let result = self.shared.filters.set(plugin, specs);
        crate::capture::filters_changed();
        result
    }

    /// Sets the order the enabled plugins load and their filters run in, as the user set it in
    /// the settings' プラグイン page or a plugin with `Marin.run({ type: "setPluginOrder" })`.
    #[cfg(feature = "js")]
    pub fn set_plugin_order(&self, order: Vec<String>) {
        self.shared.filters.set_plugin_order(order);
        crate::capture::filters_changed();
    }

    #[cfg(not(feature = "js"))]
    pub fn set_plugin_order(&self, _order: Vec<String>) {}

    /// The order the plugins load and their filters run in, first to last.
    #[cfg(feature = "js")]
    pub fn plugin_order(&self) -> Vec<String> {
        self.shared.filters.plugin_order()
    }

    #[cfg(not(feature = "js"))]
    pub fn plugin_order(&self) -> Vec<String> {
        Vec::new()
    }

    /// The plugins' requests for samples of the frames shown (`Marin.sampleFrames`).
    #[cfg(feature = "js")]
    pub fn sampler(&self) -> &marin_plugins::filter::Sampler {
        &self.shared.filters.sampler
    }

    /// Bumped each time a plugin changes its native filters.
    #[cfg(feature = "js")]
    pub fn filter_generation(&self) -> u64 {
        self.shared.filters.generation()
    }

    #[cfg(not(feature = "js"))]
    pub fn filter_generation(&self) -> u64 {
        0
    }

    /// What captures run the frames they decode through.
    #[cfg(feature = "js")]
    pub fn capture_filter(&self) -> Option<marin_capture::FrameFilter> {
        Some(self.shared.filters.capture_filter())
    }

    #[cfg(not(feature = "js"))]
    pub fn capture_filter(&self) -> Option<marin_capture::FrameFilter> {
        None
    }

    #[cfg(windows)]
    pub fn feed(&self) -> Arc<Feed> {
        self.shared.feed.clone()
    }

    /// Calls `listener` on the core thread after every published snapshot.
    pub fn subscribe(&self, listener: impl Fn() + Send + 'static) {
        listener();
        self.shared.listeners.lock().unwrap().push((None, Box::new(listener)));
    }

    /// Calls `listener` on the core thread after every published snapshot, replacing any existing
    /// listener registered under `key`.
    pub fn subscribe_keyed(&self, key: &'static str, listener: impl Fn() + Send + 'static) {
        listener();
        let mut listeners = self.shared.listeners.lock().unwrap();
        listeners.retain(|(k, _)| *k != Some(key));
        listeners.push((Some(key), Box::new(listener)));
    }

    /// Removes the listener registered under `key`, if any.
    pub fn unsubscribe(&self, key: &'static str) {
        self.shared.listeners.lock().unwrap().retain(|(k, _)| *k != Some(key));
    }
}

#[cfg(target_os = "macos")]
impl crate::video::VideoFeed for CoreHandle {
    fn source(&self) -> (u64, Option<FrameTap<YuvFrame>>) {
        self.shared.feed.source()
    }

    fn generation(&self) -> u64 {
        self.shared.feed.generation()
    }

    fn captions(&self) -> Option<Option<String>> {
        self.shared.feed.captions()
    }

    fn presented(&self, due: Due<()>, upload: Duration) {
        self.send(Msg::Presented { due, upload });
    }
}

pub enum Origin {
    File(PathBuf),
    Recorded(Box<marin_source::RecordedProgram>),
    Mirakurun(Box<Live>),
}

pub fn spawn(origin: Origin, settings: Settings, launched: Instant) -> CoreHandle {
    let (tx, rx) = mpsc::channel();
    let feed = Arc::new(Feed::default());
    feed.set_captions(&settings);
    let shared = Arc::new(Shared {
        snapshot: Mutex::default(),
        settings: Mutex::default(),
        guide: Default::default(),
        listeners: Mutex::default(),
        feed,
        #[cfg(feature = "js")]
        filters: Arc::default(),
    });
    let handle = CoreHandle { tx, shared };
    let thread_handle = handle.clone();
    std::thread::Builder::new()
        .name("marin-core".into())
        .spawn(move || {
            let (mirakurun, first) = match origin {
                Origin::Mirakurun(live) => (Some(live), Command::Tune),
                Origin::File(path) => (None, Command::OpenFile(path)),
                Origin::Recorded(program) => (None, Command::OpenRecorded(program)),
            };
            #[cfg(feature = "js")]
            let present = {
                let filters = thread_handle.shared.filters.clone();
                move |mut frame: marin_media::VideoFrame| {
                    filters.play(&mut frame);
                    present(frame)
                }
            };
            let mut core = PlayerCore::new(Arc::new(present), settings, mirakurun, launched);
            if let Some(filter) = thread_handle.capture_filter() {
                core.set_capture_filter(filter);
            }
            core.command(first);
            if let Some(done) = run(core, rx, &thread_handle) {
                let _ = done.send(());
            }
        })
        .expect("spawn core thread");
    *ACTIVE.lock().unwrap() = Some(handle.tx.clone());
    handle
}

/// Stops the active core thread and waits for `PlayerCore` to drop (finalizing any active
/// recording and closing streams/decoders).
pub fn shutdown() {
    if let Some(tx) = ACTIVE.lock().unwrap().take() {
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if tx.send(Msg::Shutdown(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(SHUTDOWN_TIMEOUT);
        }
    }
    crate::player::quick::shutdown();
}

fn run(mut core: PlayerCore<YuvFrame>, rx: mpsc::Receiver<Msg>, this: &CoreHandle) -> Option<mpsc::SyncSender<()>> {
    let shared = &*this.shared;
    let mut band = None;
    let mut logos = LogoCache::default();
    logos.refetch(&core);
    let mut next = Instant::now();
    let mut settings_changed = true;
    loop {
        match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Msg::Shutdown(done)) => {
                shared.feed.set_source(None);
                return Some(done);
            }
            Ok(msg) => settings_changed |= handle(&mut core, msg, &mut band, &shared.feed, this),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
        let now = Instant::now();
        if now < next {
            continue;
        }
        next = (next + TICK).max(now);
        let events = core.tick(now);
        #[cfg(feature = "js")]
        if let Some(plugins) = crate::plugins::host() {
            plugins.observe(&core, &events);
        }
        for event in events {
            match event {
                CoreEvent::FrameSourceChanged => shared.feed.set_source(core.frame_source()),
                CoreEvent::ServiceChanged(_) => band = None,
                CoreEvent::Connected => {
                    band = None;
                    logos.refetch(&core);
                }
                #[cfg_attr(not(feature = "js"), allow(unused_mut))]
                CoreEvent::CaptureReady(mut ready) => {
                    #[cfg(feature = "js")]
                    if let Some(plugins) = crate::plugins::host() {
                        plugins.fill_meta(&mut ready.meta);
                    }
                    crate::capture::open(this, *ready)
                }
                CoreEvent::RecordingStarted { path } => println!("record: started {}", path.display()),
                CoreEvent::RecordingFinished { path, duration_ms } => println!("record: finished {} {duration_ms} ms", path.display()),
                _ => {}
            }
        }
        logos.poll();
        shared.guide.publish(&core, &logos.uris);
        let snapshot = present::snapshot(&core, band, &logos.uris);
        let mut changed = false;
        let mut current = shared.snapshot.lock().unwrap();
        if **current != snapshot {
            *current = Arc::new(snapshot);
            changed = true;
        }
        drop(current);
        let mut current = shared.settings.lock().unwrap();
        if let Some(view) = SettingsView::refresh(&current, &core, std::mem::take(&mut settings_changed)) {
            *current = Arc::new(view);
            changed = true;
        }
        drop(current);
        if changed {
            shared.notify();
        }
    }
}

/// Runs `msg`; true when it changed the settings.
fn handle(core: &mut PlayerCore<YuvFrame>, msg: Msg, band: &mut Option<Band>, feed: &Feed, this: &CoreHandle) -> bool {
    match msg {
        Msg::Command(command) => core.command(command),
        Msg::CaptureImmediate => core.capture_immediate(),
        Msg::QuickCapture { copy_only } => {
            let Some((mut meta, buffer, target)) = core.current_capture_snapshot() else {
                core.command(Command::Notify {
                    text: "キャプチャできる映像がありません".into(),
                    level: marin_player_core::player::NotifyLevel::Warn,
                });
                return false;
            };
            meta.broadcast_time = buffer.with_index(|i| i.broadcast_time(target.pts)).or(meta.broadcast_time);
            #[cfg(feature = "js")]
            if let Some(plugins) = crate::plugins::host() {
                plugins.fill_meta(&mut meta);
            }
            let video_pid = core.capture_video_track();
            let caption_track = core.capture_caption_track();
            let settings = core.settings().clone();
            let out = crate::capture::out();
            crate::player::quick::spawn(this.clone(), meta, buffer, target, video_pid, caption_track, settings, out, copy_only);
        }
        Msg::Presented { due, upload } => {
            core.presented(&due);
            let cell = &core.meter().upload;
            cell.set(cell.get() + upload);
        }
        Msg::Pick(pick) => core.command(Command::SelectTracks(pick.apply(core.selection()))),
        Msg::SelectService(id) => {
            if let Some(service) = core.live().and_then(|l| l.guide.services().iter().find(|s| s.id == id).cloned()) {
                core.command(Command::SelectService(service));
            }
        }
        Msg::Band(b) => *band = Some(b),
        Msg::SeekChapter(index) => {
            if let Some(chapter) = core.playback().chapters().get(index).cloned() {
                core.command(Command::SeekChapter(chapter));
            }
        }
        Msg::Settings { edit, save } => {
            let mut settings = core.settings().clone();
            edit(&mut settings);
            let changed = settings != *core.settings();
            if changed {
                feed.set_captions(&settings);
                crate::theme::set_ui_font(settings.ui_font.as_deref());
                core.set_settings(settings);
            }
            if save {
                state::save_settings(core.settings());
            }
            return changed;
        }
        Msg::SaveSettings => state::save_settings(core.settings()),
        Msg::Shutdown(_) => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn test_handle() -> CoreHandle {
        let (tx, _rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            snapshot: Mutex::default(),
            settings: Mutex::default(),
            guide: Default::default(),
            listeners: Mutex::default(),
            feed: Arc::default(),
            #[cfg(feature = "js")]
            filters: Arc::default(),
        });
        CoreHandle { tx, shared }
    }

    #[test]
    fn subscribe_keyed_replaces_duplicates_and_unsubscribe_removes() {
        let handle = test_handle();
        let unkeyed = Arc::new(AtomicUsize::new(0));
        let first = Arc::new(AtomicUsize::new(0));
        let second = Arc::new(AtomicUsize::new(0));

        handle.subscribe({
            let hits = unkeyed.clone();
            move || {
                hits.fetch_add(1, Ordering::Relaxed);
            }
        });
        handle.subscribe_keyed("settings", {
            let hits = first.clone();
            move || {
                hits.fetch_add(1, Ordering::Relaxed);
            }
        });
        assert_eq!((unkeyed.load(Ordering::Relaxed), first.load(Ordering::Relaxed)), (1, 1));

        handle.shared.notify();
        assert_eq!((unkeyed.load(Ordering::Relaxed), first.load(Ordering::Relaxed)), (2, 2));

        handle.subscribe_keyed("settings", {
            let hits = second.clone();
            move || {
                hits.fetch_add(1, Ordering::Relaxed);
            }
        });
        assert_eq!(second.load(Ordering::Relaxed), 1);
        assert_eq!(handle.shared.listeners.lock().unwrap().len(), 2);

        handle.shared.notify();
        assert_eq!((unkeyed.load(Ordering::Relaxed), first.load(Ordering::Relaxed), second.load(Ordering::Relaxed)), (3, 2, 2));

        handle.unsubscribe("settings");
        assert_eq!(handle.shared.listeners.lock().unwrap().len(), 1);

        handle.shared.notify();
        assert_eq!((unkeyed.load(Ordering::Relaxed), first.load(Ordering::Relaxed), second.load(Ordering::Relaxed)), (4, 2, 2));
    }
}
