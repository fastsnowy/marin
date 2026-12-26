//! The channel between the player and one engine of a plugin.
#![cfg_attr(not(feature = "runtime"), allow(dead_code))]

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Map;
use tokio::sync::Notify;

use crate::api::{
    Action, AppUpdate, ButtonSpec, CaptureCaption, CaptureFile, CaptureImage, Chapter, CommandInfo, CommandSpec, Enrichment,
    Event, FilterSpec, MediaInfo, NotifyLevel, Program, Recording, RecordingSource, Region, Reservation, Service, SinkFile,
    State, TitleParts,
};

pub(crate) type Reply<T> = std::sync::mpsc::Sender<Result<T, String>>;

/// What the player sends a plugin's engine.
pub(crate) enum ToPlugin {
    Event(Event),
    Command { id: String },
    Enrich { program: Program, reply: Reply<Option<Enrichment>> },
    Chapters { media: MediaInfo, reply: Reply<Vec<Chapter>> },
    /// Each title as the title normalizer reads it, in order; `None` where it leaves one to marin.
    Titles { titles: Vec<String>, reply: Reply<Vec<Option<TitleParts>>> },
    Sink { file: SinkFile, reply: Reply<()> },
    /// A button was pressed; a capture button gets the selected frame.
    Button { id: String, image: Option<CaptureImage>, reply: Reply<()> },
    Region { data: Vec<u8>, width: u32, height: u32, reply: Reply<Vec<u8>> },
}

/// What a plugin asks of the player.
#[derive(Debug, Clone, PartialEq)]
pub enum Outgoing {
    /// Show a notice over the player.
    Notify { plugin: String, text: String, level: NotifyLevel },
    /// The plugin's commands or buttons changed: bind their shortcuts and show their buttons
    /// again (`Plugin::commands`, `Plugin::buttons`).
    Commands { plugin: String },
    /// The plugin's native filters changed: apply them again (`Plugin::filters`).
    Filters { plugin: String },
    /// Merge these into the plugin's own settings, as the user's.
    SetSettings { plugin: String, values: Map<String, serde_json::Value> },
    /// Open the plugin's window `id`, or bring it forward.
    OpenWindow { plugin: String, id: String },
    /// Close the plugin's window `id` if it is open.
    CloseWindow { plugin: String, id: String },
    /// Float the plugin's window `id` above other windows, or stop it.
    SetWindowAlwaysOnTop { plugin: String, id: String, always_on_top: bool },
    /// Show the plugin's panel `id` in its window's drawer.
    OpenPanel { plugin: String, id: String },
    /// Close the drawer if it shows the plugin's panel `id`.
    ClosePanel { plugin: String, id: String },
    /// Do what the user could do in marin's windows.
    Run { plugin: String, action: Action },
    /// Open an `http(s)` URL in the default browser.
    OpenUrl { plugin: String, url: String },
    /// Show a folder, or a file selected in its folder, in the file manager. The path is
    /// canonical and one the plugin may reach (`Manifest::reaches`).
    RevealPath { plugin: String, path: std::path::PathBuf },
}

/// The extension points an engine provides.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Provides {
    pub enricher: bool,
    pub chapters: bool,
    pub sink: bool,
    pub titles: bool,
    /// The region a JS frame processor works on.
    pub region: Option<Region>,
}

/// An engine's queue: bounded, never blocking the sender, and keeping only the newest of each
/// state event.
pub(crate) struct Inbox {
    queue: Mutex<VecDeque<ToPlugin>>,
    ready: Notify,
    capacity: usize,
    dropped: AtomicU64,
}

impl Inbox {
    pub(crate) fn new(capacity: usize) -> Inbox {
        Inbox { queue: Mutex::default(), ready: Notify::new(), capacity, dropped: AtomicU64::new(0) }
    }

    /// Queues `message`. A state event replaces the queued one of its name and is always taken
    /// (at most one per name is queued); anything else is refused by a full queue (a call's reply
    /// is dropped, so its caller hears at once).
    pub(crate) fn push(&self, message: ToPlugin) -> bool {
        let mut queue = self.queue.lock().unwrap();
        let state = matches!(&message, ToPlugin::Event(e) if e.coalesces());
        if let ToPlugin::Event(event) = &message
            && state
        {
            let name = event.name();
            queue.retain(|m| !matches!(m, ToPlugin::Event(e) if e.name() == name));
        }
        let held = queue.iter().filter(|m| !matches!(m, ToPlugin::Event(e) if e.coalesces())).count();
        if !state && held >= self.capacity {
            drop(queue);
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        queue.push_back(message);
        drop(queue);
        self.ready.notify_one();
        true
    }

    /// Puts back a message taken by a pump that is giving way to a newer one.
    pub(crate) fn unshift(&self, message: ToPlugin) {
        self.queue.lock().unwrap().push_front(message);
        self.ready.notify_one();
    }

    pub(crate) async fn next(&self) -> ToPlugin {
        loop {
            if let Some(message) = self.queue.lock().unwrap().pop_front() {
                return message;
            }
            self.ready.notified().await;
        }
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// What the host answers plugins' queries from: the guide, the commands and its settings.
pub trait HostData: Send + Sync {
    fn services(&self) -> Vec<Service>;
    /// The guide's programmes of a service, oldest first.
    fn programs(&self, network_id: u32, service_id: u32) -> Vec<Program>;
    /// The built-in commands and every enabled plugin's.
    fn commands(&self) -> Vec<CommandInfo>;
    /// The order the enabled plugins load and their native filters run in (`Marin.pluginOrder`):
    /// plugin ids, first to last.
    fn plugin_order(&self) -> Vec<String>;
    /// Whether window `id` of `plugin` floats above others, as the user (its pin button) or the
    /// plugin last chose; `None` when neither did.
    fn window_always_on_top(&self, plugin: &str, id: &str) -> Option<bool>;
    /// marin's own settings as their JSON.
    fn app_settings(&self) -> serde_json::Value;
    /// Calls `reply`, from any thread, with the capture window's selected frame rendered per
    /// `caption` (or the window's current setting when `None`); `single` caps at one image
    /// (treating `Both` setting as `Burned` for `captureImage`); empty while the window is closed.
    fn capture_images(&self, caption: Option<CaptureCaption>, single: bool, reply: CaptureImagesReply);
    /// Calls `reply`, from any thread, with samples of the frames the player shows next.
    fn sample_frames(&self, request: crate::filter::SampleRequest, reply: crate::filter::SampleReply);
    /// The library's recordings of `source`, newest first.
    fn recordings(&self, source: RecordingSource, reply: HostReply<Vec<Recording>>);
    /// The library's captures, from the capture folder.
    fn captures(&self, reply: HostReply<Vec<CaptureFile>>);
    /// The reservations of the recorder the guide reserves with.
    fn reservations(&self, reply: HostReply<Vec<Reservation>>);
    /// Reserves a programme of the guide, as its 録画予約 button does.
    fn reserve(&self, network_id: u32, service_id: u32, event_id: u32, reply: HostReply<Reservation>);
    /// Cancels reservation `id`, as the guide's 予約取消 button does.
    fn cancel_reservation(&self, id: String, reply: HostReply<()>);
    /// Asks GitHub for marin's latest release, as the settings' 最新版を確認 button does.
    fn check_update(&self, reply: HostReply<AppUpdate>);
    /// Updates marin to its latest release, as the settings' 更新して再起動 button does: `true`
    /// once marin quits to restart into it, `false` when it replaces marin at quit (a recording
    /// is running) or marin is already up to date.
    fn install_update(&self, reply: HostReply<bool>);
}

/// How the host answers a query, from any thread.
pub type HostReply<T> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// What `HostData::capture_images` answers with.
pub type CaptureImagesReply = HostReply<Vec<CaptureImage>>;

/// Maximum number of errors retained per plugin.
pub const MAX_ERRORS: usize = 50;

pub(crate) fn push_error(errors: &Mutex<VecDeque<String>>, message: String) {
    let mut errors = errors.lock().unwrap();
    while errors.len() >= MAX_ERRORS {
        errors.pop_front();
    }
    errors.push_back(message);
}

/// State every engine of a plugin reads.
pub struct Shared {
    pub(crate) manifest: crate::manifest::Manifest,
    /// `<state>/plugins/<id>`, when the plugin keeps its data on disk.
    pub(crate) data_dir: Mutex<Option<std::path::PathBuf>>,
    pub state: Mutex<State>,
    pub settings: Mutex<Map<String, serde_json::Value>>,
    pub data: Mutex<Option<Arc<dyn HostData>>>,
    pub(crate) errors: Mutex<VecDeque<String>>,
}

/// One engine's end: its inbox, what it registered, and the plugin's shared state.
pub struct Bridge {
    pub plugin_id: String,
    /// True for the headless `main` engine; false for panel, overlay, and window views.
    pub(crate) is_headless: bool,
    /// Capabilities declared by the plugin manifest.
    pub(crate) capabilities: crate::manifest::Capabilities,
    /// The ids of the windows the manifest declares.
    pub(crate) windows: Vec<String>,
    /// The ids of the panels the manifest declares.
    pub(crate) panels: Vec<String>,
    /// Every engine of the plugin, this one included.
    pub(crate) peers: std::sync::Weak<Mutex<Vec<Arc<Bridge>>>>,
    pub shared: Arc<Shared>,
    pub(crate) inbox: Inbox,
    /// Bumped each time a VM binds to the bridge (a view's reload), retiring the old VM's pump.
    pub(crate) generation: AtomicU64,
    pub(crate) provides: Mutex<Provides>,
    pub(crate) commands: Mutex<Vec<CommandSpec>>,
    pub(crate) buttons: Mutex<Vec<ButtonSpec>>,
    pub(crate) filters: Mutex<Vec<FilterSpec>>,
    /// Listeners per event name: events nobody listens to are not queued.
    pub(crate) listening: Mutex<HashMap<String, usize>>,
    out: std::sync::mpsc::Sender<Outgoing>,
}

impl Bridge {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        plugin_id: String,
        is_headless: bool,
        capabilities: crate::manifest::Capabilities,
        windows: Vec<String>,
        panels: Vec<String>,
        peers: std::sync::Weak<Mutex<Vec<Arc<Bridge>>>>,
        shared: Arc<Shared>,
        out: std::sync::mpsc::Sender<Outgoing>,
        capacity: usize,
    ) -> Arc<Self> {
        Arc::new(Bridge {
            plugin_id,
            is_headless,
            capabilities,
            windows,
            panels,
            peers,
            shared,
            inbox: Inbox::new(capacity),
            generation: AtomicU64::new(0),
            provides: Mutex::default(),
            commands: Mutex::default(),
            buttons: Mutex::default(),
            filters: Mutex::default(),
            listening: Mutex::default(),
            out,
        })
    }

    pub(crate) fn record_error(&self, message: String) {
        push_error(&self.shared.errors, message);
    }

    pub(crate) fn send_out(&self, make: impl FnOnce(String) -> Outgoing) {
        let _ = self.out.send(make(self.plugin_id.clone()));
    }

    pub(crate) fn listens(&self, event: &str) -> bool {
        self.listening.lock().unwrap().get(event).is_some_and(|n| *n > 0)
    }

    pub(crate) fn unlisten(&self, event: &str) {
        if let Some(n) = self.listening.lock().unwrap().get_mut(event) {
            *n = n.saturating_sub(1);
        }
    }

    /// Forgets what the previous VM registered.
    pub(crate) fn reset(&self) {
        *self.provides.lock().unwrap() = Provides::default();
        self.listening.lock().unwrap().clear();
        let had_commands = !std::mem::take(&mut *self.commands.lock().unwrap()).is_empty();
        let had_buttons = !std::mem::take(&mut *self.buttons.lock().unwrap()).is_empty();
        if had_commands || had_buttons {
            self.send_out(|plugin| Outgoing::Commands { plugin });
        }
        if !std::mem::take(&mut *self.filters.lock().unwrap()).is_empty() {
            self.send_out(|plugin| Outgoing::Filters { plugin });
        }
    }
}
