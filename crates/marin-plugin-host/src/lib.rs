//! marin's plugin host. Plugins are JavaScript ES modules executed inside an isolated QuickJS
//! runtime. A plugin is a folder holding `manifest.json` and its entry module (`main`, default
//! `main.js`), which may import the plugin's other files by relative path and the built-in
//! `"marin"` module. TypeScript files have their types stripped at load (Sucrase in QuickJS).
//! [`install`] adds plugins from zips, folders and URLs.
//!
//! The host discovers manifests without running plugin code. Enabling a plugin constructs its
//! default-exported `Plugin` class and awaits `onload()`, where it registers its extensions
//! (see [`World`]) and event callbacks; the host keeps it running, with its timers and
//! `fetch` requests, until it is disabled. It runs under limits: a memory cap, a wall-clock
//! deadline per call, no filesystem, and host functions (`fetch`, `marin.{storage, ws, ipc,
//! guide, ui, clipboard, player}`) that only do what the manifest's `permissions` allow, and
//! nothing at all while a processor runs. A crash, timeout, or OOM fails that one call and
//! restarts the plugin; the host and every other plugin carry on.
//!
//! The data shapes:
//! - [`Manifest`]: a parsed `manifest.json`.
//! - [`types`]: what crosses the boundary (frame, capture meta, program info, player context,
//!   overlay/panel views, events, effects).
//! - [`Host`]: the registry of loaded plugins, keyed by [`PluginId`].
//! - [`Pipeline`]: the steps that run on a capture, resolved from a [`PipelineConfig`].

mod event_loop;
mod host_api;
pub mod install;
mod io;
pub mod ipc;
mod loader;
mod manifest;
mod pipeline;
mod runtime;
pub mod schema;
pub mod types;
mod typescript;
pub mod ws;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

pub use manifest::{
    Extension, ExtensionId, HostPattern, IpcPattern, MANIFEST_FILE, Manifest, ManifestError,
    Permissions, PluginId, World, parse as parse_manifest,
};
pub use pipeline::{Failure, Pipeline, PipelineConfig, ResolveError, StepRef};
pub use schema::validate_settings;

use host_api::{PluginInfo, Shared};
use pipeline::Step;
use runtime::Plugin;
use types::{
    ChapterInfo, GuideSnapshot, HostEffect, LogEntry, MediaInfo, OverlayItem, PanelView,
    PixelFormat, PlayerContext, PluginEvent,
};

/// Per-instance and per-call limits.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Largest JS heap memory a plugin may grow to.
    pub memory_bytes: usize,
    /// Deadline for load + configure, and for each processor, enricher, overlay, and panel
    /// render.
    pub call_time: Duration,
    /// Deadline for each sink, command, hook, panel action and chapter call, I/O included.
    pub sink_time: Duration,
    /// Default timeout of one `fetch`.
    pub http_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            memory_bytes: 256 << 20,
            call_time: Duration::from_secs(2),
            sink_time: Duration::from_secs(30),
            http_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Clone, Debug)]
pub struct HostConfig {
    /// Holds plugin folders (`<dir>/manifest.json`).
    pub plugins_dir: PathBuf,
    /// `<data_dir>/<plugin id>/` holds the plugin's `settings.json` and `storage/`, and
    /// `source.json` when it was installed from a link (see [`install::InstallSource`]).
    pub data_dir: PathBuf,
    /// Compared with each manifest's `app_min_version`.
    pub app_version: semver::Version,
    pub limits: Limits,
    /// Socket or pipe paths that `marin.ipc.connect(target)` opens instead of the well-known
    /// endpoint for `target`.
    pub ipc_overrides: BTreeMap<String, PathBuf>,
}

impl HostConfig {
    pub fn new(plugins_dir: PathBuf, data_dir: PathBuf) -> Self {
        HostConfig {
            plugins_dir,
            data_dir,
            app_version: env!("CARGO_PKG_VERSION")
                .parse()
                .expect("crate version is semver"),
            limits: Limits::default(),
            ipc_overrides: BTreeMap::new(),
        }
    }

    /// `~/Library/Application Support/marin/{plugins,plugin-data}` on macOS,
    /// `%APPDATA%\marin\{plugins,plugin-data}` on Windows, the XDG data folder elsewhere.
    pub fn platform_default() -> Option<Self> {
        let env = |k| std::env::var_os(k).map(PathBuf::from);
        let base = if cfg!(target_os = "macos") {
            env("HOME")?.join("Library/Application Support")
        } else if cfg!(windows) {
            env("APPDATA")?
        } else {
            env("XDG_DATA_HOME").or_else(|| Some(env("HOME")?.join(".local/share")))?
        };
        let marin = base.join("marin");
        Some(Self::new(marin.join("plugins"), marin.join("plugin-data")))
    }
}

/// Why one call into a plugin failed.
#[derive(Debug)]
pub enum CallError {
    /// Loading, parsing, or configuring the plugin failed.
    Load(String),
    /// The plugin tried something its manifest does not allow, then failed.
    Denied(String),
    /// The call ran past its deadline and was stopped.
    Timeout,
    /// The plugin tried to grow its memory past the cap.
    OutOfMemory,
    /// The plugin threw an uncaught exception.
    Trap(String),
    /// The plugin returned an error.
    Plugin(String),
    /// The plugin returned data that breaks the host contract.
    BadOutput(String),
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallError::Load(e) => write!(f, "could not start: {e}"),
            CallError::Denied(what) => write!(f, "permission denied: {what}"),
            CallError::Timeout => f.write_str("stopped: ran past its time limit"),
            CallError::OutOfMemory => f.write_str("stopped: hit its memory limit"),
            CallError::Trap(e) => write!(f, "crashed: {e}"),
            CallError::Plugin(e) => write!(f, "failed: {e}"),
            CallError::BadOutput(e) => write!(f, "bad output: {e}"),
        }
    }
}

impl std::error::Error for CallError {}

/// A plugin folder or file that did not load.
#[derive(Debug)]
pub struct LoadError {
    pub dir: PathBuf,
    pub reason: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.dir.display(), self.reason)
    }
}

/// The registry of loaded plugins. Cheap to share behind an `Arc`; calls into different
/// plugins run in parallel, calls into one plugin take turns. Dropping it disposes every live
/// plugin instance.
pub struct Host {
    shared: Arc<Shared>,
    data_dir: PathBuf,
    plugins: BTreeMap<PluginId, Arc<Plugin>>,
    /// Runs plugin timers and request callbacks between calls.
    scheduler: Arc<event_loop::Scheduler>,
    timer_thread: Option<std::thread::JoinHandle<()>>,
}

impl Host {
    /// Discovers every `<plugins_dir>/*/manifest.json` folder. Entries that fail come back as
    /// errors; the rest load. A missing plugins folder means no plugins. No plugin JavaScript
    /// runs until a plugin is [enabled](Host::enable).
    pub fn load(config: HostConfig) -> Result<(Host, Vec<LoadError>), String> {
        let shared = Arc::new(Shared {
            app_version: config.app_version.clone(),
            limits: config.limits,
            http: host_api::http_agent(config.limits.http_timeout),
            ipc_overrides: config.ipc_overrides.clone(),
            guide: RwLock::new(GuideSnapshot::default()),
            effects: Mutex::new(Default::default()),
            sources: Default::default(),
            io: Default::default(),
            signal: Default::default(),
            generation: Default::default(),
        });
        let (scheduler, timer_thread) = event_loop::Scheduler::start(shared.signal.clone());
        let mut host = Host {
            shared,
            data_dir: config.data_dir.clone(),
            plugins: BTreeMap::new(),
            scheduler,
            timer_thread: Some(timer_thread),
        };
        let mut errors = Vec::new();
        let mut entries: Vec<PathBuf> = match std::fs::read_dir(&config.plugins_dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.is_dir()
                        && !p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with('.'))
                })
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                errors.push(LoadError {
                    dir: config.plugins_dir.clone(),
                    reason: e.to_string(),
                });
                Vec::new()
            }
        };
        entries.sort();
        for path in entries {
            if let Err(reason) = host.load_dir(&path, &config) {
                errors.push(LoadError { dir: path, reason });
            }
        }
        Ok((host, errors))
    }

    fn load_dir(&mut self, dir: &Path, config: &HostConfig) -> Result<(), String> {
        let path = dir.join(manifest::MANIFEST_FILE);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {e}", manifest::MANIFEST_FILE))?;
        let manifest =
            manifest::parse(&text, dir, &config.app_version).map_err(|e| e.to_string())?;
        self.register(manifest)
    }

    fn register(&mut self, manifest: Manifest) -> Result<(), String> {
        if !manifest.entry.is_file() {
            return Err(format!("{} is missing", manifest.entry.display()));
        }
        if self.plugins.contains_key(&manifest.id) {
            return Err(format!(
                "{} is already loaded from another folder or file",
                manifest.id
            ));
        }
        let data_dir = self.data_dir.join(manifest.id.as_str());
        let settings = match std::fs::read_to_string(data_dir.join("settings.json")) {
            Ok(text) => settings_text(
                serde_json::from_str(&text)
                    .map_err(|e| format!("{}: {e}", data_dir.join("settings.json").display()))?,
            )?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
            Err(e) => return Err(e.to_string()),
        };
        let id = manifest.id.clone();
        let info = PluginInfo::new(manifest, data_dir, self.shared.clone());
        let plugin = Arc::new(Plugin::new(info, settings));
        let pumped: Arc<dyn event_loop::Pumped> = plugin.clone();
        self.scheduler.add(Arc::downgrade(&pumped));
        self.plugins.insert(id, plugin);
        Ok(())
    }

    pub fn manifests(&self) -> impl Iterator<Item = &Manifest> {
        self.plugins.values().map(|p| p.manifest())
    }

    pub fn manifest(&self, id: &PluginId) -> Option<&Manifest> {
        self.plugins.get(id).map(|p| p.manifest())
    }

    /// Starts a plugin (constructing it and awaiting its `onload()`) and keeps it running,
    /// restarting it after a crash, until [disabled](Host::disable). Blocks while `onload()`
    /// runs, so call it off the UI thread.
    pub fn enable(&self, id: &PluginId) -> Result<(), CallError> {
        self.plugin(id)?.enable()
    }

    /// Unloads a plugin (`onunload()` and its registered cleanups) and keeps it stopped.
    pub fn disable(&self, id: &PluginId) {
        if let Some(p) = self.plugins.get(id) {
            p.disable();
        }
    }

    pub fn is_enabled(&self, id: &PluginId) -> bool {
        self.plugins.get(id).is_some_and(|p| p.is_enabled())
    }

    /// Whether the plugin has a running instance.
    pub fn is_running(&self, id: &PluginId) -> bool {
        self.plugins.get(id).is_some_and(|p| p.is_running())
    }

    /// What the plugin's running instance registered, in registration order; empty while it
    /// does not run.
    pub fn extensions(&self, id: &PluginId) -> Vec<Extension> {
        self.plugins
            .get(id)
            .map(|p| p.extensions())
            .unwrap_or_default()
    }

    /// The registered extension `step` names, if its plugin runs and registered it.
    pub fn extension(&self, step: &StepRef) -> Option<Extension> {
        self.extensions(&step.plugin)
            .into_iter()
            .find(|e| e.id == step.extension)
    }

    /// Changes whenever any plugin registers or unregisters something, or stops.
    pub fn generation(&self) -> u64 {
        self.shared
            .generation
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether a module the plugin loaded changed or disappeared on disk since it was read.
    pub fn sources_changed(&self, id: &PluginId) -> bool {
        let Some(p) = self.plugins.get(id) else {
            return false;
        };
        self.shared
            .sources
            .files_under(&p.manifest().dir)
            .iter()
            .any(|(path, read_at)| path.metadata().and_then(|m| m.modified()).ok() != *read_at)
    }

    /// Unloads the plugin and, when it is enabled, starts it again from the files on disk.
    /// Blocks while `onload()` runs, so call it off the UI thread.
    pub fn reload_plugin(&self, id: &PluginId) -> Result<(), CallError> {
        let p = self.plugin(id)?;
        p.dispose();
        self.shared.sources.forget_under(&p.manifest().dir);
        if p.is_enabled() { p.enable() } else { Ok(()) }
    }

    /// Starts a plugin once without keeping it enabled (used by `marin-plugin validate`).
    pub fn warm(&self, id: &PluginId) -> Result<(), CallError> {
        self.plugin(id)?.warm()
    }

    /// Returns a plugin's current settings JSON object.
    pub fn settings(&self, id: &PluginId) -> Result<serde_json::Value, String> {
        let plugin = self.plugin(id).map_err(|e| e.to_string())?;
        let text = plugin.settings();
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }

    /// Checks `settings` against the plugin's `settings_schema`; a plugin without one accepts
    /// any object.
    pub fn validate_plugin_settings(
        &self,
        id: &PluginId,
        settings: &serde_json::Value,
    ) -> Result<(), Vec<String>> {
        let plugin = self.plugin(id).map_err(|e| vec![e.to_string()])?;
        match &plugin.manifest().settings_schema {
            Some(schema) => validate_settings(schema, settings),
            None if settings.is_object() => Ok(()),
            None => Err(vec!["settings must be a JSON object".into()]),
        }
    }

    /// Replaces a plugin's settings (a JSON object that satisfies its schema), saves them to
    /// its `settings.json`, and hands them to the running instance's `onSettingsChange`.
    pub fn set_settings(&self, id: &PluginId, settings: serde_json::Value) -> Result<(), String> {
        let plugin = self.plugin(id).map_err(|e| e.to_string())?;
        self.validate_plugin_settings(id, &settings)
            .map_err(|errors| errors.join("; "))?;
        let text = settings_text(settings)?;
        let dir = &plugin.info.data_dir;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("settings.json"), &text).map_err(|e| e.to_string())?;
        plugin.set_settings(text).map_err(|e| e.to_string())
    }

    /// The plugin's most recent log lines (its `console`/`marin.log` output and its failed
    /// calls), oldest first.
    pub fn logs(&self, id: &PluginId) -> Vec<LogEntry> {
        self.plugins
            .get(id)
            .map(|p| {
                p.info
                    .logs
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn clear_logs(&self, id: &PluginId) {
        if let Some(p) = self.plugins.get(id) {
            p.info
                .logs
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
    }

    /// Replaces the guide `marin.guide` answers from.
    pub fn update_guide_snapshot(&self, snapshot: GuideSnapshot) {
        *self
            .shared
            .guide
            .write()
            .unwrap_or_else(PoisonError::into_inner) = snapshot;
    }

    /// Takes the notifications, clipboard writes, file saves and player commands plugins asked
    /// for, oldest first.
    pub fn drain_effects(&self) -> Vec<HostEffect> {
        self.shared
            .effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect()
    }

    /// Unloads the plugin's running instance (`onunload()` and its cleanups) and drops it with
    /// every socket it holds. An enabled plugin starts again on [`Host::enable`].
    pub fn dispose_plugin(&self, id: &PluginId) {
        if let Some(p) = self.plugins.get(id) {
            p.dispose();
        }
    }

    pub fn dispose_all(&self) {
        for p in self.plugins.values() {
            p.dispose();
        }
    }

    /// Resolves `config` against what running plugins registered. Processors go to the stage of
    /// the pixel format they registered with. Entries that fail are skipped and returned; the
    /// rest form the pipeline. Overlays, panels, commands and chapters are run through their
    /// own `Host` methods instead.
    pub fn pipeline(&self, config: &PipelineConfig) -> (Pipeline, Vec<ResolveError>) {
        let mut pipeline = Pipeline::default();
        let mut errors = Vec::new();
        let lists = [
            (World::Processor, &config.processors),
            (World::Enricher, &config.enrichers),
            (World::Sink, &config.sinks),
        ];
        for (world, steps) in lists {
            for step in steps {
                let (plugin, ext) = match self.resolve(step, world) {
                    Ok(p) => p,
                    Err(e) => {
                        errors.push(e);
                        continue;
                    }
                };
                let s = Step {
                    step: step.clone(),
                    plugin,
                };
                match world {
                    World::Enricher => pipeline.enrichers.push(s),
                    World::Sink => pipeline.sinks.push(s),
                    _ => match ext.format {
                        Some(PixelFormat::Yuv420p) => pipeline.yuv.push(s),
                        Some(PixelFormat::Rgb8) => pipeline.rgb.push(s),
                        None => errors.push(ResolveError::NoFormat(step.clone())),
                    },
                }
            }
        }
        (pipeline, errors)
    }

    /// Runs `f` on each step's plugin in order; steps that do not resolve or fail are
    /// returned as failures.
    fn each<T>(
        &self,
        steps: &[StepRef],
        world: World,
        mut f: impl FnMut(&StepRef, &Plugin) -> Result<T, CallError>,
    ) -> (Vec<(StepRef, T)>, Vec<Failure>) {
        let mut out = Vec::new();
        let mut failures = Vec::new();
        for step in steps {
            let result = self
                .resolve(step, world)
                .map_err(|e| CallError::Load(e.to_string()))
                .and_then(|(plugin, _)| f(step, &plugin));
            match result {
                Ok(v) => out.push((step.clone(), v)),
                Err(error) => failures.push(Failure {
                    step: step.clone(),
                    error,
                }),
            }
        }
        (out, failures)
    }

    /// Runs every configured overlay extension in order and collects all returned items.
    /// Failures are skipped and returned so the remaining overlays still render.
    pub fn render_overlays(
        &self,
        steps: &[StepRef],
        ctx: &PlayerContext,
    ) -> (Vec<OverlayItem>, Vec<Failure>) {
        let (out, failures) = self.each(steps, World::Overlay, |step, p| {
            p.render_overlay(&step.extension, ctx)
        });
        (
            out.into_iter().flat_map(|(_, items)| items).collect(),
            failures,
        )
    }

    /// Runs every configured panel extension in order and collects the returned views.
    /// Failures are skipped and returned so the remaining panels still render.
    pub fn render_panels(
        &self,
        steps: &[StepRef],
        ctx: &PlayerContext,
    ) -> (Vec<(StepRef, PanelView)>, Vec<Failure>) {
        self.each(steps, World::Panel, |step, p| {
            p.render_panel(&step.extension, ctx)
        })
    }

    /// Calls the panel's `onAction(actionId, payload, ctx)` after the user pressed a button,
    /// submitted an input or clicked an item.
    pub fn invoke_panel_action(
        &self,
        step: &StepRef,
        action_id: &str,
        payload: Option<serde_json::Value>,
        ctx: &PlayerContext,
    ) -> Result<(), CallError> {
        let plugin = self
            .resolve(step, World::Panel)
            .map_err(|e| CallError::Load(e.to_string()))?
            .0;
        plugin.panel_action(&step.extension, action_id, payload.as_ref(), ctx)
    }

    /// Runs a command extension's `run(ctx)`.
    pub fn run_command(&self, step: &StepRef, ctx: &PlayerContext) -> Result<(), CallError> {
        let plugin = self
            .resolve(step, World::Command)
            .map_err(|e| CallError::Load(e.to_string()))?
            .0;
        plugin.run_command(&step.extension, ctx)
    }

    /// Whether any running plugin registered an event callback.
    pub fn has_event_callbacks(&self) -> bool {
        self.plugins.values().any(|p| {
            !p.info
                .registry
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .events
                .is_empty()
        })
    }

    /// Whether `id`'s running instance registered a callback for `kind` events.
    pub fn has_event_callback(&self, id: &PluginId, kind: types::HookEventKind) -> bool {
        self.plugins
            .get(id)
            .is_some_and(|p| p.is_running() && p.info.subscribed(kind))
    }

    /// Delivers `event` to every running plugin that registered a callback for its kind.
    /// Returns the plugins whose callbacks failed.
    pub fn dispatch_event(
        &self,
        event: &PluginEvent,
        ctx: &PlayerContext,
    ) -> Vec<(PluginId, CallError)> {
        let kind = event.kind();
        self.plugins
            .values()
            .filter(|p| p.is_running() && p.info.subscribed(kind))
            .filter_map(|p| {
                p.on_event(event, ctx)
                    .err()
                    .map(|e| (p.manifest().id.clone(), e))
            })
            .collect()
    }

    /// Asks every chapter extension in order about `media`; the answers are merged and sorted
    /// by start.
    pub fn provide_chapters(
        &self,
        steps: &[StepRef],
        media: &MediaInfo,
    ) -> (Vec<ChapterInfo>, Vec<Failure>) {
        let (out, failures) = self.each(steps, World::Chapter, |step, p| {
            p.provide_chapters(&step.extension, media)
        });
        let mut chapters: Vec<ChapterInfo> = out.into_iter().flat_map(|(_, c)| c).collect();
        chapters.sort_by_key(|c| c.start_ms);
        (chapters, failures)
    }

    fn resolve(
        &self,
        step: &StepRef,
        listed_as: World,
    ) -> Result<(Arc<Plugin>, Extension), ResolveError> {
        let plugin = self
            .plugins
            .get(&step.plugin)
            .ok_or_else(|| ResolveError::UnknownPlugin(step.clone()))?;
        plugin.ensure_running();
        let ext = plugin
            .extensions()
            .into_iter()
            .find(|e| e.id == step.extension)
            .ok_or_else(|| ResolveError::NotRegistered(step.clone()))?;
        if ext.world != listed_as {
            return Err(ResolveError::WrongWorld {
                step: step.clone(),
                listed_as,
                is: ext.world,
            });
        }
        Ok((plugin.clone(), ext))
    }

    fn plugin(&self, id: &PluginId) -> Result<&Arc<Plugin>, CallError> {
        self.plugins
            .get(id)
            .ok_or_else(|| CallError::Load(format!("{id} is not loaded")))
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.dispose_all();
        self.scheduler.stop();
        if let Some(t) = self.timer_thread.take() {
            let _ = t.join();
        }
    }
}

fn settings_text(settings: serde_json::Value) -> Result<String, String> {
    if settings.is_object() {
        Ok(settings.to_string())
    } else {
        Err("settings must be a JSON object".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_panel_action_on_unregistered_id_returns_plugin_error_without_dropping_instance() {
        let root = std::env::temp_dir()
            .join(format!("marin-plugin-host-test-{}", std::process::id()))
            .join("panel-action-unregistered");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("plugins").join("p");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            r#"{"id":"dev.test.p","name":"P","version":"0.1.0","minAppVersion":"0.1.0"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.js"),
            r#"import { Plugin } from "marin";
export default class extends Plugin {
  onload() {
    this.addPanel({ id: "view", name: "View", render() { return { title: "View" }; } });
  }
}
"#,
        )
        .unwrap();

        let (host, errors) =
            Host::load(HostConfig::new(root.join("plugins"), root.join("data"))).unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        let pid: PluginId = "dev.test.p".to_string().try_into().unwrap();
        host.enable(&pid).unwrap();
        assert!(host.is_running(&pid));

        let plugin = host.plugin(&pid).unwrap();
        let missing: ExtensionId = "missing".to_string().try_into().unwrap();
        let err = plugin
            .panel_action(&missing, "click", None, &PlayerContext::default())
            .unwrap_err();
        assert!(matches!(err, CallError::Plugin(_)), "{err:?}");
        assert!(plugin.is_running());
    }
}
