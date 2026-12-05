//! The installed plugins. The host loads on a background thread at start (reading manifests
//! only); captures resolve the pipeline on their save thread, which is when plugins compile.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

use gpui::{App, Global};
use marin_plugin_host::install::Installer;
use marin_plugin_host::{Host, HostConfig, Manifest, PipelineConfig, PluginId, StepRef, World};

static SETTINGS_GEN: AtomicU64 = AtomicU64::new(0);

/// Monotonic generation bumped whenever any plugin's settings change, so UI pollers and
/// enricher caches re-run immediately.
pub fn settings_generation() -> u64 {
    SETTINGS_GEN.load(Ordering::Relaxed)
}

pub fn bump_settings_generation() {
    SETTINGS_GEN.fetch_add(1, Ordering::Relaxed);
}

/// An app global, shared by the player and the settings window.
pub enum Plugins {
    Loading { dir: PathBuf, rx: mpsc::Receiver<Result<(Host, Vec<String>), String>> },
    Ready { dir: PathBuf, host: Arc<Host>, errors: Vec<String> },
    Failed { dir: PathBuf, error: String },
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
    pub fn load() -> Self {
        let Some(config) = config() else {
            return Plugins::Failed { dir: PathBuf::new(), error: "no application-support folder".into() };
        };
        let dir = config.plugins_dir.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let loaded = Host::load(config).map(|(host, errors)| (host, errors.iter().map(|e| e.to_string()).collect())).map_err(|e| e.to_string());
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

/// Takes in a finished load. Runs every frame, so it borrows the global mutably, which notifies
/// its observers, only on the frame the load arrives.
pub fn poll(cx: &mut App) {
    let Plugins::Loading { dir, rx } = cx.global::<Plugins>() else { return };
    let Ok(loaded) = rx.try_recv() else { return };
    let dir = dir.clone();
    let ready = match loaded {
        Ok((host, errors)) => {
            println!("plugins: loaded {} from {} ({} failed)", host.manifests().count(), dir.display(), errors.len());
            for e in &errors {
                eprintln!("marin: plugin: {e}");
            }
            Plugins::Ready { dir, host: Arc::new(host), errors }
        }
        Err(error) => Plugins::Failed { dir, error },
    };
    *cx.global_mut::<Plugins>() = ready;
}

/// Loads the plugins folder again, after an install or from the reload button.
pub fn reload(cx: &mut App) {
    cx.set_global(Plugins::load());
}

pub fn host(cx: &App) -> Option<Arc<Host>> {
    cx.global::<Plugins>().host()
}

/// The config's list for a world.
pub fn steps_mut(config: &mut PipelineConfig, world: World) -> &mut Vec<StepRef> {
    match world {
        World::Processor => &mut config.processors,
        World::Enricher => &mut config.enrichers,
        World::Sink => &mut config.sinks,
        World::Overlay => &mut config.overlays,
        World::Panel => &mut config.panels,
    }
}

pub fn steps(config: &PipelineConfig, world: World) -> &[StepRef] {
    match world {
        World::Processor => &config.processors,
        World::Enricher => &config.enrichers,
        World::Sink => &config.sinks,
        World::Overlay => &config.overlays,
        World::Panel => &config.panels,
    }
}

/// Turns one extension on (appended, so it runs last in its stage) or off.
pub fn toggle(config: &mut PipelineConfig, manifest: &Manifest, step: StepRef) {
    let list = steps_mut(config, manifest.world);
    match list.iter().position(|s| *s == step) {
        Some(i) => {
            list.remove(i);
        }
        None => list.push(step),
    }
}

/// Removes every step belonging to `id` from all pipeline stages (used on uninstall).
pub fn remove_plugin_steps(config: &mut PipelineConfig, id: &PluginId) {
    config.processors.retain(|s| s.plugin != *id);
    config.enrichers.retain(|s| s.plugin != *id);
    config.sinks.retain(|s| s.plugin != *id);
    config.overlays.retain(|s| s.plugin != *id);
    config.panels.retain(|s| s.plugin != *id);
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(s: &str) -> StepRef {
        s.parse().unwrap()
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
}
