//! User-configurable keyboard shortcuts: one registry table (`COMMANDS`) for every built-in
//! command plus dynamically discovered commands for every installed plugin extension (a sink
//! sends, a command runs, any other extension toggles), fallible keystroke loading, conflict
//! detection within each key context, and app-level rebinding when `Prefs` or `Plugins` changes.
//!
//! Player shortcuts apply in `Player && !Search`, so typing in a plugin panel's text field never
//! pauses the video or opens the capture picker.
//!
//! Fixed editing and dialog bindings (text backspace/paste, guide search Enter/Esc, settings Esc,
//! setup Enter) stay out of `COMMANDS` so users cannot lock themselves out of text fields or
//! modals.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, OperatingSystem};
use marin_plugin_host::{Host, StepRef, World};
use serde::{Deserialize, Serialize};

use crate::plugins::{self, Plugins};
use crate::prefs::{self, Prefs};
use crate::state::Settings;
use crate::{
    BackSecond, Capture, CloseCapture, CloseGuide, ClosePanel, CloseSearch, CopyFrame, ForwardSecond, GuideDown, GuideLeft, GuideNow, GuidePageDown,
    GuidePageUp, GuideRight, GuideUp, NextBand, NextChannel, NextChapter, NextFrame, OpenFile, OpenGuide, OpenLibrary, OpenSearch, PrevChannel,
    PrevChapter, PrevFrame, RunPluginCommand, SaveFrame, SearchNext, SendToSink, ToggleAlwaysOnTop, ToggleAnime, TogglePause, TogglePluginStep, ToggleProgramInfo,
    ToggleRecording, search, settings, setup,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Command {
    TogglePause,
    PrevChannel,
    NextChannel,
    Capture,
    ToggleRecording,
    ToggleAlwaysOnTop,
    OpenGuide,
    OpenLibrary,
    OpenFile,
    ToggleProgramInfo,
    PrevChapter,
    NextChapter,
    ClosePanel,
    CloseGuide,
    GuideUp,
    GuideDown,
    GuidePageUp,
    GuidePageDown,
    GuideLeft,
    GuideRight,
    GuideNow,
    NextBand,
    ToggleAnime,
    OpenSearch,
    PrevFrame,
    NextFrame,
    BackSecond,
    ForwardSecond,
    SaveFrame,
    CopyFrame,
    CloseCapture,
}

/// Either a built-in command or an installed plugin extension shortcut target.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BindingTarget {
    Command(Command),
    Plugin(StepRef),
}

pub struct Spec {
    pub command: Command,
    pub context: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub defaults: &'static [&'static str],
    pub action: fn() -> Box<dyn Action>,
}

/// A rebindable shortcut derived from an installed plugin extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCommand {
    pub step: StepRef,
    pub plugin_name: String,
    pub label: String,
    pub world: World,
    /// The shortcuts the plugin registered it with, used until the user sets others.
    pub defaults: Vec<String>,
    pub context: &'static str,
    pub context_label: &'static str,
}

/// Ordered list of display groups shown in the settings window.
pub const GROUPS: &[&str] = &["再生", "番組表", "キャプチャ"];

/// Single source of truth for every user-rebindable built-in shortcut.
pub const COMMANDS: &[Spec] = &[
    // 再生
    Spec { command: Command::TogglePause, context: "Player && !Search", group: "再生", label: "再生 / 一時停止", defaults: &["space"], action: || Box::new(TogglePause) },
    Spec { command: Command::PrevChannel, context: "Player && !Search", group: "再生", label: "前のチャンネル", defaults: &["up"], action: || Box::new(PrevChannel) },
    Spec { command: Command::NextChannel, context: "Player && !Search", group: "再生", label: "次のチャンネル", defaults: &["down"], action: || Box::new(NextChannel) },
    Spec { command: Command::Capture, context: "Player && !Search", group: "再生", label: "キャプチャを開く", defaults: &["c"], action: || Box::new(Capture) },
    Spec { command: Command::ToggleRecording, context: "Player && !Search", group: "再生", label: "録画を開始/停止", defaults: &["r"], action: || Box::new(ToggleRecording) },
    Spec { command: Command::ToggleAlwaysOnTop, context: "Player && !Search", group: "再生", label: "最前面に固定", defaults: &["t"], action: || Box::new(ToggleAlwaysOnTop) },
    Spec { command: Command::OpenGuide, context: "Player && !Search", group: "再生", label: "番組表を開く", defaults: &["g"], action: || Box::new(OpenGuide) },
    Spec { command: Command::OpenLibrary, context: "Player && !Search", group: "再生", label: "ライブラリを開く", defaults: &["l"], action: || Box::new(OpenLibrary) },
    Spec { command: Command::OpenFile, context: "Player && !Search", group: "再生", label: "TS ファイルを開く", defaults: &["secondary-o"], action: || Box::new(OpenFile) },
    Spec { command: Command::ToggleProgramInfo, context: "Player && !Search", group: "再生", label: "番組情報を表示", defaults: &["i"], action: || Box::new(ToggleProgramInfo) },
    Spec { command: Command::PrevChapter, context: "Player && !Search", group: "再生", label: "前のチャプター", defaults: &["["], action: || Box::new(PrevChapter) },
    Spec { command: Command::NextChapter, context: "Player && !Search", group: "再生", label: "次のチャプター", defaults: &["]"], action: || Box::new(NextChapter) },
    Spec { command: Command::ClosePanel, context: "Player && !Search", group: "再生", label: "パネルを閉じる", defaults: &["escape"], action: || Box::new(ClosePanel) },
    // 番組表
    Spec { command: Command::CloseGuide, context: "Guide && !Search", group: "番組表", label: "番組表を閉じる", defaults: &["g", "escape"], action: || Box::new(CloseGuide) },
    Spec { command: Command::GuideUp, context: "Guide && !Search", group: "番組表", label: "上に移動", defaults: &["up"], action: || Box::new(GuideUp) },
    Spec { command: Command::GuideDown, context: "Guide && !Search", group: "番組表", label: "下に移動", defaults: &["down"], action: || Box::new(GuideDown) },
    Spec { command: Command::GuidePageUp, context: "Guide && !Search", group: "番組表", label: "1ページ上へ", defaults: &["pageup"], action: || Box::new(GuidePageUp) },
    Spec { command: Command::GuidePageDown, context: "Guide && !Search", group: "番組表", label: "1ページ下へ", defaults: &["pagedown"], action: || Box::new(GuidePageDown) },
    Spec { command: Command::GuideLeft, context: "Guide && !Search", group: "番組表", label: "左に移動", defaults: &["left"], action: || Box::new(GuideLeft) },
    Spec { command: Command::GuideRight, context: "Guide && !Search", group: "番組表", label: "右に移動", defaults: &["right"], action: || Box::new(GuideRight) },
    Spec { command: Command::GuideNow, context: "Guide && !Search", group: "番組表", label: "現在時刻に戻る", defaults: &["home"], action: || Box::new(GuideNow) },
    Spec { command: Command::NextBand, context: "Guide && !Search", group: "番組表", label: "放送波を切替", defaults: &["tab"], action: || Box::new(NextBand) },
    Spec { command: Command::ToggleAnime, context: "Guide && !Search", group: "番組表", label: "アニメのみ切替", defaults: &["a"], action: || Box::new(ToggleAnime) },
    Spec { command: Command::OpenSearch, context: "Guide && !Search", group: "番組表", label: "番組を検索", defaults: &["/"], action: || Box::new(OpenSearch) },
    // キャプチャ
    Spec { command: Command::PrevFrame, context: "Capture && !Search", group: "キャプチャ", label: "前のフレーム", defaults: &["left"], action: || Box::new(PrevFrame) },
    Spec { command: Command::NextFrame, context: "Capture && !Search", group: "キャプチャ", label: "次のフレーム", defaults: &["right"], action: || Box::new(NextFrame) },
    Spec { command: Command::BackSecond, context: "Capture && !Search", group: "キャプチャ", label: "1秒戻る", defaults: &["pageup"], action: || Box::new(BackSecond) },
    Spec { command: Command::ForwardSecond, context: "Capture && !Search", group: "キャプチャ", label: "1秒進む", defaults: &["pagedown"], action: || Box::new(ForwardSecond) },
    Spec { command: Command::SaveFrame, context: "Capture && !Search", group: "キャプチャ", label: "フレームを保存", defaults: &["enter"], action: || Box::new(SaveFrame) },
    Spec { command: Command::CopyFrame, context: "Capture && !Search", group: "キャプチャ", label: "コピーのみ", defaults: &[], action: || Box::new(CopyFrame) },
    Spec { command: Command::CloseCapture, context: "Capture && !Search", group: "キャプチャ", label: "キャプチャを閉じる", defaults: &["escape"], action: || Box::new(CloseCapture) },
];

pub fn spec(command: Command) -> &'static Spec {
    COMMANDS.iter().find(|s| s.command == command).expect("every Command is in COMMANDS")
}

/// Shortcut-capable commands for every extension the running plugins registered.
pub fn plugin_commands(host: Option<&Host>) -> Vec<PluginCommand> {
    let Some(host) = host else { return Vec::new() };
    let mut out = Vec::new();
    for manifest in host.manifests() {
        for ext in host.extensions(&manifest.id) {
            let (context, context_label) = plugin_context(ext.world);
            let label = match ext.world {
                World::Sink | World::Command => ext.label.clone(),
                World::Processor | World::Enricher | World::Overlay | World::Panel | World::Chapter => format!("{} を切替", ext.label),
            };
            out.push(PluginCommand {
                step: StepRef {
                    plugin: manifest.id.clone(),
                    extension: ext.id.clone(),
                },
                plugin_name: manifest.name.clone(),
                label,
                world: ext.world,
                defaults: ext.hotkeys.clone(),
                context,
                context_label,
            });
        }
    }
    out
}

fn plugin_context(world: World) -> (&'static str, &'static str) {
    match world {
        World::Sink | World::Processor | World::Enricher => ("Capture && !Search", "キャプチャ"),
        World::Command | World::Overlay | World::Panel | World::Chapter => ("Player && !Search", "再生"),
    }
}

fn plugin_action(world: World, step: StepRef) -> Box<dyn Action> {
    match world {
        World::Sink => Box::new(SendToSink { step }),
        World::Command => Box::new(RunPluginCommand { step }),
        World::Processor | World::Enricher | World::Overlay | World::Panel | World::Chapter => Box::new(TogglePluginStep { step }),
    }
}

/// The active key strings for `command`: override if present in `settings.keys`, else defaults.
pub fn effective_keys(settings: &Settings, command: Command) -> Vec<String> {
    match settings.keys.get(&command) {
        Some(keys) => keys.clone(),
        None => spec(command).defaults.iter().map(|s| (*s).to_owned()).collect(),
    }
}

/// The active key strings for a plugin extension: the user's, else the `defaults` it registered.
pub fn effective_plugin_keys(settings: &Settings, step: &StepRef, defaults: &[String]) -> Vec<String> {
    settings.plugin_keys.get(step).cloned().unwrap_or_else(|| defaults.to_vec())
}

/// The shortcuts `step`'s plugin registered it with, if it runs.
pub fn plugin_defaults(host: Option<&Host>, step: &StepRef) -> Vec<String> {
    host.and_then(|h| h.extension(step)).map(|e| e.hotkeys).unwrap_or_default()
}

/// Whether `command` currently differs from its default bindings.
pub fn is_overridden(settings: &Settings, command: Command) -> bool {
    let defaults: Vec<&str> = spec(command).defaults.to_vec();
    match settings.keys.get(&command) {
        None => false,
        Some(keys) => keys.len() != defaults.len() || keys.iter().zip(defaults).any(|(a, b)| a != b),
    }
}

/// Sets `command`'s keys, removing the override entry if it matches the defaults.
pub fn set_keys(settings: &mut Settings, command: Command, keys: Vec<String>) {
    let defaults = spec(command).defaults;
    if keys.len() == defaults.len() && keys.iter().zip(defaults).all(|(a, b)| a == *b) {
        settings.keys.remove(&command);
    } else {
        settings.keys.insert(command, keys);
    }
}

/// Sets a plugin extension's keys, removing the entry when they match its `defaults` (an
/// empty list unbinds a command that has defaults).
pub fn set_plugin_keys(settings: &mut Settings, step: StepRef, keys: Vec<String>, defaults: &[String]) {
    if keys == defaults {
        settings.plugin_keys.remove(&step);
    } else {
        settings.plugin_keys.insert(step, keys);
    }
}

/// Formats a stored keystroke string in platform notation using GPUI's own display rules.
pub fn format_key(raw: &str, os: OperatingSystem) -> String {
    match Keystroke::parse_with_os(raw, os) {
        Ok(ks) => ks.display(os).to_string(),
        Err(_) => raw.to_owned(),
    }
}

/// Normalizes a single keystroke string for conflict comparison. Returns `None` if unparsable.
fn normalize_key(raw: &str, os: OperatingSystem) -> Option<String> {
    Keystroke::parse_with_os(raw, os).ok().map(|ks| ks.unparse(os))
}

type ConflictEntry = (BindingTarget, String, String);
type KeymapSnapshot = (Vec<(Command, Vec<String>)>, Vec<(StepRef, World, Vec<String>)>);

/// Returns built-in and plugin commands conflicting with each other on the same key in the same
/// context. Keyed by `BindingTarget`, value is `(raw_key, other_target_labels)`.
pub fn conflicts(
    settings: &Settings,
    host: Option<&Host>,
    os: OperatingSystem,
) -> HashMap<BindingTarget, Vec<(String, Vec<String>)>> {
    let mut by_ctx_key: BTreeMap<(&'static str, String), Vec<ConflictEntry>> = BTreeMap::new();
    for s in COMMANDS {
        let target = BindingTarget::Command(s.command);
        for raw in effective_keys(settings, s.command) {
            if let Some(norm) = normalize_key(&raw, os) {
                let entry = by_ctx_key.entry((s.context, norm)).or_default();
                if !entry.iter().any(|(t, _, _)| *t == target) {
                    entry.push((target.clone(), s.label.to_owned(), raw));
                }
            }
        }
    }
    for pc in plugin_commands(host) {
        let target = BindingTarget::Plugin(pc.step.clone());
        for raw in effective_plugin_keys(settings, &pc.step, &pc.defaults) {
            if let Some(norm) = normalize_key(&raw, os) {
                let entry = by_ctx_key.entry((pc.context, norm)).or_default();
                if !entry.iter().any(|(t, _, _)| *t == target) {
                    entry.push((target.clone(), pc.label.clone(), raw));
                }
            }
        }
    }

    let mut out: HashMap<BindingTarget, Vec<(String, Vec<String>)>> = HashMap::new();
    for list in by_ctx_key.into_values() {
        if list.len() < 2 {
            continue;
        }
        for (target, _, raw) in &list {
            let others: Vec<String> = list
                .iter()
                .filter(|(t, _, _)| t != target)
                .map(|(_, label, _)| label.clone())
                .collect();
            out.entry(target.clone()).or_default().push((raw.clone(), others));
        }
    }
    out
}

/// Fixed non-rebindable bindings for text editing, search navigation, and dialog controls.
fn fixed_bindings() -> Vec<KeyBinding> {
    let is_mac = cfg!(target_os = "macos");
    let (select_all, copy, cut, paste) = if is_mac {
        ("cmd-a", "cmd-c", "cmd-x", "cmd-v")
    } else {
        ("ctrl-a", "ctrl-c", "ctrl-x", "ctrl-v")
    };
    let mut bindings = vec![
        KeyBinding::new("escape", settings::CloseSettings, Some("SettingsWindow")),
        KeyBinding::new("enter", setup::Start, Some("Setup")),
        KeyBinding::new("enter", SearchNext, Some("Guide && Search")),
        KeyBinding::new("escape", CloseSearch, Some("Guide && Search")),
        KeyBinding::new("backspace", search::Backspace, Some("Search")),
        KeyBinding::new("delete", search::Delete, Some("Search")),
        KeyBinding::new("left", search::Left, Some("Search")),
        KeyBinding::new("right", search::Right, Some("Search")),
        KeyBinding::new("home", search::Home, Some("Search")),
        KeyBinding::new("end", search::End, Some("Search")),
        KeyBinding::new("shift-left", search::SelectLeft, Some("Search")),
        KeyBinding::new("shift-right", search::SelectRight, Some("Search")),
        KeyBinding::new("shift-home", search::SelectHome, Some("Search")),
        KeyBinding::new("shift-end", search::SelectEnd, Some("Search")),
        KeyBinding::new(select_all, search::SelectAll, Some("Search")),
        KeyBinding::new(copy, search::Copy, Some("Search")),
        KeyBinding::new(cut, search::Cut, Some("Search")),
        KeyBinding::new(paste, search::Paste, Some("Search")),
    ];
    if is_mac {
        bindings.extend([
            KeyBinding::new("cmd-left", search::Home, Some("Search")),
            KeyBinding::new("cmd-right", search::End, Some("Search")),
            KeyBinding::new("shift-cmd-left", search::SelectHome, Some("Search")),
            KeyBinding::new("shift-cmd-right", search::SelectEnd, Some("Search")),
        ]);
    }
    bindings
}

/// Builds GPUI `KeyBinding`s from `settings` and installed `host` plugins, skipping any stored
/// keystroke that fails to parse.
pub fn bindings(settings: &Settings, host: Option<&Host>, cx: &App) -> Vec<KeyBinding> {
    let mut out = Vec::new();
    for s in COMMANDS {
        let pred = KeyBindingContextPredicate::parse(s.context).ok().map(Rc::new);
        for raw in effective_keys(settings, s.command) {
            match KeyBinding::load(&raw, (s.action)(), pred.clone(), false, None, cx) {
                Ok(binding) => out.push(binding),
                Err(e) => eprintln!("marin: skipping invalid keystroke {raw:?} for {:?}: {e}", s.command),
            }
        }
    }
    for pc in plugin_commands(host) {
        let pred = KeyBindingContextPredicate::parse(pc.context).ok().map(Rc::new);
        for raw in effective_plugin_keys(settings, &pc.step, &pc.defaults) {
            match KeyBinding::load(&raw, plugin_action(pc.world, pc.step.clone()), pred.clone(), false, None, cx) {
                Ok(binding) => out.push(binding),
                Err(e) => eprintln!("marin: skipping invalid keystroke {raw:?} for {}: {e}", pc.step),
            }
        }
    }
    out
}

/// Snapshot of the effective user keymap used to avoid rebinding on unrelated `Prefs` changes.
fn snapshot(settings: &Settings, host: Option<&Host>) -> KeymapSnapshot {
    let cmds = COMMANDS.iter().map(|s| (s.command, effective_keys(settings, s.command))).collect();
    let plugs = plugin_commands(host)
        .into_iter()
        .map(|pc| {
            let keys = effective_plugin_keys(settings, &pc.step, &pc.defaults);
            (pc.step, pc.world, keys)
        })
        .collect();
    (cmds, plugs)
}

fn apply(settings: &Settings, host: Option<&Host>, cx: &mut App) {
    cx.clear_key_bindings();
    let mut all = fixed_bindings();
    all.extend(bindings(settings, host, cx));
    cx.bind_keys(all);
}

/// Binds the initial keymap and observes both `Prefs` and `Plugins` so shortcut changes or newly
/// loaded/uninstalled plugins apply immediately.
pub fn install(cx: &mut App) {
    let initial = prefs::get(cx).clone();
    let host = plugins::host(cx);
    apply(&initial, host.as_deref(), cx);
    let last = std::rc::Rc::new(std::cell::RefCell::new(snapshot(&initial, host.as_deref())));

    let refresh = {
        let last = last.clone();
        move |cx: &mut App| {
            let host = plugins::host(cx);
            let current = snapshot(prefs::get(cx), host.as_deref());
            let mut prev = last.borrow_mut();
            if current != *prev {
                *prev = current;
                drop(prev);
                let settings = prefs::get(cx).clone();
                apply(&settings, host.as_deref(), cx);
            }
        }
    };

    let refresh_plugins = refresh.clone();
    cx.observe_global::<Prefs>(refresh).detach();
    cx.observe_global::<Plugins>(refresh_plugins).detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_entries(settings: &Settings, os: OperatingSystem) -> Vec<(Command, &'static str, String)> {
        let mut out = Vec::new();
        for s in COMMANDS {
            for raw in effective_keys(settings, s.command) {
                if Keystroke::parse_with_os(&raw, os).is_ok() {
                    out.push((s.command, s.context, raw));
                }
            }
        }
        out
    }

    #[test]
    fn defaults_cover_all_commands_without_conflicts() {
        let settings = Settings::default();
        let os = OperatingSystem::Mac;
        let entries = valid_entries(&settings, os);
        assert_eq!(entries.len(), COMMANDS.iter().map(|s| s.defaults.len()).sum::<usize>());
        assert!(conflicts(&settings, None, os).is_empty());
        assert_eq!(effective_keys(&settings, Command::Capture), vec!["c"]);
        assert_eq!(effective_keys(&settings, Command::ToggleRecording), vec!["r"]);
        assert_eq!(effective_keys(&settings, Command::CloseGuide), vec!["g", "escape"]);
        assert_eq!(effective_keys(&settings, Command::ClosePanel), vec!["escape"]);
        assert_eq!(effective_keys(&settings, Command::CloseCapture), vec!["escape"]);
    }

    #[test]
    fn player_defaults_for_files_library_info_and_chapters_do_not_conflict() {
        let settings = Settings::default();
        for os in [OperatingSystem::Mac, OperatingSystem::Windows, OperatingSystem::Linux] {
            assert!(conflicts(&settings, None, os).is_empty(), "{os:?}");
            let player: Vec<_> = valid_entries(&settings, os).into_iter().filter(|(_, ctx, _)| *ctx == "Player && !Search").collect();
            for command in [Command::OpenFile, Command::OpenLibrary, Command::ToggleProgramInfo, Command::PrevChapter, Command::NextChapter] {
                assert!(player.iter().any(|(c, _, _)| *c == command), "{command:?} has a valid Player binding on {os:?}");
            }
        }
        assert_eq!(effective_keys(&settings, Command::OpenFile), vec!["secondary-o"]);
        assert_eq!(normalize_key("secondary-o", OperatingSystem::Mac), normalize_key("cmd-o", OperatingSystem::Mac));
        assert_eq!(normalize_key("secondary-o", OperatingSystem::Windows), normalize_key("ctrl-o", OperatingSystem::Windows));
        assert_eq!(effective_keys(&settings, Command::OpenLibrary), vec!["l"]);
        assert_eq!(effective_keys(&settings, Command::ToggleProgramInfo), vec!["i"]);
        assert_eq!(effective_keys(&settings, Command::PrevChapter), vec!["["]);
        assert_eq!(effective_keys(&settings, Command::NextChapter), vec!["]"]);
    }

    #[test]
    fn overrides_and_unbinding() {
        let mut settings = Settings::default();
        set_keys(&mut settings, Command::Capture, vec!["k".into()]);
        assert_eq!(effective_keys(&settings, Command::Capture), vec!["k"]);
        assert!(is_overridden(&settings, Command::Capture));

        // Empty vec means unbound.
        set_keys(&mut settings, Command::Capture, vec![]);
        assert!(effective_keys(&settings, Command::Capture).is_empty());
        assert!(is_overridden(&settings, Command::Capture));

        // Setting back to default removes the override entry.
        set_keys(&mut settings, Command::Capture, vec!["c".into()]);
        assert!(!settings.keys.contains_key(&Command::Capture));
        assert!(!is_overridden(&settings, Command::Capture));
    }

    #[test]
    fn plugin_keys_round_trip_and_clear_when_empty() {
        let mut settings = Settings::default();
        let step: StepRef = "dev.marin.eagle-sink/add-from-path".parse().unwrap();
        assert!(effective_plugin_keys(&settings, &step, &[]).is_empty());

        set_plugin_keys(&mut settings, step.clone(), vec!["e".into()], &[]);
        assert_eq!(effective_plugin_keys(&settings, &step, &[]), vec!["e"]);

        let json = serde_json::to_string(&settings).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(effective_plugin_keys(&loaded, &step, &[]), vec!["e"]);

        set_plugin_keys(&mut settings, step.clone(), vec![], &[]);
        assert!(!settings.plugin_keys.contains_key(&step));
        // With defaults, the defaults are not stored and an empty list unbinds.
        let defaults = vec!["mod+k".to_string()];
        assert_eq!(effective_plugin_keys(&settings, &step, &defaults), defaults);
        set_plugin_keys(&mut settings, step.clone(), vec![], &defaults);
        assert!(effective_plugin_keys(&settings, &step, &defaults).is_empty());
        set_plugin_keys(&mut settings, step.clone(), defaults.clone(), &defaults);
        assert!(!settings.plugin_keys.contains_key(&step));
    }

    #[test]
    fn detects_conflicts_only_in_same_context() {
        let mut settings = Settings::default();
        // Bind Capture to "g" in Player, which conflicts with OpenGuide in Player.
        set_keys(&mut settings, Command::Capture, vec!["g".into()]);
        let c = conflicts(&settings, None, OperatingSystem::Mac);
        assert!(c.contains_key(&BindingTarget::Command(Command::Capture)));
        assert!(c.contains_key(&BindingTarget::Command(Command::OpenGuide)));
        // CloseGuide also uses "g" but in "Guide && !Search", so it must NOT conflict.
        assert!(!c.contains_key(&BindingTarget::Command(Command::CloseGuide)));
    }

    #[test]
    fn invalid_stored_keystroke_is_skipped_without_panicking() {
        let mut settings = Settings::default();
        set_keys(&mut settings, Command::Capture, vec!["not-a-valid-mod-keystroke---".into(), "x".into()]);
        let entries = valid_entries(&settings, OperatingSystem::Mac);
        let capture_keys: Vec<_> = entries.iter().filter(|(c, _, _)| *c == Command::Capture).map(|(_, _, k)| k.as_str()).collect();
        assert_eq!(capture_keys, vec!["x"]);
    }

    #[test]
    fn settings_json_without_keys_loads_with_empty_overrides() {
        let loaded: Settings = serde_json::from_str(r#"{"format":"png"}"#).unwrap();
        assert!(loaded.keys.is_empty());
        assert!(loaded.plugin_keys.is_empty());
        assert_eq!(effective_keys(&loaded, Command::TogglePause), vec!["space"]);
    }

    #[test]
    fn plugin_shortcuts_detect_conflicts_against_builtins_in_matching_context() {
        let root = std::env::temp_dir().join(format!("marin-keymap-plugin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let plugins_dir = root.join("plugins");
        let write = |dir: &str, manifest: &str, main: &str| {
            let d = plugins_dir.join(dir);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("manifest.json"), manifest).unwrap();
            std::fs::write(d.join("main.js"), main).unwrap();
        };
        write(
            "eagle",
            r#"{"id": "dev.test.eagle", "name": "Send to Eagle", "version": "0.1.0", "minAppVersion": "0.1.0", "permissions": {"capture": true}}"#,
            r#"import { Plugin } from "marin";
export default class extends Plugin { onload() { this.addSink({ id: "send", name: "Eagleに送信", send() {} }); } }"#,
        );
        write(
            "hud",
            r#"{"id": "dev.test.hud", "name": "番組HUD", "version": "0.1.0", "minAppVersion": "0.1.0"}"#,
            r#"import { Plugin } from "marin";
export default class extends Plugin {
  onload() {
    this.addOverlay({ id: "hud", name: "番組HUD", render: () => [] });
    this.addCommand({ id: "copy-title", name: "番組名をコピー", hotkeys: ["mod+shift+c"], callback() {} });
    this.addChapterProvider({ id: "chap", name: "チャプター", provide: () => [] });
  }
}"#,
        );

        let (host, errs) = Host::load(marin_plugin_host::HostConfig::new(plugins_dir, root.join("data"))).unwrap();
        assert!(errs.is_empty(), "{errs:?}");
        for id in ["dev.test.eagle", "dev.test.hud"] {
            host.enable(&id.to_string().try_into().unwrap()).unwrap();
        }

        let cmds = plugin_commands(Some(&host));
        assert_eq!(cmds.len(), 4);
        let by_step = |s: &str| cmds.iter().find(|c| c.step.to_string() == s).unwrap();
        assert_eq!((by_step("dev.test.eagle/send").world, by_step("dev.test.eagle/send").context), (World::Sink, "Capture && !Search"));
        assert_eq!((by_step("dev.test.hud/copy-title").world, by_step("dev.test.hud/copy-title").context), (World::Command, "Player && !Search"));
        assert_eq!(by_step("dev.test.hud/copy-title").label, "番組名をコピー");
        assert_eq!(by_step("dev.test.hud/chap").label, "チャプター を切替");
        assert_eq!(by_step("dev.test.hud/copy-title").defaults, ["mod+shift+c"]);
        assert_eq!(plugin_action(World::Command, by_step("dev.test.hud/copy-title").step.clone()).name(), RunPluginCommand { step: by_step("dev.test.hud/copy-title").step.clone() }.name());

        let eagle_step: StepRef = "dev.test.eagle/send".parse().unwrap();
        let hud_step: StepRef = "dev.test.hud/hud".parse().unwrap();

        let mut settings = Settings::default();
        // "enter" conflicts with SaveFrame in "Capture && !Search".
        set_plugin_keys(&mut settings, eagle_step.clone(), vec!["enter".into()], &[]);
        // "e" in Player does NOT conflict with anything in Capture.
        set_plugin_keys(&mut settings, hud_step.clone(), vec!["e".into()], &[]);

        let c = conflicts(&settings, Some(&host), OperatingSystem::Mac);
        assert!(c.contains_key(&BindingTarget::Plugin(eagle_step)));
        assert!(c.contains_key(&BindingTarget::Command(Command::SaveFrame)));
        assert!(!c.contains_key(&BindingTarget::Plugin(hud_step)));

        let _ = std::fs::remove_dir_all(&root);
    }
}
