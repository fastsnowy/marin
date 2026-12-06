//! The installed plugins. The host loads on a background thread at start (reading manifests
//! only); captures resolve the pipeline on their save thread, which is when plugins compile.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

use gpui::{App, Global};
use marin_plugin_host::install::Installer;
use marin_plugin_host::{Host, HostConfig, Manifest, Permissions, PipelineConfig, PluginId, StepRef, World};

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

/// Loads the plugins folder again, after an install or from the reload button. The old host's
/// live instances are disposed first, so a reinstalled plugin never runs beside its old self.
pub fn reload(cx: &mut App) {
    if let Some(host) = host(cx) {
        host.dispose_all();
    }
    cx.set_global(Plugins::load());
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

/// The config's list for a world.
pub fn steps_mut(config: &mut PipelineConfig, world: World) -> &mut Vec<StepRef> {
    match world {
        World::Processor => &mut config.processors,
        World::Enricher => &mut config.enrichers,
        World::Sink => &mut config.sinks,
        World::Overlay => &mut config.overlays,
        World::Panel => &mut config.panels,
        World::Command => &mut config.commands,
        World::Hook => &mut config.hooks,
        World::Chapter => &mut config.chapters,
    }
}

pub fn steps(config: &PipelineConfig, world: World) -> &[StepRef] {
    match world {
        World::Processor => &config.processors,
        World::Enricher => &config.enrichers,
        World::Sink => &config.sinks,
        World::Overlay => &config.overlays,
        World::Panel => &config.panels,
        World::Command => &config.commands,
        World::Hook => &config.hooks,
        World::Chapter => &config.chapters,
    }
}

/// Turns one extension on (appended, so it runs last in its stage) or off, in the list of the
/// extension's own world. Returns whether it is on afterwards; an extension the manifest does not
/// declare is left alone.
pub fn toggle(config: &mut PipelineConfig, manifest: &Manifest, step: StepRef) -> bool {
    let Some(ext) = manifest.extension(&step.extension) else { return false };
    let list = steps_mut(config, ext.world);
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

/// Whether any extension of `id` is on in some stage.
pub fn plugin_active(config: &PipelineConfig, id: &PluginId) -> bool {
    World::ALL.into_iter().any(|w| steps(config, w).iter().any(|s| s.plugin == *id))
}

/// Toggles `step` in the saved pipeline and, when that turned off the plugin's last extension,
/// disposes its live instance so its sockets and timers close. Returns whether it is on now.
pub fn toggle_saved(cx: &mut App, manifest: &Manifest, step: &StepRef) -> bool {
    let mut on = false;
    let mut active = true;
    crate::prefs::edit(cx, |s| {
        on = toggle(&mut s.pipeline, manifest, step.clone());
        active = plugin_active(&s.pipeline, &manifest.id);
    });
    if !active && let Some(host) = host(cx) {
        host.dispose_plugin(&manifest.id);
    }
    on
}

/// Removes every step belonging to `id` from all pipeline stages (used on uninstall).
pub fn remove_plugin_steps(config: &mut PipelineConfig, id: &PluginId) {
    for world in World::ALL {
        steps_mut(config, world).retain(|s| s.plugin != *id);
    }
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
        World::Hook => "フック",
        World::Chapter => "チャプター",
    }
}

pub fn world_icon(world: World) -> Icon {
    match world {
        World::Processor => Icon::Processor,
        World::Enricher => Icon::Enricher,
        World::Sink => Icon::Sink,
        World::Command => Icon::Play,
        World::Hook => Icon::RadioTower,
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

    fn manifest() -> Manifest {
        let ext = |id: &str, world| marin_plugin_host::Extension { id: id.to_string().try_into().unwrap(), world, label: id.into(), description: None, events: Vec::new() };
        Manifest {
            api_version: 1,
            id: "multi".to_string().try_into().unwrap(),
            name: "Multi".into(),
            version: "1.0.0".parse().unwrap(),
            app_min_version: "0.1.0".parse().unwrap(),
            description: None,
            author: None,
            license: None,
            homepage: None,
            repository: None,
            entry: PathBuf::from("main.js"),
            extensions: vec![ext("panel", World::Panel), ext("run", World::Command), ext("tick", World::Hook)],
            permissions: Default::default(),
            settings_schema: None,
        }
    }

    #[test]
    fn toggling_uses_each_extensions_own_world() {
        let m = manifest();
        let mut config = PipelineConfig::default();
        assert!(toggle(&mut config, &m, step("multi/panel")));
        assert!(toggle(&mut config, &m, step("multi/run")));
        assert!(toggle(&mut config, &m, step("multi/tick")));
        assert_eq!(config.panels, [step("multi/panel")]);
        assert_eq!(config.commands, [step("multi/run")]);
        assert_eq!(config.hooks, [step("multi/tick")]);
        assert!(!toggle(&mut config, &m, step("multi/missing")));
        assert!(plugin_active(&config, &m.id));
        assert!(!toggle(&mut config, &m, step("multi/panel")));
        assert!(config.panels.is_empty());
        remove_plugin_steps(&mut config, &m.id);
        assert!(!plugin_active(&config, &m.id));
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
    fn every_world_has_a_label_and_a_list() {
        let mut config = PipelineConfig::default();
        for world in World::ALL {
            assert!(!world_label(world).is_empty());
            steps_mut(&mut config, world).push(step("a/x"));
            assert_eq!(steps(&config, world), [step("a/x")]);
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
}
