//! `@marin/host`: what a plugin's TSX imports to reach the player.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use nsh_core::JsonValue;
use nsh_core::element::{CallCx, Callback, Stop, engine_context, module};

use crate::api::{
    Action, AppUpdate, BUILTIN_COMMANDS, ButtonSpec, CaptureCaption, CaptureFile, CaptureImage, CaptureImageOptions,
    CaptureImagesOptions, Chapter, CommandInfo, CommandSpec, Enrichment, FilterSpec, FrameSample, MaybeAsync, MediaInfo,
    NormalizedTitle, NotifyLevel, Program, Recording, RecordingSource, Region, Reservation, SampleOptions, Service,
    SettingValues, Settles, SinkFile, State, TitleParts,
};
use crate::bridge::{Bridge, HostData, HostReply, Outgoing, ToPlugin};

/// The engine's link to its plugin, given in its `EngineContext`.
#[cfg_attr(not(feature = "runtime"), allow(dead_code))]
#[derive(Clone)]
pub struct Bound(pub Arc<Bridge>);

static VIEWS: Mutex<Option<HashMap<String, Arc<Bridge>>>> = Mutex::new(None);

#[cfg(feature = "runtime")]
pub(crate) fn offer(token: String, bridge: Arc<Bridge>) {
    VIEWS.lock().unwrap().get_or_insert_with(HashMap::new).insert(token, bridge);
}

#[cfg(feature = "runtime")]
pub(crate) fn withdraw(token: &str) {
    if let Some(map) = VIEWS.lock().unwrap().as_mut() {
        map.remove(token);
    }
}

/// The most pixels a JS region processor gets per frame.
pub const MAX_REGION_PIXELS: u32 = 512 * 512;
/// The most frames one `sampleFrames` call takes.
pub const MAX_SAMPLES: u32 = 300;
/// The longest button label, in characters.
pub const MAX_BUTTON_LABEL_CHARS: usize = 32;
/// The longest notification text, in characters.
pub const MAX_NOTIFY_CHARS: usize = 512;

type RegionProcessor = Callback<(Vec<u8>, u32, u32), Vec<u8>>;

#[derive(Default)]
struct Local {
    bridge: Option<Arc<Bridge>>,
    listeners: Vec<(u64, String, Callback<JsonValue>)>,
    next: u64,
    commands: HashMap<String, Callback>,
    buttons: HashMap<String, Callback<Option<CaptureImage>, Settles>>,
    /// Open IPC connections, by handle; dropping one closes it.
    #[cfg(feature = "runtime")]
    ipc: HashMap<u32, crate::ipc::Conn>,
    enricher: Option<Callback<Program, MaybeAsync<Option<Enrichment>>>>,
    chapters: Option<Callback<MediaInfo, MaybeAsync<Vec<Chapter>>>>,
    titles: Option<Callback<String, MaybeAsync<Option<TitleParts>>>>,
    sink: Option<Callback<SinkFile, Settles>>,
    region: Option<RegionProcessor>,
    pumping: bool,
}

thread_local! {
    static LOCAL: RefCell<Local> = RefCell::new(Local::default());
}

fn bridge() -> Option<Arc<Bridge>> {
    engine_context::<Bound>().map(|b| b.0.clone()).or_else(|| LOCAL.with(|l| l.borrow().bridge.clone()))
}

fn start_pump(cx: &CallCx<'_>) {
    let Some(bridge) = bridge() else { return };
    if LOCAL.with(|l| std::mem::replace(&mut l.borrow_mut().pumping, true)) {
        return;
    }
    let generation = bridge.generation.load(Ordering::SeqCst);
    cx.start(async move {
        loop {
            let message = bridge.inbox.next().await;
            if bridge.generation.load(Ordering::SeqCst) != generation {
                bridge.inbox.unshift(message);
                return;
            }
            deliver(&bridge, message).await;
        }
    });
}

async fn deliver(bridge: &Bridge, message: ToPlugin) {
    match message {
        ToPlugin::Event(event) => {
            let name = event.name();
            let listeners: Vec<_> = LOCAL.with(|l| {
                l.borrow().listeners.iter().filter(|(_, n, _)| n == name).map(|(_, _, c)| c.clone()).collect()
            });
            let data = event.data();
            for listener in listeners {
                if let Err(e) = listener.call_async(data.clone()).await {
                    log::warn!("listener of {name}: {e}");
                    bridge.record_error(format!("listener of {name}: {e}"));
                }
            }
        }
        ToPlugin::Command { id } => {
            if let Some(run) = LOCAL.with(|l| l.borrow().commands.get(&id).cloned())
                && let Err(e) = run.call_async(()).await
            {
                log::warn!("command {id}: {e}");
                bridge.record_error(format!("command {id}: {e}"));
            }
        }
        ToPlugin::Enrich { program, reply } => {
            let result = match LOCAL.with(|l| l.borrow().enricher.clone()) {
                Some(f) => f.call_async(program).await.map(|r| r.0),
                None => Err("no enricher".into()),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Titles { titles, reply } => {
            let result = match LOCAL.with(|l| l.borrow().titles.clone()) {
                Some(f) => {
                    let mut parts = Vec::with_capacity(titles.len());
                    for title in titles {
                        match f.call_async(title).await {
                            Ok(p) => parts.push(p.0),
                            Err(e) => {
                                log::warn!("title normalizer: {e}");
                                bridge.record_error(format!("title normalizer: {e}"));
                                parts.push(None);
                            }
                        }
                    }
                    Ok(parts)
                }
                None => Err("no title normalizer".into()),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Chapters { media, reply } => {
            let result = match LOCAL.with(|l| l.borrow().chapters.clone()) {
                Some(f) => f.call_async(media).await.map(|r| r.0),
                None => Err("no chapter provider".into()),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Sink { file, reply } => {
            let result = match LOCAL.with(|l| l.borrow().sink.clone()) {
                Some(f) => f.call_async(file).await.map(|_| ()),
                None => Err("no sink".into()),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Button { id, image, reply } => {
            let result = match LOCAL.with(|l| l.borrow().buttons.get(&id).cloned()) {
                Some(f) => f.call_async(image).await.map(|_| ()),
                None => Err(format!("no button {id}")),
            };
            let _ = reply.send(result);
        }
        ToPlugin::Region { data, width, height, reply } => {
            let result = match LOCAL.with(|l| l.borrow().region.clone()) {
                Some(f) => f.call_async((data, width, height)).await,
                None => Err("no region processor".into()),
            };
            let _ = reply.send(result);
        }
    }
}

fn valid_command_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether `shortcut` is `[modifier-]*key` in marin's keymap syntax.
fn valid_shortcut(shortcut: &str) -> bool {
    const MODIFIERS: [&str; 8] = ["ctrl", "alt", "shift", "fn", "secondary", "cmd", "super", "win"];
    let parts: Vec<_> = shortcut.split('-').collect();
    let (key, modifiers) = match parts.as_slice() {
        [.., "", ""] if shortcut.ends_with("--") => ("-", &parts[..parts.len() - 2]),
        [modifiers @ .., key] => (*key, modifiers),
        [] => return false,
    };
    !key.is_empty() && modifiers.iter().all(|m| MODIFIERS.contains(&m.to_ascii_lowercase().as_str()))
}

mod lit {
    //! String literal types for the overloads of `Marin.on`.
    use nsh_core::element::{JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes};

    macro_rules! literals {
        ($($ty:ident = $lit:literal),* $(,)?) => {$(
            pub struct $ty;
            impl JsValue for $ty {
                fn ts_type(_types: &mut TsTypes) -> String {
                    format!("{:?}", $lit)
                }
                fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
                    match String::from_js(value)?.as_str() {
                        $lit => Ok($ty),
                        other => Err(PropError(format!("expected {:?}, got {other:?}", $lit))),
                    }
                }
                fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
                    $lit.to_owned().to_js(host)
                }
            }
        )*};
    }

    literals!(
        State = "state",
        Settings = "settings",
        Tuned = "tuned",
        Opened = "opened",
        Stopped = "stopped",
        RecordingStarted = "recordingStarted",
        RecordingStopped = "recordingStopped",
        CaptureSaved = "captureSaved",
        Caption = "caption",
        AppSettings = "appSettings",
        Message = "message",
    );
}

/// marin to a plugin: everything its windows show (`state`, the events, `services`, `programs`)
/// and everything they let the user do (`run`), the places a plugin's UI and logic plug in, and
/// local IPC.
#[module]
pub struct Marin;

#[module]
impl Marin {
    /// Binds this view to its plugin with the token the host passed in `host.params.marin`. Call it
    /// first, before anything else of `Marin`.
    pub fn attach(token: String) -> bool {
        let found = VIEWS.lock().unwrap().as_ref().and_then(|m| m.get(&token).cloned());
        if let Some(bridge) = &found {
            bridge.generation.fetch_add(1, Ordering::SeqCst);
            bridge.reset();
        }
        let ok = found.is_some();
        LOCAL.with(|l| *l.borrow_mut() = Local { bridge: found, ..Local::default() });
        ok
    }

    /// The plugin's id.
    pub fn id() -> String {
        bridge().map(|b| b.plugin_id.clone()).unwrap_or_default()
    }

    /// The running marin version (e.g. `0.1.0`).
    pub fn host_version() -> String {
        env!("CARGO_PKG_VERSION").to_owned()
    }

    /// Everything the player shows now; the `state` event brings changes.
    pub fn state() -> State {
        bridge().map(|b| b.shared.state.lock().unwrap().clone()).unwrap_or_default()
    }

    /// Does what the user could do in marin's windows: a built-in command, a seek, a tune, a
    /// setting. Throws when the action is malformed; what the player then does shows in `state`.
    pub fn run(action: Action) -> Result<(), String> {
        match &action {
            Action::Command { command, plugin: None } if !BUILTIN_COMMANDS.contains(&command.as_str()) => {
                return Err(format!("no built-in command `{command}`"));
            }
            Action::OpenSettings { page: Some(page) } if !crate::api::SETTINGS_PAGES.iter().any(|p| p.eq_ignore_ascii_case(page)) => {
                return Err(format!("no settings page `{page}`"));
            }
            Action::SetVolume { volume } if !(0.0..=1.0).contains(volume) => return Err(format!("volume {volume} is not 0 to 1")),
            Action::SeekGuide { at_ms, network_id, service_id, event_id } => {
                crate::api::validate_seek_guide(*at_ms, *network_id, *service_id, *event_id)?;
            }
            _ => {}
        }
        let b = bridge().ok_or("not attached to a plugin")?;
        b.send_out(|plugin| Outgoing::Run { plugin, action });
        Ok(())
    }

    /// The built-in commands and every enabled plugin's, with the keys bound to them now; run one
    /// with `run({ type: "command", command, plugin })`.
    pub fn commands() -> Vec<CommandInfo> {
        data(|d| d.commands())
    }

    /// The order the enabled plugins load in and their native filters (`setFilters`) run in, as
    /// the user set it in the settings' プラグイン page or with `run({ type: "setPluginOrder" })`:
    /// plugin ids, first to last.
    pub fn plugin_order() -> Vec<String> {
        data(|d| d.plugin_order())
    }

    /// The services of the connected Mirakurun or EDCB, in guide order.
    pub fn services() -> Vec<Service> {
        data(|d| d.services())
    }

    /// The guide's programmes of a service, oldest first.
    pub fn programs(network_id: u32, service_id: u32) -> Vec<Program> {
        data(|d| d.programs(network_id, service_id))
    }

    /// marin's own settings, as saved (`settings.json`); change one with
    /// `run({ type: "setAppSetting" })`.
    pub fn app_settings() -> JsonValue {
        data(|d| d.app_settings())
    }

    /// Opens an `http` or `https` URL in the default browser.
    pub fn open_url(url: String) -> Result<(), String> {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err("only http and https URLs open".into());
        }
        if url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"') {
            return Err("URL contains invalid characters".into());
        }
        let b = bridge().ok_or("not attached to a plugin")?;
        b.send_out(|plugin| Outgoing::OpenUrl { plugin, url });
        Ok(())
    }

    /// Shows a folder in the file manager (Finder, File Explorer), or a file selected in its
    /// folder. `path` is absolute or starts with `${dataDir}`, exists, and is one the plugin may
    /// reach: in its data folder, under a root of `capabilities.files` or the folder of a
    /// `folder` setting, or the file of a `file` setting. Throws for any other path.
    pub fn reveal_path(path: String) -> Result<(), String> {
        let b = bridge().ok_or("not attached to a plugin")?;
        let data_dir = b.shared.data_dir.lock().unwrap().clone();
        let requested = if path.starts_with("${") {
            let storage = data_dir.as_ref().map(|d| d.join("data")).ok_or("the plugin keeps no data folder")?;
            nsh_core::access::TrustedPaths::default().resolve_root(&path, &storage).map_err(|e| format!("{path}: {e}"))?
        } else {
            std::path::PathBuf::from(&path)
        };
        if !requested.is_absolute() {
            return Err(format!("{path}: not an absolute path"));
        }
        let canonical = std::fs::canonicalize(&requested).map_err(|e| format!("{path}: {e}"))?;
        let values = b.shared.settings.lock().unwrap().clone();
        if !b.shared.manifest.reaches(&values, data_dir.as_deref(), &canonical, true) {
            return Err(format!("{path}: outside what the plugin may reach"));
        }
        b.send_out(|plugin| Outgoing::RevealPath { plugin, path: canonical });
        Ok(())
    }

    /// Connects to another app's local socket (macOS: a Unix domain socket `name` in the per-user
    /// temp or runtime folder) or named pipe (Windows: `\\.\pipe\<name>`), such as Discord's
    /// `discord-ipc-0`. `onData` gets what it sends; `onClose` runs once when either side closes.
    /// Returns the handle for `ipcWrite` and `ipcClose`.
    pub fn ipc_connect(
        name: String,
        #[args(data)] on_data: Callback<Vec<u8>>,
        on_close: Callback,
        cx: CallCx<'_>,
    ) -> Result<u32, String> {
        #[cfg(feature = "runtime")]
        {
            let b = bridge().ok_or("not attached to a plugin")?;
            if !b.capabilities.allows_ipc(&name) {
                return Err(format!("ipc \"{name}\" is not allowed by capabilities.ipc"));
            }
            if LOCAL.with(|l| l.borrow().ipc.len() >= crate::ipc::MAX_CONNECTIONS) {
                return Err(format!("too many open IPC connections (max {})", crate::ipc::MAX_CONNECTIONS));
            }
            let (conn, mut data) = crate::ipc::connect(&name)?;
            let handle = LOCAL.with(|l| {
                let mut l = l.borrow_mut();
                l.next += 1;
                let handle = l.next as u32;
                l.ipc.insert(handle, conn);
                handle
            });
            cx.start(async move {
                while let Some(chunk) = data.recv().await {
                    if let Err(e) = on_data.call_async(chunk).await {
                        log::warn!("ipc {name}: {e}");
                        b.record_error(format!("ipc {name}: {e}"));
                    }
                }
                LOCAL.with(|l| l.borrow_mut().ipc.remove(&handle));
                let _ = on_close.call_async(()).await;
            });
            Ok(handle)
        }
        #[cfg(not(feature = "runtime"))]
        {
            let _ = (name, on_data, on_close, cx);
            Err("no IPC in this build".into())
        }
    }

    /// Sends `data` on IPC connection `handle`.
    pub fn ipc_write(handle: u32, data: Vec<u8>) -> Result<(), String> {
        #[cfg(feature = "runtime")]
        {
            LOCAL.with(|l| l.borrow().ipc.get(&handle).ok_or_else(|| format!("no IPC connection {handle}"))?.write(data))
        }
        #[cfg(not(feature = "runtime"))]
        {
            let _ = (handle, data);
            Err("no IPC in this build".into())
        }
    }

    /// Closes IPC connection `handle`; its `onClose` runs.
    pub fn ipc_close(handle: u32) {
        #[cfg(feature = "runtime")]
        LOCAL.with(|l| l.borrow_mut().ipc.remove(&handle));
        #[cfg(not(feature = "runtime"))]
        let _ = handle;
    }

    /// The plugin's settings: what the user saved, over the manifest's defaults. The `settings`
    /// event brings new ones.
    pub fn settings() -> SettingValues {
        SettingValues(bridge().map(|b| b.shared.settings.lock().unwrap().clone()).unwrap_or_default())
    }

    /// Shows `text` over the player (cut at 512 characters).
    pub fn notify(text: String, level: Option<NotifyLevel>) {
        if let Some(b) = bridge() {
            let text: String = text.chars().take(MAX_NOTIFY_CHARS).collect();
            b.send_out(|plugin| Outgoing::Notify { plugin, text, level: level.unwrap_or_default() });
        }
    }

    /// Adds a command to the palette and the keymap, with its default shortcuts; `run` runs when
    /// the user picks it or presses one. Registering an id again replaces it.
    pub fn register_command(spec: CommandSpec, run: Callback, cx: CallCx<'_>) -> Result<(), String> {
        if !valid_command_id(&spec.id) {
            return Err(format!("command id `{}` is not 1-64 of a-z 0-9 . _ -", spec.id));
        }
        if let Some(bad) = spec.shortcuts.iter().find(|s| !valid_shortcut(s)) {
            return Err(format!("shortcut `{bad}` is not [modifier-]*key"));
        }
        let Some(b) = bridge() else { return Err("not attached to a plugin".into()) };
        LOCAL.with(|l| l.borrow_mut().commands.insert(spec.id.clone(), run));
        {
            let mut commands = b.commands.lock().unwrap();
            commands.retain(|c| c.id != spec.id);
            commands.push(spec);
        }
        b.send_out(|plugin| Outgoing::Commands { plugin });
        start_pump(&cx);
        Ok(())
    }

    /// Adds a button to the player's control bar (`place: "player"`) or the capture window's
    /// bottom bar (`"capture"`). `run` runs when the user presses it; a capture button gets the
    /// selected frame, rendered as a save would render it (`null` for a player button). A capture
    /// button shows busy until `run` settles, and an error it throws is shown in the window.
    /// Adding an id again replaces it.
    pub fn add_button(
        spec: ButtonSpec,
        #[args(image)] run: Callback<Option<CaptureImage>, Settles>,
        cx: CallCx<'_>,
    ) -> Result<(), String> {
        if !valid_command_id(&spec.id) {
            return Err(format!("button id `{}` is not 1-64 of a-z 0-9 . _ -", spec.id));
        }
        if spec.label.trim().is_empty() || spec.label.chars().count() > MAX_BUTTON_LABEL_CHARS {
            return Err(format!("a button label is 1-{MAX_BUTTON_LABEL_CHARS} characters"));
        }
        let Some(b) = bridge() else { return Err("not attached to a plugin".into()) };
        LOCAL.with(|l| l.borrow_mut().buttons.insert(spec.id.clone(), run));
        {
            let mut buttons = b.buttons.lock().unwrap();
            buttons.retain(|a| a.id != spec.id);
            buttons.push(spec);
        }
        b.send_out(|plugin| Outgoing::Commands { plugin });
        start_pump(&cx);
        Ok(())
    }

    /// Calls `listener` with every event of that name the player emits; returns a function that
    /// stops it.
    #[overload(fn(event: lit::State, #[args(state)] listener: Callback<State>) -> Stop)]
    #[overload(fn(event: lit::Settings, #[args(settings)] listener: Callback<SettingValues>) -> Stop)]
    #[overload(fn(event: lit::Tuned, #[args(service)] listener: Callback<Service>) -> Stop)]
    #[overload(fn(event: lit::Opened, #[args(opened)] listener: Callback<crate::api::Opened>) -> Stop)]
    #[overload(fn(event: lit::Stopped, listener: Callback) -> Stop)]
    #[overload(fn(event: lit::RecordingStarted, #[args(recording)] listener: Callback<crate::api::RecordingFile>) -> Stop)]
    #[overload(fn(event: lit::RecordingStopped, #[args(recording)] listener: Callback<crate::api::RecordingFile>) -> Stop)]
    #[overload(fn(event: lit::CaptureSaved, #[args(capture)] listener: Callback<crate::api::CaptureSaved>) -> Stop)]
    #[overload(fn(event: lit::Caption, #[args(caption)] listener: Callback<crate::api::Caption>) -> Stop)]
    #[overload(fn(event: lit::AppSettings, #[args(settings)] listener: Callback<JsonValue>) -> Stop)]
    #[overload(fn(event: lit::Message, #[args(data)] listener: Callback<JsonValue>) -> Stop)]
    pub fn on(event: String, listener: Callback<JsonValue>, cx: CallCx<'_>) -> Stop {
        let bound = bridge();
        if let Some(b) = &bound {
            *b.listening.lock().unwrap().entry(event.clone()).or_default() += 1;
        }
        let id = LOCAL.with(|l| {
            let mut l = l.borrow_mut();
            l.next += 1;
            let id = l.next;
            l.listeners.push((id, event.clone(), listener));
            id
        });
        start_pump(&cx);
        Stop::new(move || {
            let removed = LOCAL.with(|l| {
                let mut l = l.borrow_mut();
                let before = l.listeners.len();
                l.listeners.retain(|(i, _, _)| *i != id);
                before != l.listeners.len()
            });
            if removed && let Some(b) = bound {
                b.unlisten(&event);
            }
        })
    }

    /// Makes `enrich` the plugin's enricher: given a programme, it returns metadata to merge, or
    /// `null` when it knows nothing.
    pub fn provide_enricher(#[args(program)] enrich: Callback<Program, MaybeAsync<Option<Enrichment>>>, cx: CallCx<'_>) -> Result<(), String> {
        let b = require_main("provideEnricher")?;
        LOCAL.with(|l| l.borrow_mut().enricher = Some(enrich));
        b.provides.lock().unwrap().enricher = true;
        start_pump(&cx);
        Ok(())
    }

    /// Makes `normalize` the plugin's title normalizer: given an EPG title, it returns the series
    /// and episode marin should read from it, or `null` to leave it to marin's own rules. Its
    /// series wins over folder names and recorders' series titles in the library and names the
    /// folder a recording is saved in; enrichers' `work` and `episode` win over it for the
    /// programme playing. Enabled normalizers are asked in turn until one answers.
    pub fn provide_title_normalizer(
        #[args(title)] normalize: Callback<String, MaybeAsync<Option<TitleParts>>>,
        cx: CallCx<'_>,
    ) -> Result<(), String> {
        let b = require_main("provideTitleNormalizer")?;
        LOCAL.with(|l| l.borrow_mut().titles = Some(normalize));
        b.provides.lock().unwrap().titles = true;
        start_pump(&cx);
        Ok(())
    }

    /// Reads an EPG title as marin's own rules do, without asking title normalizers: the series
    /// name, the episode part and the key the library groups series by.
    pub fn normalize_title(title: String) -> NormalizedTitle {
        let series = marin_core::title::extract_series_title(&title);
        NormalizedTitle {
            episode: marin_core::title::extract_episode(&title),
            key: marin_core::title::series_key(&series),
            series,
        }
    }

    /// Makes `provide` the plugin's chapter provider: given a file, it returns chapters for the
    /// player's timeline.
    pub fn provide_chapters(#[args(media)] provide: Callback<MediaInfo, MaybeAsync<Vec<Chapter>>>, cx: CallCx<'_>) -> Result<(), String> {
        let b = require_main("provideChapters")?;
        LOCAL.with(|l| l.borrow_mut().chapters = Some(provide));
        b.provides.lock().unwrap().chapters = true;
        start_pump(&cx);
        Ok(())
    }

    /// Makes `send` the plugin's sink: it gets each capture or recording the user sends to it.
    pub fn provide_sink(#[args(file)] send: Callback<SinkFile, Settles>, cx: CallCx<'_>) -> Result<(), String> {
        let b = require_main("provideSink")?;
        LOCAL.with(|l| l.borrow_mut().sink = Some(send));
        b.provides.lock().unwrap().sink = true;
        start_pump(&cx);
        Ok(())
    }

    /// Makes `process` the processor of `region` of each frame (at most 512×512 pixels): it gets
    /// the region as yuv420p (the Y, U and V planes in turn), its width and height, and returns
    /// the bytes to show. Whole-frame work belongs in a native filter (`setFilters`).
    pub fn provide_region_processor(
        region: Region,
        #[args(frame, width, height)] process: RegionProcessor,
        cx: CallCx<'_>,
    ) -> Result<(), String> {
        let b = require_main("provideRegionProcessor")?;
        if region.width == 0 || region.height == 0 || region.width.saturating_mul(region.height) > MAX_REGION_PIXELS {
            return Err(format!("a region is 1 to {MAX_REGION_PIXELS} pixels"));
        }
        LOCAL.with(|l| l.borrow_mut().region = Some(process));
        b.provides.lock().unwrap().region = Some(region);
        start_pump(&cx);
        Ok(())
    }

    /// Opens the plugin's window `id` (declared in the manifest's `windows`), or brings it forward
    /// when it is open. It closes when the user closes it, `closeWindow` runs, or the plugin is
    /// turned off.
    pub fn open_window(id: String) -> Result<(), String> {
        let b = window_bridge(&id)?;
        b.send_out(|plugin| Outgoing::OpenWindow { plugin, id });
        Ok(())
    }

    /// Closes the plugin's window `id` if it is open.
    pub fn close_window(id: String) -> Result<(), String> {
        let b = window_bridge(&id)?;
        b.send_out(|plugin| Outgoing::CloseWindow { plugin, id });
        Ok(())
    }

    /// Floats the plugin's window `id` above other windows, or stops it, as the pin button in its
    /// title bar does; while it is closed, from the next time it opens.
    pub fn set_window_always_on_top(id: String, always_on_top: bool) -> Result<(), String> {
        let b = window_bridge(&id)?;
        b.send_out(|plugin| Outgoing::SetWindowAlwaysOnTop { plugin, id, always_on_top });
        Ok(())
    }

    /// Whether the plugin's window `id` floats above other windows (while it is closed, whether it
    /// opens so): what its pin button or `setWindowAlwaysOnTop` last chose, else the manifest's
    /// `alwaysOnTop`.
    pub fn window_always_on_top(id: String) -> Result<bool, String> {
        let b = window_bridge(&id)?;
        let chosen = b.shared.data.lock().unwrap().clone().and_then(|d| d.window_always_on_top(&b.plugin_id, &id));
        Ok(chosen.unwrap_or_else(|| b.shared.manifest.windows.iter().any(|w| w.id == id && w.always_on_top)))
    }

    /// Shows the plugin's panel `id` (declared in the manifest's `panels`) in the drawer of the
    /// window it is placed in, opening the drawer. A capture panel shows only while the capture
    /// window is open.
    pub fn open_panel(id: String) -> Result<(), String> {
        let b = panel_bridge(&id)?;
        b.send_out(|plugin| Outgoing::OpenPanel { plugin, id });
        Ok(())
    }

    /// Closes the drawer if it shows the plugin's panel `id`.
    pub fn close_panel(id: String) -> Result<(), String> {
        let b = panel_bridge(&id)?;
        b.send_out(|plugin| Outgoing::ClosePanel { plugin, id });
        Ok(())
    }

    /// The capture window's selected frame, rendered as a save would render it (or per
    /// `options.caption`: `"none"` or `"burned"`), as a capture button gets it; `null` while the
    /// capture window is closed.
    pub async fn capture_image(options: Option<CaptureImageOptions>) -> Result<Option<CaptureImage>, String> {
        let caption = options.and_then(|o| o.caption).map(CaptureCaption::from);
        let images = ask(move |d, reply| d.capture_images(caption, true, reply)).await?;
        Ok(images.into_iter().next())
    }

    /// One or two images of the capture window's selected frame (`caption: "both"` returns both
    /// clean and caption-burned when a caption is present); `[]` while the capture window is
    /// closed.
    pub async fn capture_images(options: Option<CaptureImagesOptions>) -> Result<Vec<CaptureImage>, String> {
        let caption = options.and_then(|o| o.caption);
        ask(move |d, reply| d.capture_images(caption, false, reply)).await
    }

    /// The library's recordings of `source`, newest first: the recording folder's files, or what
    /// the recorder lists. Rejects when the recorder is not set up or does not answer. Play one
    /// with `run({ type: "playRecording", source, id })`, or in a new player window with `newWindow: true`.
    pub async fn recordings(source: RecordingSource) -> Result<Vec<Recording>, String> {
        ask(move |d, reply| d.recordings(source, reply)).await
    }

    /// The library's captures: the image files of the capture folder, newest first.
    pub async fn captures() -> Result<Vec<CaptureFile>, String> {
        ask(|d, reply| d.captures(reply)).await
    }

    /// The reservations of the recorder the guide reserves with (EPGStation, else KonomiTV).
    /// Rejects when none is set up or it does not answer.
    pub async fn reservations() -> Result<Vec<Reservation>, String> {
        ask(|d, reply| d.reservations(reply)).await
    }

    /// Reserves a programme of `programs()` on that recorder, as the guide's 録画予約 button
    /// does; resolves with the reservation it made.
    pub async fn reserve(network_id: u32, service_id: u32, event_id: u32) -> Result<Reservation, String> {
        ask(move |d, reply| d.reserve(network_id, service_id, event_id, reply)).await
    }

    /// Cancels reservation `id` of `reservations()`, as the guide's 予約を取り消す button does.
    pub async fn cancel_reservation(id: String) -> Result<(), String> {
        ask(move |d, reply| d.cancel_reservation(id, reply)).await
    }

    /// Asks GitHub for marin's latest release and compares it with the running version, as the
    /// settings' 情報 page does. Rejects when GitHub does not answer or the release's signature
    /// does not match.
    pub async fn check_update() -> Result<AppUpdate, String> {
        ask(|d, reply| d.check_update(reply)).await
    }

    /// Downloads marin's latest release when it is newer than the running one, checks its
    /// signature and installs it, as the settings' 更新して再起動 button does. Resolves `true`
    /// when marin quits now to restart into it; `false` when it is already up to date, or when a
    /// recording is running and the update replaces marin once it quits. Rejects when the
    /// release cannot be checked or installed (a build made outside a release, a recording's own
    /// player window, a folder marin cannot write to).
    pub async fn install_update() -> Result<bool, String> {
        ask(|d, reply| d.install_update(reply)).await
    }

    /// Copies `region` (at most 512×512 pixels) of the next frames the player shows, as decoded and
    /// before any filter, without holding up playback: for analysis such as building a logo's
    /// `.lgd`. Resolves once `count` are in, or with fewer when `timeoutMs` passes first (nothing
    /// plays while paused).
    pub async fn sample_frames(region: Region, options: Option<SampleOptions>) -> Result<Vec<FrameSample>, String> {
        let o = options.unwrap_or_default();
        if region.width == 0 || region.height == 0 || region.width.saturating_mul(region.height) > MAX_REGION_PIXELS {
            return Err(format!("a region is 1 to {MAX_REGION_PIXELS} pixels"));
        }
        let count = o.count.unwrap_or(1);
        if !(1..=MAX_SAMPLES).contains(&count) {
            return Err(format!("count is 1 to {MAX_SAMPLES}"));
        }
        let every = o.every_ms.unwrap_or(0.0);
        let timeout = o.timeout_ms.unwrap_or(30_000.0);
        if !every.is_finite() || every < 0.0 || !timeout.is_finite() || !(0.0..=600_000.0).contains(&timeout) {
            return Err("everyMs is 0 or more and timeoutMs 0 to 600000".into());
        }
        let request = crate::filter::SampleRequest {
            region,
            count: count as usize,
            every: std::time::Duration::from_secs_f64(every / 1000.0),
            timeout: std::time::Duration::from_secs_f64(timeout / 1000.0),
        };
        ask(move |d, reply| d.sample_frames(request, reply)).await
    }

    /// Replaces the native filters this engine (`main`, a panel, an overlay or a window) turned on
    /// with `filters`, applied in order; `[]` turns them off. Each engine keeps its own, and they
    /// go when it ends, as its commands and buttons do.
    pub fn set_filters(filters: Vec<FilterSpec>) {
        if let Some(b) = bridge() {
            *b.filters.lock().unwrap() = filters;
            b.send_out(|plugin| Outgoing::Filters { plugin });
        }
    }

    /// Sends `data` to the plugin's other engines (`main`, panels, overlays, windows), as their
    /// `message` event.
    pub fn post_message(data: JsonValue) {
        let Some(b) = bridge() else { return };
        let Some(peers) = b.peers.upgrade() else { return };
        for peer in peers.lock().unwrap().iter().filter(|p| !Arc::ptr_eq(p, &b)) {
            if peer.listens("message") {
                peer.inbox.push(ToPlugin::Event(crate::api::Event::Message(data.clone())));
            }
        }
    }

    /// Changes the plugin's own settings as the user would in its settings form: the keys given
    /// replace theirs. Values the manifest's schema refuses are reported as an error notice. A
    /// `folder` setting takes only its current value, which is left as it is, or `""` (back to its
    /// default): throws for any other.
    pub fn set_settings(values: SettingValues) -> Result<(), String> {
        let Some(b) = bridge() else { return Ok(()) };
        let current = b.shared.settings.lock().unwrap().clone();
        let values = crate::settings::from_plugin(&b.shared.manifest.settings, &current, values.0)?;
        if !values.is_empty() {
            b.send_out(|plugin| Outgoing::SetSettings { plugin, values });
        }
        Ok(())
    }
}

/// Asks the host's data and waits for its answer.
async fn ask<T: Send + 'static>(f: impl FnOnce(&dyn HostData, HostReply<T>)) -> Result<T, String> {
    let data = bridge().and_then(|b| b.shared.data.lock().unwrap().clone()).ok_or("not attached to a plugin")?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    f(&*data, Box::new(move |answer| {
        let _ = tx.send(answer);
    }));
    rx.await.map_err(|_| "marin did not answer".to_owned())?
}

/// What the host's data answers, or the type's empty value before the host set it.
fn data<T: Default>(f: impl FnOnce(&dyn HostData) -> T) -> T {
    bridge().and_then(|b| b.shared.data.lock().unwrap().clone()).map(|d| f(&*d)).unwrap_or_default()
}

fn window_bridge(id: &str) -> Result<Arc<Bridge>, String> {
    let b = bridge().ok_or("not attached to a plugin")?;
    if !b.windows.iter().any(|w| w == id) {
        return Err(format!("no window `{id}` in plugin.json"));
    }
    Ok(b)
}

fn panel_bridge(id: &str) -> Result<Arc<Bridge>, String> {
    let b = bridge().ok_or("not attached to a plugin")?;
    if !b.panels.iter().any(|p| p == id) {
        return Err(format!("no panel `{id}` in plugin.json"));
    }
    Ok(b)
}

fn require_main(name: &str) -> Result<Arc<Bridge>, String> {
    let b = bridge().ok_or("not attached to a plugin")?;
    if !b.is_headless {
        return Err(format!("{name} can only be called from main"));
    }
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_follow_the_keymap_syntax() {
        for ok in ["h", "secondary-shift-h", "ctrl--", "alt-f4", "cmd-k"] {
            assert!(valid_shortcut(ok), "{ok}");
        }
        for bad in ["", "mod-k", "ctrl-", "shift-ctrl-"] {
            assert!(!valid_shortcut(bad), "{bad}");
        }
    }
}
