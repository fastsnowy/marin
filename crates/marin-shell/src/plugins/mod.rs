//! The TSX plugins (`marin_plugins`) in the shell: loaded from marin's data folder on start, their
//! headless engines fed the player's events from the core thread, their commands bound in the
//! player's keymap, their extension points called off the player thread, and what they ask of the
//! player (notices, filters) taken from them by a pump thread. Windows read a [`Listing`] and hear
//! `plugins` on their host channel when it changes.

pub mod convert;
pub mod drawer;
pub mod store;
mod views;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use marin_capture::Meta;
use marin_player_core::keymap::PluginBinding;
use marin_player_core::player::{Command, CoreEvent, PlayerCore};
use marin_player_core::state::Settings;
use marin_plugins::api::{self, CommandSpec, Enrichment, Event, FilterSpec, MediaInfo, PlayerState, Program, SinkFile, SinkKind};
use marin_plugins::settings::SettingField;
use marin_plugins::filter::YuvFrame;
use marin_plugins::{Headless, Outgoing, Plugin};
use nsh_core::JsonValue;
use nsh_engine::HostChannel;
use serde_json::Map;

use crate::core::CoreHandle;
use store::{Config, Found, Inspection, Layout};

#[cfg(windows)]
pub use views::follow;
pub use views::{close_panel, init as init_views, open_panel, reload_panel};

/// How long an extension point call may take before the player goes on without it.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the pump takes what the plugins asked of the player.
const PUMP_EVERY: Duration = Duration::from_millis(50);
/// How often the core thread looks for a new programme.
const PROGRAM_EVERY: Duration = Duration::from_millis(500);

/// One installed plugin, as the plugin list and the settings form show it.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    /// An unsigned folder loaded in developer mode.
    pub dev: bool,
    pub enabled: bool,
    /// Its headless engine runs.
    pub running: bool,
    pub error: Option<String>,
    pub capabilities: Vec<String>,
    /// `(id, title)` of each panel.
    pub panels: Vec<(String, String)>,
    pub overlays: Vec<(String, String)>,
    pub settings: Vec<SettingField>,
    pub values: Map<String, JsonValue>,
    pub commands: Vec<CommandSpec>,
    /// The native filters it asked for last.
    pub filters: Vec<String>,
    /// Why some of them were left out (an unknown name, refused params).
    pub filter_errors: Vec<String>,
}

/// What the windows show of the plugins.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub plugins: Vec<Item>,
    pub dev_mode: bool,
    /// What the enrichers know of the programme playing.
    pub enrichment: Option<Enrichment>,
}

impl Listing {
    /// The commands of the enabled plugins, as the keymap binds them.
    pub fn bindings(&self) -> Vec<PluginBinding> {
        self.plugins
            .iter()
            .filter(|p| p.enabled)
            .flat_map(|p| {
                p.commands.iter().map(|c| PluginBinding { plugin: p.id.clone(), command: c.id.clone(), label: c.label.clone(), defaults: c.shortcuts.clone() })
            })
            .collect()
    }

    /// `(plugin id, panel id, title)` of the enabled plugins' panels, for the drawer's tabs.
    pub fn panels(&self) -> Vec<(String, String, String)> {
        self.plugins.iter().filter(|p| p.enabled).flat_map(|p| p.panels.iter().map(|(id, title)| (p.id.clone(), id.clone(), title.clone()))).collect()
    }
}

struct Entry {
    manifest: marin_plugins::Manifest,
    /// `None` when it does not load (`error` says why); it stays listed so it can be removed.
    plugin: Option<Arc<Plugin>>,
    dev: bool,
    headless: Option<Headless>,
    /// Why it does not load or start.
    error: Option<String>,
    /// The last error its engines reported while running.
    runtime_error: Option<String>,
    /// What it provided when the pump last looked, to notice a new enricher or chapter provider.
    provided: (bool, bool),
    filters: Vec<FilterSpec>,
    /// Why the video path left some of `filters` out.
    filter_errors: Vec<String>,
}

#[derive(Default)]
struct Observed {
    player: PlayerState,
    program: Option<Program>,
    program_checked: Option<Instant>,
    /// The file playing, for a chapter provider that starts after it opened.
    media: Option<MediaInfo>,
}

struct Inner {
    config: Config,
    entries: Vec<Entry>,
    observed: Observed,
    /// The programme the enrichment is of, and what the enrichers said.
    enrichment: Option<(Program, Enrichment)>,
}

pub struct Host {
    layout: Layout,
    inner: Mutex<Inner>,
    listing: Mutex<Arc<Listing>>,
    listeners: Mutex<Vec<HostChannel>>,
    core: CoreHandle,
    /// Some plugin runs, so the core thread has events to deliver.
    active: AtomicBool,
    /// The running plugins with a JS region processor, for the video thread.
    regions: Mutex<Vec<Arc<Plugin>>>,
    has_regions: AtomicBool,
}

static HOST: OnceLock<Host> = OnceLock::new();

/// The plugin host, once [`init`] ran.
pub fn host() -> Option<&'static Host> {
    HOST.get()
}

static PENDING_PACKAGE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// A package from `--install-plugin`, for the プラグイン page to install (asking for trust first
/// when it needs to).
pub fn take_pending_package() -> Option<PathBuf> {
    PENDING_PACKAGE.lock().unwrap().take()
}

/// Whether `path` is a plugin package rather than a built folder.
pub fn is_package(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "nshpkg")
}

/// Loads the installed plugins, starts the enabled ones and the pump. `install` is a built folder
/// to install first, or a package for the settings window to install (`--install-plugin`).
pub fn init(core: CoreHandle, install: Option<&Path>) {
    let Some(state) = marin_player_core::state::dir() else { return };
    let layout = Layout::new(&state);
    let config = Config::load(&layout);
    let host = Host {
        layout,
        inner: Mutex::new(Inner { config, entries: Vec::new(), observed: Observed::default(), enrichment: None }),
        listing: Mutex::default(),
        listeners: Mutex::default(),
        core,
        active: AtomicBool::new(false),
        regions: Mutex::default(),
        has_regions: AtomicBool::new(false),
    };
    if HOST.set(host).is_err() {
        return;
    }
    let host = HOST.get().expect("just set");
    host.reload_all();
    if let Some(package) = install.filter(|p| is_package(p)) {
        *PENDING_PACKAGE.lock().unwrap() = Some(package.to_path_buf());
    } else if let Some(dir) = install {
        match host.install_folder(dir) {
            Ok(id) => println!("plugins: installed {id} from {}", dir.display()),
            Err(e) => println!("plugins: install {} failed: {e}", dir.display()),
        }
    }
    std::thread::Builder::new().name("marin-plugins".into()).spawn(|| pump(HOST.get().expect("set"))).expect("spawn plugin pump");
}

impl Host {
    pub fn listing(&self) -> Arc<Listing> {
        self.listing.lock().unwrap().clone()
    }

    /// Sends `plugins` on `channel` whenever the listing changes.
    pub fn subscribe(&self, channel: HostChannel) {
        self.listeners.lock().unwrap().push(channel);
    }

    pub fn plugin(&self, id: &str) -> Option<Arc<Plugin>> {
        self.inner.lock().unwrap().entries.iter().find(|e| e.manifest.id == id).and_then(|e| e.plugin.clone())
    }

    fn reload_all(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.entries.clear();
        for found in store::scan(&self.layout, inner.config.dev_mode) {
            let entry = self.open(&inner.config, found);
            inner.entries.push(entry);
        }
        let ids: Vec<String> = inner.entries.iter().map(|e| e.manifest.id.clone()).collect();
        for id in ids {
            self.start_if_enabled(&mut inner, &id);
        }
        drop(inner);
        self.publish();
    }

    /// Reads one installed plugin; one that does not load stays in the list with its error.
    fn open(&self, config: &Config, found: Found) -> Entry {
        let (id, dev) = match &found {
            Found::Package { id } => (id.clone(), false),
            Found::Dev { id } => (id.clone(), true),
        };
        let opened = match found {
            Found::Package { id } => std::fs::read(self.layout.package(&id))
                .map_err(|e| e.to_string())
                .and_then(|bytes| Plugin::open_package(&bytes, &store::trust_for(&self.layout, config, &id, None)?, &self.layout.root)),
            Found::Dev { id } => Plugin::open(&self.layout.dev_dir(&id)),
        };
        let (manifest, plugin, error) = match opened {
            Ok(mut plugin) => {
                plugin.set_data_dir(self.layout.data(&plugin.manifest.id));
                println!("plugins: loaded {} {} dev={dev}", plugin.manifest.id, plugin.manifest.version);
                (plugin.manifest.clone(), Some(Arc::new(plugin)), None)
            }
            Err(e) => {
                println!("plugins: {id} does not load: {e}");
                (placeholder(&id), None, Some(e))
            }
        };
        Entry { manifest, plugin, dev, headless: None, error, runtime_error: None, provided: (false, false), filters: Vec::new(), filter_errors: Vec::new() }
    }

    fn start_if_enabled(&self, inner: &mut Inner, id: &str) {
        let enabled = inner.config.enabled.contains(id);
        let (player, program) = (inner.observed.player.clone(), inner.observed.program.clone());
        let Some(entry) = inner.entries.iter_mut().find(|e| e.manifest.id == id) else { return };
        let Some(plugin) = entry.plugin.clone().filter(|_| enabled && entry.headless.is_none()) else { return };
        plugin.set_player(player);
        plugin.set_program(program);
        if plugin.manifest.main.is_none() {
            println!("plugins: enabled {id} (no main)");
            return;
        }
        match plugin.start_headless() {
            Ok(headless) => {
                println!("plugins: started {id}");
                entry.headless = Some(headless);
            }
            Err(e) => {
                println!("plugins: {id} does not start: {e}");
                entry.error = Some(e);
            }
        }
    }

    /// Turns plugin `id` on or off, now and on later starts.
    pub fn set_enabled(&self, id: &str, on: bool) {
        let mut inner = self.inner.lock().unwrap();
        if on {
            inner.config.enabled.insert(id.to_owned());
        } else {
            inner.config.enabled.remove(id);
        }
        if let Err(e) = inner.config.save(&self.layout) {
            println!("plugins: saving the host state: {e}");
        }
        if on {
            self.start_if_enabled(&mut inner, id);
        } else if let Some(entry) = inner.entries.iter_mut().find(|e| e.manifest.id == id) {
            entry.headless = None;
            entry.filters.clear();
            entry.filter_errors.clear();
            println!("plugins: disabled {id}");
            let _ = self.core.set_filters(id, Vec::new());
        }
        drop(inner);
        self.publish();
    }

    /// Turns developer mode on or off: unsigned folders load only while it is on.
    pub fn set_dev_mode(&self, on: bool) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.config.dev_mode = on;
            if let Err(e) = inner.config.save(&self.layout) {
                println!("plugins: saving the host state: {e}");
            }
        }
        println!("plugins: dev mode {}", if on { "on" } else { "off" });
        self.reload_all();
    }

    /// Installs a built plugin folder as an unsigned plugin (developer mode only).
    pub fn install_folder(&self, src: &Path) -> Result<String, String> {
        if !self.inner.lock().unwrap().config.dev_mode {
            return Err("未署名のフォルダを読み込むには開発者モードをオンにしてください".into());
        }
        let id = store::install_folder(&self.layout, src)?;
        self.replace(Found::Dev { id: id.clone() });
        Ok(id)
    }

    /// Checks a package before installing it: whether the user must trust its root first.
    pub fn inspect_package(&self, path: &Path) -> Result<Inspection, String> {
        let config = self.inner.lock().unwrap().config.clone();
        store::inspect(&self.layout, &config, path)
    }

    /// Installs a signed package; `root` is a root the user just accepted for it.
    pub fn install_package(&self, path: &Path, root: Option<String>) -> Result<String, String> {
        let config = self.inner.lock().unwrap().config.clone();
        let id = store::install_package(&self.layout, &config, path, root.as_deref())?;
        if let Some(root) = root {
            let mut inner = self.inner.lock().unwrap();
            if !inner.config.roots.iter().any(|(p, k)| *p == id && *k == root) {
                inner.config.roots.push((id.clone(), root));
            }
            inner.config.save(&self.layout)?;
        }
        self.replace(Found::Package { id: id.clone() });
        println!("plugins: installed {id} from {}", path.display());
        Ok(id)
    }

    /// Loads plugin `found` again in place of the one with its id (an update keeps it enabled).
    fn replace(&self, found: Found) {
        let mut inner = self.inner.lock().unwrap();
        let entry = self.open(&inner.config, found);
        let id = entry.manifest.id.clone();
        inner.entries.retain(|e| e.manifest.id != id);
        inner.entries.push(entry);
        inner.entries.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        self.start_if_enabled(&mut inner, &id);
        drop(inner);
        self.publish();
    }

    /// Stops plugin `id` and removes it with its data and the roots trusted for it.
    pub fn uninstall(&self, id: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        inner.entries.retain(|e| e.manifest.id != id);
        inner.config.enabled.remove(id);
        inner.config.roots.retain(|(p, _)| p != id);
        inner.config.save(&self.layout)?;
        drop(inner);
        let _ = self.core.set_filters(id, Vec::new());
        store::uninstall(&self.layout, id)?;
        println!("plugins: uninstalled {id}");
        self.publish();
        Ok(())
    }

    /// Saves one field of plugin `id`'s settings and hands them to its engines.
    pub fn set_setting(&self, id: &str, key: &str, value: JsonValue) -> Result<(), Vec<String>> {
        let plugin = self.plugin(id).ok_or_else(|| vec![format!("no plugin {id}")])?;
        let mut values = plugin.settings();
        values.insert(key.to_owned(), value.clone());
        plugin.set_settings(values)?;
        println!("plugins: setting {id} {key}={value}");
        self.publish();
        Ok(())
    }

    /// Runs command `command` of plugin `plugin` (its shortcut was pressed).
    pub fn run_command(&self, plugin: &str, command: &str) {
        let result = self.plugin(plugin).ok_or_else(|| format!("no plugin {plugin}")).and_then(|p| p.run_command(command));
        println!("plugins: command {plugin}/{command} {result:?}");
    }

    /// The capture metadata `meta` with what the enrichers know of the programme playing.
    pub fn fill_meta(&self, meta: &mut Meta) {
        if let Some((_, enrichment)) = &self.inner.lock().unwrap().enrichment {
            convert::fill_meta(meta, enrichment);
        }
    }

    fn running(&self) -> Vec<Arc<Plugin>> {
        self.inner.lock().unwrap().entries.iter().filter(|e| e.headless.is_some()).filter_map(|e| e.plugin.clone()).collect()
    }

    fn emit(&self, event: Event) {
        for plugin in self.running() {
            plugin.emit(event.clone());
        }
    }

    /// Hands `file` to every running sink, each on its own thread.
    fn sink(&self, file: SinkFile) {
        for plugin in self.running().into_iter().filter(|p| p.provides().sink) {
            let file = file.clone();
            std::thread::spawn(move || {
                let result = plugin.sink(file.clone(), CALL_TIMEOUT);
                println!("plugins: sink {} {:?} {} {result:?}", plugin.manifest.id, file.kind, file.path);
            });
        }
    }

    /// A capture was saved: the `captureSaved` event, and the file to every sink.
    pub fn capture_saved(&self, path: &Path, mime: &str, size: (u32, u32), data: Option<Vec<u8>>) {
        let program = self.inner.lock().unwrap().observed.program.clone();
        let path_text = path.display().to_string();
        self.emit(Event::CaptureSaved(api::CaptureSaved { path: path_text.clone(), mime: mime.into(), width: size.0, height: size.1, program: program.clone() }));
        let enrichment = self.inner.lock().unwrap().enrichment.clone().map(|(_, e)| e);
        self.sink(SinkFile {
            kind: SinkKind::Capture,
            path: path_text,
            mime: mime.into(),
            data,
            width: Some(size.0),
            height: Some(size.1),
            duration_ms: None,
            program,
            enrichment,
        });
    }

    /// Follows the core after a tick: the state events, and what `events` started.
    pub fn observe<F: Send + 'static>(&self, core: &PlayerCore<F>, events: &[CoreEvent]) {
        if !self.active.load(Ordering::Relaxed) {
            return;
        }
        let state = convert::player_state(core);
        let now = Instant::now();
        let (player_changed, check_program) = {
            let mut inner = self.inner.lock().unwrap();
            let o = &mut inner.observed;
            let changed = convert::worth_emitting(&o.player, &state);
            if changed {
                o.player = state.clone();
            }
            let structural = events.iter().any(|e| matches!(e, CoreEvent::Opened { .. } | CoreEvent::ServiceChanged(_) | CoreEvent::Connected | CoreEvent::PlaybackStopped));
            let check = structural || o.program_checked.is_none_or(|t| now.duration_since(t) >= PROGRAM_EVERY);
            if check {
                o.program_checked = Some(now);
            }
            (changed, check)
        };
        if player_changed {
            for plugin in self.running() {
                plugin.set_player(state.clone());
            }
        }
        if check_program {
            let program = convert::program(core);
            let changed = {
                let mut inner = self.inner.lock().unwrap();
                let changed = inner.observed.program != program;
                if changed {
                    inner.observed.program = program.clone();
                }
                changed
            };
            if changed {
                println!("plugins: program {:?}", program.as_ref().map(|p| p.name.as_str()));
                for plugin in self.running() {
                    plugin.set_program(program.clone());
                }
                self.enrich(program);
            }
        }
        for event in events {
            match event {
                CoreEvent::Opened { live: true } => {
                    self.inner.lock().unwrap().observed.media = None;
                    if let Some(live) = core.live() {
                        self.emit(Event::Tune(convert::tune(&live.service)));
                    }
                }
                CoreEvent::Opened { live: false } => {
                    let media = MediaInfo {
                        source: core.media_source().unwrap_or_default(),
                        title: core.capture_meta().program,
                        duration_ms: core.playback().duration_ms().map(|d| d as f64),
                        program: convert::program(core),
                    };
                    self.inner.lock().unwrap().observed.media = Some(media.clone());
                    self.chapters(media);
                }
                CoreEvent::RecordingStarted { path } => {
                    self.emit(Event::Recording(api::Recording { state: api::RecordingState::Started, path: path.display().to_string(), duration_ms: None }));
                }
                CoreEvent::RecordingFinished { path, duration_ms } => {
                    let path = path.display().to_string();
                    let duration = Some(*duration_ms as f64);
                    self.emit(Event::Recording(api::Recording { state: api::RecordingState::Stopped, path: path.clone(), duration_ms: duration }));
                    let (program, enrichment) = {
                        let inner = self.inner.lock().unwrap();
                        (inner.observed.program.clone(), inner.enrichment.clone().map(|(_, e)| e))
                    };
                    self.sink(SinkFile { kind: SinkKind::Recording, path, mime: "video/mp2t".into(), data: None, width: None, height: None, duration_ms: duration, program, enrichment });
                }
                _ => {}
            }
        }
    }

    /// Asks every running enricher about `program`, off the core thread, and keeps their merged
    /// answer while `program` plays.
    fn enrich(&self, program: Option<Program>) {
        let Some(program) = program.filter(|p| !p.name.is_empty()) else {
            self.inner.lock().unwrap().enrichment = None;
            self.publish();
            return;
        };
        let enrichers: Vec<_> = self.running().into_iter().filter(|p| p.provides().enricher).collect();
        if enrichers.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            let Some(host) = host() else { return };
            let mut all = Enrichment::default();
            for plugin in enrichers {
                match plugin.enrich(&program, CALL_TIMEOUT) {
                    Ok(Some(e)) => convert::merge(&mut all, e),
                    Ok(None) => {}
                    Err(e) => println!("plugins: enrich {} failed: {e}", plugin.manifest.id),
                }
            }
            println!("plugins: enrich {:?} work={:?} episode={:?} tags={:?}", program.name, all.work, all.episode, all.tags);
            {
                let mut inner = host.inner.lock().unwrap();
                if inner.observed.program.as_ref() != Some(&program) {
                    return;
                }
                inner.enrichment = Some((program, all));
            }
            host.publish();
        });
    }

    /// Asks the running chapter providers about `media` until one answers with chapters, and puts
    /// them on the player's timeline.
    fn chapters(&self, media: MediaInfo) {
        let providers: Vec<_> = self.running().into_iter().filter(|p| p.provides().chapters).collect();
        if providers.is_empty() || media.source.is_empty() {
            return;
        }
        let core = self.core.clone();
        std::thread::spawn(move || {
            for plugin in providers {
                match plugin.chapters(&media, CALL_TIMEOUT) {
                    Ok(chapters) if !chapters.is_empty() => {
                        let chapters = convert::chapters(chapters);
                        println!("plugins: {} chapters from {}", chapters.len(), plugin.manifest.id);
                        core.command(Command::SetChapters { source: media.source.clone(), chapters });
                        return;
                    }
                    Ok(_) => {}
                    Err(e) => println!("plugins: chapters {} failed: {e}", plugin.manifest.id),
                }
            }
        });
    }

    /// Some running plugin processes a region of each frame in JS.
    pub fn has_regions(&self) -> bool {
        self.has_regions.load(Ordering::Relaxed)
    }

    /// Runs the JS region processors on `frame` within `budget` in all, on the video thread. One
    /// that does not answer in time leaves its region as it was.
    pub fn process_regions(&self, frame: &mut YuvFrame<'_>, budget: Duration) {
        let deadline = Instant::now() + budget;
        let plugins = self.regions.lock().unwrap().clone();
        for plugin in plugins {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            let _ = plugin.process_region(frame, left);
        }
    }

    /// Takes what each plugin asked of the player, and notices extension points that appeared.
    fn drain(&self) {
        let mut changed = false;
        let mut new_providers = (false, false);
        let mut notices = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            for entry in &mut inner.entries {
                let Some(plugin) = entry.plugin.clone() else { continue };
                for out in plugin.take_outgoing() {
                    match out {
                        Outgoing::Notify { plugin, text, level } => notices.push((plugin, text, level)),
                        Outgoing::Commands { plugin } => {
                            println!("plugins: commands of {plugin}: {:?}", entry.plugin.as_ref().map(|p| p.commands()).unwrap_or_default().iter().map(|c| c.id.as_str()).collect::<Vec<_>>());
                            changed = true;
                        }
                        Outgoing::Filters { plugin, filters } => {
                            println!("plugins: filters of {plugin}: {:?}", filters.iter().map(|f| f.name.as_str()).collect::<Vec<_>>());
                            entry.filter_errors = self.core.set_filters(&plugin, filters.clone()).err().unwrap_or_default();
                            entry.filters = filters;
                            changed = true;
                        }
                    }
                }
                if entry.headless.is_some() {
                    let p = plugin.provides();
                    let now = (p.enricher, p.chapters);
                    new_providers.0 |= now.0 && !entry.provided.0;
                    new_providers.1 |= now.1 && !entry.provided.1;
                    entry.provided = now;
                }
                let error = plugin.errors().last().cloned();
                if error.is_some() && entry.runtime_error != error {
                    entry.runtime_error = error;
                    changed = true;
                }
            }
            let active = inner.entries.iter().any(|e| e.headless.is_some());
            self.active.store(active, Ordering::Relaxed);
            let regions: Vec<_> = inner.entries.iter().filter(|e| e.headless.is_some()).filter_map(|e| e.plugin.clone()).filter(|p| p.provides().region.is_some()).collect();
            self.has_regions.store(!regions.is_empty(), Ordering::Relaxed);
            *self.regions.lock().unwrap() = regions;
        }
        for (plugin, text, level) in notices {
            println!("plugins: notify {plugin} {level:?}: {text}");
            self.core.command(Command::Notify { text, level: convert::level(level) });
        }
        if new_providers.0 {
            let program = self.inner.lock().unwrap().observed.program.clone();
            self.enrich(program);
        }
        if new_providers.1
            && let Some(media) = self.inner.lock().unwrap().observed.media.clone()
        {
            self.chapters(media);
        }
        if changed {
            self.publish();
        }
    }

    /// Builds the listing and tells the windows when it changed.
    fn publish(&self) {
        let listing = {
            let inner = self.inner.lock().unwrap();
            self.active.store(inner.entries.iter().any(|e| e.headless.is_some()), Ordering::Relaxed);
            Listing {
                plugins: inner.entries.iter().map(|e| item(e, &inner.config)).collect(),
                dev_mode: inner.config.dev_mode,
                enrichment: inner.enrichment.as_ref().map(|(_, e)| e.clone()),
            }
        };
        {
            let mut current = self.listing.lock().unwrap();
            if **current == listing {
                return;
            }
            *current = Arc::new(listing);
        }
        for channel in self.listeners.lock().unwrap().iter() {
            let _ = channel.send("plugins", JsonValue::Null);
        }
        crate::windows::on_main(views::sync);
    }
}

fn item(e: &Entry, config: &Config) -> Item {
    let m = &e.manifest;
    let views = |list: &[marin_plugins::manifest::ViewEntry]| list.iter().map(|v| (v.id.clone(), v.title.clone())).collect();
    Item {
        id: m.id.clone(),
        name: m.name.clone(),
        version: m.version.clone(),
        description: m.description.clone(),
        dev: e.dev,
        enabled: config.enabled.contains(&m.id),
        running: e.headless.is_some(),
        error: e.error.clone().or_else(|| e.runtime_error.clone()),
        capabilities: store::capability_labels(&m.capabilities),
        panels: if e.plugin.is_some() { views(&m.panels) } else { Vec::new() },
        overlays: if e.plugin.is_some() { views(&m.overlays) } else { Vec::new() },
        settings: m.settings.clone(),
        values: e.plugin.as_ref().map(|p| p.settings()).unwrap_or_default(),
        commands: e.plugin.as_ref().map(|p| p.commands()).unwrap_or_default(),
        filters: e.filters.iter().map(|f| f.name.clone()).collect(),
        filter_errors: e.filter_errors.clone(),
    }
}

/// A plugin that did not load, kept in the list under its id so it can be removed.
fn placeholder(id: &str) -> marin_plugins::Manifest {
    marin_plugins::Manifest {
        id: id.to_owned(),
        name: id.to_owned(),
        version: "0.0.0".into(),
        api: marin_plugins::API_VERSION,
        description: None,
        main: None,
        panels: Vec::new(),
        overlays: Vec::new(),
        capabilities: Default::default(),
        settings: Vec::new(),
    }
}

fn pump(host: &Host) {
    loop {
        std::thread::sleep(PUMP_EVERY);
        host.drain();
    }
}

/// The keystrokes the player binds for the enabled plugins' commands: nsh's spelling of each key
/// the settings give a command, with its plugin and command id.
pub fn player_bindings(listing: &Listing, settings: &Settings) -> Vec<(String, String, String)> {
    listing
        .bindings()
        .iter()
        .flat_map(|b| {
            marin_player_core::keymap::effective_plugin_command_keys(settings, b)
                .into_iter()
                .filter_map(|k| crate::keys::translate(&k))
                .map(move |k| (k, b.plugin.clone(), b.command.clone()))
        })
        .collect()
}
