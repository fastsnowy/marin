//! marin's plugin host. Plugins are JavaScript ES modules executed inside an isolated QuickJS
//! runtime. A plugin can be either:
//! - a folder containing `plugin.toml` + its entry file (default `main.js`) + optional
//!   `settings.schema.json`, or
//! - a standalone `.js` / `.ts` file starting with a `/* @marin-plugin ... */` TOML manifest block.
//!
//! TypeScript entries have their types stripped at load (Sucrase in QuickJS). [`install`] adds
//! plugins from zips, files, folders and URLs.
//!
//! The host discovers manifests without running plugin code, evaluates and configures a plugin on
//! first use, and runs it under limits: a memory cap, a wall-clock deadline per call, no
//! filesystem, and host functions (`marin.{storage, http, ws, ipc, guide, ui, clipboard,
//! player}`) that only do what the manifest's `[permissions]` allow, and nothing at all while
//! a processor runs. A crash, timeout, or OOM fails that one call and resets the plugin
//! instance; the host and every other plugin carry on.
//!
//! One plugin may declare extensions of several worlds (see [`World`]); its module
//! `export default`s one object holding a collection per world.
//!
//! The data shapes:
//! - [`Manifest`]: a parsed `plugin.toml` (or single-file frontmatter).
//! - [`types`]: what crosses the boundary (frame, capture meta, program info, player context,
//!   overlay/panel views, events, effects).
//! - [`Host`]: the registry of loaded plugins, keyed by [`PluginId`].
//! - [`Pipeline`]: the steps that run on a capture, resolved from a [`PipelineConfig`].

mod host_api;
pub mod install;
pub mod ipc;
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
    Extension, ExtensionId, HostPattern, IpcPattern, Manifest, ManifestError, Permissions,
    PluginId, World,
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
    /// Deadline for one `marin.http.request`.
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
    /// Holds plugin folders (`<dir>/plugin.toml`) and standalone single-file `.js` plugins.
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
}

impl Host {
    /// Discovers every `<plugins_dir>/*/plugin.toml` folder and `<plugins_dir>/*.{js,ts}` single-file
    /// plugin. Entries that fail come back as errors; the rest load. A missing plugins folder
    /// means no plugins. No plugin JavaScript runs yet.
    pub fn load(config: HostConfig) -> Result<(Host, Vec<LoadError>), String> {
        let shared = Arc::new(Shared {
            app_version: config.app_version.clone(),
            limits: config.limits,
            http: host_api::http_agent(config.limits.http_timeout),
            ipc_overrides: config.ipc_overrides.clone(),
            guide: RwLock::new(GuideSnapshot::default()),
            effects: Mutex::new(Default::default()),
        });
        let mut host = Host {
            shared,
            data_dir: config.data_dir.clone(),
            plugins: BTreeMap::new(),
        };
        let mut errors = Vec::new();
        let mut entries: Vec<PathBuf> = match std::fs::read_dir(&config.plugins_dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_dir() || (p.is_file() && install::is_single_file_name(p)))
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
            let res = if path.is_dir() {
                host.load_dir(&path, &config)
            } else {
                host.load_single_file(&path, &config)
            };
            if let Err(reason) = res {
                errors.push(LoadError { dir: path, reason });
            }
        }
        Ok((host, errors))
    }

    fn load_dir(&mut self, dir: &Path, config: &HostConfig) -> Result<(), String> {
        let path = dir.join("plugin.toml");
        let text = std::fs::read_to_string(&path).map_err(|e| format!("plugin.toml: {e}"))?;
        let manifest =
            manifest::parse(&text, dir, &config.app_version).map_err(|e| e.to_string())?;
        self.register(manifest)
    }

    fn load_single_file(&mut self, file: &Path, config: &HostConfig) -> Result<(), String> {
        let source =
            std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let manifest = manifest::parse_single_file(&source, file, &config.app_version)
            .map_err(|e| e.to_string())?;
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
        self.plugins
            .insert(id, Arc::new(Plugin::new(info, settings)));
        Ok(())
    }

    pub fn manifests(&self) -> impl Iterator<Item = &Manifest> {
        self.plugins.values().map(|p| p.manifest())
    }

    pub fn manifest(&self, id: &PluginId) -> Option<&Manifest> {
        self.plugins.get(id).map(|p| p.manifest())
    }

    /// Evaluates and configures a plugin now, so its first real call is not the slow one.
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
    /// its `settings.json`, and disposes the live instance so the next call's `configure` sees
    /// them.
    pub fn set_settings(&self, id: &PluginId, settings: serde_json::Value) -> Result<(), String> {
        let plugin = self.plugin(id).map_err(|e| e.to_string())?;
        self.validate_plugin_settings(id, &settings)
            .map_err(|errors| errors.join("; "))?;
        let text = settings_text(settings)?;
        let dir = &plugin.info.data_dir;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        std::fs::write(dir.join("settings.json"), &text).map_err(|e| e.to_string())?;
        plugin.set_settings(text);
        Ok(())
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

    /// Calls the plugin's `dispose()` and drops its live instance with every socket it holds.
    /// The next call starts it afresh.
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

    /// Resolves `config` against the loaded plugins. Processors are asked which formats they
    /// take (which instantiates them) and placed at the earliest stage they accept. Entries
    /// that fail are skipped and returned; the rest form the pipeline. Overlays, panels,
    /// commands, hooks and chapters are run through their own `Host` methods instead.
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
                let plugin = match self.resolve(step, world) {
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
                    _ => match s.plugin.accepts(&step.extension) {
                        Ok(f) if f.contains(&PixelFormat::Yuv420p) => pipeline.yuv.push(s),
                        Ok(f) if f.contains(&PixelFormat::Rgb8) => pipeline.rgb.push(s),
                        Ok(_) => errors.push(ResolveError::NoFormat(step.clone())),
                        Err(e) => errors.push(ResolveError::Call(step.clone(), e)),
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
                .and_then(|plugin| f(step, &plugin));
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
            .map_err(|e| CallError::Load(e.to_string()))?;
        plugin.panel_action(&step.extension, action_id, payload.as_ref(), ctx)
    }

    /// Runs a command extension's `run(ctx)`.
    pub fn run_command(&self, step: &StepRef, ctx: &PlayerContext) -> Result<(), CallError> {
        let plugin = self
            .resolve(step, World::Command)
            .map_err(|e| CallError::Load(e.to_string()))?;
        plugin.run_command(&step.extension, ctx)
    }

    /// Delivers `event` to each hook in `steps` whose manifest `events` include its kind.
    pub fn dispatch_event(
        &self,
        steps: &[StepRef],
        event: &PluginEvent,
        ctx: &PlayerContext,
    ) -> Vec<Failure> {
        let kind = event.kind();
        let subscribed: Vec<StepRef> = steps
            .iter()
            .filter(|step| {
                self.plugins
                    .get(&step.plugin)
                    .and_then(|p| p.manifest().extension(&step.extension))
                    .is_none_or(|e| e.world != World::Hook || e.events.contains(&kind))
            })
            .cloned()
            .collect();
        self.each(&subscribed, World::Hook, |step, p| {
            p.on_event(&step.extension, event, ctx)
        })
        .1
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

    fn resolve(&self, step: &StepRef, listed_as: World) -> Result<Arc<Plugin>, ResolveError> {
        let plugin = self
            .plugins
            .get(&step.plugin)
            .ok_or_else(|| ResolveError::UnknownPlugin(step.clone()))?;
        let ext = plugin
            .manifest()
            .extension(&step.extension)
            .ok_or_else(|| ResolveError::UnknownExtension(step.clone()))?;
        if ext.world != listed_as {
            return Err(ResolveError::WrongWorld {
                step: step.clone(),
                listed_as,
                is: ext.world,
            });
        }
        Ok(plugin.clone())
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
    }
}

fn settings_text(settings: serde_json::Value) -> Result<String, String> {
    if settings.is_object() {
        Ok(settings.to_string())
    } else {
        Err("settings must be a JSON object".into())
    }
}
