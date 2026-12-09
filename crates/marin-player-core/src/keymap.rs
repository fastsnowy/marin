//! User-configurable keyboard shortcuts: one registry table (`COMMANDS`) for every built-in
//! command plus dynamically discovered commands for every installed plugin extension (a sink
//! sends, a command runs, any other extension toggles), and conflict detection within each key
//! context.
//!
//! Player shortcuts apply in `Player && !Search`, so typing in a plugin panel's text field never
//! pauses the video or opens the capture picker.
//!
//! Fixed editing and dialog bindings stay out of `COMMANDS` so users cannot lock themselves out
//! of text fields or modals.

use std::collections::{BTreeMap, HashMap};

#[cfg(feature = "legacy-plugins")]
use marin_plugin_host::{Host, StepRef, World};

pub use crate::command::Command;
use crate::state::Settings;

/// The host OS whose modifier spelling and key labels keystroke strings follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub platform: bool,
    pub function: bool,
}

/// A parsed keystroke string such as `secondary-shift-o`, following GPUI's keystroke syntax.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Keystroke {
    pub modifiers: Modifiers,
    pub key: String,
}

impl Keystroke {
    /// Parses `[modifier-]*key`, resolving `secondary-` to `cmd` on macOS and `ctrl` elsewhere.
    pub fn parse(source: &str, os: Os) -> Option<Self> {
        let mut modifiers = Modifiers::default();
        let mut key = None;
        let mut components = source.split('-').peekable();
        while let Some(component) = components.next() {
            let is = |name: &str| component.eq_ignore_ascii_case(name);
            if is("ctrl") {
                modifiers.control = true;
            } else if is("alt") {
                modifiers.alt = true;
            } else if is("shift") {
                modifiers.shift = true;
            } else if is("fn") {
                modifiers.function = true;
            } else if is("secondary") {
                if os == Os::Mac {
                    modifiers.platform = true;
                } else {
                    modifiers.control = true;
                }
            } else if is("cmd") || is("super") || is("win") {
                modifiers.platform = true;
            } else if let Some(next) = components.peek() {
                if next.is_empty() && source.ends_with('-') {
                    key = Some("-".to_owned());
                    break;
                } else if next.len() > 1 && next.starts_with('>') {
                    key = Some(component.to_owned());
                    components.next();
                } else {
                    return None;
                }
            } else {
                if component.len() == 1 && component.as_bytes()[0].is_ascii_uppercase() {
                    modifiers.shift = true;
                }
                key = Some(component.to_ascii_lowercase());
            }
        }
        let key = key.or_else(|| {
            let take = |flag: &mut bool, name: &str| std::mem::take(flag).then(|| name.to_owned());
            take(&mut modifiers.shift, "shift")
                .or_else(|| take(&mut modifiers.control, "control"))
                .or_else(|| take(&mut modifiers.alt, "alt"))
                .or_else(|| take(&mut modifiers.platform, "platform"))
                .or_else(|| take(&mut modifiers.function, "function"))
        })?;
        Some(Keystroke { modifiers, key })
    }

    /// Serializes with `os`'s modifier spelling in a canonical order.
    pub fn unparse(&self, os: Os) -> String {
        let m = &self.modifiers;
        let mut out = String::new();
        if m.function {
            out.push_str("fn-");
        }
        if m.control {
            out.push_str("ctrl-");
        }
        if m.alt {
            out.push_str("alt-");
        }
        if m.platform {
            out.push_str(match os {
                Os::Mac => "cmd-",
                Os::Windows => "win-",
                Os::Linux => "super-",
            });
        }
        if m.shift {
            out.push_str("shift-");
        }
        out.push_str(&self.key);
        out
    }

    /// Formats with `os`'s key labels (`⌘⇧O` on macOS, `ctrl-shift-O` elsewhere).
    pub fn display(&self, os: Os) -> String {
        let m = &self.modifiers;
        let mac = os == Os::Mac;
        let mut out = String::new();
        if m.control {
            out.push_str(if mac { "^" } else { "ctrl-" });
        }
        if m.alt {
            out.push_str(if mac { "⌥" } else { "alt-" });
        }
        if m.platform {
            out.push_str(match os {
                Os::Mac => "⌘",
                Os::Windows => "⊞",
                Os::Linux => "❖",
            });
        }
        if m.shift {
            out.push_str(if mac { "⇧" } else { "shift-" });
        }
        let symbol = match self.key.as_str() {
            _ if !mac => None,
            "backspace" => Some('⌫'),
            "up" => Some('↑'),
            "down" => Some('↓'),
            "left" => Some('←'),
            "right" => Some('→'),
            "tab" => Some('⇥'),
            "escape" => Some('⎋'),
            "shift" => Some('⇧'),
            "control" => Some('⌃'),
            "alt" => Some('⌥'),
            "platform" => Some('⌘'),
            _ => None,
        };
        match symbol {
            Some(c) => out.push(c),
            None if self.key.len() == 1 => out.push(self.key.chars().next().unwrap().to_ascii_uppercase()),
            None => out.push_str(&self.key),
        }
        out
    }
}

/// Either a built-in command or an installed plugin extension shortcut target.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BindingTarget {
    Command(Command),
    #[cfg(feature = "legacy-plugins")]
    Plugin(StepRef),
    /// A command a TSX plugin registered (`Marin.registerCommand`). Not in builds with the legacy
    /// host, whose UI matches every target.
    #[cfg(not(feature = "legacy-plugins"))]
    PluginCommand { plugin: String, command: String },
}

/// A command a TSX plugin registered, as the keymap binds it: in the player's context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginBinding {
    pub plugin: String,
    pub command: String,
    pub label: String,
    /// The shortcuts the plugin registered it with, used until the user sets others.
    pub defaults: Vec<String>,
}

impl PluginBinding {
    #[cfg(not(feature = "legacy-plugins"))]
    pub fn target(&self) -> BindingTarget {
        BindingTarget::PluginCommand { plugin: self.plugin.clone(), command: self.command.clone() }
    }

    /// Where the user's shortcuts for it are kept in `Settings::plugin_command_keys`.
    pub fn settings_key(&self) -> String {
        format!("{}/{}", self.plugin, self.command)
    }
}

/// The context plugin commands run in.
pub const PLUGIN_COMMAND_CONTEXT: &str = "Player && !Search";

/// The active key strings for a plugin command: the user's, else the ones it registered.
pub fn effective_plugin_command_keys(settings: &Settings, binding: &PluginBinding) -> Vec<String> {
    settings.plugin_command_keys.get(&binding.settings_key()).cloned().unwrap_or_else(|| binding.defaults.clone())
}

/// Sets a plugin command's keys, removing the entry when they match its defaults.
pub fn set_plugin_command_keys(settings: &mut Settings, binding: &PluginBinding, keys: Vec<String>) {
    if keys == binding.defaults {
        settings.plugin_command_keys.remove(&binding.settings_key());
    } else {
        settings.plugin_command_keys.insert(binding.settings_key(), keys);
    }
}

#[cfg(not(feature = "legacy-plugins"))]
/// Plugin commands whose keys clash with a built-in player shortcut or another plugin command, as
/// [`conflicts`] reports them: `(raw_key, other_target_labels)` per target.
pub fn plugin_command_conflicts(
    settings: &Settings,
    bindings: &[PluginBinding],
    os: Os,
) -> HashMap<BindingTarget, Vec<(String, Vec<String>)>> {
    let mut by_key: BTreeMap<String, Vec<ConflictEntry>> = BTreeMap::new();
    for s in COMMANDS.iter().filter(|s| s.context == PLUGIN_COMMAND_CONTEXT) {
        for raw in effective_keys(settings, s.command) {
            if let Some(norm) = normalize_key(&raw, os) {
                by_key.entry(norm).or_default().push((BindingTarget::Command(s.command), s.label.to_owned(), raw));
            }
        }
    }
    for b in bindings {
        for raw in effective_plugin_command_keys(settings, b) {
            if let Some(norm) = normalize_key(&raw, os) {
                by_key.entry(norm).or_default().push((b.target(), b.label.clone(), raw));
            }
        }
    }
    let mut out: HashMap<BindingTarget, Vec<(String, Vec<String>)>> = HashMap::new();
    for list in by_key.into_values().filter(|l| l.len() > 1) {
        for (target, _, raw) in list.iter().filter(|(t, _, _)| matches!(t, BindingTarget::PluginCommand { .. })) {
            let others = list.iter().filter(|(t, _, _)| t != target).map(|(_, label, _)| label.clone()).collect();
            out.entry(target.clone()).or_default().push((raw.clone(), others));
        }
    }
    out
}

pub struct Spec {
    pub command: Command,
    pub context: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub defaults: &'static [&'static str],
}

/// A rebindable shortcut derived from an installed plugin extension.
#[cfg(feature = "legacy-plugins")]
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
    Spec { command: Command::TogglePause, context: "Player && !Search", group: "再生", label: "再生 / 一時停止", defaults: &["space"] },
    Spec { command: Command::PrevChannel, context: "Player && !Search", group: "再生", label: "前のチャンネル", defaults: &["up"] },
    Spec { command: Command::NextChannel, context: "Player && !Search", group: "再生", label: "次のチャンネル", defaults: &["down"] },
    Spec { command: Command::Capture, context: "Player && !Search", group: "再生", label: "キャプチャを開く", defaults: &["c"] },
    Spec { command: Command::ToggleRecording, context: "Player && !Search", group: "再生", label: "録画を開始/停止", defaults: &["r"] },
    Spec { command: Command::ToggleAlwaysOnTop, context: "Player && !Search", group: "再生", label: "最前面に固定", defaults: &["t"] },
    Spec { command: Command::OpenGuide, context: "Player && !Search", group: "再生", label: "番組表を開く", defaults: &["g"] },
    Spec { command: Command::OpenLibrary, context: "Player && !Search", group: "再生", label: "ライブラリを開く", defaults: &["l"] },
    Spec { command: Command::OpenFile, context: "Player && !Search", group: "再生", label: "TS ファイルを開く", defaults: &["secondary-o"] },
    Spec { command: Command::ToggleProgramInfo, context: "Player && !Search", group: "再生", label: "番組情報を表示", defaults: &["i"] },
    Spec { command: Command::PrevChapter, context: "Player && !Search", group: "再生", label: "前のチャプター", defaults: &["["] },
    Spec { command: Command::NextChapter, context: "Player && !Search", group: "再生", label: "次のチャプター", defaults: &["]"] },
    Spec { command: Command::ClosePanel, context: "Player && !Search", group: "再生", label: "パネルを閉じる", defaults: &["escape"] },
    // 番組表
    Spec { command: Command::CloseGuide, context: "Guide && !Search", group: "番組表", label: "番組表を閉じる", defaults: &["g", "escape"] },
    Spec { command: Command::GuideUp, context: "Guide && !Search", group: "番組表", label: "上に移動", defaults: &["up"] },
    Spec { command: Command::GuideDown, context: "Guide && !Search", group: "番組表", label: "下に移動", defaults: &["down"] },
    Spec { command: Command::GuidePageUp, context: "Guide && !Search", group: "番組表", label: "1ページ上へ", defaults: &["pageup"] },
    Spec { command: Command::GuidePageDown, context: "Guide && !Search", group: "番組表", label: "1ページ下へ", defaults: &["pagedown"] },
    Spec { command: Command::GuideLeft, context: "Guide && !Search", group: "番組表", label: "左に移動", defaults: &["left"] },
    Spec { command: Command::GuideRight, context: "Guide && !Search", group: "番組表", label: "右に移動", defaults: &["right"] },
    Spec { command: Command::GuideNow, context: "Guide && !Search", group: "番組表", label: "現在時刻に戻る", defaults: &["home"] },
    Spec { command: Command::NextBand, context: "Guide && !Search", group: "番組表", label: "放送波を切替", defaults: &["tab"] },
    Spec { command: Command::ToggleAnime, context: "Guide && !Search", group: "番組表", label: "アニメのみ切替", defaults: &["a"] },
    Spec { command: Command::OpenSearch, context: "Guide && !Search", group: "番組表", label: "番組を検索", defaults: &["/"] },
    // キャプチャ
    Spec { command: Command::PrevFrame, context: "Capture && !Search", group: "キャプチャ", label: "前のフレーム", defaults: &["left"] },
    Spec { command: Command::NextFrame, context: "Capture && !Search", group: "キャプチャ", label: "次のフレーム", defaults: &["right"] },
    Spec { command: Command::BackSecond, context: "Capture && !Search", group: "キャプチャ", label: "1秒戻る", defaults: &["pageup"] },
    Spec { command: Command::ForwardSecond, context: "Capture && !Search", group: "キャプチャ", label: "1秒進む", defaults: &["pagedown"] },
    Spec { command: Command::SaveFrame, context: "Capture && !Search", group: "キャプチャ", label: "フレームを保存", defaults: &["enter"] },
    Spec { command: Command::CopyFrame, context: "Capture && !Search", group: "キャプチャ", label: "コピーのみ", defaults: &[] },
    Spec { command: Command::CloseCapture, context: "Capture && !Search", group: "キャプチャ", label: "キャプチャを閉じる", defaults: &["escape"] },
];
pub fn spec(command: Command) -> &'static Spec {
    COMMANDS.iter().find(|s| s.command == command).expect("every Command is in COMMANDS")
}

/// Shortcut-capable commands for every extension the running plugins registered.
#[cfg(feature = "legacy-plugins")]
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

#[cfg(feature = "legacy-plugins")]
fn plugin_context(world: World) -> (&'static str, &'static str) {
    match world {
        World::Sink | World::Processor | World::Enricher => ("Capture && !Search", "キャプチャ"),
        World::Command | World::Overlay | World::Panel | World::Chapter => ("Player && !Search", "再生"),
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
#[cfg(feature = "legacy-plugins")]
pub fn effective_plugin_keys(settings: &Settings, step: &StepRef, defaults: &[String]) -> Vec<String> {
    settings.plugin_keys.get(step).cloned().unwrap_or_else(|| defaults.to_vec())
}

/// The shortcuts `step`'s plugin registered it with, if it runs.
#[cfg(feature = "legacy-plugins")]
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
#[cfg(feature = "legacy-plugins")]
pub fn set_plugin_keys(settings: &mut Settings, step: StepRef, keys: Vec<String>, defaults: &[String]) {
    if keys == defaults {
        settings.plugin_keys.remove(&step);
    } else {
        settings.plugin_keys.insert(step, keys);
    }
}

/// Formats a stored keystroke string in platform notation .
pub fn format_key(raw: &str, os: Os) -> String {
    match Keystroke::parse(raw, os) {
        Some(ks) => ks.display(os),
        None => raw.to_owned(),
    }
}

/// Normalizes a single keystroke string for conflict comparison. Returns `None` if unparsable.
pub fn normalize_key(raw: &str, os: Os) -> Option<String> {
    Keystroke::parse(raw, os).map(|ks| ks.unparse(os))
}

type ConflictEntry = (BindingTarget, String, String);
#[cfg(feature = "legacy-plugins")]
pub type KeymapSnapshot = (Vec<(Command, Vec<String>)>, Vec<(StepRef, World, Vec<String>)>);
#[cfg(not(feature = "legacy-plugins"))]
pub type KeymapSnapshot = Vec<(Command, Vec<String>)>;

/// Returns built-in and plugin commands conflicting with each other on the same key in the same
/// context. Keyed by `BindingTarget`, value is `(raw_key, other_target_labels)`.
pub fn conflicts(
    settings: &Settings,
    #[cfg(feature = "legacy-plugins")] host: Option<&Host>,
    os: Os,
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
    #[cfg(feature = "legacy-plugins")]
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

/// Snapshot of the effective user keymap used to avoid rebinding on unrelated `Prefs` changes.
pub fn snapshot(settings: &Settings, #[cfg(feature = "legacy-plugins")] host: Option<&Host>) -> KeymapSnapshot {
    let cmds = COMMANDS.iter().map(|s| (s.command, effective_keys(settings, s.command))).collect();
    #[cfg(feature = "legacy-plugins")]
    {
        let plugs = plugin_commands(host)
            .into_iter()
            .map(|pc| {
                let keys = effective_plugin_keys(settings, &pc.step, &pc.defaults);
                (pc.step, pc.world, keys)
            })
            .collect();
        (cmds, plugs)
    }
    #[cfg(not(feature = "legacy-plugins"))]
    cmds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(feature = "legacy-plugins"))]
    #[test]
    fn plugin_commands_keep_their_defaults_until_the_user_rebinds_them_and_report_clashes() {
        let mut settings = Settings::default();
        let greet = PluginBinding { plugin: "dev.marin.hello".into(), command: "hello.greet".into(), label: "あいさつする".into(), defaults: vec!["secondary-shift-h".into()] };
        let clash = PluginBinding { plugin: "dev.example.x".into(), command: "x".into(), label: "X".into(), defaults: vec!["space".into()] };
        assert_eq!(effective_plugin_command_keys(&settings, &greet), vec!["secondary-shift-h"]);
        set_plugin_command_keys(&mut settings, &greet, vec!["h".into()]);
        assert_eq!(settings.plugin_command_keys.get("dev.marin.hello/hello.greet"), Some(&vec!["h".to_owned()]));
        assert_eq!(effective_plugin_command_keys(&settings, &greet), vec!["h"]);
        set_plugin_command_keys(&mut settings, &greet, vec!["secondary-shift-h".into()]);
        assert!(settings.plugin_command_keys.is_empty());
        let conflicts = plugin_command_conflicts(&settings, &[greet.clone(), clash.clone()], Os::Mac);
        assert_eq!(conflicts.get(&clash.target()), Some(&vec![("space".to_owned(), vec!["再生 / 一時停止".to_owned()])]));
        assert!(!conflicts.contains_key(&greet.target()));
    }

    #[test]
    fn keystrokes_parse_normalize_and_display_per_os() {
        assert_eq!(normalize_key("shift-cmd-k", Os::Mac).as_deref(), Some("cmd-shift-k"));
        assert_eq!(normalize_key("K", Os::Mac).as_deref(), Some("shift-k"));
        assert_eq!(normalize_key("Enter", Os::Windows).as_deref(), Some("enter"));
        assert_eq!(normalize_key("ctrl--", Os::Linux).as_deref(), Some("ctrl--"));
        assert_eq!(normalize_key("shift", Os::Mac).as_deref(), Some("shift"));
        assert_eq!(normalize_key("secondary-o", Os::Linux).as_deref(), Some("ctrl-o"));
        assert_eq!(normalize_key("a-b", Os::Mac), None);
        assert_eq!(format_key("secondary-shift-o", Os::Mac), "⌘⇧O");
        assert_eq!(format_key("secondary-shift-o", Os::Windows), "ctrl-shift-O");
        assert_eq!(format_key("left", Os::Mac), "←");
        assert_eq!(format_key("pageup", Os::Mac), "pageup");
        assert_eq!(format_key("a-b", Os::Mac), "a-b");
    }

    fn builtin_conflicts(settings: &Settings, os: Os) -> HashMap<BindingTarget, Vec<(String, Vec<String>)>> {
        #[cfg(feature = "legacy-plugins")]
        return conflicts(settings, None, os);
        #[cfg(not(feature = "legacy-plugins"))]
        conflicts(settings, os)
    }

    fn valid_entries(settings: &Settings, os: Os) -> Vec<(Command, &'static str, String)> {
        let mut out = Vec::new();
        for s in COMMANDS {
            for raw in effective_keys(settings, s.command) {
                if Keystroke::parse(&raw, os).is_some() {
                    out.push((s.command, s.context, raw));
                }
            }
        }
        out
    }

    #[test]
    fn defaults_cover_all_commands_without_conflicts() {
        let settings = Settings::default();
        let os = Os::Mac;
        let entries = valid_entries(&settings, os);
        assert_eq!(entries.len(), COMMANDS.iter().map(|s| s.defaults.len()).sum::<usize>());
        assert!(builtin_conflicts(&settings, os).is_empty());
        assert_eq!(effective_keys(&settings, Command::Capture), vec!["c"]);
        assert_eq!(effective_keys(&settings, Command::ToggleRecording), vec!["r"]);
        assert_eq!(effective_keys(&settings, Command::CloseGuide), vec!["g", "escape"]);
        assert_eq!(effective_keys(&settings, Command::ClosePanel), vec!["escape"]);
        assert_eq!(effective_keys(&settings, Command::CloseCapture), vec!["escape"]);
    }

    #[test]
    fn player_defaults_for_files_library_info_and_chapters_do_not_conflict() {
        let settings = Settings::default();
        for os in [Os::Mac, Os::Windows, Os::Linux] {
            assert!(builtin_conflicts(&settings, os).is_empty(), "{os:?}");
            let player: Vec<_> = valid_entries(&settings, os).into_iter().filter(|(_, ctx, _)| *ctx == "Player && !Search").collect();
            for command in [Command::OpenFile, Command::OpenLibrary, Command::ToggleProgramInfo, Command::PrevChapter, Command::NextChapter] {
                assert!(player.iter().any(|(c, _, _)| *c == command), "{command:?} has a valid Player binding on {os:?}");
            }
        }
        assert_eq!(effective_keys(&settings, Command::OpenFile), vec!["secondary-o"]);
        assert_eq!(normalize_key("secondary-o", Os::Mac), normalize_key("cmd-o", Os::Mac));
        assert_eq!(normalize_key("secondary-o", Os::Windows), normalize_key("ctrl-o", Os::Windows));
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

    #[cfg(feature = "legacy-plugins")]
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
        let c = builtin_conflicts(&settings, Os::Mac);
        assert!(c.contains_key(&BindingTarget::Command(Command::Capture)));
        assert!(c.contains_key(&BindingTarget::Command(Command::OpenGuide)));
        // CloseGuide also uses "g" but in "Guide && !Search", so it must NOT conflict.
        assert!(!c.contains_key(&BindingTarget::Command(Command::CloseGuide)));
    }

    #[test]
    fn invalid_stored_keystroke_is_skipped_without_panicking() {
        let mut settings = Settings::default();
        set_keys(&mut settings, Command::Capture, vec!["not-a-valid-mod-keystroke---".into(), "x".into()]);
        let entries = valid_entries(&settings, Os::Mac);
        let capture_keys: Vec<_> = entries.iter().filter(|(c, _, _)| *c == Command::Capture).map(|(_, _, k)| k.as_str()).collect();
        assert_eq!(capture_keys, vec!["x"]);
    }

    #[test]
    fn settings_json_without_keys_loads_with_empty_overrides() {
        let loaded: Settings = serde_json::from_str(r#"{"format":"png"}"#).unwrap();
        assert!(loaded.keys.is_empty());
        #[cfg(feature = "legacy-plugins")]
        assert!(loaded.plugin_keys.is_empty());
        assert_eq!(effective_keys(&loaded, Command::TogglePause), vec!["space"]);
    }

    #[cfg(feature = "legacy-plugins")]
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

        let eagle_step: StepRef = "dev.test.eagle/send".parse().unwrap();
        let hud_step: StepRef = "dev.test.hud/hud".parse().unwrap();

        let mut settings = Settings::default();
        // "enter" conflicts with SaveFrame in "Capture && !Search".
        set_plugin_keys(&mut settings, eagle_step.clone(), vec!["enter".into()], &[]);
        // "e" in Player does NOT conflict with anything in Capture.
        set_plugin_keys(&mut settings, hud_step.clone(), vec!["e".into()], &[]);

        let c = conflicts(&settings, Some(&host), Os::Mac);
        assert!(c.contains_key(&BindingTarget::Plugin(eagle_step)));
        assert!(c.contains_key(&BindingTarget::Command(Command::SaveFrame)));
        assert!(!c.contains_key(&BindingTarget::Plugin(hud_step)));

        let _ = std::fs::remove_dir_all(&root);
    }
}
