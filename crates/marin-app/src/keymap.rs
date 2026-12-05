//! User-configurable keyboard shortcuts: one registry table (`COMMANDS`) for every user-facing
//! command, fallible keystroke loading, conflict detection within each key context, and app-level
//! rebinding when `Prefs` changes.
//!
//! Fixed editing and dialog bindings (text backspace/paste, guide search Enter/Esc, settings Esc,
//! setup Enter) stay out of `COMMANDS` so users cannot lock themselves out of text fields or
//! modals.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, OperatingSystem};
use serde::{Deserialize, Serialize};

use crate::prefs::{self, Prefs};
use crate::state::Settings;
use crate::{
    BackSecond, Capture, CloseCapture, CloseGuide, ClosePanel, CloseSearch, ForwardSecond, GuideDown, GuideLeft, GuideNow, GuidePageDown,
    GuidePageUp, GuideRight, GuideUp, NextBand, NextChannel, NextFrame, OpenGuide, OpenSearch, PrevChannel, PrevFrame, SaveFrame, SearchNext,
    ToggleAnime, TogglePause, search, settings, setup,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Command {
    TogglePause,
    PrevChannel,
    NextChannel,
    Capture,
    OpenGuide,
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
    CloseCapture,
}

pub struct Spec {
    pub command: Command,
    pub context: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub defaults: &'static [&'static str],
    pub action: fn() -> Box<dyn Action>,
}

/// Ordered list of display groups shown in the settings window.
pub const GROUPS: &[&str] = &["再生", "番組表", "キャプチャ"];

/// Single source of truth for every user-rebindable shortcut.
pub const COMMANDS: &[Spec] = &[
    // 再生
    Spec { command: Command::TogglePause, context: "Player", group: "再生", label: "再生 / 一時停止", defaults: &["space"], action: || Box::new(TogglePause) },
    Spec { command: Command::PrevChannel, context: "Player", group: "再生", label: "前のチャンネル", defaults: &["up"], action: || Box::new(PrevChannel) },
    Spec { command: Command::NextChannel, context: "Player", group: "再生", label: "次のチャンネル", defaults: &["down"], action: || Box::new(NextChannel) },
    Spec { command: Command::Capture, context: "Player", group: "再生", label: "キャプチャを開く", defaults: &["c"], action: || Box::new(Capture) },
    Spec { command: Command::OpenGuide, context: "Player", group: "再生", label: "番組表を開く", defaults: &["g"], action: || Box::new(OpenGuide) },
    Spec { command: Command::ClosePanel, context: "Player", group: "再生", label: "パネルを閉じる", defaults: &["escape"], action: || Box::new(ClosePanel) },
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
    Spec { command: Command::CloseCapture, context: "Capture && !Search", group: "キャプチャ", label: "キャプチャを閉じる", defaults: &["escape"], action: || Box::new(CloseCapture) },
];

pub fn spec(command: Command) -> &'static Spec {
    COMMANDS.iter().find(|s| s.command == command).expect("every Command is in COMMANDS")
}

/// The active key strings for `command`: override if present in `settings.keys`, else defaults.
pub fn effective_keys(settings: &Settings, command: Command) -> Vec<String> {
    match settings.keys.get(&command) {
        Some(keys) => keys.clone(),
        None => spec(command).defaults.iter().map(|s| (*s).to_owned()).collect(),
    }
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

/// Returns commands conflicting with each other on the same key in the same context.
/// Keyed by `Command`, value is the list of `(raw_key, other_commands)` conflicts on that row.
pub fn conflicts(settings: &Settings, os: OperatingSystem) -> HashMap<Command, Vec<(String, Vec<Command>)>> {
    let mut by_ctx_key: BTreeMap<(&'static str, String), Vec<(Command, String)>> = BTreeMap::new();
    for s in COMMANDS {
        for raw in effective_keys(settings, s.command) {
            if let Some(norm) = normalize_key(&raw, os) {
                let entry = by_ctx_key.entry((s.context, norm)).or_default();
                if !entry.iter().any(|(c, _)| *c == s.command) {
                    entry.push((s.command, raw));
                }
            }
        }
    }
    let mut out: HashMap<Command, Vec<(String, Vec<Command>)>> = HashMap::new();
    for list in by_ctx_key.into_values() {
        if list.len() < 2 {
            continue;
        }
        for (cmd, raw) in &list {
            let others: Vec<Command> = list.iter().filter(|(c, _)| c != cmd).map(|(c, _)| *c).collect();
            out.entry(*cmd).or_default().push((raw.clone(), others));
        }
    }
    out
}

/// Fixed non-rebindable bindings for text editing, search navigation, and dialog controls.
fn fixed_bindings() -> Vec<KeyBinding> {
    let paste = if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" };
    vec![
        KeyBinding::new("escape", settings::CloseSettings, Some("SettingsWindow")),
        KeyBinding::new("enter", setup::Start, Some("Setup")),
        KeyBinding::new("enter", SearchNext, Some("Guide && Search")),
        KeyBinding::new("escape", CloseSearch, Some("Guide && Search")),
        KeyBinding::new("backspace", search::Backspace, Some("Search")),
        KeyBinding::new(paste, search::Paste, Some("Search")),
    ]
}

/// Builds GPUI `KeyBinding`s from `settings`, skipping any stored keystroke that fails to parse.
pub fn bindings(settings: &Settings, cx: &App) -> Vec<KeyBinding> {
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
    out
}

/// Snapshot of the effective user keymap used to avoid rebinding on unrelated `Prefs` changes.
fn snapshot(settings: &Settings) -> Vec<(Command, Vec<String>)> {
    COMMANDS.iter().map(|s| (s.command, effective_keys(settings, s.command))).collect()
}

fn apply(settings: &Settings, cx: &mut App) {
    cx.clear_key_bindings();
    let mut all = fixed_bindings();
    all.extend(bindings(settings, cx));
    cx.bind_keys(all);
}

/// Binds the initial keymap and observes `Prefs` so future shortcut changes apply immediately.
pub fn install(cx: &mut App) {
    let initial = prefs::get(cx).clone();
    apply(&initial, cx);
    let mut last = snapshot(&initial);
    cx.observe_global::<Prefs>(move |cx| {
        let current = snapshot(prefs::get(cx));
        if current != last {
            last = current;
            let settings = prefs::get(cx).clone();
            apply(&settings, cx);
        }
    })
    .detach();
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
        assert!(conflicts(&settings, os).is_empty());
        assert_eq!(effective_keys(&settings, Command::Capture), vec!["c"]);
        assert_eq!(effective_keys(&settings, Command::CloseGuide), vec!["g", "escape"]);
        assert_eq!(effective_keys(&settings, Command::ClosePanel), vec!["escape"]);
        assert_eq!(effective_keys(&settings, Command::CloseCapture), vec!["escape"]);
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
    fn detects_conflicts_only_in_same_context() {
        let mut settings = Settings::default();
        // Bind Capture to "g" in Player, which conflicts with OpenGuide in Player.
        set_keys(&mut settings, Command::Capture, vec!["g".into()]);
        let c = conflicts(&settings, OperatingSystem::Mac);
        assert!(c.contains_key(&Command::Capture));
        assert!(c.contains_key(&Command::OpenGuide));
        // CloseGuide also uses "g" but in "Guide && !Search", so it must NOT conflict.
        assert!(!c.contains_key(&Command::CloseGuide));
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
        assert_eq!(effective_keys(&loaded, Command::TogglePause), vec!["space"]);
    }
}
