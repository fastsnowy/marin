//! Loading plugins, running their engines and calling their extension points.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use nsh_core::JsonValue;
use nsh_core::MountBatch;
use nsh_core::access::Capabilities;
use nsh_core::element::EngineContext;
use nsh_engine::{AppError, Bundle, Engine, EngineConfig, HostChannel, Limits, MountSink};
use serde_json::Map;

use crate::api::{
    ButtonSpec, CaptureImage, Chapter, CommandSpec, Enrichment, Event, FilterSpec, MediaInfo, Program, SettingValues, SinkFile, State,
    TitleParts,
};
use crate::bridge::{Bridge, HostData, Outgoing, Provides, Shared, ToPlugin};
use crate::filter::{YuvFrame, clip, crop, paste};
use crate::host_module::{Bound, offer, withdraw};
use crate::manifest::{Manifest, Surface};

/// Messages an engine's inbox holds before it refuses more.
pub const DEFAULT_QUEUE: usize = 256;

/// The limits of each plugin VM unless the host sets others.
pub fn default_limits() -> Limits {
    Limits {
        memory_bytes: 64 << 20,
        load_budget: Duration::from_secs(5),
        call_budget: Duration::from_millis(500),
        max_nodes: 20_000,
        ..Limits::default()
    }
}

type Bridges = Arc<Mutex<Vec<Arc<Bridge>>>>;

/// A plugin read from its built directory: its manifest, bundles and settings.
pub struct Plugin {
    pub manifest: Manifest,
    dir: PathBuf,
    shared: Arc<Shared>,
    /// The values the user saved, before `settings::resolve`.
    saved: Mutex<Map<String, JsonValue>>,
    bridges: Bridges,
    out_tx: Sender<Outgoing>,
    out_rx: Mutex<Receiver<Outgoing>>,
    /// What the user allows this plugin at most; `None`: what it declares.
    pub granted: Option<Capabilities>,
    pub limits: Limits,
    /// How many messages each engine's inbox holds.
    pub queue: usize,
}

impl Plugin {
    /// Reads `dir/plugin.json` and the bundles `marin-plugin build` wrote next to it.
    pub fn open(dir: &Path) -> Result<Plugin, String> {
        let manifest = Manifest::read(&dir.join("plugin.json"))?;
        let (out_tx, out_rx) = channel();
        let shared = Arc::new(Shared {
            manifest: manifest.clone(),
            data_dir: Mutex::default(),
            state: Mutex::default(),
            settings: Mutex::new(crate::settings::resolve(&manifest.settings, &Map::new(), None)),
            data: Mutex::default(),
            errors: Mutex::default(),
        });
        Ok(Plugin {
            manifest,
            dir: dir.to_path_buf(),
            shared,
            saved: Mutex::default(),
            bridges: Arc::default(),
            out_tx,
            out_rx: Mutex::new(out_rx),
            granted: None,
            limits: default_limits(),
            queue: DEFAULT_QUEUE,
        })
    }

    /// Keeps the plugin's data in `dir`: the settings the user saved (`settings.json`, the host's)
    /// and the plugin's own storage (`data/`). Without one, both live in memory.
    pub fn set_data_dir(&mut self, dir: PathBuf) {
        let saved = crate::settings::load(&dir);
        *self.shared.settings.lock().unwrap() = crate::settings::resolve(&self.manifest.settings, &saved, Some(&dir.join("data")));
        *self.saved.lock().unwrap() = saved;
        *self.shared.data_dir.lock().unwrap() = Some(dir);
    }

    /// The directory nsh keeps the plugin's own storage in.
    pub fn storage_dir(&self) -> Option<PathBuf> {
        self.shared.data_dir.lock().unwrap().as_ref().map(|d| d.join("data"))
    }

    /// The bundle of `surface` with the plugin's declared capabilities and the user's grant, both
    /// widened by the folders the user picked in `folder` settings. An engine keeps what it
    /// started with.
    pub fn bundle(&self, surface: &Surface) -> Result<Bundle, String> {
        if !self.manifest.has(surface) {
            return Err(format!("{} has no {surface:?}", self.manifest.id));
        }
        let path = self.dir.join(surface.file_name());
        let code = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let folders = crate::settings::folder_roots(&self.manifest.settings, &self.settings());
        let capabilities = self.manifest.capabilities.with_folders(&folders).to_nsh().to_string();
        let mut bundle = Bundle::source(code).with_capabilities_json(Some(&capabilities))?.with_app_id(Some(&self.manifest.id));
        bundle.policy.granted = self.granted.clone().map(|mut granted| {
            granted.fs.read.extend_from_slice(&folders);
            granted.fs.write.extend_from_slice(&folders);
            granted
        });
        Ok(bundle)
    }

    fn register(&self, token: Option<String>, is_headless: bool) -> (Arc<Bridge>, Registration) {
        let windows = self.manifest.windows.iter().map(|w| w.id.clone()).collect();
        let panels = self.manifest.panels.iter().map(|p| p.id.clone()).collect();
        let peers = Arc::downgrade(&self.bridges);
        let bridge = Bridge::new(
            self.manifest.id.clone(),
            is_headless,
            self.manifest.capabilities.clone(),
            windows,
            panels,
            peers,
            self.shared.clone(),
            self.out_tx.clone(),
            self.queue,
        );
        self.bridges.lock().unwrap().push(bridge.clone());
        if let Some(token) = &token {
            offer(token.clone(), bridge.clone());
        }
        let registration = Registration { bridges: Arc::downgrade(&self.bridges), bridge: bridge.clone(), token };
        (bridge, registration)
    }

    /// Starts the plugin's logic (`main`) on an engine with no window. Dropping what it returns
    /// stops the engine and its VM.
    pub fn start_headless(&self) -> Result<Headless, String> {
        let bundle = self.bundle(&Surface::Main)?;
        let (bridge, registration) = self.register(None, true);
        let config = EngineConfig {
            ui_sets: crate::ui_sets(),
            limits: self.limits,
            network: Some(nsh_engine::net::network()),
            context: EngineContext::default().with(Bound(bridge)),
            data_dir: self.storage_dir(),
            ..EngineConfig::new(bundle)
        };
        let sink = Sink { plugin: self.manifest.id.clone(), shared: self.shared.clone() };
        let engine = Engine::start(config, || nsh_core::ApproxTextEngine, sink).map_err(|e| e.to_string())?;
        Ok(Headless { engine, _registration: registration })
    }

    /// What the shell needs to mount the panel, overlay or window `surface` in an nsh `AppView`. The view's
    /// code binds to the plugin with `Marin.attach(host.params.marin)`; dropping the `View`
    /// unbinds it.
    pub fn open_view(&self, surface: Surface) -> Result<View, String> {
        let (kind, id) = match &surface {
            Surface::Panel(id) => ("panel", id.clone()),
            Surface::Overlay(id) => ("overlay", id.clone()),
            Surface::Window(id) => ("window", id.clone()),
            Surface::Main => return Err("main is not a view".into()),
        };
        let bundle = self.bundle(&surface)?;
        let token = format!("{}#{kind}.{id}#{:032x}", self.manifest.id, unique());
        let (_, registration) = self.register(Some(token.clone()), false);
        let host = HostChannel::new();
        let mut params = Map::new();
        params.insert("marin".into(), JsonValue::String(token));
        params.insert("kind".into(), JsonValue::String(kind.into()));
        params.insert("view".into(), JsonValue::String(id));
        host.set_params(params);
        Ok(View {
            transparent: matches!(surface, Surface::Overlay(_)),
            surface,
            host,
            bundle,
            limits: self.limits,
            data_dir: self.storage_dir(),
            _registration: registration,
        })
    }

    /// Updates what `Marin.state()` returns and emits `state`.
    pub fn set_state(&self, state: State) {
        *self.shared.state.lock().unwrap() = state.clone();
        self.emit(Event::State(Box::new(state)));
    }

    /// What `Marin.services()`, `programs()`, `commands()` and `appSettings()` answer from.
    pub fn set_host_data(&self, data: Arc<dyn HostData>) {
        *self.shared.data.lock().unwrap() = Some(data);
    }

    /// Queues `event` for every engine listening to it. Never blocks: a full inbox drops it
    /// (`dropped`), and a newer state event replaces a queued one.
    pub fn emit(&self, event: Event) {
        for bridge in self.bridges.lock().unwrap().iter() {
            if bridge.listens(event.name()) {
                bridge.inbox.push(ToPlugin::Event(event.clone()));
            }
        }
    }

    /// Events and calls refused because an inbox was full.
    pub fn dropped(&self) -> u64 {
        self.bridges.lock().unwrap().iter().map(|b| b.inbox.dropped()).sum()
    }

    /// The settings the plugin gets: what the user saved over the manifest's defaults.
    pub fn settings(&self) -> Map<String, JsonValue> {
        self.shared.settings.lock().unwrap().clone()
    }

    /// Saves the user's `values` (each checked against the manifest) and hands them to the plugin's
    /// engines with a `settings` event.
    pub fn set_settings(&self, values: Map<String, JsonValue>) -> Result<(), Vec<String>> {
        crate::settings::validate(&self.manifest.settings, &values)?;
        let data_dir = self.shared.data_dir.lock().unwrap().clone();
        if let Some(dir) = &data_dir {
            crate::settings::save(dir, &values).map_err(|e| vec![e])?;
        }
        let resolved = crate::settings::resolve(&self.manifest.settings, &values, self.storage_dir().as_deref());
        *self.shared.settings.lock().unwrap() = resolved.clone();
        *self.saved.lock().unwrap() = values;
        self.emit(Event::Settings(SettingValues(resolved)));
        Ok(())
    }

    /// Saves `values` over the values the user saved, keeping those that still fit the manifest,
    /// and hands the result to the plugin's engines (`set_settings`).
    pub fn merge_settings(&self, values: Map<String, JsonValue>) -> Result<(), Vec<String>> {
        let saved = self.saved.lock().unwrap().clone();
        let fields = &self.manifest.settings;
        let mut all: Map<String, JsonValue> =
            saved.into_iter().filter(|(key, value)| fields.iter().any(|f| &f.key == key && f.check(value).is_ok())).collect();
        all.extend(values);
        self.set_settings(all)
    }

    /// The commands the plugin's engines registered, for the palette and the keymap.
    pub fn commands(&self) -> Vec<CommandSpec> {
        self.bridges.lock().unwrap().iter().flat_map(|b| b.commands.lock().unwrap().clone()).collect()
    }

    /// Runs command `id` (the user picked it or pressed its shortcut).
    pub fn run_command(&self, id: &str) -> Result<(), String> {
        let bridge = self
            .bridges
            .lock()
            .unwrap()
            .iter()
            .find(|b| b.commands.lock().unwrap().iter().any(|c| c.id == id))
            .cloned()
            .ok_or_else(|| format!("{} has no command {id}", self.manifest.id))?;
        if bridge.inbox.push(ToPlugin::Command { id: id.to_owned() }) { Ok(()) } else { Err("the plugin is busy".into()) }
    }

    /// The native filters the plugin's engines turned on, each engine's in order: an engine's go
    /// when it ends.
    pub fn filters(&self) -> Vec<FilterSpec> {
        self.bridges.lock().unwrap().iter().flat_map(|b| b.filters.lock().unwrap().clone()).collect()
    }

    /// The buttons the plugin's engines added to marin's windows.
    pub fn buttons(&self) -> Vec<ButtonSpec> {
        self.bridges.lock().unwrap().iter().flat_map(|b| b.buttons.lock().unwrap().clone()).collect()
    }

    /// Runs button `id`'s handler (with the selected frame, for a capture button) and waits until
    /// it settles. Blocks up to `timeout`.
    pub fn press_button(&self, id: &str, image: Option<CaptureImage>, timeout: Duration) -> Result<(), String> {
        let bridge = self
            .bridges
            .lock()
            .unwrap()
            .iter()
            .find(|b| b.buttons.lock().unwrap().iter().any(|a| a.id == id))
            .cloned()
            .ok_or_else(|| format!("{} has no button {id}", self.manifest.id))?;
        self.call(&bridge, |reply| ToPlugin::Button { id: id.to_owned(), image, reply }, timeout)
    }

    /// The extension points the plugin's engines provide.
    pub fn provides(&self) -> Provides {
        let mut all = Provides::default();
        for b in self.bridges.lock().unwrap().iter() {
            let p = b.provides.lock().unwrap();
            all.enricher |= p.enricher;
            all.chapters |= p.chapters;
            all.sink |= p.sink;
            all.titles |= p.titles;
            all.region = all.region.or(p.region);
        }
        all
    }

    fn provider(&self, what: &str, pick: impl Fn(&Provides) -> bool) -> Result<Arc<Bridge>, String> {
        self.bridges
            .lock()
            .unwrap()
            .iter()
            .find(|b| pick(&b.provides.lock().unwrap()))
            .cloned()
            .ok_or_else(|| format!("{} provides no {what}", self.manifest.id))
    }

    fn call<T>(&self, bridge: &Bridge, make: impl FnOnce(crate::bridge::Reply<T>) -> ToPlugin, timeout: Duration) -> Result<T, String> {
        let (reply, rx) = std::sync::mpsc::channel();
        if !bridge.inbox.push(make(reply)) {
            return Err("the plugin is busy".into());
        }
        wait(rx, timeout)
    }

    /// Asks the plugin's enricher about `program`. Blocks up to `timeout`: call it off the
    /// player thread.
    pub fn enrich(&self, program: &Program, timeout: Duration) -> Result<Option<Enrichment>, String> {
        let bridge = self.provider("enricher", |p| p.enricher)?;
        self.call(&bridge, |reply| ToPlugin::Enrich { program: program.clone(), reply }, timeout)
    }

    /// Asks the plugin's title normalizer about each of `titles`, in one message. Blocks up to
    /// `timeout`.
    pub fn normalize_titles(&self, titles: Vec<String>, timeout: Duration) -> Result<Vec<Option<TitleParts>>, String> {
        let bridge = self.provider("title normalizer", |p| p.titles)?;
        let count = titles.len();
        let parts = self.call(&bridge, |reply| ToPlugin::Titles { titles, reply }, timeout)?;
        if parts.len() != count {
            return Err(format!("{} titles answered for {count}", parts.len()));
        }
        Ok(parts)
    }

    /// Asks the plugin's chapter provider for chapters of `media`. Blocks up to `timeout`.
    pub fn chapters(&self, media: &MediaInfo, timeout: Duration) -> Result<Vec<Chapter>, String> {
        let bridge = self.provider("chapter provider", |p| p.chapters)?;
        self.call(&bridge, |reply| ToPlugin::Chapters { media: media.clone(), reply }, timeout)
    }

    /// Hands `file` to the plugin's sink and waits until it settles. Blocks up to `timeout`.
    pub fn sink(&self, file: SinkFile, timeout: Duration) -> Result<(), String> {
        let bridge = self.provider("sink", |p| p.sink)?;
        self.call(&bridge, |reply| ToPlugin::Sink { file, reply }, timeout)
    }

    /// Runs the plugin's region processor on its region of `frame`. `Ok(false)`: it has none, or
    /// its region is outside the frame. On an error or a timeout the frame is left as it was.
    pub fn process_region(&self, frame: &mut YuvFrame<'_>, timeout: Duration) -> Result<bool, String> {
        let Ok(bridge) = self.provider("region processor", |p| p.region.is_some()) else { return Ok(false) };
        let Some(region) = bridge.provides.lock().unwrap().region else { return Ok(false) };
        let Some(region) = clip(region, frame.width, frame.height) else { return Ok(false) };
        let data = crop(frame, region);
        let (width, height) = (region.width, region.height);
        let out = self.call(&bridge, |reply| ToPlugin::Region { data, width, height, reply }, timeout)?;
        paste(frame, region, &out)?;
        Ok(true)
    }

    /// What the plugin asked of the player since the last call.
    pub fn take_outgoing(&self) -> Vec<Outgoing> {
        self.out_rx.lock().unwrap().try_iter().collect()
    }

    /// Records an error for this plugin (e.g. a view launch or runtime failure), keeping the most
    /// recent entries up to the error buffer cap.
    pub fn record_error(&self, message: String) {
        crate::bridge::push_error(&self.shared.errors, message);
    }

    /// The most recent error reported for this plugin, without cloning the whole error list.
    pub fn last_error(&self) -> Option<String> {
        self.shared.errors.lock().unwrap().back().cloned()
    }

    /// Errors its engines reported.
    pub fn errors(&self) -> Vec<String> {
        self.shared.errors.lock().unwrap().iter().cloned().collect()
    }
}

/// A running headless engine; dropping it stops the engine and unbinds it from the plugin.
pub struct Headless {
    engine: Engine,
    _registration: Registration,
}

impl Headless {
    pub fn engine(&self) -> &Engine {
        &self.engine
    }
}

/// A panel or overlay for the shell to mount: the `AppOptions` fields it sets and the bundle it
/// loads. Load `bundle` again (`Plugin::bundle(view.surface)`) to reload; the token in `host`
/// stays valid until the `View` is dropped.
pub struct View {
    pub surface: Surface,
    /// `AppOptions::host`: carries `{ marin, kind, view }` in its params.
    pub host: HostChannel,
    pub bundle: Bundle,
    /// `AppOptions::transparent`: true for an overlay.
    pub transparent: bool,
    /// `AppOptions::limits`.
    pub limits: Limits,
    /// `AppOptions::data_dir`.
    pub data_dir: Option<PathBuf>,
    _registration: Registration,
}

struct Registration {
    bridges: Weak<Mutex<Vec<Arc<Bridge>>>>,
    bridge: Arc<Bridge>,
    token: Option<String>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(token) = &self.token {
            withdraw(token);
        }
        if let Some(bridges) = self.bridges.upgrade() {
            bridges.lock().unwrap().retain(|b| !Arc::ptr_eq(b, &self.bridge));
        }
        if !self.bridge.commands.lock().unwrap().is_empty() || !self.bridge.buttons.lock().unwrap().is_empty() {
            self.bridge.send_out(|plugin| Outgoing::Commands { plugin });
        }
        if !self.bridge.filters.lock().unwrap().is_empty() {
            self.bridge.send_out(|plugin| Outgoing::Filters { plugin });
        }
    }
}

fn wait<T>(rx: std::sync::mpsc::Receiver<Result<T, String>>, timeout: Duration) -> Result<T, String> {
    use std::sync::mpsc::RecvTimeoutError;
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(RecvTimeoutError::Disconnected) => Err("the plugin dropped the call".into()),
        Err(RecvTimeoutError::Timeout) => Err(format!("the plugin did not answer within {timeout:?}")),
    }
}

fn unique() -> u128 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    let a = h.finish();
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(a);
    (u128::from(a) << 64) | u128::from(h.finish())
}

struct Sink {
    plugin: String,
    shared: Arc<Shared>,
}

impl MountSink for Sink {
    fn submit(&self, _batch: MountBatch) {}

    fn report(&self, error: &AppError) {
        log::warn!("plugin {}: {error}", self.plugin);
        crate::bridge::push_error(&self.shared.errors, error.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::MAX_ERRORS;

    #[test]
    fn record_error_caps_history_and_last_error_returns_newest() {
        let dir = std::env::temp_dir().join(format!("marin-runtime-errors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            r#"{"id":"dev.example.err","name":"Err","version":"0.1.0","api":2,"main":"main.ts","capabilities":{}}"#,
        )
        .unwrap();
        let plugin = Plugin::open(&dir).unwrap();
        assert_eq!(plugin.last_error(), None);
        for i in 0..(MAX_ERRORS + 10) {
            plugin.record_error(format!("err-{i}"));
        }
        let errors = plugin.errors();
        assert_eq!(errors.len(), MAX_ERRORS);
        assert_eq!(errors.first().map(String::as_str), Some("err-10"));
        assert_eq!(plugin.last_error().as_deref(), Some("err-59"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
