//! The installed plugins. The host loads on a background thread at start (reading manifests),
//! then starts the plugins the user enabled; each registers its commands, panels, processors
//! and so on from its `onload()`. The UI lists what running plugins registered.

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime};

use gpui::{App, Global};
use marin_plugin_host::install::Installer;
use marin_plugin_host::{Extension, ExtensionId, Host, HostConfig, Manifest, Permissions, PipelineConfig, PluginId, StepRef, World};

use crate::icons::Icon;

static SETTINGS_GEN: AtomicU64 = AtomicU64::new(0);

/// Monotonic generation bumped whenever any plugin's settings change, so UI pollers and
/// enricher caches re-run immediately.
pub fn settings_generation() -> u64 {
    SETTINGS_GEN.load(Ordering::Relaxed)
}

pub fn bump_settings_generation() {
    SETTINGS_GEN.fetch_add(1, Ordering::Relaxed);
}

/// An app global, shared by the player and the settings window. `generation` follows
/// [`Host::generation`], so observers of this global hear about every registration change.
pub struct LoadedHost {
    host: Host,
    errors: Vec<String>,
    snapshot: Vec<DirEntry>,
}

pub enum Plugins {
    Loading { dir: PathBuf, rx: mpsc::Receiver<Result<LoadedHost, String>> },
    Ready { dir: PathBuf, host: Arc<Host>, errors: Vec<String>, generation: u64, watch: Mutex<DevWatch> },
    Failed { dir: PathBuf, error: String },
}

/// A loaded plugin as the UI shows it: its manifest plus what its running instance registered.
/// Derefs to the manifest.
#[derive(Clone, Debug)]
pub struct PluginView {
    pub manifest: Manifest,
    pub extensions: Vec<Extension>,
    /// The user turned it on.
    pub enabled: bool,
    /// An instance is running (false while starting, after a failed start, or stopped after
    /// crashes).
    pub running: bool,
}

impl Deref for PluginView {
    type Target = Manifest;
    fn deref(&self) -> &Manifest {
        &self.manifest
    }
}

impl PluginView {
    pub fn of(host: &Host, manifest: &Manifest) -> Self {
        PluginView {
            manifest: manifest.clone(),
            extensions: host.extensions(&manifest.id),
            enabled: host.is_enabled(&manifest.id),
            running: host.is_running(&manifest.id),
        }
    }

    pub fn extension(&self, id: &ExtensionId) -> Option<&Extension> {
        self.extensions.iter().find(|e| &e.id == id)
    }

    /// The worlds its extensions cover, each once, in [`World::ALL`] order.
    pub fn worlds(&self) -> Vec<World> {
        World::ALL.into_iter().filter(|w| self.has_world(*w)).collect()
    }

    pub fn has_world(&self, world: World) -> bool {
        self.extensions.iter().any(|e| e.world == world)
    }

    pub fn extensions_for(&self, world: World) -> impl Iterator<Item = &Extension> {
        self.extensions.iter().filter(move |e| e.world == world)
    }
}

/// Every loaded plugin, in id order.
pub fn views(host: &Host) -> Vec<PluginView> {
    host.manifests().map(|m| PluginView::of(host, m)).collect()
}

pub fn view(host: &Host, id: &PluginId) -> Option<PluginView> {
    host.manifest(id).map(|m| PluginView::of(host, m))
}

impl Global for Plugins {}

/// `$MARIN_STATE_DIR/plugins` when the state folder is overridden, else the platform's
/// application-support folder (`HostConfig::platform_default`).
fn config() -> Option<HostConfig> {
    match std::env::var_os("MARIN_STATE_DIR") {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            Some(HostConfig::new(dir.join("plugins"), dir.join("plugin-data")))
        }
        None => HostConfig::platform_default(),
    }
}

/// Installs into the same plugins folder the host loads from.
pub fn installer() -> Option<Installer> {
    config().map(|c| Installer::new(&c))
}

impl Plugins {
    /// Loads the plugins folder and starts the plugins in `enabled`, on a background thread.
    pub fn load(enabled: BTreeSet<PluginId>) -> Self {
        let Some(config) = config() else {
            return Plugins::Failed { dir: PathBuf::new(), error: "no application-support folder".into() };
        };
        let dir = config.plugins_dir.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let snapshot = snapshot_plugins_dir(&config.plugins_dir);
            let loaded = Host::load(config)
                .map(|(host, errors)| {
                    let mut errors: Vec<String> = errors.iter().map(|e| e.to_string()).collect();
                    for id in enabled.iter().filter(|id| host.manifest(id).is_some()) {
                        if let Err(e) = host.enable(id) {
                            errors.push(format!("{id}: {e}"));
                        }
                    }
                    LoadedHost { host, errors, snapshot }
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(loaded);
        });
        Plugins::Loading { dir, rx }
    }

    pub fn host(&self) -> Option<Arc<Host>> {
        match self {
            Plugins::Ready { host, .. } => Some(host.clone()),
            _ => None,
        }
    }

    pub fn dir(&self) -> &PathBuf {
        match self {
            Plugins::Loading { dir, .. } | Plugins::Ready { dir, .. } | Plugins::Failed { dir, .. } => dir,
        }
    }
}

/// Takes in a finished load, and notices registration changes. Runs every frame, so it borrows
/// the global mutably, which notifies its observers, only on a frame where something changed.
pub fn poll(cx: &mut App) {
    if let Plugins::Ready { dir, host, generation, watch, .. } = cx.global::<Plugins>() {
        let host = host.clone();
        let now = host.generation();
        let should_reload = dev_watch(dir, &host, watch);
        if now != *generation {
            if let Plugins::Ready { generation, .. } = cx.global_mut::<Plugins>() {
                *generation = now;
            }
            cx.refresh_windows();
        }
        if should_reload {
            reload(cx);
        }
        return;
    }
    let Plugins::Loading { dir, rx } = cx.global::<Plugins>() else { return };
    let Ok(loaded) = rx.try_recv() else { return };
    let dir = dir.clone();
    let ready = match loaded {
        Ok(LoadedHost { host, errors, snapshot }) => {
            println!("plugins: loaded {} from {} ({} failed)", host.manifests().count(), dir.display(), errors.len());
            for e in &errors {
                eprintln!("marin: plugin: {e}");
            }
            let generation = host.generation();
            Plugins::Ready {
                dir,
                host: Arc::new(host),
                errors,
                generation,
                watch: Mutex::new(DevWatch::with_entries(snapshot)),
            }
        }
        Err(error) => Plugins::Failed { dir, error },
    };
    *cx.global_mut::<Plugins>() = ready;
}

/// How often the plugins folder and linked (`marin-plugin install-dev --link`) plugins are checked.
const DEV_WATCH_EVERY: Duration = Duration::from_secs(1);

static INSTALL_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

pub struct InstallGuard;

impl Drop for InstallGuard {
    fn drop(&mut self) {
        INSTALL_IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Pauses [`dev_watch`] while an in-app install or uninstall mutates the plugins folder.
pub fn install_guard() -> InstallGuard {
    INSTALL_IN_FLIGHT.fetch_add(1, Ordering::AcqRel);
    InstallGuard
}

fn install_in_flight() -> bool {
    INSTALL_IN_FLIGHT.load(Ordering::Acquire) > 0
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DirEntry {
    name: OsString,
    link_target: Option<PathBuf>,
    manifest_modified: Option<SystemTime>,
    /// Recorded only for copied folders; linked folders keep `None` so rebuilding `main.js` inside
    /// a linked folder triggers a single-plugin reload instead of reloading the whole host.
    dir_modified: Option<SystemTime>,
}

fn snapshot_plugins_dir(dir: &Path) -> Vec<DirEntry> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for entry in rd.filter_map(Result::ok) {
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let sym_meta = path.symlink_metadata().ok();
        let is_link = sym_meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
        let link_target = is_link.then(|| std::fs::read_link(&path).ok()).flatten();
        let dir_modified = if is_link {
            None
        } else {
            sym_meta.and_then(|m| m.modified().ok())
        };
        let manifest_modified = path
            .join(marin_plugin_host::MANIFEST_FILE)
            .metadata()
            .and_then(|m| m.modified())
            .ok();
        entries.push(DirEntry { name, link_target, manifest_modified, dir_modified });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

#[derive(Default)]
pub struct DevWatch {
    last_check: Option<Instant>,
    entries: Option<Vec<DirEntry>>,
    reloading: Arc<Mutex<HashSet<PluginId>>>,
}

struct ReloadGuard {
    reloading: Arc<Mutex<HashSet<PluginId>>>,
    id: PluginId,
}

impl Drop for ReloadGuard {
    fn drop(&mut self) {
        self.reloading.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.id);
    }
}

enum DevWatchAction {
    None,
    ReloadHost,
    ReloadPlugins(Vec<(PluginId, ReloadGuard)>),
}

impl DevWatch {
    fn with_entries(entries: Vec<DirEntry>) -> Self {
        Self { last_check: None, entries: Some(entries), reloading: Default::default() }
    }

    fn is_due(&self, now: Instant) -> bool {
        self.last_check.is_none_or(|at| now.duration_since(at) >= DEV_WATCH_EVERY)
    }

    fn poll_at<I>(&mut self, now: Instant, entries: Vec<DirEntry>, linked: I) -> DevWatchAction
    where
        I: IntoIterator<Item = (PluginId, bool)>,
    {
        if !self.is_due(now) {
            return DevWatchAction::None;
        }
        self.last_check = Some(now);

        let entries_changed = match &self.entries {
            Some(before) => before != &entries,
            None => false,
        };
        if entries_changed {
            self.entries = None;
            return DevWatchAction::ReloadHost;
        }
        self.entries = Some(entries);

        let changed_sources: Vec<PluginId> = linked
            .into_iter()
            .filter_map(|(id, changed)| changed.then_some(id))
            .collect();
        if changed_sources.is_empty() {
            return DevWatchAction::None;
        }

        let mut reloading = self.reloading.lock().unwrap_or_else(PoisonError::into_inner);
        let mut to_reload = Vec::new();
        for id in changed_sources {
            if reloading.insert(id.clone()) {
                to_reload.push((id.clone(), ReloadGuard { reloading: self.reloading.clone(), id }));
            }
        }

        if to_reload.is_empty() { DevWatchAction::None } else { DevWatchAction::ReloadPlugins(to_reload) }
    }
}

/// Reloads a linked plugin on a background thread when one of its loaded modules changes, and
/// returns true when plugins were added, removed, replaced or had their manifest edited.
fn dev_watch(dir: &Path, host: &Arc<Host>, watch: &Mutex<DevWatch>) -> bool {
    if install_in_flight() {
        return false;
    }
    let now = Instant::now();
    let action = {
        let mut state = watch.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.is_due(now) {
            return false;
        }
        let entries = snapshot_plugins_dir(dir);
        let linked = host.manifests().filter_map(|m| {
            let linked = m.dir.symlink_metadata().is_ok_and(|meta| meta.file_type().is_symlink());
            linked.then(|| (m.id.clone(), host.sources_changed(&m.id)))
        });
        state.poll_at(now, entries, linked)
    };
    match action {
        DevWatchAction::None => false,
        DevWatchAction::ReloadHost => {
            println!("plugins: plugins folder changed on disk, reloading host");
            true
        }
        DevWatchAction::ReloadPlugins(plugins) => {
            for (id, guard) in plugins {
                let host = host.clone();
                println!("plugins: {id} changed on disk, reloading");
                let _ = std::thread::Builder::new().name("marin-plugin-reload".into()).spawn(move || {
                    let _guard = guard;
                    if let Err(e) = host.reload_plugin(&id) {
                        eprintln!("marin: plugin {id}: {e}");
                    }
                });
            }
            false
        }
    }
}

/// Loads the plugins folder again, after an install or from the reload button. The old host's
/// live instances are disposed first, so a reinstalled plugin never runs beside its old self.
pub fn reload(cx: &mut App) {
    if let Some(host) = host(cx) {
        host.dispose_all();
    }
    let enabled = crate::prefs::get(cx).enabled_plugins.clone();
    cx.set_global(Plugins::load(enabled));
}

fn spawn_toggle_worker<T: Send + 'static>(mut handler: impl FnMut(T) + Send + 'static) -> mpsc::Sender<T> {
    let (tx, rx) = mpsc::channel::<T>();
    let _ = std::thread::Builder::new().name("marin-plugin-toggle".into()).spawn(move || {
        while let Ok(op) = rx.recv() {
            handler(op);
        }
    });
    tx
}

fn plugin_toggle_tx() -> &'static mpsc::Sender<(Arc<Host>, PluginId, bool)> {
    static TX: OnceLock<mpsc::Sender<(Arc<Host>, PluginId, bool)>> = OnceLock::new();
    TX.get_or_init(|| {
        spawn_toggle_worker(|(host, id, on): (Arc<Host>, PluginId, bool)| {
            if on {
                if let Err(e) = host.enable(&id) {
                    eprintln!("marin: plugin {id}: {e}");
                }
            } else {
                host.disable(&id);
            }
        })
    })
}

/// Turns a whole plugin on or off on a serialized background worker (so `onload()` and
/// `onunload()` never block the UI thread or race against each other), and remembers the choice.
pub fn set_plugin_enabled(cx: &mut App, id: &PluginId, on: bool) {
    crate::prefs::edit(cx, |s| {
        if on {
            s.enabled_plugins.insert(id.clone());
        } else {
            s.enabled_plugins.remove(id);
        }
    });
    let Some(host) = host(cx) else { return };
    let _ = plugin_toggle_tx().send((host, id.clone(), on));
}

/// Disposes every live plugin instance; called when the app quits.
pub fn dispose_all(cx: &App) {
    if let Some(host) = cx.try_global::<Plugins>().and_then(Plugins::host) {
        host.dispose_all();
    }
}

pub fn host(cx: &App) -> Option<Arc<Host>> {
    cx.global::<Plugins>().host()
}

/// The config's list for a world. Commands have none: they are always available while their
/// plugin runs.
pub fn steps_mut(config: &mut PipelineConfig, world: World) -> Option<&mut Vec<StepRef>> {
    match world {
        World::Processor => Some(&mut config.processors),
        World::Enricher => Some(&mut config.enrichers),
        World::Sink => Some(&mut config.sinks),
        World::Overlay => Some(&mut config.overlays),
        World::Panel => Some(&mut config.panels),
        World::Chapter => Some(&mut config.chapters),
        World::Command => None,
    }
}

pub fn steps(config: &PipelineConfig, world: World) -> &[StepRef] {
    match world {
        World::Processor => &config.processors,
        World::Enricher => &config.enrichers,
        World::Sink => &config.sinks,
        World::Overlay => &config.overlays,
        World::Panel => &config.panels,
        World::Chapter => &config.chapters,
        World::Command => &[],
    }
}

/// Turns one extension on (appended, so it runs last in its stage) or off, in the list of the
/// extension's own world. Returns whether it is on afterwards; an extension the plugin did not
/// register, or a command, is left alone.
pub fn toggle(config: &mut PipelineConfig, plugin: &PluginView, step: StepRef) -> bool {
    let Some(ext) = plugin.extension(&step.extension) else { return false };
    let Some(list) = steps_mut(config, ext.world) else { return false };
    match list.iter().position(|s| *s == step) {
        Some(i) => {
            list.remove(i);
            false
        }
        None => {
            list.push(step);
            true
        }
    }
}

/// Toggles `step` in the saved pipeline. Returns whether it is on now.
pub fn toggle_saved(cx: &mut App, plugin: &PluginView, step: &StepRef) -> bool {
    let mut on = false;
    crate::prefs::edit(cx, |s| on = toggle(&mut s.pipeline, plugin, step.clone()));
    on
}

/// Forgets every step and the enabled flag of `id` (used on uninstall).
pub fn forget_plugin(settings: &mut crate::state::Settings, id: &PluginId) {
    for world in World::ALL {
        if let Some(list) = steps_mut(&mut settings.pipeline, world) {
            list.retain(|s| s.plugin != *id);
        }
    }
    settings.enabled_plugins.remove(id);
    settings.plugin_keys.retain(|step, _| step.plugin != *id);
}

/// Moves a step one place earlier (`-1`) or later (`1`) in its stage.
pub fn shift(list: &mut [StepRef], step: &StepRef, by: isize) {
    let Some(i) = list.iter().position(|s| s == step) else { return };
    let j = i.saturating_add_signed(by).min(list.len() - 1);
    list.swap(i, j);
}

pub fn world_label(world: World) -> &'static str {
    match world {
        World::Processor => "画像処理",
        World::Enricher => "番組情報",
        World::Sink => "送信",
        World::Overlay => "オーバーレイ",
        World::Panel => "パネル",
        World::Command => "コマンド",
        World::Chapter => "チャプター",
    }
}

pub fn world_icon(world: World) -> Icon {
    match world {
        World::Processor => Icon::Processor,
        World::Enricher => Icon::Enricher,
        World::Sink => Icon::Sink,
        World::Command => Icon::Play,
        World::Chapter => Icon::Guide,
        World::Overlay | World::Panel => Icon::Plugin,
    }
}

/// Every permission a manifest asks for, as an icon and a short label, hosts and IPC targets
/// spelled out. Shown before install and on the plugin's settings page.
pub fn permission_labels(p: &Permissions) -> Vec<(Icon, String)> {
    let mut out = Vec::new();
    if !p.hosts.is_empty() {
        let hosts: Vec<String> = p.hosts.iter().map(|h| h.to_string()).collect();
        out.push((Icon::Network, format!("通信: {}", hosts.join(", "))));
    }
    if !p.ipc.is_empty() {
        let targets: Vec<String> = p.ipc.iter().map(|t| t.to_string()).collect();
        out.push((Icon::Plugin, format!("IPC: {}", targets.join(", "))));
    }
    let flags = [
        (p.storage, Icon::Storage, "ストレージ"),
        (p.capture, Icon::Image, "キャプチャ画像"),
        (p.program, Icon::Info, "番組情報"),
        (p.clipboard, Icon::Copy, "クリップボード"),
        (p.notify, Icon::Alert, "通知"),
        (p.export, Icon::Save, "ファイル書き出し"),
        (p.control, Icon::Play, "プレイヤー操作"),
    ];
    out.extend(flags.into_iter().filter(|(on, ..)| *on).map(|(_, icon, label)| (icon, label.to_owned())));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(s: &str) -> StepRef {
        s.parse().unwrap()
    }

    fn plugin() -> PluginView {
        let ext = |id: &str, world| Extension { id: id.to_string().try_into().unwrap(), world, label: id.into(), description: None, format: None, hotkeys: Vec::new() };
        let manifest = marin_plugin_host::parse_manifest(
            r#"{"id": "multi", "name": "Multi", "version": "1.0.0", "minAppVersion": "0.1.0"}"#,
            &PathBuf::from("/p"),
            &"0.1.0".parse().unwrap(),
        )
        .unwrap();
        PluginView { manifest, extensions: vec![ext("panel", World::Panel), ext("run", World::Command), ext("chap", World::Chapter)], enabled: true, running: true }
    }

    #[test]
    fn toggling_uses_each_extensions_own_world() {
        let p = plugin();
        let mut config = PipelineConfig::default();
        assert!(toggle(&mut config, &p, step("multi/panel")));
        assert!(!toggle(&mut config, &p, step("multi/run")), "commands have no list");
        assert!(toggle(&mut config, &p, step("multi/chap")));
        assert_eq!(config.panels, [step("multi/panel")]);
        assert_eq!(config.chapters, [step("multi/chap")]);
        assert!(!toggle(&mut config, &p, step("multi/missing")));
        assert!(!toggle(&mut config, &p, step("multi/panel")));
        assert!(config.panels.is_empty());
        let mut settings = crate::state::Settings { pipeline: config, enabled_plugins: [p.id.clone()].into(), ..Default::default() };
        forget_plugin(&mut settings, &p.id);
        assert!(settings.pipeline.chapters.is_empty());
        assert!(settings.enabled_plugins.is_empty());
    }

    #[test]
    fn permission_labels_name_every_granted_permission() {
        assert!(permission_labels(&Permissions::default()).is_empty());
        let p = Permissions {
            hosts: vec![marin_plugin_host::HostPattern::parse("api.example.com").unwrap()],
            ipc: vec![marin_plugin_host::IpcPattern::parse("discord-ipc-*").unwrap()],
            storage: true,
            capture: true,
            program: true,
            clipboard: true,
            notify: true,
            export: true,
            control: true,
        };
        let labels: Vec<String> = permission_labels(&p).into_iter().map(|(_, l)| l).collect();
        assert_eq!(labels, ["通信: api.example.com", "IPC: discord-ipc-*", "ストレージ", "キャプチャ画像", "番組情報", "クリップボード", "通知", "ファイル書き出し", "プレイヤー操作"]);
    }

    #[test]
    fn every_world_has_a_label_and_every_world_but_commands_a_list() {
        let mut config = PipelineConfig::default();
        for world in World::ALL {
            assert!(!world_label(world).is_empty());
            match steps_mut(&mut config, world) {
                Some(list) => {
                    list.push(step("a/x"));
                    assert_eq!(steps(&config, world), [step("a/x")]);
                }
                None => assert_eq!(world, World::Command),
            }
        }
    }

    #[test]
    fn shifting_moves_one_place_and_stops_at_the_ends() {
        let mut list = vec![step("a/x"), step("b/y"), step("c/z")];
        shift(&mut list, &step("c/z"), -1);
        assert_eq!(list, [step("a/x"), step("c/z"), step("b/y")]);
        shift(&mut list, &step("a/x"), -1);
        assert_eq!(list[0], step("a/x"));
        shift(&mut list, &step("b/y"), 1);
        assert_eq!(list[2], step("b/y"));
    }

    fn plugin_id(s: &str) -> PluginId {
        s.to_string().try_into().unwrap()
    }

    fn dir_entry(
        name: &str,
        linked: bool,
        manifest_modified: Option<SystemTime>,
        dir_modified: Option<SystemTime>,
    ) -> DirEntry {
        DirEntry {
            name: OsString::from(name),
            link_target: linked.then(|| PathBuf::from(format!("/dev/{name}"))),
            manifest_modified,
            dir_modified,
        }
    }

    #[test]
    fn dev_watch_throttles_within_interval() {
        let mut watch = DevWatch::default();
        let t0 = Instant::now();
        let m0 = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(10));
        let id = plugin_id("alpha");
        let entries = vec![dir_entry("alpha", true, m0, None)];

        assert!(matches!(
            watch.poll_at(t0, entries.clone(), [(id.clone(), false)]),
            DevWatchAction::None
        ));
        // Within DEV_WATCH_EVERY, even a source change is not polled yet.
        assert!(matches!(
            watch.poll_at(t0 + Duration::from_millis(500), entries.clone(), [(id.clone(), true)]),
            DevWatchAction::None
        ));
        // Once DEV_WATCH_EVERY has elapsed, the source change is picked up.
        assert!(matches!(
            watch.poll_at(t0 + DEV_WATCH_EVERY, entries, [(id, true)]),
            DevWatchAction::ReloadPlugins(_)
        ));
    }

    #[test]
    fn dev_watch_manifest_change_skips_individual_reloads() {
        let mut watch = DevWatch::default();
        let t0 = Instant::now();
        let m0 = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(10));
        let m1 = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(20));
        let a = plugin_id("alpha");
        let b = plugin_id("beta");

        // Initial snapshot records manifest mtimes without triggering a reload.
        assert!(matches!(
            watch.poll_at(
                t0,
                vec![dir_entry("alpha", true, m0, None), dir_entry("beta", true, m0, None)],
                [(a.clone(), false), (b.clone(), false)],
            ),
            DevWatchAction::None
        ));

        // alpha has changed sources AND beta's manifest changed: must request full host reload
        // without spawning individual plugin reloads or marking alpha as reloading.
        assert!(matches!(
            watch.poll_at(
                t0 + DEV_WATCH_EVERY,
                vec![dir_entry("alpha", true, m0, None), dir_entry("beta", true, m1, None)],
                [(a.clone(), true), (b.clone(), false)],
            ),
            DevWatchAction::ReloadHost
        ));
        assert!(watch.reloading.lock().unwrap().is_empty());

        // Entries snapshot was cleared on ReloadHost, so the next snapshot re-seeds cleanly.
        assert!(matches!(
            watch.poll_at(
                t0 + DEV_WATCH_EVERY * 2,
                vec![dir_entry("alpha", true, m0, None), dir_entry("beta", true, m1, None)],
                [(a, false), (b, false)],
            ),
            DevWatchAction::None
        ));
    }

    #[test]
    fn dev_watch_detects_added_replaced_and_removed_plugins_in_folder() {
        let root = std::env::temp_dir().join(format!("marin-dev-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let plugins_dir = root.join("plugins");
        let ext_src = root.join("external-plugin");
        std::fs::create_dir_all(&ext_src).unwrap();
        std::fs::write(ext_src.join("manifest.json"), r#"{"id":"ext"}"#).unwrap();
        std::fs::write(ext_src.join("main.js"), "export default 1;\n").unwrap();

        let t0 = Instant::now();
        // Starts before plugins_dir even exists.
        let mut watch = DevWatch::with_entries(snapshot_plugins_dir(&plugins_dir));
        assert_eq!(snapshot_plugins_dir(&plugins_dir), Vec::new());

        // User runs `marin-plugin install-dev --link`: plugins_dir/ext symlink appears.
        std::fs::create_dir_all(&plugins_dir).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&ext_src, plugins_dir.join("ext")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&ext_src, plugins_dir.join("ext")).unwrap();

        // Hidden staging folders (starting with '.') are ignored.
        std::fs::create_dir_all(plugins_dir.join(".marin-install-tmp")).unwrap();

        // Caught on the very first poll because initial snapshot was recorded at load time.
        assert!(matches!(
            watch.poll_at(t0, snapshot_plugins_dir(&plugins_dir), []),
            DevWatchAction::ReloadHost
        ));

        // After host reloads, watch is seeded with the current directory state.
        let mut watch = DevWatch::with_entries(snapshot_plugins_dir(&plugins_dir));
        let ext_id = plugin_id("ext");

        // Editing main.js inside the linked folder does NOT trigger ReloadHost; it triggers ReloadPlugins.
        std::fs::write(ext_src.join("main.js"), "export default 2;\n").unwrap();
        let action = watch.poll_at(
            t0 + DEV_WATCH_EVERY,
            snapshot_plugins_dir(&plugins_dir),
            [(ext_id.clone(), true)],
        );
        assert!(matches!(action, DevWatchAction::ReloadPlugins(ref p) if p.len() == 1 && p[0].0 == ext_id));
        drop(action);

        // Removing the linked plugin triggers ReloadHost.
        #[cfg(unix)]
        std::fs::remove_file(plugins_dir.join("ext")).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(plugins_dir.join("ext")).unwrap();
        assert!(matches!(
            watch.poll_at(t0 + DEV_WATCH_EVERY * 2, snapshot_plugins_dir(&plugins_dir), []),
            DevWatchAction::ReloadHost
        ));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_guard_tracks_in_flight_installs() {
        assert!(!install_in_flight());
        let g1 = install_guard();
        assert!(install_in_flight());
        let g2 = install_guard();
        drop(g1);
        assert!(install_in_flight());
        drop(g2);
        assert!(!install_in_flight());
    }

    #[test]
    fn dev_watch_deduplicates_in_flight_reloads() {
        let mut watch = DevWatch::default();
        let t0 = Instant::now();
        let m0 = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(10));
        let a = plugin_id("alpha");
        let b = plugin_id("beta");
        let entries = vec![dir_entry("alpha", true, m0, None), dir_entry("beta", true, m0, None)];

        let DevWatchAction::ReloadPlugins(guards) =
            watch.poll_at(t0, entries.clone(), [(a.clone(), true), (b.clone(), false)])
        else {
            panic!("expected ReloadPlugins for alpha");
        };
        assert_eq!(guards.len(), 1);
        assert_eq!(guards[0].0, a);

        // While alpha's reload guard is still alive, alpha is skipped, while beta can still reload.
        let DevWatchAction::ReloadPlugins(beta_guards) = watch.poll_at(
            t0 + DEV_WATCH_EVERY,
            entries.clone(),
            [(a.clone(), true), (b.clone(), true)],
        ) else {
            panic!("expected ReloadPlugins for beta only");
        };
        assert_eq!(beta_guards.len(), 1);
        assert_eq!(beta_guards[0].0, b);

        // With both still in-flight, another poll returns None.
        assert!(matches!(
            watch.poll_at(
                t0 + DEV_WATCH_EVERY * 2,
                entries.clone(),
                [(a.clone(), true), (b.clone(), true)],
            ),
            DevWatchAction::None
        ));

        // Dropping alpha's guard allows alpha to reload again on the next poll.
        drop(guards);
        let DevWatchAction::ReloadPlugins(alpha_again) =
            watch.poll_at(t0 + DEV_WATCH_EVERY * 3, entries, [(a.clone(), true), (b, true)])
        else {
            panic!("expected ReloadPlugins for alpha after guard dropped");
        };
        assert_eq!(alpha_again.len(), 1);
        assert_eq!(alpha_again[0].0, a);
        drop(beta_guards);
        drop(alpha_again);
        assert!(watch.reloading.lock().unwrap().is_empty());
    }

    #[test]
    fn toggle_worker_serializes_operations_off_caller_thread() {
        let caller_thread = std::thread::current().id();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let log = Arc::new(Mutex::new(Vec::new()));
        let log_worker = log.clone();

        let tx = spawn_toggle_worker(move |(id, on, block): (PluginId, bool, bool)| {
            assert_ne!(std::thread::current().id(), caller_thread);
            if block {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }
            log_worker.lock().unwrap().push((id, on));
            if !on && !block {
                let _ = done_tx.send(());
            }
        });

        let id = plugin_id("slow-plugin");
        // Enqueue a slow ON, wait until the worker is executing it, then enqueue OFF, ON, OFF
        // without blocking the caller.
        tx.send((id.clone(), true, true)).unwrap();
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        tx.send((id.clone(), false, false)).unwrap();
        tx.send((id.clone(), true, false)).unwrap();
        tx.send((id.clone(), false, false)).unwrap();

        // Release the first ON and wait for the two OFF operations to complete.
        release_tx.send(()).unwrap();
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let recorded = log.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![(id.clone(), true), (id.clone(), false), (id.clone(), true), (id, false)]
        );
    }
}
