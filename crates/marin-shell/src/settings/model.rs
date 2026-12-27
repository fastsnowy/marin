//! The settings window's plain logic: the pages, the preset choices, font lists, recorder labels
//! and turning a key press into a stored shortcut.

use std::collections::HashMap;

use marin_player_core::keymap::{self, BindingTarget, Command, Keystroke, Modifiers, Os, PluginBinding};
use marin_player_core::prefs;
use marin_player_core::state::{CaptureCaptionMode, CaptureSize, Settings, SinkCaptionMode};
use marin_source::{RecorderInfo, RecorderKind};

use crate::icons::Icon;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Appearance,
    Connection,
    Playback,
    Capture,
    FileName,
    Keyboard,
    Plugins,
    About,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::Appearance,
        Category::Connection,
        Category::Playback,
        Category::Capture,
        Category::FileName,
        Category::Keyboard,
        Category::Plugins,
        Category::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Appearance => "外観・フォント",
            Category::Connection => "接続・録画サーバー",
            Category::Playback => "再生・タイムシフト",
            Category::Capture => "録画・キャプチャ",
            Category::FileName => "ファイル名",
            Category::Keyboard => "ホットキー",
            Category::Plugins => "プラグイン",
            Category::About => "情報",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Category::Appearance => Icon::Image,
            Category::Connection => Icon::Network,
            Category::Playback => Icon::Play,
            Category::Capture => Icon::Camera,
            Category::FileName => Icon::FilePlus,
            Category::Keyboard => Icon::Sliders,
            Category::Plugins => Icon::Plugin,
            Category::About => Icon::Info,
        }
    }

    /// The page named `name` (its `Debug` spelling, any case), for `--settings PAGE`.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| format!("{c:?}").eq_ignore_ascii_case(name))
    }
}

pub const TIMESHIFT_PRESETS: &[(u32, &str)] = &[(512, "512 MB (約4分)"), (1024, "1 GB (約8分)"), (2048, "2 GB (約16分)"), (4096, "4 GB (約32分)")];
pub const SEEK_STEP_PRESETS: &[(u32, &str)] = &[(5, "5秒"), (10, "10秒"), (15, "15秒"), (30, "30秒"), (60, "60秒")];
pub const CONTROLS_HIDE_PRESETS: &[(u32, &str)] = &[(1500, "1.5秒"), (2500, "2.5秒"), (5000, "5秒"), (10000, "10秒")];
pub const JPEG_QUALITY_PRESETS: &[u8] = &[70, 80, 90, 95, 100];
pub const CAPTURE_SIZE_CHOICES: &[(CaptureSize, &str)] =
    &[(CaptureSize::Fhd, "1920×1080"), (CaptureSize::Hd, "1280×720"), (CaptureSize::Uhd, "3840×2160"), (CaptureSize::Source, "ソース解像度")];
pub const CAPTION_MODE_CHOICES: &[(CaptureCaptionMode, &str)] =
    &[(CaptureCaptionMode::None, "なし"), (CaptureCaptionMode::Burned, "字幕あり"), (CaptureCaptionMode::Both, "両方（あり＋なし）")];
pub const SINK_CAPTION_MODE_CHOICES: &[(SinkCaptionMode, &str)] = &[
    (SinkCaptionMode::FollowSave, "保存設定と同じ"),
    (SinkCaptionMode::None, "なし"),
    (SinkCaptionMode::Burned, "字幕あり"),
    (SinkCaptionMode::Both, "両方"),
];
pub const TEMPLATE_CHIPS: &[(&str, &str)] = &[
    ("{title}", "タイトル"),
    ("{work}", "作品名"),
    ("{episode}", "話数"),
    ("{program}", "番組名"),
    ("{service}", "放送局"),
    ("{time:%Y%m%d_%H%M%S}", "放送時刻"),
    ("{captured:%Y%m%d_%H%M%S}", "撮影時刻"),
    ("{pts_ms}", "PTS(ms)"),
    ("{pts}", "PTS"),
    ("/", "フォルダ"),
];
pub const BOTH_SERVERS_NOTE: &str = "両方接続中: 録画予約は EPGStation、録画一覧とチャプター取得は KonomiTV を優先します（ライブラリで切替可能）。";

pub fn caption_mode_label(mode: CaptureCaptionMode) -> &'static str {
    CAPTION_MODE_CHOICES.iter().find(|(m, _)| *m == mode).map_or("なし", |(_, label)| label)
}

pub fn format_duration_ja(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}時間{m}分{s}秒")
    } else if m > 0 {
        format!("{m}分{s}秒")
    } else {
        format!("{s}秒")
    }
}

/// `現在のタイムシフト可能時間: …`: how far back the buffer reaches, from its retained seconds and size.
pub fn retained_label(retained_secs: u64, buffer_mb: u32) -> String {
    format!("現在のタイムシフト可能時間: {} / 最大目安 約{}分", format_duration_ja(retained_secs), (buffer_mb / 128).max(1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontTarget {
    Ui,
    Caption,
}

pub fn set_font(s: &mut Settings, target: FontTarget, font: Option<String>) {
    match target {
        FontTarget::Ui => s.ui_font = font,
        FontTarget::Caption => s.caption_font = font,
    }
}

/// The OS font families worth listing: no blanks and no `.`-prefixed system-private families,
/// sorted ignoring case, each once.
pub fn installed_font_names(names: Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = names.into_iter().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty() && !n.starts_with('.')).collect();
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b)));
    names.dedup();
    names
}

/// The fonts whose name contains every space-separated word of `query`, ignoring case.
pub fn filter_fonts<'a>(fonts: &'a [String], query: &str) -> Vec<&'a String> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    fonts
        .iter()
        .filter(|name| {
            let name = name.to_lowercase();
            words.iter().all(|w| name.contains(w.as_str()))
        })
        .collect()
}

/// The font picker lists at most this many matches; typing narrows the rest.
pub const FONT_LIST_LIMIT: usize = 200;

/// The line under the font list: how many fonts match.
pub fn font_count_label(total: usize, any_fonts: bool) -> String {
    match total {
        0 if !any_fonts => "フォントの一覧を取得できませんでした".into(),
        0 => "一致するフォントはありません".into(),
        n if n > FONT_LIST_LIMIT => format!("{n} 件中 {FONT_LIST_LIMIT} 件を表示しています。名前で絞り込んでください"),
        n => format!("{n} 件"),
    }
}

/// `標準 (Hiragino Maru Gothic ProN)`: the caption font button while no font is picked.
pub fn default_caption_button_label(resolved: Option<&str>) -> String {
    format!("標準 ({})", resolved.unwrap_or_else(|| prefs::default_caption_font_label()))
}

/// What the caption preview says about the font it uses.
pub fn caption_preview_note(caption: Option<&str>, default_caption: Option<&str>, ui: Option<&str>) -> String {
    match (caption, default_caption, ui) {
        (Some(f), _, _) => format!("字幕フォント: {f}"),
        (None, Some(f), _) => format!("OS 標準の字幕フォント（{f}）を使用"),
        (None, None, Some(f)) => format!("UI フォント（{f}）を使用"),
        (None, None, None) => "システム標準のフォントを使用".to_owned(),
    }
}

/// Saves (or with `None`, forgets) a server's URL. The single-server setting of older versions
/// is cleared when it named the same kind, so it cannot bring a removed server back.
pub fn set_server_url(s: &mut Settings, kind: RecorderKind, url: Option<String>) {
    match kind {
        RecorderKind::EpgStation => s.epgstation_url = url,
        RecorderKind::KonomiTv => s.konomitv_url = url,
        RecorderKind::None => return,
    }
    if s.recorder_kind == kind {
        s.recorder_kind = RecorderKind::None;
        s.recorder_url = None;
    }
}

pub fn server_url(s: &Settings, kind: RecorderKind) -> Option<&str> {
    match kind {
        RecorderKind::KonomiTv => s.effective_konomitv_url(),
        _ => s.effective_epgstation_url(),
    }
}

pub fn recorder_name(kind: RecorderKind) -> &'static str {
    match kind {
        RecorderKind::None => "なし",
        RecorderKind::EpgStation => "EPGStation",
        RecorderKind::KonomiTv => "KonomiTV",
    }
}

pub fn recorder_placeholder(kind: RecorderKind) -> &'static str {
    match kind {
        RecorderKind::None => "",
        RecorderKind::EpgStation => "http://192.168.1.10:8888",
        RecorderKind::KonomiTv => "http://192.168.1.10:7000",
    }
}

/// `KonomiTV v0.11.0（チャプター対応）に接続しました`.
pub fn recorder_connected_label(info: &RecorderInfo) -> String {
    let version = info.version.trim();
    let version = if version.starts_with(|c: char| c.is_ascii_digit()) {
        format!(" v{version}")
    } else if version.is_empty() || version == "unknown" {
        String::new()
    } else {
        format!(" {version}")
    };
    let mut features = Vec::new();
    if info.has_chapters {
        features.push("チャプター対応");
    }
    if info.can_reserve {
        features.push("予約対応");
    }
    let features = if features.is_empty() { " ".to_owned() } else { format!("（{}）", features.join("・")) };
    format!("{}{version}{features}に接続しました", recorder_name(info.kind))
}

/// A command the ホットキー page gives keys to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Command(Command),
    Plugin(PluginBinding),
}

impl Shortcut {
    pub fn target(&self) -> BindingTarget {
        match self {
            Shortcut::Command(command) => BindingTarget::Command(*command),
            Shortcut::Plugin(binding) => binding.target(),
        }
    }

    pub fn keys(&self, s: &Settings) -> Vec<String> {
        match self {
            Shortcut::Command(command) => keymap::effective_keys(s, *command),
            Shortcut::Plugin(binding) => keymap::effective_plugin_command_keys(s, binding),
        }
    }

    pub fn is_overridden(&self, s: &Settings) -> bool {
        match self {
            Shortcut::Command(command) => keymap::is_overridden(s, *command),
            Shortcut::Plugin(binding) => keymap::effective_plugin_command_keys(s, binding) != binding.defaults,
        }
    }

    fn set_keys(&self, s: &mut Settings, keys: Vec<String>) {
        match self {
            Shortcut::Command(command) => keymap::set_keys(s, *command, keys),
            Shortcut::Plugin(binding) => keymap::set_plugin_command_keys(s, binding, keys),
        }
    }

    pub fn add_key(&self, s: &mut Settings, raw: String) {
        let mut keys = self.keys(s);
        if !keys.contains(&raw) {
            keys.push(raw);
        }
        self.set_keys(s, keys);
    }

    pub fn remove_key(&self, s: &mut Settings, raw: &str) {
        let mut keys = self.keys(s);
        keys.retain(|k| k != raw);
        self.set_keys(s, keys);
    }

    pub fn reset(&self, s: &mut Settings) {
        match self {
            Shortcut::Command(command) => drop(s.keys.remove(command)),
            Shortcut::Plugin(binding) => drop(s.plugin_command_keys.remove(&binding.settings_key())),
        }
    }
}

pub fn any_shortcut_overridden(s: &Settings) -> bool {
    !s.keys.is_empty() || !s.plugin_command_keys.is_empty()
}

pub fn reset_shortcuts(s: &mut Settings) {
    s.keys.clear();
    s.plugin_command_keys.clear();
}

/// The keys shared by commands that run in the same window: per command, each such key and the
/// labels of the others that have it.
pub type Conflicts = HashMap<BindingTarget, Vec<(String, Vec<String>)>>;

pub fn conflicts(s: &Settings, plugins: &[PluginBinding], os: Os) -> Conflicts {
    let mut out = keymap::conflicts(s, os);
    // `plugin_command_conflicts` lists only the plugin commands' side of each clash.
    out.extend(keymap::plugin_command_conflicts(s, plugins, os));
    for spec in keymap::COMMANDS.iter().filter(|spec| spec.context == keymap::PLUGIN_COMMAND_CONTEXT) {
        for raw in keymap::effective_keys(s, spec.command) {
            let Some(key) = keymap::normalize_key(&raw, os) else { continue };
            let has_key = |b: &&PluginBinding| keymap::effective_plugin_command_keys(s, b).iter().any(|k| keymap::normalize_key(k, os).as_ref() == Some(&key));
            let others: Vec<String> = plugins.iter().filter(has_key).map(|b| b.label.clone()).collect();
            if others.is_empty() {
                continue;
            }
            let list = out.entry(BindingTarget::Command(spec.command)).or_default();
            match list.iter_mut().find(|(k, _)| *k == raw) {
                Some((_, labels)) => labels.extend(others),
                None => list.push((raw, others)),
            }
        }
    }
    out
}

/// What a key press records in the shortcut editor.
#[derive(Debug, PartialEq, Eq)]
pub enum Recorded {
    /// A keystroke in marin's stored syntax (`ctrl-shift-o`).
    Key(String),
    /// Escape alone: stop recording.
    Cancel,
    /// A modifier on its own, or a key with no name: keep waiting.
    Nothing,
}

/// Turns a key press (the DOM's logical `key` and physical `code`, and the modifiers held) into
/// what the shortcut editor records. Letters and digits come from the physical key so Shift does
/// not change them; other printable keys keep the character the layout types.
pub fn record_key(key: &str, code: &str, modifiers: Modifiers, os: Os) -> Recorded {
    let named = match key {
        "Shift" | "Control" | "Alt" | "AltGraph" | "Meta" | "OS" | "Fn" | "CapsLock" | "Process" | "Dead" | "Unidentified" | "" => {
            return Recorded::Nothing;
        }
        " " => Some("space".to_owned()),
        "Enter" => Some("enter".into()),
        "Escape" => Some("escape".into()),
        "Tab" => Some("tab".into()),
        "Backspace" => Some("backspace".into()),
        "Delete" => Some("delete".into()),
        "Insert" => Some("insert".into()),
        "ArrowUp" => Some("up".into()),
        "ArrowDown" => Some("down".into()),
        "ArrowLeft" => Some("left".into()),
        "ArrowRight" => Some("right".into()),
        "PageUp" => Some("pageup".into()),
        "PageDown" => Some("pagedown".into()),
        "Home" => Some("home".into()),
        "End" => Some("end".into()),
        k if k.len() > 1 && k.starts_with('F') && k[1..].parse::<u8>().is_ok() => Some(k.to_lowercase()),
        _ => None,
    };
    let physical = code
        .strip_prefix("Key")
        .or_else(|| code.strip_prefix("Digit"))
        .filter(|c| c.len() == 1)
        .map(str::to_lowercase)
        .or_else(|| {
            let c = match code {
                "BracketLeft" => "[",
                "BracketRight" => "]",
                "Minus" => "-",
                "Equal" => "=",
                "Semicolon" => ";",
                "Quote" => "'",
                "Comma" => ",",
                "Period" => ".",
                "Slash" => "/",
                "Backslash" => "\\",
                "Backquote" => "`",
                _ => return None,
            };
            modifiers.shift.then(|| c.to_owned())
        });
    let typed = || {
        let mut chars = key.chars();
        let c = chars.next()?;
        chars.next().is_none().then(|| c.to_lowercase().collect::<String>())
    };
    let Some(name) = named.or(physical).or_else(typed) else { return Recorded::Nothing };
    let plain = !(modifiers.control || modifiers.alt || modifiers.shift || modifiers.platform);
    if name == "escape" && plain {
        return Recorded::Cancel;
    }
    Recorded::Key(Keystroke { modifiers, key: name }.unparse(os))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_in_seconds_minutes_and_hours() {
        assert_eq!(format_duration_ja(45), "45秒");
        assert_eq!(format_duration_ja(83), "1分23秒");
        assert_eq!(format_duration_ja(3661), "1時間1分1秒");
        assert_eq!(retained_label(83, 1024), "現在のタイムシフト可能時間: 1分23秒 / 最大目安 約8分");
        assert_eq!(retained_label(0, 64), "現在のタイムシフト可能時間: 0秒 / 最大目安 約1分");
    }

    #[test]
    fn every_page_has_a_sidebar_entry_and_a_name() {
        assert_eq!(Category::ALL.len(), 8);
        assert_eq!(Category::ALL[0], Category::Appearance);
        assert_eq!(Category::parse("keyboard"), Some(Category::Keyboard));
        assert_eq!(Category::parse("nope"), None);
    }

    #[test]
    fn installed_fonts_drop_private_and_blank_families_and_sort_once() {
        let names = installed_font_names(vec![
            "Hiragino Sans".into(),
            ".SF NS".into(),
            "  ".into(),
            "arial".into(),
            "Hiragino Sans".into(),
            "BIZ UDGothic".into(),
        ]);
        assert_eq!(names, vec!["arial", "BIZ UDGothic", "Hiragino Sans"]);
    }

    #[test]
    fn the_font_filter_matches_every_word_ignoring_case() {
        let fonts: Vec<String> = vec!["Hiragino Sans".into(), "Hiragino Mincho ProN".into(), "Noto Sans JP".into()];
        let names = |q: &str| filter_fonts(&fonts, q).into_iter().cloned().collect::<Vec<_>>();
        assert_eq!(names(""), vec!["Hiragino Sans", "Hiragino Mincho ProN", "Noto Sans JP"]);
        assert_eq!(names("sans"), vec!["Hiragino Sans", "Noto Sans JP"]);
        assert_eq!(names("HIRA  sans"), vec!["Hiragino Sans"]);
        assert!(names("游ゴシック").is_empty());
    }

    #[test]
    fn the_font_count_says_how_many_match() {
        assert_eq!(font_count_label(0, false), "フォントの一覧を取得できませんでした");
        assert_eq!(font_count_label(0, true), "一致するフォントはありません");
        assert_eq!(font_count_label(3, true), "3 件");
        assert_eq!(font_count_label(250, true), "250 件中 200 件を表示しています。名前で絞り込んでください");
    }

    #[test]
    fn the_caption_font_button_and_preview_name_the_font_in_use() {
        assert_eq!(default_caption_button_label(Some("Hiragino Sans")), "標準 (Hiragino Sans)");
        assert_eq!(default_caption_button_label(None), format!("標準 ({})", prefs::default_caption_font_label()));
        assert_eq!(caption_preview_note(Some("A"), Some("B"), Some("C")), "字幕フォント: A");
        assert_eq!(caption_preview_note(None, Some("B"), Some("C")), "OS 標準の字幕フォント（B）を使用");
        assert_eq!(caption_preview_note(None, None, Some("C")), "UI フォント（C）を使用");
        assert_eq!(caption_preview_note(None, None, None), "システム標準のフォントを使用");
    }

    #[test]
    fn recorder_labels_name_the_server_version_and_features() {
        let info = |kind, version: &str, can_reserve, has_chapters| RecorderInfo { kind, version: version.into(), can_reserve, has_chapters };
        assert_eq!(recorder_connected_label(&info(RecorderKind::EpgStation, "2.10.0", true, false)), "EPGStation v2.10.0（予約対応）に接続しました");
        assert_eq!(recorder_connected_label(&info(RecorderKind::KonomiTv, "0.11.0", false, true)), "KonomiTV v0.11.0（チャプター対応）に接続しました");
        assert_eq!(recorder_connected_label(&info(RecorderKind::KonomiTv, "unknown", false, false)), "KonomiTV に接続しました");
    }

    #[test]
    fn a_server_url_is_saved_on_its_own_and_clears_the_old_single_setting() {
        let legacy = Settings { recorder_kind: RecorderKind::EpgStation, recorder_url: Some("http://old:8888".into()), ..Settings::default() };
        let mut s = legacy.clone();
        set_server_url(&mut s, RecorderKind::KonomiTv, Some("http://konomi:7000".into()));
        assert_eq!((server_url(&s, RecorderKind::KonomiTv), server_url(&s, RecorderKind::EpgStation)), (Some("http://konomi:7000"), Some("http://old:8888")));
        set_server_url(&mut s, RecorderKind::EpgStation, Some("http://epg:8888".into()));
        assert_eq!((s.recorder_kind, s.recorder_url.as_deref(), s.effective_epgstation_url()), (RecorderKind::None, None, Some("http://epg:8888")));
        let mut s = legacy;
        set_server_url(&mut s, RecorderKind::EpgStation, None);
        assert_eq!((s.effective_epgstation_url(), s.recorder_kind), (None, RecorderKind::None));
    }

    fn mods(control: bool, alt: bool, shift: bool, platform: bool) -> Modifiers {
        Modifiers { control, alt, shift, platform, function: false }
    }

    #[test]
    fn key_presses_become_stored_shortcuts() {
        let none = Modifiers::default();
        let key = |k: &str, code: &str, m, os| record_key(k, code, m, os);
        assert_eq!(key("k", "KeyK", none, Os::Mac), Recorded::Key("k".into()));
        assert_eq!(key(" ", "Space", none, Os::Mac), Recorded::Key("space".into()));
        assert_eq!(key("ArrowUp", "ArrowUp", none, Os::Windows), Recorded::Key("up".into()));
        assert_eq!(key("F5", "F5", none, Os::Windows), Recorded::Key("f5".into()));
        assert_eq!(key("[", "BracketRight", none, Os::Mac), Recorded::Key("[".into()));
        assert_eq!(key("o", "KeyO", mods(false, false, false, true), Os::Mac), Recorded::Key("cmd-o".into()));
        assert_eq!(key("O", "KeyO", mods(true, false, true, false), Os::Windows), Recorded::Key("ctrl-shift-o".into()));
        assert_eq!(key("!", "Digit1", mods(false, false, true, false), Os::Windows), Recorded::Key("shift-1".into()));
        assert_eq!(key("{", "BracketLeft", mods(false, false, true, false), Os::Windows), Recorded::Key("shift-[".into()));
        assert_eq!(key("Escape", "Escape", mods(false, false, true, false), Os::Mac), Recorded::Key("shift-escape".into()));
    }

    fn plugin_command(command: &str, defaults: &[&str]) -> PluginBinding {
        PluginBinding { plugin: "dev.example.a".into(), command: command.into(), label: format!("A {command}"), defaults: defaults.iter().map(|k| (*k).into()).collect() }
    }

    #[test]
    fn a_plugin_commands_keys_are_added_removed_and_reset() {
        let mut s = Settings::default();
        let shortcut = Shortcut::Plugin(plugin_command("go", &["x"]));
        assert_eq!(shortcut.keys(&s), ["x"]);
        shortcut.add_key(&mut s, "mouseback".into());
        shortcut.add_key(&mut s, "mouseback".into());
        assert_eq!(shortcut.keys(&s), ["x", "mouseback"]);
        assert!(shortcut.is_overridden(&s) && any_shortcut_overridden(&s));
        shortcut.remove_key(&mut s, "mouseback");
        assert!(!any_shortcut_overridden(&s), "back at its defaults");
        shortcut.remove_key(&mut s, "x");
        assert!(shortcut.keys(&s).is_empty() && shortcut.is_overridden(&s));
        shortcut.reset(&mut s);
        assert_eq!(shortcut.keys(&s), ["x"]);
    }

    #[test]
    fn resetting_every_shortcut_covers_built_in_and_plugin_commands() {
        let mut s = Settings::default();
        let (built_in, plugin) = (Shortcut::Command(Command::TogglePause), Shortcut::Plugin(plugin_command("go", &["x"])));
        built_in.add_key(&mut s, "f8".into());
        plugin.add_key(&mut s, "f9".into());
        reset_shortcuts(&mut s);
        assert!(!any_shortcut_overridden(&s));
        assert_eq!((built_in.keys(&s), plugin.keys(&s)), (vec!["space".to_owned()], vec!["x".to_owned()]));
    }

    #[test]
    fn a_key_shared_with_a_plugin_command_conflicts_on_both_sides() {
        let s = Settings::default();
        let (go, stop) = (plugin_command("go", &["space"]), plugin_command("stop", &["x"]));
        let found = conflicts(&s, &[go.clone(), stop.clone()], Os::Mac);
        let pause = keymap::spec(Command::TogglePause).label;
        assert_eq!(found.get(&BindingTarget::Command(Command::TogglePause)), Some(&vec![("space".to_owned(), vec!["A go".to_owned()])]));
        assert_eq!(found.get(&go.target()), Some(&vec![("space".to_owned(), vec![pause.to_owned()])]));
        assert_eq!(found.get(&stop.target()), None);
        assert_eq!(conflicts(&s, &[stop], Os::Mac), keymap::conflicts(&s, Os::Mac));
    }

    #[test]
    fn a_key_shared_by_two_built_in_commands_and_a_plugin_names_all_of_them() {
        let mut s = Settings::default();
        Shortcut::Command(Command::NextChannel).add_key(&mut s, "space".into());
        let found = conflicts(&s, &[plugin_command("go", &["space"])], Os::Mac);
        let next = keymap::spec(Command::NextChannel).label;
        assert_eq!(found.get(&BindingTarget::Command(Command::TogglePause)), Some(&vec![("space".to_owned(), vec![next.to_owned(), "A go".to_owned()])]));
    }

    #[test]
    fn escape_cancels_and_lone_modifiers_wait() {
        let none = Modifiers::default();
        assert_eq!(record_key("Escape", "Escape", none, Os::Mac), Recorded::Cancel);
        assert_eq!(record_key("Shift", "ShiftLeft", mods(false, false, true, false), Os::Mac), Recorded::Nothing);
        assert_eq!(record_key("Meta", "MetaLeft", mods(false, false, false, true), Os::Mac), Recorded::Nothing);
        assert_eq!(record_key("Unidentified", "", none, Os::Windows), Recorded::Nothing);
    }

    #[test]
    fn recorded_shortcuts_parse_back_to_the_same_keystroke() {
        let os = Os::current();
        for (k, code, m) in [("o", "KeyO", mods(true, true, true, false)), ("/", "Slash", Modifiers::default()), ("PageDown", "PageDown", Modifiers::default())] {
            let Recorded::Key(raw) = record_key(k, code, m, os) else { panic!("{k} records") };
            let parsed = Keystroke::parse(&raw, os).expect("parses");
            assert_eq!(parsed.unparse(os), raw);
        }
    }
}
