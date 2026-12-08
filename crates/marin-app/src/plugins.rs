//! The installed plugins as an app global. Observers of `Plugins` hear about every registration
//! change, which `poll` notices.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::{App, Global};
use marin_plugin_host::{Host, Permissions, PluginId, StepRef, World};
pub use marin_player_core::plugins::{
    PluginView, PluginsPoll, bump_settings_generation, forget_plugin, install_guard, installer, settings_generation, shift, steps,
    steps_mut, toggle, view, views, world_label,
};

use crate::icons::Icon;

pub struct Plugins(pub marin_player_core::plugins::Plugins);

impl Global for Plugins {}

impl Plugins {
    pub fn load(enabled: BTreeSet<PluginId>) -> Self {
        Plugins(marin_player_core::plugins::Plugins::load(enabled))
    }

    pub fn dir(&self) -> &std::path::PathBuf {
        self.0.dir()
    }
}

/// Takes in a finished load, and notices registration changes. Runs every frame, so it borrows
/// the global mutably, which notifies its observers, only on a frame where something changed.
pub fn poll(cx: &mut App) {
    match cx.global::<Plugins>().0.poll() {
        PluginsPoll::Idle => {}
        PluginsPoll::Ready { generation, reload: should_reload } => {
            if let Some(now) = generation {
                cx.global_mut::<Plugins>().0.set_generation(now);
                cx.refresh_windows();
            }
            if should_reload {
                reload(cx);
            }
        }
        PluginsPoll::Loaded(next) => cx.global_mut::<Plugins>().0 = next,
    }
}

/// Loads the plugins folder again, after an install or from the reload button.
pub fn reload(cx: &mut App) {
    let enabled = crate::prefs::get(cx).enabled_plugins.clone();
    cx.global_mut::<Plugins>().0.reload(enabled);
}

/// Turns a whole plugin on or off in the background, and remembers the choice.
pub fn set_plugin_enabled(cx: &mut App, id: &PluginId, on: bool) {
    crate::prefs::edit(cx, |s| marin_player_core::plugins::set_enabled(s, id, on));
    let Some(host) = host(cx) else { return };
    marin_player_core::plugins::request_toggle(host, id, on);
}

/// Disposes every live plugin instance; called when the app quits.
pub fn dispose_all(cx: &App) {
    if let Some(plugins) = cx.try_global::<Plugins>() {
        plugins.0.dispose_all();
    }
}

pub fn host(cx: &App) -> Option<Arc<Host>> {
    cx.global::<Plugins>().0.host()
}

/// Toggles `step` in the saved pipeline. Returns whether it is on now.
pub fn toggle_saved(cx: &mut App, plugin: &PluginView, step: &StepRef) -> bool {
    let mut on = false;
    crate::prefs::edit(cx, |s| on = toggle(&mut s.pipeline, plugin, step.clone()));
    on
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
}
