//! The TSX plugins (`marin_plugins`) in the shell: loaded from marin's data folder on start, their
//! headless engines fed the player's events from the core thread, their commands bound in the
//! player's keymap, their extension points called off the player thread, and what they ask of the
//! player (notices, filters) taken from them by a pump thread. Windows read a [`Listing`] and hear
//! `plugins` on their host channel when it changes.

mod control;
pub mod convert;
pub mod drawer;
pub mod remote;
pub mod store;
pub mod titles;
mod views;
mod window;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use marin_capture::Meta;
use marin_player_core::keymap::PluginBinding;
use marin_player_core::player::{Command, CoreEvent, PlayerCore};
use marin_player_core::state::Settings;
use marin_plugins::api::{self, ButtonSpec, CaptureImage, CommandSpec, Enrichment, Event, FilterSpec, MediaInfo, Place, Program, SinkFile, SinkKind, State};
use marin_plugins::manifest::PanelEntry;
use marin_plugins::settings::SettingField;
use marin_plugins::filter::YuvFrame;
use marin_plugins::{Headless, Outgoing, Plugin};
use nsh_core::JsonValue;
use nsh_engine::HostChannel;
use serde_json::Map;

use crate::core::CoreHandle;
use store::{Config, Found, Layout, Source};

#[cfg(windows)]
pub use views::follow;
pub use views::{CAPTURE_BODY, close_panel, init as init_views, open_panel, reload_panel};

pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// A button's handler may upload or hand off a whole image while the user waits.
const BUTTON_TIMEOUT: Duration = Duration::from_secs(30);
/// How often the guide copy plugins query is refreshed at most.
const GUIDE_EVERY: Duration = Duration::from_secs(1);
const PUMP_EVERY: Duration = Duration::from_millis(50);
const DEV_EVERY: Duration = Duration::from_millis(500);
const PROGRAM_EVERY: Duration = Duration::from_millis(500);
/// How often the state is looked at without a player event: its time fields are reported once a
/// second, and anything else may wait this long.
const STATE_EVERY: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub dev: bool,
    /// Shipped with marin: it cannot be removed.
    pub bundled: bool,
    pub repo: Option<String>,
    pub update: Option<String>,
    pub enabled: bool,
    pub running: bool,
    pub error: Option<String>,
    pub capabilities: Vec<String>,
    pub panels: Vec<PanelEntry>,
    pub overlays: Vec<(String, String)>,
    pub settings: Vec<SettingField>,
    pub values: Map<String, JsonValue>,
    pub commands: Vec<CommandSpec>,
    pub buttons: Vec<ButtonSpec>,
    pub filters: Vec<String>,
    pub filter_errors: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub plugins: Vec<Item>,
    pub dev_mode: bool,
    /// Enabled plugin ids, first to last, as the user ordered them: they load in this order, and
    /// their filters run in it.
    pub plugin_order: Vec<String>,
    pub enrichment: Option<Enrichment>,
    pub preview: Option<Preview>,
    pub busy: bool,
    /// Numbered so each background action notice is shown once.
    pub notice: Option<(u64, Result<String, String>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub repo: String,
    pub release: remote::Release,
    pub manifest: marin_plugins::Manifest,
    pub manifest_bytes: Vec<u8>,
    pub capabilities: Vec<String>,
    pub installed: Option<String>,
    /// Capabilities requested by an update beyond the installed version.
    pub added: Vec<String>,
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

    /// `(plugin id, button)` of the enabled plugins' buttons at `place`.
    pub fn buttons(&self, place: Place) -> Vec<(String, ButtonSpec)> {
        self.plugins
            .iter()
            .filter(|p| p.enabled)
            .flat_map(|p| p.buttons.iter().filter(|b| b.place == place).map(|b| (p.id.clone(), b.clone())))
            .collect()
    }

    /// `(plugin id, panel id, title)` of the enabled plugins' panels at `place`, for its drawer's
    /// tabs.
    pub fn panels(&self, place: Place) -> Vec<(String, String, String)> {
        self.plugins
            .iter()
            .filter(|p| p.enabled)
            .flat_map(|p| p.panels.iter().filter(|v| v.place == place).map(|v| (p.id.clone(), v.id.clone(), v.title.clone())))
            .collect()
    }
}

struct Entry {
    manifest: marin_plugins::Manifest,
    /// `None` when it does not load (`error` says why); it stays listed so it can be removed.
    plugin: Option<Arc<Plugin>>,
    dev: bool,
    /// For a built folder: when it was replaced, as it was read (`store::dev_stamp`).
    stamp: Option<SystemTime>,
    source: Option<Source>,
    headless: Option<Headless>,
    /// Why it does not load or start.
    error: Option<String>,
    /// The last error its engines reported while running.
    runtime_error: Option<String>,
    /// What it provided when the pump last looked, to notice a new enricher (or title
    /// normalizer) or chapter provider.
    provided: (bool, bool),
    filters: Vec<FilterSpec>,
    /// Why the video path left some of `filters` out.
    filter_errors: Vec<String>,
}

#[derive(Default)]
struct Observed {
    state: State,
    program: Option<Program>,
    program_checked: Option<Instant>,
    /// The file playing, for a chapter provider that starts after it opened.
    media: Option<MediaInfo>,
    /// The caption last reported, by identity.
    caption: Option<Arc<marin_media::Screen>>,
    /// The guide generation copied into `data`, and when.
    guide: Option<(u64, Instant)>,
    /// marin's settings last reported (`appSettings`).
    settings: Option<Settings>,
    /// When the state was last looked at.
    state_checked: Option<Instant>,
}

struct Inner {
    config: Config,
    entries: Vec<Entry>,
    observed: Observed,
    /// The programme the enrichment is of, and what the enrichers said.
    enrichment: Option<(Program, Enrichment)>,
    /// Newer releases of installed plugins, by id.
    updates: BTreeMap<String, Preview>,
    preview: Option<Preview>,
    /// Background actions running.
    busy: usize,
    /// Plugin ids being installed or updated, so the same one is not installed twice at once.
    installing: HashSet<String>,
    /// Counts the enrichments asked for, so only the latest one's answer is kept.
    enrich_gen: u64,
    notice: Option<(u64, Result<String, String>)>,
}

impl Inner {
    fn new(config: Config) -> Inner {
        Inner {
            config,
            entries: Vec::new(),
            observed: Observed::default(),
            enrichment: None,
            updates: BTreeMap::new(),
            preview: None,
            busy: 0,
            installing: HashSet::new(),
            enrich_gen: 0,
            notice: None,
        }
    }

    /// What the enrichers said of the programme playing, if they were asked about that one.
    fn current_enrichment(&self) -> Option<&Enrichment> {
        self.enrichment.as_ref().filter(|(p, _)| Some(p) == self.observed.program.as_ref()).map(|(_, e)| e)
    }

    /// Notes the programme playing; a new one drops what the enrichers said of the last. Returns
    /// whether it changed.
    fn set_program(&mut self, program: Option<Program>) -> bool {
        if self.observed.program == program {
            return false;
        }
        self.observed.program = program;
        self.enrichment = None;
        true
    }

    /// Turns plugin `id` on (last in the order) or off, and puts the entries in the new order.
    /// Returns the engine of one turned off, to be dropped outside the lock, and whether it
    /// provided enrichment.
    fn set_enabled(&mut self, id: &str, on: bool) -> (Option<Headless>, bool) {
        if on {
            if !self.config.is_enabled(id) {
                self.config.enabled.push(id.to_owned());
            }
        } else {
            self.config.enabled.retain(|p| p != id);
        }
        let order = self.config.enabled.clone();
        sort_entries(&mut self.entries, &order);
        if on {
            return (None, false);
        }
        let Some(entry) = self.entries.iter_mut().find(|e| e.manifest.id == id) else { return (None, false) };
        let enricher = entry.provided.0;
        entry.filters.clear();
        entry.filter_errors.clear();
        entry.provided = (false, false);
        entry.runtime_error = None;
        (entry.headless.take(), enricher)
    }

    /// Puts the enabled plugins in `order` (the ones it leaves out after it). Returns whether the
    /// order changed.
    fn set_plugin_order(&mut self, order: Vec<String>) -> bool {
        let order: Vec<String> = store::merged_plugin_order(order, &self.config.enabled).into_iter().filter(|id| self.config.is_enabled(id)).collect();
        if order == self.config.enabled {
            return false;
        }
        self.config.enabled = order;
        let order = self.config.enabled.clone();
        sort_entries(&mut self.entries, &order);
        true
    }

    /// Takes the entries of plugin `id` out, putting `entry` in their place.
    fn swap_in(&mut self, entry: Entry) -> Vec<Entry> {
        let id = entry.manifest.id.clone();
        let (old, mut keep): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut self.entries).into_iter().partition(|e| e.manifest.id == id);
        keep.push(entry);
        let order = self.config.enabled.clone();
        sort_entries(&mut keep, &order);
        self.entries = keep;
        old
    }

    /// Ends one background action; its message, if any, becomes the notice.
    fn finish_background(&mut self, result: Result<Option<String>, String>) {
        self.busy = self.busy.saturating_sub(1);
        if let Some(result) = result.transpose() {
            self.push_notice(result);
        }
    }

    fn push_notice(&mut self, result: Result<String, String>) {
        println!("plugins: {result:?}");
        let n = self.notice.as_ref().map_or(0, |(n, _)| n + 1);
        self.notice = Some((n, result));
    }

    fn listing(&self) -> Listing {
        Listing {
            plugins: self.entries.iter().map(|e| item(e, self)).collect(),
            dev_mode: self.config.dev_mode,
            plugin_order: self.config.enabled.clone(),
            enrichment: self.current_enrichment().cloned(),
            preview: self.preview.clone(),
            busy: self.busy > 0,
            notice: self.notice.clone(),
        }
    }
}

pub struct Host {
    layout: Layout,
    inner: Mutex<Inner>,
    listing: Mutex<Arc<Listing>>,
    /// The window of each kind that hears `plugins`.
    listeners: Mutex<Vec<(&'static str, HostChannel)>>,
    core: CoreHandle,
    /// What plugins' queries are answered from.
    data: Arc<control::Data>,
    /// Some plugin runs, so the core thread has events to deliver.
    active: AtomicBool,
    /// The running plugins with a JS region processor, for the video thread.
    regions: Mutex<Vec<Arc<Plugin>>>,
    has_regions: AtomicBool,
}

static HOST: OnceLock<Host> = OnceLock::new();
static DISABLED: AtomicBool = AtomicBool::new(false);

/// Disables the plugin host (`--no-plugins` safe mode). Call before [`init`].
pub fn set_disabled(disabled: bool) {
    DISABLED.store(disabled, Ordering::Relaxed);
}

/// Whether plugins were disabled via `--no-plugins`.
pub fn is_disabled() -> bool {
    DISABLED.load(Ordering::Relaxed)
}

/// The plugin host, once [`init`] ran.
pub fn host() -> Option<&'static Host> {
    HOST.get()
}

/// The series folder a recording started now is saved in, per the enrichers and title normalizers
/// (`None`: marin's own reading of the programme's title).
pub fn recording_series() -> Option<String> {
    host().and_then(|h| h.now_playing().1).and_then(|e| e.work)
}

/// Whether `--install-plugin` named a GitHub repository rather than a built folder.
pub fn is_repo(arg: &Path) -> bool {
    !arg.exists() && remote::parse_repo(&arg.to_string_lossy()).is_ok()
}

/// Loads the installed plugins, starts the enabled ones and the pump, and checks for updates.
/// `install` is a built folder to install, or a repository whose release the プラグイン page
/// offers (`--install-plugin`).
pub fn init(core: CoreHandle, install: Option<&Path>) {
    if is_disabled() {
        println!("plugins: disabled (--no-plugins)");
        return;
    }
    let Some(state) = marin_player_core::state::dir() else { return };
    let layout = Layout::new(&state);
    if let Err(e) = store::install_bundled(&layout) {
        println!("plugins: installing the bundled plugins: {e}");
    }
    let config = Config::load(&layout);
    core.set_plugin_order(config.enabled.clone());
    let host = Host {
        layout,
        inner: Mutex::new(Inner::new(config)),
        listing: Mutex::default(),
        listeners: Mutex::default(),
        data: control::Data::new(core.clone()),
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
    match install {
        Some(repo) if is_repo(repo) => host.request_preview(repo.to_string_lossy().into_owned()),
        Some(dir) => match host.install_folder(dir) {
            Ok(id) => println!("plugins: installed {id} from {}", dir.display()),
            Err(e) => println!("plugins: install {} failed: {e}", dir.display()),
        },
        // The process that started this one checks.
        None if crate::start::is_child_process() => {}
        None => host.check_updates(false),
    }
    std::thread::Builder::new().name("marin-plugins".into()).spawn(|| pump(HOST.get().expect("set"))).expect("spawn plugin pump");
}

impl Host {
    pub fn listing(&self) -> Arc<Listing> {
        self.listing.lock().unwrap().clone()
    }

    /// Sends `plugins` on `channel` whenever the listing changes, in place of the channel of an
    /// earlier window of `kind`.
    pub fn subscribe(&self, kind: &'static str, channel: HostChannel) {
        let mut listeners = self.listeners.lock().unwrap();
        listeners.retain(|(k, _)| *k != kind);
        listeners.push((kind, channel));
    }

    pub fn plugin(&self, id: &str) -> Option<Arc<Plugin>> {
        self.inner.lock().unwrap().entries.iter().find(|e| e.manifest.id == id).and_then(|e| e.plugin.clone())
    }

    fn reload_all(&self) {
        let dev_mode = self.inner.lock().unwrap().config.dev_mode;
        let opened: Vec<Entry> = store::scan(&self.layout, dev_mode).into_iter().map(|found| self.open(found)).collect();
        let (old, ids, program) = {
            let mut inner = self.inner.lock().unwrap();
            let old = std::mem::replace(&mut inner.entries, opened);
            let order = inner.config.enabled.clone();
            sort_entries(&mut inner.entries, &order);
            let ids: Vec<String> = inner.entries.iter().map(|e| e.manifest.id.clone()).collect();
            (old, ids, inner.observed.program.clone())
        };
        let enricher = self.retire(old);
        for id in &ids {
            self.start_if_enabled(id);
        }
        if enricher {
            self.enrich(program);
        }
        self.publish();
    }

    /// Stops the entries taken out of the host and clears their native filters, before a new
    /// engine of the same plugin can set its own. Returns whether one provided enrichment.
    fn retire(&self, old: Vec<Entry>) -> bool {
        let enricher = old.iter().any(|e| e.provided.0);
        let ids: Vec<String> = old.iter().map(|e| e.manifest.id.clone()).collect();
        drop(old);
        for id in ids {
            let _ = self.core.set_filters(&id, Vec::new());
        }
        enricher
    }

    /// Saves the host state and hands the plugin order to the core, as they are when it runs:
    /// saves made at once are written one after another, the last one holding the latest state.
    fn persist(&self) -> Result<(), String> {
        static SAVING: Mutex<()> = Mutex::new(());
        let _saving = SAVING.lock().unwrap();
        let config = self.inner.lock().unwrap().config.clone();
        self.core.set_plugin_order(config.enabled.clone());
        config.save(&self.layout).inspect_err(|e| println!("plugins: saving the host state: {e}"))
    }

    /// Reads one installed plugin; one that does not load stays in the list with its error.
    fn open(&self, found: Found) -> Entry {
        let (id, dev, dir) = match found {
            Found::Installed { id } => (id.clone(), false, self.layout.bundle(&id)),
            Found::Dev { id } => (id.clone(), true, self.layout.dev_dir(&id)),
        };
        let source = if dev { None } else { Source::load(&self.layout, &id) };
        let stamp = if dev { store::dev_stamp(&self.layout, &id) } else { None };
        let opened = Plugin::open(&dir).and_then(|p| {
            if dev && p.manifest.id != id {
                Err(format!("{} holds plugin {}", dir.display(), p.manifest.id))
            } else {
                Ok(p)
            }
        });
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
        Entry { manifest, plugin, dev, stamp, source, headless: None, error, runtime_error: None, provided: (false, false), filters: Vec::new(), filter_errors: Vec::new() }
    }

    /// Starts plugin `id`'s engine when it is enabled and not running. The engine starts outside
    /// the lock and is kept only if the same plugin is still loaded, enabled and not running.
    fn start_if_enabled(&self, id: &str) {
        let (plugin, state) = {
            let inner = self.inner.lock().unwrap();
            if !inner.config.is_enabled(id) {
                return;
            }
            let Some(entry) = inner.entries.iter().find(|e| e.manifest.id == id) else { return };
            let Some(plugin) = entry.plugin.clone().filter(|_| entry.headless.is_none()) else { return };
            (plugin, inner.observed.state.clone())
        };
        plugin.set_host_data(self.data.clone());
        plugin.set_state(state);
        if plugin.manifest.main.is_none() {
            println!("plugins: enabled {id} (no main)");
            return;
        }
        let started = plugin.start_headless();
        let mut inner = self.inner.lock().unwrap();
        let enabled = inner.config.is_enabled(id);
        let entry = inner.entries.iter_mut().find(|e| e.plugin.as_ref().is_some_and(|p| Arc::ptr_eq(p, &plugin)));
        let unused = match (started, entry) {
            (Ok(headless), Some(entry)) if enabled && entry.headless.is_none() => {
                println!("plugins: started {id}");
                entry.headless = Some(headless);
                None
            }
            (Ok(headless), _) => Some(headless),
            (Err(e), Some(entry)) => {
                println!("plugins: {id} does not start: {e}");
                entry.error = Some(e);
                None
            }
            (Err(_), None) => None,
        };
        drop(inner);
        drop(unused);
    }

    /// Turns plugin `id` on or off, now and on later starts.
    pub fn set_enabled(&self, id: &str, on: bool) {
        let (stopped, enricher, program) = {
            let mut inner = self.inner.lock().unwrap();
            let (stopped, enricher) = inner.set_enabled(id, on);
            (stopped, enricher, inner.observed.program.clone())
        };
        let _ = self.persist();
        if on {
            self.start_if_enabled(id);
        } else {
            drop(stopped);
            println!("plugins: disabled {id}");
            let _ = self.core.set_filters(id, Vec::new());
            if enricher {
                self.enrich(program);
            }
        }
        self.publish();
    }

    /// Sets the order the enabled plugins load and their native filters (`Marin.setFilters`) run
    /// in, as the settings' プラグイン page or `Marin.run({ type: "setPluginOrder" })` asks. The
    /// ids named run first; the enabled plugins left out follow, so an order that names only some
    /// of them still holds every one. Here and on later starts (`host.json`).
    pub fn set_plugin_order(&self, order: Vec<String>) {
        let order = {
            let mut inner = self.inner.lock().unwrap();
            if !inner.set_plugin_order(order) {
                return;
            }
            inner.config.enabled.clone()
        };
        println!("plugins: plugin order {order:?}");
        let _ = self.persist();
        self.publish();
    }

    /// Turns developer mode on or off: built folders load only while it is on.
    pub fn set_dev_mode(&self, on: bool) {
        self.inner.lock().unwrap().config.dev_mode = on;
        let _ = self.persist();
        println!("plugins: dev mode {}", if on { "on" } else { "off" });
        self.reload_all();
    }

    /// Installs a built plugin folder (developer mode only).
    pub fn install_folder(&self, src: &Path) -> Result<String, String> {
        if !self.inner.lock().unwrap().config.dev_mode {
            return Err("フォルダから読み込むには開発者モードをオンにしてください".into());
        }
        let id = store::install_folder(&self.layout, src)?;
        self.replace(Found::Dev { id: id.clone() });
        Ok(id)
    }

    /// Fetches the latest release of `input` (a repository or its link) and holds it for the user
    /// to confirm (`Listing::preview`).
    pub fn request_preview(&'static self, input: String) {
        self.background(move |h| {
            let preview = h.fetch(&remote::parse_repo(&input)?)?;
            println!("plugins: preview {} {} from {}", preview.manifest.id, preview.manifest.version, preview.repo);
            h.inner.lock().unwrap().preview = Some(preview);
            Ok(None)
        });
    }

    /// Installs the release the user confirmed.
    pub fn confirm_preview(&'static self) {
        let preview = {
            let mut inner = self.inner.lock().unwrap();
            let Some(preview) = inner.preview.take() else { return };
            if !inner.installing.insert(preview.manifest.id.clone()) {
                inner.push_notice(Err(format!("{} はインストール中です", preview.manifest.id)));
                drop(inner);
                self.publish();
                return;
            }
            preview
        };
        self.background(move |h| {
            let installed = h.install(&preview);
            h.inner.lock().unwrap().installing.remove(&preview.manifest.id);
            let id = installed?;
            Ok(Some(if preview.installed.is_some() {
                format!("{id} を {} に更新しました", preview.manifest.version)
            } else {
                format!("{id} をインストールしました。有効にすると動き始めます")
            }))
        });
    }

    pub fn cancel_preview(&self) {
        self.inner.lock().unwrap().preview = None;
        self.publish();
    }

    /// Looks for a newer release of every plugin installed from a repository. `manual` reports
    /// the outcome on the page.
    pub fn check_updates(&'static self, manual: bool) {
        let sources: Vec<(String, Source)> = self.inner.lock().unwrap().entries.iter().filter_map(|e| Some((e.manifest.id.clone(), e.source.clone()?))).collect();
        if sources.is_empty() && !manual {
            return;
        }
        self.background(move |h| {
            let mut errors = Vec::new();
            for (id, source) in sources {
                let found = remote::parse_repo(&source.repo).and_then(|repo| h.fetch(&repo));
                let mut inner = h.inner.lock().unwrap();
                match found {
                    Ok(preview) if preview.installed.as_deref().is_some_and(|v| newer(v, &preview.manifest.version)) => {
                        println!("plugins: update {id} {} -> {}", preview.installed.as_deref().unwrap_or_default(), preview.manifest.version);
                        inner.updates.insert(id, preview);
                    }
                    Ok(_) => {
                        inner.updates.remove(&id);
                    }
                    Err(e) => {
                        println!("plugins: update check {id}: {e}");
                        errors.push(format!("{id}: {e}"));
                    }
                }
            }
            let count = h.inner.lock().unwrap().updates.len();
            if !manual {
                return Ok(None);
            }
            match (errors.is_empty(), count) {
                (false, _) => Err(errors.join("\n")),
                (true, 0) => Ok(Some("すべて最新です".into())),
                (true, n) => Ok(Some(format!("{n} 件の更新があります"))),
            }
        });
    }

    /// Updates plugin `id` to the newer release found, asking first when it wants more access.
    pub fn update(&'static self, id: &str) {
        let ask = {
            let mut inner = self.inner.lock().unwrap();
            if inner.installing.contains(id) {
                return;
            }
            let Some(preview) = inner.updates.get(id).cloned() else { return };
            let ask = !preview.added.is_empty();
            inner.preview = Some(preview);
            ask
        };
        if ask { self.publish() } else { self.confirm_preview() }
    }

    /// The latest release of `repo`, compared with what is installed under its id.
    fn fetch(&self, repo: &remote::Repo) -> Result<Preview, String> {
        let release = remote::latest(&remote::api_base(), repo)?;
        let (manifest, manifest_bytes) = remote::manifest(&release)?;
        let capabilities = store::capability_labels(&manifest.capabilities);
        let inner = self.inner.lock().unwrap();
        let installed = inner.entries.iter().find(|e| e.manifest.id == manifest.id);
        if installed.is_some_and(|e| e.dev) {
            return Err(format!("{} は開発者モードのフォルダとして読み込まれています。先に削除してください", manifest.id));
        }
        let added = installed.map(|e| store::added_capabilities(&e.manifest.capabilities, &manifest.capabilities)).unwrap_or_default();
        Ok(Preview {
            repo: repo.to_string(),
            installed: installed.map(|e| e.manifest.version.clone()),
            added,
            capabilities,
            release,
            manifest,
            manifest_bytes,
        })
    }

    fn install(&self, preview: &Preview) -> Result<String, String> {
        let staged = self.layout.download(&preview.manifest.id);
        let source = Source { repo: preview.repo.clone(), tag: preview.release.tag.clone() };
        let result = remote::download(&preview.release, &preview.manifest, &preview.manifest_bytes, &staged)
            .and_then(|()| store::install_release(&self.layout, &staged, &source));
        let _ = std::fs::remove_dir_all(&staged);
        let id = result?;
        self.inner.lock().unwrap().updates.remove(&id);
        self.replace(Found::Installed { id: id.clone() });
        println!("plugins: installed {id} {} from {} {}", preview.manifest.version, preview.repo, preview.release.tag);
        Ok(id)
    }

    /// Runs `work` off the UI thread, marking the host busy meanwhile; its message, if any,
    /// becomes the notice.
    fn background(&'static self, work: impl FnOnce(&'static Host) -> Result<Option<String>, String> + Send + 'static) {
        self.inner.lock().unwrap().busy += 1;
        self.publish();
        std::thread::spawn(move || {
            let result = work(self);
            self.inner.lock().unwrap().finish_background(result);
            self.publish();
        });
    }

    /// Loads plugin `found` again in place of the one with its id (an update keeps it enabled).
    fn replace(&self, found: Found) {
        let entry = self.open(found);
        let id = entry.manifest.id.clone();
        let (old, program) = {
            let mut inner = self.inner.lock().unwrap();
            (inner.swap_in(entry), inner.observed.program.clone())
        };
        let enricher = self.retire(old);
        self.start_if_enabled(&id);
        if enricher {
            self.enrich(program);
        }
        self.publish();
    }

    /// In developer mode, loads again each built folder replaced since it was read, such as by
    /// `marin-plugin dev`, and loads a new one.
    fn reload_changed_dev(&self) {
        let changed: Vec<String> = {
            let inner = self.inner.lock().unwrap();
            if !inner.config.dev_mode {
                return;
            }
            store::scan(&self.layout, true)
                .into_iter()
                .filter_map(|f| match f {
                    Found::Dev { id } => Some(id),
                    Found::Installed { .. } => None,
                })
                .filter(|id| match inner.entries.iter().find(|e| &e.manifest.id == id) {
                    Some(e) => e.dev && e.stamp != store::dev_stamp(&self.layout, id),
                    None => true,
                })
                .collect()
        };
        for id in changed {
            println!("plugins: {id} changed on disk");
            self.replace(Found::Dev { id });
        }
    }

    /// Stops plugin `id` and removes it with its data.
    pub fn uninstall(&self, id: &str) -> Result<(), String> {
        if store::is_bundled(id) {
            return Err(format!("{id} は marin に同梱されているため削除できません。オフにしてください"));
        }
        let (old, program) = {
            let mut inner = self.inner.lock().unwrap();
            if inner.installing.contains(id) {
                return Err(format!("{id} はインストール中です"));
            }
            let (old, keep) = std::mem::take(&mut inner.entries).into_iter().partition(|e| e.manifest.id == id);
            inner.entries = keep;
            inner.config.enabled.retain(|p| p != id);
            inner.updates.remove(id);
            (old, inner.observed.program.clone())
        };
        let enricher = self.retire(old);
        if enricher {
            self.enrich(program);
        }
        let saved = self.persist();
        let removed = store::uninstall(&self.layout, id);
        self.publish();
        saved?;
        removed?;
        println!("plugins: uninstalled {id}");
        Ok(())
    }

    /// Saves one field of plugin `id`'s settings and hands them to its engines.
    pub fn set_setting(&self, id: &str, key: &str, value: JsonValue) -> Result<(), Vec<String>> {
        self.merge_settings(id, Map::from_iter([(key.to_owned(), value)]))
    }

    /// Saves `values` over plugin `id`'s settings and hands them to its engines. A changed `folder`
    /// setting loads the plugin again, since its engines' file access is set when they start.
    fn merge_settings(&self, id: &str, values: Map<String, JsonValue>) -> Result<(), Vec<String>> {
        let plugin = self.plugin(id).ok_or_else(|| vec![format!("no plugin {id}")])?;
        let folders = |values: &Map<String, JsonValue>| marin_plugins::settings::folder_roots(&plugin.manifest.settings, values);
        let before = folders(&plugin.settings());
        plugin.merge_settings(values.clone())?;
        for (key, value) in &values {
            println!("plugins: setting {id} {key}={value}");
        }
        if folders(&plugin.settings()) != before {
            let dev = self.inner.lock().unwrap().entries.iter().any(|e| e.manifest.id == id && e.dev);
            let id = id.to_owned();
            println!("plugins: {id} folder access changed");
            self.replace(if dev { Found::Dev { id } } else { Found::Installed { id } });
            return Ok(());
        }
        self.publish();
        Ok(())
    }

    /// Shows `text` from plugin `plugin` over the player.
    pub fn notice(&self, plugin: &str, text: String, level: api::NotifyLevel) {
        println!("plugins: notify {plugin} {level:?}: {text}");
        self.core.command(Command::Notify { text, level: convert::level(level) });
    }

    /// Runs command `command` of plugin `plugin` (its shortcut was pressed).
    pub fn run_command(&self, plugin: &str, command: &str) {
        let result = self.plugin(plugin).ok_or_else(|| format!("no plugin {plugin}")).and_then(|p| p.run_command(command));
        println!("plugins: command {plugin}/{command} {result:?}");
    }

    /// The programme playing and what the enrichers know of it.
    pub fn now_playing(&self) -> (Option<Program>, Option<Enrichment>) {
        let inner = self.inner.lock().unwrap();
        (inner.observed.program.clone(), inner.current_enrichment().cloned())
    }

    /// Runs button `button` of plugin `plugin` (with the selected frame, for a capture button) and
    /// waits until it settles.
    pub fn press_button(&self, plugin: &str, button: &str, image: Option<CaptureImage>) -> Result<(), String> {
        let p = self.plugin(plugin).ok_or_else(|| format!("no plugin {plugin}"))?;
        let result = p.press_button(button, image, BUTTON_TIMEOUT);
        println!("plugins: button {plugin}/{button} {result:?}");
        result
    }

    /// The capture metadata `meta` with what the enrichers know of the programme playing.
    pub fn fill_meta(&self, meta: &mut Meta) {
        if let Some(enrichment) = self.inner.lock().unwrap().current_enrichment() {
            convert::fill_meta(meta, enrichment);
        }
    }

    fn running(&self) -> Vec<Arc<Plugin>> {
        self.inner.lock().unwrap().entries.iter().filter(|e| e.headless.is_some()).filter_map(|e| e.plugin.clone()).collect()
    }

    /// The enabled plugins, with or without `main`: their views hear the player too.
    fn enabled(&self) -> Vec<Arc<Plugin>> {
        let inner = self.inner.lock().unwrap();
        inner.entries.iter().filter(|e| inner.config.is_enabled(&e.manifest.id)).filter_map(|e| e.plugin.clone()).collect()
    }

    fn emit(&self, event: Event) {
        for plugin in self.enabled() {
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
        self.emit(Event::CaptureSaved(Box::new(api::CaptureSaved { path: path_text.clone(), mime: mime.into(), width: size.0, height: size.1, program: program.clone() })));
        let enrichment = self.inner.lock().unwrap().current_enrichment().cloned();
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

    /// Follows the core after a tick: the state, the caption, the guide plugins query, and the
    /// events `events` bring.
    pub fn observe<F: Send + 'static>(&self, core: &PlayerCore<F>, events: &[CoreEvent]) {
        if !self.active.load(Ordering::Relaxed) {
            return;
        }
        let now = Instant::now();
        let check_program = {
            let mut inner = self.inner.lock().unwrap();
            let o = &mut inner.observed;
            let structural = events.iter().any(|e| matches!(e, CoreEvent::Opened { .. } | CoreEvent::ServiceChanged(_) | CoreEvent::Connected | CoreEvent::PlaybackStopped));
            let check = structural || o.program_checked.is_none_or(|t| now.duration_since(t) >= PROGRAM_EVERY);
            if check {
                o.program_checked = Some(now);
            }
            check
        };
        if check_program {
            let program = convert::program(core);
            let changed = self.inner.lock().unwrap().set_program(program.clone());
            if changed {
                println!("plugins: program {:?}", program.as_ref().map(|p| p.name.as_str()));
                self.enrich(program);
            }
        }
        if let Some(live) = core.live() {
            let copy = self.inner.lock().unwrap().observed.guide.is_none_or(|(g, at)| g != live.guide_generation && now.duration_since(at) >= GUIDE_EVERY);
            if copy {
                self.data.set_guide(Arc::new(live.guide.clone()));
                self.inner.lock().unwrap().observed.guide = Some((live.guide_generation, now));
            }
        }
        let (state, caption) = {
            let mut inner = self.inner.lock().unwrap();
            let due = !events.is_empty() || inner.observed.state_checked.is_none_or(|t| now.duration_since(t) >= STATE_EVERY);
            let state = due.then(|| {
                inner.observed.state_checked = Some(now);
                convert::state(core, inner.observed.program.clone(), inner.current_enrichment().cloned())
            });
            let o = &mut inner.observed;
            let state = state.filter(|state| convert::worth_emitting(&o.state, state)).inspect(|state| o.state = state.clone());
            let shown = core.frame_source().and_then(|tap| tap.caption());
            let caption = (!same(&o.caption, &shown)).then(|| {
                o.caption = shown.clone();
                api::Caption { text: shown.map(|c| c.text()).unwrap_or_default(), broadcast_time_ms: core.broadcast_time_ms().map(|t| t as f64) }
            });
            (state, caption)
        };
        if let Some(state) = state {
            for plugin in self.enabled() {
                plugin.set_state(state.clone());
            }
        }
        if let Some(caption) = caption {
            self.emit(Event::Caption(caption));
        }
        let settings = {
            let mut inner = self.inner.lock().unwrap();
            let o = &mut inner.observed;
            (o.settings.as_ref() != Some(core.settings())).then(|| {
                let first = o.settings.is_none();
                o.settings = Some(core.settings().clone());
                (!first).then(|| convert::app_settings(core.settings()))
            })
        };
        if let Some(Some(settings)) = settings {
            self.emit(Event::AppSettings(settings));
        }
        for event in events {
            match event {
                CoreEvent::Opened { live } => {
                    let mode = if *live { api::PlaybackMode::Live } else { convert::state(core, None, None).mode };
                    let source = core.media_source().unwrap_or_default();
                    self.emit(Event::Opened(api::Opened { mode, source: source.clone() }));
                    if *live {
                        self.inner.lock().unwrap().observed.media = None;
                        if let Some(live) = core.live() {
                            self.emit(Event::Tuned(convert::service(&live.service)));
                        }
                    } else {
                        let media = MediaInfo {
                            source,
                            title: core.capture_meta().program,
                            duration_ms: core.playback().duration_ms().map(|d| d as f64),
                            program: convert::program(core),
                        };
                        self.inner.lock().unwrap().observed.media = Some(media.clone());
                        self.chapters(media);
                    }
                }
                CoreEvent::PlaybackStopped => self.emit(Event::Stopped),
                CoreEvent::RecordingStarted { path } => {
                    self.emit(Event::RecordingStarted(api::RecordingFile { path: path.display().to_string(), duration_ms: None }));
                }
                CoreEvent::RecordingFinished { path, duration_ms } => {
                    let path = path.display().to_string();
                    let duration = Some(*duration_ms as f64);
                    self.emit(Event::RecordingStopped(api::RecordingFile { path: path.clone(), duration_ms: duration }));
                    let (program, enrichment) = {
                        let inner = self.inner.lock().unwrap();
                        (inner.observed.program.clone(), inner.current_enrichment().cloned())
                    };
                    self.sink(SinkFile { kind: SinkKind::Recording, path, mime: "video/mp2t".into(), data: None, width: None, height: None, duration_ms: duration, program, enrichment });
                }
                _ => {}
            }
        }
    }

    /// Asks every running enricher about `program`, off the core thread, and keeps their merged
    /// answer while `program` plays. A work or episode no enricher names comes from the title
    /// normalizers, so the recording folder and captures match the library's grouping.
    fn enrich(&self, program: Option<Program>) {
        let running = self.running();
        let enrichers: Vec<_> = running.iter().filter(|p| p.provides().enricher).cloned().collect();
        let program = program.filter(|p| !p.name.is_empty() && (!enrichers.is_empty() || running.iter().any(|p| p.provides().titles)));
        let generation = {
            let mut inner = self.inner.lock().unwrap();
            inner.enrich_gen += 1;
            if program.is_none() {
                inner.enrichment = None;
            }
            inner.enrich_gen
        };
        self.publish();
        let Some(program) = program else { return };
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
            if (all.work.is_none() || all.episode.is_none())
                && let Some(parts) = host.read_titles(std::slice::from_ref(&program.name)).remove(&program.name)
            {
                all.work = all.work.or(parts.series);
                all.episode = all.episode.or(parts.episode);
            }
            println!("plugins: enrich {:?} work={:?} episode={:?} tags={:?}", program.name, all.work, all.episode, all.tags);
            {
                let mut inner = host.inner.lock().unwrap();
                if inner.enrich_gen != generation || inner.observed.program.as_ref() != Some(&program) {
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
        self.core.sampler().expire();
        let mut changed = false;
        let mut new_providers = (false, false);
        let mut notices = Vec::new();
        let mut runs = Vec::new();
        let mut settings = Vec::new();
        let mut pending_filters = Vec::new();
        let mode = {
            let mut inner = self.inner.lock().unwrap();
            for entry in &mut inner.entries {
                let Some(plugin) = entry.plugin.clone() else { continue };
                for out in plugin.take_outgoing() {
                    match out {
                        Outgoing::Notify { plugin, text, level } => notices.push((plugin, text, level)),
                        Outgoing::Commands { plugin } => {
                            let p = entry.plugin.as_ref();
                            let commands: Vec<String> = p.map(|p| p.commands()).unwrap_or_default().into_iter().map(|c| c.id).collect();
                            let buttons: Vec<String> = p.map(|p| p.buttons()).unwrap_or_default().into_iter().map(|a| a.id).collect();
                            println!("plugins: commands of {plugin}: {commands:?} buttons: {buttons:?}");
                            changed = true;
                        }
                        Outgoing::OpenWindow { plugin, id } => window::open(plugin, id),
                        Outgoing::SetWindowAlwaysOnTop { plugin, id, always_on_top } => window::set_always_on_top(&plugin, &id, always_on_top),
                        Outgoing::Run { plugin, action } => runs.push((plugin, action)),
                        Outgoing::OpenUrl { plugin, url } => {
                            println!("plugins: open url {plugin} {url}");
                            open_url(&url);
                        }
                        Outgoing::RevealPath { plugin, path } => {
                            println!("plugins: reveal {plugin} {}", path.display());
                            reveal_path(&path);
                        }
                        Outgoing::CloseWindow { plugin, id } => window::close(plugin, id),
                        Outgoing::OpenPanel { plugin, id } => drawer::request(&entry.manifest, plugin, id, true),
                        Outgoing::ClosePanel { plugin, id } => drawer::request(&entry.manifest, plugin, id, false),
                        Outgoing::Filters { plugin: id } => {
                            let filters = plugin.filters();
                            let plugin_settings = plugin.settings();
                            pending_filters.retain(|(p, _, _, _, _)| p != &id);
                            pending_filters.push((id, filters, entry.manifest.clone(), plugin_settings, plugin.clone()));
                        }
                        Outgoing::SetSettings { plugin, values } => settings.push((plugin, values)),
                    }
                }
                if entry.headless.is_some() {
                    let p = plugin.provides();
                    let now = (p.enricher || p.titles, p.chapters);
                    new_providers.0 |= now.0 && !entry.provided.0;
                    new_providers.1 |= now.1 && !entry.provided.1;
                    entry.provided = now;
                }
                let error = plugin.last_error();
                if error.is_some() && entry.runtime_error != error {
                    entry.runtime_error = error;
                    changed = true;
                }
            }
            self.active.store(any_enabled(&inner), Ordering::Relaxed);
            let regions: Vec<_> = inner.entries.iter().filter(|e| e.headless.is_some()).filter_map(|e| e.plugin.clone()).filter(|p| p.provides().region.is_some()).collect();
            self.has_regions.store(!regions.is_empty(), Ordering::Relaxed);
            *self.regions.lock().unwrap() = regions;
            inner.observed.state.mode
        };
        for (plugin, filters, manifest, plugin_settings, engine) in pending_filters {
            // Filters of an engine turned off or loaded again since they were taken are dropped.
            let current = {
                let inner = self.inner.lock().unwrap();
                inner.config.is_enabled(&plugin) && inner.entries.iter().any(|e| e.plugin.as_ref().is_some_and(|p| Arc::ptr_eq(p, &engine)))
            };
            if !current {
                continue;
            }
            println!("plugins: filters of {plugin}: {:?}", filters.iter().map(|f| f.name.as_str()).collect::<Vec<_>>());
            let (allowed, mut errors) = authorize_filters(&plugin, filters, &manifest, &plugin_settings, &self.layout.data(&plugin));
            if let Err(e) = self.core.set_filters(&plugin, allowed.clone()) {
                errors.extend(e);
            }
            let still_enabled = {
                let mut inner = self.inner.lock().unwrap();
                let enabled = inner.config.is_enabled(&plugin);
                if enabled && let Some(entry) = inner.entries.iter_mut().find(|e| e.plugin.as_ref().is_some_and(|p| Arc::ptr_eq(p, &engine))) {
                    entry.filters = allowed;
                    entry.filter_errors = errors;
                }
                enabled
            };
            if !still_enabled {
                let _ = self.core.set_filters(&plugin, Vec::new());
            }
            changed = true;
        }
        for (plugin, values) in settings {
            let fields = self.plugin(&plugin).map(|p| p.manifest.settings.clone()).unwrap_or_default();
            let result = marin_plugins::settings::from_plugin(&fields, &Map::new(), values)
                .map_err(|e| vec![e])
                .and_then(|values| self.merge_settings(&plugin, values));
            if let Err(e) = result {
                notices.push((plugin, e.join("; "), api::NotifyLevel::Error));
            }
        }
        for (plugin, action) in runs {
            let what = format!("{action:?}");
            let result = control::run(&self.core, &self.data, mode, &plugin, action);
            println!("plugins: run {plugin} {what} {result:?}");
            if let Err(e) = result {
                notices.push((plugin, e, api::NotifyLevel::Error));
            }
        }
        for (plugin, text, level) in notices {
            self.notice(&plugin, text, level);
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
            self.active.store(any_enabled(&inner), Ordering::Relaxed);
            inner.listing()
        };
        {
            let mut current = self.listing.lock().unwrap();
            if **current == listing {
                return;
            }
            *current = Arc::new(listing);
        }
        for (_, channel) in self.listeners.lock().unwrap().iter() {
            let _ = channel.send("plugins", JsonValue::Null);
        }
        crate::windows::on_main(|| {
            views::sync();
            window::sync();
        });
    }
}

/// Whether `a` and `b` are the same caption screen (or both none).
fn same(a: &Option<Arc<marin_media::Screen>>, b: &Option<Arc<marin_media::Screen>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// Whether version `latest` comes after `installed`.
fn newer(installed: &str, latest: &str) -> bool {
    match (semver::Version::parse(installed), semver::Version::parse(latest)) {
        (Ok(a), Ok(b)) => b > a,
        _ => false,
    }
}

/// Puts `entries` in `order`, with the plugins it leaves out after it by id.
fn sort_entries(entries: &mut [Entry], order: &[String]) {
    entries.sort_by(|a, b| crate::filters::rank(order, &a.manifest.id).cmp(&crate::filters::rank(order, &b.manifest.id)));
}

fn any_enabled(inner: &Inner) -> bool {
    inner.entries.iter().any(|e| e.plugin.is_some() && inner.config.is_enabled(&e.manifest.id))
}

fn item(e: &Entry, inner: &Inner) -> Item {
    let config = &inner.config;
    let m = &e.manifest;
    let views = |list: &[marin_plugins::manifest::ViewEntry]| list.iter().map(|v| (v.id.clone(), v.title.clone())).collect();
    Item {
        id: m.id.clone(),
        name: m.name.clone(),
        version: m.version.clone(),
        description: m.description.clone(),
        dev: e.dev,
        bundled: store::is_bundled(&m.id) && !e.dev,
        repo: e.source.as_ref().map(|s| s.repo.clone()),
        update: inner.updates.get(&m.id).map(|p| p.manifest.version.clone()),
        enabled: config.is_enabled(&m.id),
        running: e.headless.is_some(),
        error: e.error.clone().or_else(|| e.runtime_error.clone()),
        capabilities: store::capability_labels(&e.plugin.as_ref().map_or_else(
            || m.capabilities.clone(),
            |p| m.capabilities.with_folders(&marin_plugins::settings::folder_roots(&m.settings, &p.settings())),
        )),
        panels: if e.plugin.is_some() { m.panels.clone() } else { Vec::new() },
        overlays: if e.plugin.is_some() { views(&m.overlays) } else { Vec::new() },
        settings: m.settings.clone(),
        values: e.plugin.as_ref().map(|p| p.settings()).unwrap_or_default(),
        commands: e.plugin.as_ref().map(|p| p.commands()).unwrap_or_default(),
        buttons: e.plugin.as_ref().map(|p| p.buttons()).unwrap_or_default(),
        filters: e.filters.iter().map(|f| f.name.clone()).collect(),
        filter_errors: e.filter_errors.clone(),
    }
}

/// Drops any plugin-submitted `delogo` filter whose `lgd` path is outside what the plugin may read
/// (`Manifest::reaches`): a current `file` setting value, its data directory, under a current
/// `folder` setting value, or its declared `capabilities.files.read` roots.
fn authorize_filters(
    plugin: &str,
    specs: Vec<FilterSpec>,
    manifest: &marin_plugins::Manifest,
    settings: &Map<String, JsonValue>,
    data_dir: &Path,
) -> (Vec<FilterSpec>, Vec<String>) {
    let mut allowed = Vec::with_capacity(specs.len());
    let mut errors = Vec::new();
    for spec in specs {
        if spec.name == "delogo"
            && let Some(raw) = spec.params.get("lgd").and_then(JsonValue::as_str)
            && !manifest.reaches(settings, Some(data_dir), Path::new(raw), false)
        {
            errors.push(format!("{plugin}: delogo: path `{raw}` is not authorized"));
            continue;
        }
        allowed.push(spec);
    }
    (allowed, errors)
}

/// A plugin that did not load, kept in the list under its id so it can be removed.
fn placeholder(id: &str) -> marin_plugins::Manifest {
    marin_plugins::Manifest {
        id: id.to_owned(),
        name: id.to_owned(),
        version: "0.0.0".into(),
        api: marin_plugins::API_VERSION,
        min_marin_version: None,
        description: None,
        main: None,
        panels: Vec::new(),
        overlays: Vec::new(),
        windows: Vec::new(),
        capabilities: Default::default(),
        settings: Vec::new(),
    }
}

fn valid_external_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"')
}

/// Opens an `http(s)` URL (checked by `Marin.openUrl`) in the default browser.
pub fn open_url(url: &str) {
    if !valid_external_url(url) {
        println!("plugins: refused url {url:?}");
        return;
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::Stdio;
        let result = std::process::Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Err(e) = result {
            println!("plugins: open {url}: {e}");
        }
    }
    #[cfg(windows)]
    {
        use nsh_platform_windows::windows::Win32::UI::Shell::ShellExecuteW;
        use nsh_platform_windows::windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use nsh_platform_windows::windows::core::{HSTRING, PCWSTR, w};
        let target = HSTRING::from(url);
        let res = unsafe {
            ShellExecuteW(None, w!("open"), &target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL)
        };
        if (res.0 as usize) <= 32 {
            println!("plugins: open {url}: ShellExecuteW returned {}", res.0 as usize);
        }
    }
}

/// Shows `path` (checked by `Marin.revealPath`) in the file manager, never opening it in another
/// app: a folder (an app bundle included) browsed, a file selected in its folder.
pub fn reveal_path(path: &Path) {
    let folder = path.is_dir();
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::NSString;
        let text = NSString::from_str(&path.to_string_lossy());
        let workspace = NSWorkspace::sharedWorkspace();
        let shown = if folder {
            workspace.selectFile_inFileViewerRootedAtPath(None, &text)
        } else {
            workspace.selectFile_inFileViewerRootedAtPath(Some(&text), &NSString::from_str(""))
        };
        if !shown {
            println!("plugins: reveal {}: Finder refused", path.display());
        }
    }
    #[cfg(windows)]
    {
        use nsh_platform_windows::windows::Win32::UI::Shell::ShellExecuteW;
        use nsh_platform_windows::windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use nsh_platform_windows::windows::core::{HSTRING, PCWSTR, w};
        let text = path.to_string_lossy();
        let plain = match text.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned(),
        };
        let params = HSTRING::from(if folder { format!("\"{plain}\"") } else { format!("/select,\"{plain}\"") });
        let res = unsafe { ShellExecuteW(None, w!("open"), w!("explorer.exe"), &params, PCWSTR::null(), SW_SHOWNORMAL) };
        if (res.0 as usize) <= 32 {
            println!("plugins: reveal {plain}: ShellExecuteW returned {}", res.0 as usize);
        }
    }
}

fn pump(host: &Host) {
    let mut dev_checked = Instant::now();
    loop {
        std::thread::sleep(PUMP_EVERY);
        host.drain();
        if dev_checked.elapsed() >= DEV_EVERY {
            dev_checked = Instant::now();
            host.reload_changed_dev();
        }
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

#[cfg(test)]
mod tests {
    use super::{Entry, Inner, authorize_filters, newer, placeholder, valid_external_url};
    use crate::plugins::store::Config;
    use marin_plugins::api::{Enrichment, FilterSpec, Program};
    use marin_plugins::manifest::Files;
    use marin_plugins::settings::{SettingField, SettingType};
    use serde_json::{Map, json};

    fn entry(id: &str) -> Entry {
        Entry {
            manifest: placeholder(id),
            plugin: None,
            dev: false,
            stamp: None,
            source: None,
            headless: None,
            error: None,
            runtime_error: None,
            provided: (false, false),
            filters: Vec::new(),
            filter_errors: Vec::new(),
        }
    }

    fn host_state(ids: &[&str]) -> Inner {
        let mut inner = Inner::new(Config { enabled: ids.iter().map(|id| (*id).to_owned()).collect(), dev_mode: false });
        inner.entries = ids.iter().map(|id| entry(id)).collect();
        inner
    }

    fn order(inner: &Inner) -> Vec<&str> {
        inner.entries.iter().map(|e| e.manifest.id.as_str()).collect()
    }

    fn program(name: &str) -> Program {
        Program { name: name.into(), ..Default::default() }
    }

    #[test]
    fn a_new_programme_drops_the_enrichment_of_the_last_one() {
        let mut inner = host_state(&["a"]);
        assert!(inner.set_program(Some(program("ニュース"))));
        inner.enrichment = Some((program("ニュース"), Enrichment { work: Some("ニュース".into()), ..Default::default() }));
        assert_eq!(inner.listing().enrichment.and_then(|e| e.work).as_deref(), Some("ニュース"));
        assert!(!inner.set_program(Some(program("ニュース"))), "the same programme keeps it");
        assert!(inner.current_enrichment().is_some());

        assert!(inner.set_program(Some(program("天気予報"))));
        assert!(inner.current_enrichment().is_none());
        assert_eq!(inner.listing().enrichment, None);

        inner.enrichment = Some((program("ニュース"), Enrichment::default()));
        assert!(inner.current_enrichment().is_none(), "an answer about another programme is not shown");
    }

    #[test]
    fn turning_a_plugin_off_forgets_what_it_provided_and_its_error() {
        let mut inner = host_state(&["a", "b"]);
        inner.entries[0].provided = (true, true);
        inner.entries[0].runtime_error = Some("boom".into());
        let (stopped, enricher) = inner.set_enabled("a", false);
        assert!(stopped.is_none());
        assert!(enricher, "the caller enriches again without it");
        let a = inner.entries.iter().find(|e| e.manifest.id == "a").unwrap();
        assert_eq!(a.provided, (false, false));
        assert_eq!(a.runtime_error, None);
        assert_eq!(inner.listing().plugins.iter().find(|p| p.id == "a").unwrap().error, None);
    }

    #[test]
    fn turning_plugins_on_and_reordering_them_reorders_what_runs() {
        let mut inner = host_state(&["a", "b", "c"]);
        inner.set_enabled("a", false);
        assert_eq!(order(&inner), ["b", "c", "a"]);
        inner.set_enabled("a", true);
        assert_eq!(inner.config.enabled, ["b", "c", "a"]);
        assert_eq!(order(&inner), ["b", "c", "a"]);

        assert!(inner.set_plugin_order(vec!["a".into()]));
        assert_eq!(inner.config.enabled, ["a", "b", "c"]);
        assert_eq!(order(&inner), ["a", "b", "c"]);
        assert!(!inner.set_plugin_order(vec!["a".into(), "b".into()]), "the same order changes nothing");
    }

    #[test]
    fn a_reloaded_plugin_replaces_its_entry_in_its_place() {
        let mut inner = host_state(&["a", "b"]);
        let old = inner.swap_in(entry("a"));
        assert_eq!(old.len(), 1);
        assert_eq!(order(&inner), ["a", "b"]);
    }

    #[test]
    fn the_host_is_busy_until_every_background_action_ends() {
        let mut inner = host_state(&[]);
        assert!(!inner.listing().busy);
        inner.busy += 2;
        inner.finish_background(Ok(Some("a をインストールしました".into())));
        assert!(inner.listing().busy, "one action still runs");
        assert_eq!(inner.listing().notice, Some((0, Ok("a をインストールしました".into()))));
        inner.finish_background(Err("b: not found".into()));
        let listing = inner.listing();
        assert!(!listing.busy);
        assert_eq!(listing.notice, Some((1, Err("b: not found".into()))));
    }

    #[test]
    fn only_a_higher_version_is_an_update() {
        assert!(newer("1.0.0", "1.0.1"));
        assert!(newer("1.0.0-beta.1", "1.0.0"));
        assert!(!newer("1.0.0", "1.0.0"));
        assert!(!newer("1.2.0", "1.1.9"));
        assert!(!newer("1.0.0", "not a version"));
    }

    #[test]
    fn delogo_path_requires_file_or_folder_setting_data_dir_or_read_capability() {
        let base = std::env::temp_dir().join(format!("marin-delogo-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let logos_dir = base.join("logos");
        let outside_dir = base.join("outside");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&logos_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let in_data = data_dir.join("own.lgd");
        let in_logos = logos_dir.join("ch.lgd");
        let secret = outside_dir.join("secret.lgd");
        for f in [&in_data, &in_logos, &secret] {
            std::fs::write(f, b"stub").unwrap();
        }

        let spec = |path: &std::path::Path| FilterSpec {
            name: "delogo".into(),
            params: json!({ "lgd": path }),
            ..Default::default()
        };
        let color = FilterSpec { name: "color".into(), params: json!({ "brightness": 5 }), ..Default::default() };

        let mut manifest = placeholder("dev.example.delogo");
        manifest.settings.push(SettingField {
            key: "lgd".into(),
            kind: SettingType::File,
            label: "Logo".into(),
            description: None,
            default: None,
            min: None,
            max: None,
            multiline: false,
            options: Vec::new(),
            extensions: vec!["lgd".into()],
        });

        // Unauthorized outside path is rejected while unrelated filters pass through.
        let (allowed, errors) = authorize_filters("dev.example.delogo", vec![spec(&secret), color.clone()], &manifest, &Map::new(), &data_dir);
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].name, "color");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("not authorized"), "{errors:?}");

        // Matching a declared `file` setting is allowed.
        let mut settings = Map::new();
        settings.insert("lgd".into(), json!(secret.to_string_lossy()));
        let (allowed, errors) = authorize_filters("dev.example.delogo", vec![spec(&secret)], &manifest, &settings, &data_dir);
        assert_eq!(allowed.len(), 1);
        assert!(errors.is_empty(), "{errors:?}");

        // A file inside the plugin's own data_dir is allowed without any `files` capability.
        let (allowed, errors) = authorize_filters("dev.example.delogo", vec![spec(&in_data)], &manifest, &Map::new(), &data_dir);
        assert_eq!(allowed.len(), 1);
        assert!(errors.is_empty(), "{errors:?}");

        // A symlink inside data_dir escaping to an outside file is refused.
        #[cfg(unix)]
        {
            let escape = data_dir.join("escape.lgd");
            std::os::unix::fs::symlink(&secret, &escape).unwrap();
            let (allowed, errors) = authorize_filters("dev.example.delogo", vec![spec(&escape)], &manifest, &Map::new(), &data_dir);
            assert!(allowed.is_empty());
            assert_eq!(errors.len(), 1);
        }

        // A file under the folder a `folder` setting names is allowed; outside still refused.
        let mut folder_manifest = placeholder("dev.example.delogo");
        folder_manifest.settings.push(SettingField { key: "logos".into(), kind: SettingType::Folder, extensions: Vec::new(), ..manifest.settings[0].clone() });
        let mut settings = Map::new();
        settings.insert("logos".into(), json!(logos_dir.to_string_lossy()));
        let (allowed, errors) =
            authorize_filters("dev.example.delogo", vec![spec(&in_logos), spec(&secret)], &folder_manifest, &settings, &data_dir);
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].params["lgd"], json!(in_logos));
        assert_eq!(errors.len(), 1);

        // A path covered by `capabilities.files.read` is allowed; outside still refused.
        manifest.capabilities.files = Some(Files { read: vec![logos_dir.to_string_lossy().into_owned()], write: Vec::new() });
        let (allowed, errors) = authorize_filters("dev.example.delogo", vec![spec(&in_logos), spec(&secret)], &manifest, &Map::new(), &data_dir);
        assert_eq!(allowed.len(), 1);
        assert_eq!(errors.len(), 1);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn external_url_validation_rejects_unsafe_inputs() {
        assert!(valid_external_url("https://example.com/path?a=1&b=2"));
        assert!(valid_external_url("http://localhost:8080/"));
        for bad in [
            "file:///etc/passwd",
            "https://example.com/a b",
            "https://example.com/a\"b",
            "https://example.com/a\nb",
            "javascript:alert(1)",
        ] {
            assert!(!valid_external_url(bad), "{bad:?}");
        }
    }

    #[test]
    fn runtime_exposes_crypto_zlib_and_websocket() {
        let dir = std::env::temp_dir().join(format!("marin-shell-runtime-features-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            r#"{"id":"dev.example.runtime-features","name":"RuntimeFeatures","version":"0.1.0","api":2,"main":"main.ts","capabilities":{}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.js"),
            r#"import { Marin } from "@marin/host";
import { randomUUID } from "crypto";
import { gzipSync, gunzipSync } from "zlib";

const uuid = randomUUID();
const roundtrip = gunzipSync(gzipSync(Buffer.from("marin"))).toString("utf8");
const ws = new WebSocket("ws://127.0.0.1:9/");
ws.onerror = (e) => {
  Marin.notify(JSON.stringify({ uuidLen: uuid.length, globalUuidLen: crypto.randomUUID().length, roundtrip, wsErr: String(e.message ?? "") }));
};
"#,
        )
        .unwrap();

        let plugin = marin_plugins::Plugin::open(&dir).unwrap();
        let _engine = plugin.start_headless().unwrap();
        let notice = (0..300)
            .find_map(|_| {
                let found = plugin.take_outgoing().into_iter().find_map(|o| match o {
                    marin_plugins::Outgoing::Notify { text, .. } => Some(text),
                    _ => None,
                });
                if found.is_none() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                found
            })
            .unwrap_or_else(|| panic!("no notice; errors: {:?}", plugin.errors()));
        let report: serde_json::Value = serde_json::from_str(&notice).unwrap();
        assert_eq!(report["uuidLen"], 36);
        assert_eq!(report["globalUuidLen"], 36);
        assert_eq!(report["roundtrip"], "marin");
        assert!(report["wsErr"].as_str().unwrap_or_default().contains("capabilities.network"), "{report}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
