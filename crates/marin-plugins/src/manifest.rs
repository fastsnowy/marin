//! `plugin.json`: what a plugin is, its entries, what it may reach and its settings.

use std::path::{Component, Path, PathBuf, Prefix};

use nsh_core::JsonValue;
use serde::{Deserialize, Serialize};
use serde_json::Map;

use crate::api::Place;
use crate::settings::{SettingField, SettingType};

/// The `@marin/host` API version this host implements.
pub const API_VERSION: u32 = 2;

/// A plugin's manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    /// Reverse-DNS, 3–64 of `a-z 0-9 . -` (`dev.example.my-plugin`).
    pub id: String,
    pub name: String,
    /// `major.minor.patch`, with an optional `-pre` suffix.
    pub version: String,
    /// The `@marin/host` API it is written against.
    pub api: u32,
    /// Minimum marin version required (`major.minor.patch`, with an optional `-pre` suffix).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_marin_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Logic without a view: events, commands and the extension points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    /// Views shown in a window's plugin drawer: the player's or the capture window's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<PanelEntry>,
    /// Views drawn over the video.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<ViewEntry>,
    /// Views in windows of their own, opened by the plugin (`Marin.openWindow`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<WindowEntry>,
    /// What the plugin may reach. Required: `{}` reaches nothing.
    pub capabilities: Capabilities,
    /// The settings the host shows in its settings window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingField>,
}

/// An overlay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewEntry {
    /// Unique among the plugin's overlays: 1–32 of `a-z 0-9 -`.
    pub id: String,
    /// Shown on the overlay's toggle.
    pub title: String,
    /// The TSX source.
    pub entry: String,
}

/// A panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PanelEntry {
    /// Unique among the plugin's panels: 1–32 of `a-z 0-9 -`.
    pub id: String,
    /// Shown on the panel's tab.
    pub title: String,
    /// The TSX source.
    pub entry: String,
    /// The window whose drawer shows it (default `player`).
    #[serde(default, skip_serializing_if = "is_player")]
    pub place: Place,
}

fn is_player(place: &Place) -> bool {
    *place == Place::Player
}

/// A window of the plugin's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WindowEntry {
    /// Unique among the plugin's windows: 1–32 of `a-z 0-9 -`.
    pub id: String,
    /// The window's title.
    pub title: String,
    /// The TSX source.
    pub entry: String,
    /// The size it opens at, in points: 200–2000 (default 420×560).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// It opens floating above other windows, until its pin button or the plugin
    /// (`Marin.setWindowAlwaysOnTop`) changes that.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_on_top: bool,
}

impl WindowEntry {
    /// The size it opens at.
    pub fn size(&self) -> (u32, u32) {
        (self.width.unwrap_or(420), self.height.unwrap_or(560))
    }
}

/// What a plugin may reach beyond its own engines: nsh capabilities, in nsh's JSON format.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Capabilities {
    /// `fetch` and WebSockets: nsh's `network` (`{ "hosts": [...] }` or `{ "http": [...] }`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<JsonValue>,
    /// Reading and writing the system clipboard (`nsh/clipboard`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clipboard: bool,
    /// Files outside the plugin's data directory: nsh's `fs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Files>,
    /// Local IPC sockets or named pipes (`Marin.ipcConnect`): exact names or prefix patterns with a trailing `*`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ipc: Vec<String>,
}

/// Roots a plugin may read or write (`${dataDir}`, `${home}/Pictures`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Files {
    #[serde(default)]
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
}

impl Capabilities {
    /// As nsh's capability JSON (`nsh.json` `capabilities`).
    pub fn to_nsh(&self) -> JsonValue {
        let mut obj = serde_json::Map::new();
        if let Some(network) = &self.network {
            obj.insert("network".into(), network.clone());
        }
        if self.clipboard {
            obj.insert("clipboard".into(), JsonValue::Bool(true));
        }
        if let Some(files) = &self.files {
            obj.insert("fs".into(), serde_json::json!({ "read": files.read, "write": files.write }));
        }
        JsonValue::Object(obj)
    }

    /// With `folders` (what the user picked in `folder` settings) as roots to read and write.
    pub fn with_folders(&self, folders: &[String]) -> Capabilities {
        let mut caps = self.clone();
        if !folders.is_empty() {
            let files = caps.files.get_or_insert_with(Files::default);
            files.read.extend_from_slice(folders);
            files.write.extend_from_slice(folders);
        }
        caps
    }

    /// Converts from nsh's capability JSON; unsupported nsh keys are refused.
    pub fn from_nsh(value: &JsonValue) -> Result<Capabilities, String> {
        let mut obj = value.as_object().cloned().ok_or("capabilities are not an object")?;
        if let Some(fs) = obj.remove("fs") {
            obj.insert("files".into(), fs);
        }
        serde_json::from_value(JsonValue::Object(obj)).map_err(|e| format!("capabilities: {e}"))
    }

    /// Whether `capabilities.ipc` allows connecting to socket or pipe `name`.
    pub fn allows_ipc(&self, name: &str) -> bool {
        self.ipc.iter().any(|pattern| ipc_pattern_matches(pattern, name))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Surface {
    Main,
    Panel(String),
    Overlay(String),
    Window(String),
}

impl Surface {
    pub fn file_name(&self) -> String {
        match self {
            Surface::Main => "main.js".into(),
            Surface::Panel(id) => format!("panel.{id}.js"),
            Surface::Overlay(id) => format!("overlay.{id}.js"),
            Surface::Window(id) => format!("window.{id}.js"),
        }
    }
}

impl Manifest {
    pub fn read(path: &Path) -> Result<Manifest, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Manifest::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Manifest, String> {
        let manifest: Manifest = serde_json::from_str(text).map_err(|e| e.to_string())?;
        manifest.validate().map_err(|errors| errors.join("; "))?;
        manifest.check_host_version(env!("CARGO_PKG_VERSION"))?;
        Ok(manifest)
    }

    /// Checks whether a marin host of `host_version` satisfies `min_marin_version`, if declared.
    pub fn check_host_version(&self, host_version: &str) -> Result<(), String> {
        let Some(min) = &self.min_marin_version else { return Ok(()) };
        let required = SemVer::parse(min).ok_or_else(|| format!("minMarinVersion `{min}` is not major.minor.patch"))?;
        let host = SemVer::parse(host_version).ok_or_else(|| format!("invalid host version `{host_version}`"))?;
        if host < required {
            return Err(format!("requires marin {min} or newer (running {host_version}); please update marin"));
        }
        Ok(())
    }

    pub fn surfaces(&self) -> Vec<(Surface, &str)> {
        let mut out = Vec::new();
        if let Some(main) = &self.main {
            out.push((Surface::Main, main.as_str()));
        }
        out.extend(self.panels.iter().map(|v| (Surface::Panel(v.id.clone()), v.entry.as_str())));
        out.extend(self.overlays.iter().map(|v| (Surface::Overlay(v.id.clone()), v.entry.as_str())));
        out.extend(self.windows.iter().map(|w| (Surface::Window(w.id.clone()), w.entry.as_str())));
        out
    }

    pub fn has(&self, surface: &Surface) -> bool {
        self.surfaces().iter().any(|(s, _)| s == surface)
    }

    /// Whether the plugin may reach `path` with the settings `values`: inside its data folder
    /// `data_dir` (`<state>/plugins/<id>`), under a `folder` setting or a root of
    /// `capabilities.files.read` (and `write` when `with_write`), or a `file` setting's file.
    /// Links are followed, so one out of those places is refused.
    pub fn reaches(&self, values: &Map<String, JsonValue>, data_dir: Option<&Path>, path: &Path, with_write: bool) -> bool {
        if path.as_os_str().is_empty() {
            return false;
        }
        let canon = std::fs::canonicalize(path).ok();
        let file_settings = self.settings.iter().filter(|f| f.kind == SettingType::File);
        for value in file_settings.filter_map(|f| values.get(&f.key)?.as_str().filter(|v| !v.is_empty())) {
            let file = Path::new(value);
            if file == path || (canon.is_some() && std::fs::canonicalize(file).ok() == canon) {
                return true;
            }
        }
        let Some(canon) = canon else { return false };
        if let Some(data_dir) = data_dir
            && std::fs::canonicalize(data_dir).is_ok_and(|d| canon.starts_with(d))
        {
            return true;
        }
        let files = self.capabilities.files.clone().unwrap_or_default();
        let folders = crate::settings::folder_roots(&self.settings, values);
        let write = if with_write { files.write.as_slice() } else { &[] };
        let storage_dir = data_dir.map(|d| {
            let storage = d.join("data");
            std::fs::canonicalize(&storage).unwrap_or(storage)
        });
        let mut trusted = nsh_core::access::TrustedPaths::default();
        trusted.home_dir = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
        folders.iter().chain(&files.read).chain(write).any(|root| {
            if cfg!(windows) && root == "/" {
                return matches!(canon.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
            }
            let storage_dir = match &storage_dir {
                Some(dir) => dir.as_path(),
                None if root.starts_with("${dataDir}") => return false,
                None => Path::new(""),
            };
            trusted
                .resolve_root(root, storage_dir)
                .and_then(|r| std::fs::canonicalize(r).map_err(|e| e.to_string()))
                .is_ok_and(|r| canon.starts_with(r))
        })
    }

    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if !valid_id(&self.id) {
            errors.push(format!("id `{}` is not 3-64 of a-z 0-9 . - with a dot", self.id));
        }
        if self.name.trim().is_empty() {
            errors.push("name is empty".into());
        }
        if !valid_version(&self.version) {
            errors.push(format!("version `{}` is not major.minor.patch", self.version));
        }
        if self.api != API_VERSION {
            errors.push(format!("api {} is not supported (this marin has {API_VERSION})", self.api));
        }
        if let Some(min) = &self.min_marin_version
            && !valid_version(min)
        {
            errors.push(format!("minMarinVersion `{min}` is not major.minor.patch"));
        }
        if self.surfaces().is_empty() {
            errors.push("no main, panels, overlays or windows".into());
        }
        let windows: Vec<String> = self.windows.iter().map(|w| w.id.clone()).collect();
        for (kind, ids) in [
            ("panel", self.panels.iter().map(|v| v.id.clone()).collect()),
            ("overlay", self.overlays.iter().map(|v| v.id.clone()).collect()),
            ("window", windows),
        ] {
            for (i, id) in ids.iter().enumerate() {
                if !valid_view_id(id) {
                    errors.push(format!("{kind} id `{id}` is not 1-32 of a-z 0-9 -"));
                }
                if ids[..i].contains(id) {
                    errors.push(format!("{kind} id `{id}` is used twice"));
                }
            }
        }
        for w in &self.windows {
            let (width, height) = w.size();
            if !(200..=2000).contains(&width) || !(200..=2000).contains(&height) {
                errors.push(format!("window `{}` is {width}x{height}; each side is 200-2000", w.id));
            }
        }
        if let Err(e) = nsh_core::access::Capabilities::from_json(&self.capabilities.to_nsh()) {
            errors.push(format!("capabilities: {e}"));
        }
        for pattern in &self.capabilities.ipc {
            if !valid_ipc_pattern(pattern) {
                errors.push(format!("capabilities.ipc `{pattern}` is not 1-100 of A-Z a-z 0-9 . _ - with an optional trailing *"));
            }
        }
        errors.extend(crate::settings::validate_schema(&self.settings));
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}

fn valid_id(id: &str) -> bool {
    (3..=64).contains(&id.len())
        && id.contains('.')
        && !id.starts_with(['.', '-'])
        && !id.ends_with(['.', '-'])
        && !id.contains("..")
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

fn valid_view_id(id: &str) -> bool {
    (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_ipc_pattern(pattern: &str) -> bool {
    if !(1..=100).contains(&pattern.len()) || pattern == "." || pattern == ".." {
        return false;
    }
    let base = pattern.strip_suffix('*').unwrap_or(pattern);
    !base.is_empty() && base.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn ipc_pattern_matches(pattern: &str, name: &str) -> bool {
    if !valid_ipc_pattern(pattern) {
        return false;
    }
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == pattern,
    }
}

#[derive(Debug, Clone)]
struct SemVer<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<&'a str>,
}

impl<'a> SemVer<'a> {
    fn parse(version: &'a str) -> Option<Self> {
        let without_build = version.split_once('+').map_or(version, |(v, _)| v);
        let (core, pre) = match without_build.split_once('-') {
            Some((core, pre)) => {
                if pre.is_empty()
                    || !pre.split('.').all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                {
                    return None;
                }
                (core, Some(pre))
            }
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parse_part(parts.next()?)?;
        let minor = parse_part(parts.next()?)?;
        let patch = parse_part(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(SemVer { major, minor, patch, pre })
    }
}

fn parse_part(s: &str) -> Option<u64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)?.parse().ok()
}

impl PartialEq for SemVer<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for SemVer<'_> {}

impl PartialOrd for SemVer<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)).then_with(|| match (self.pre, other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => {
                let mut ai = a.split('.');
                let mut bi = b.split('.');
                loop {
                    match (ai.next(), bi.next()) {
                        (None, None) => return Ordering::Equal,
                        (None, Some(_)) => return Ordering::Less,
                        (Some(_), None) => return Ordering::Greater,
                        (Some(x), Some(y)) => {
                            let ord = match (parse_part(x), parse_part(y)) {
                                (Some(xn), Some(yn)) => xn.cmp(&yn),
                                (Some(_), None) => Ordering::Less,
                                (None, Some(_)) => Ordering::Greater,
                                (None, None) => x.cmp(y),
                            };
                            if ord != Ordering::Equal {
                                return ord;
                            }
                        }
                    }
                }
            }
        })
    }
}

fn valid_version(version: &str) -> bool {
    !version.contains('+') && SemVer::parse(version).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELLO: &str = r#"{
        "id": "dev.example.hello", "name": "Hello", "version": "0.1.0", "api": 2,
        "main": "main.ts",
        "panels": [{ "id": "main", "title": "Hello", "entry": "Panel.tsx" }],
        "capabilities": { "network": { "hosts": ["api.example.com"] }, "clipboard": true },
        "settings": [{ "key": "greeting", "type": "string", "label": "あいさつ", "default": "hi" }]
    }"#;

    #[test]
    fn a_valid_manifest_lists_its_surfaces_and_maps_capabilities_to_nsh() {
        let m = Manifest::parse(HELLO).unwrap();
        assert_eq!(m.surfaces(), vec![(Surface::Main, "main.ts"), (Surface::Panel("main".into()), "Panel.tsx")]);
        assert_eq!(
            m.capabilities.to_nsh(),
            serde_json::json!({ "network": { "hosts": ["api.example.com"] }, "clipboard": true })
        );
    }

    #[test]
    fn a_folder_setting_is_accepted_and_its_folder_becomes_a_read_write_root() {
        let folder = HELLO.replace(
            r#""type": "string", "label": "あいさつ", "default": "hi""#,
            r#""type": "folder", "label": "ロゴの保存先", "default": "${dataDir}/logos""#,
        );
        let m = Manifest::parse(&folder).unwrap();
        assert_eq!(m.settings[0].kind, SettingType::Folder);
        let caps = m.capabilities.with_folders(&["/picked".into()]);
        assert_eq!(caps.files, Some(Files { read: vec!["/picked".into()], write: vec!["/picked".into()] }));
        assert_eq!(m.capabilities.with_folders(&[]), m.capabilities);
        let wide = folder.replace("${dataDir}/logos", "/");
        assert!(Manifest::parse(&wide).unwrap_err().contains("under ${dataDir}"));
    }

    #[test]
    fn without_a_data_dir_no_data_dir_root_is_reachable() {
        let mut m = Manifest::parse(HELLO).unwrap();
        m.capabilities.files = Some(Files { read: vec!["${dataDir}".into()], write: Vec::new() });
        let cwd = std::env::current_dir().unwrap();
        assert!(!m.reaches(&Map::new(), None, &cwd, true));
        assert!(!m.reaches(&Map::new(), None, &cwd.join("Cargo.toml"), true));
    }

    #[test]
    fn capabilities_are_required_and_unknown_keys_are_refused() {
        let without = HELLO.replace(r#""capabilities": { "network": { "hosts": ["api.example.com"] }, "clipboard": true },"#, "");
        assert!(Manifest::parse(&without).unwrap_err().contains("capabilities"));
        let process = HELLO.replace(r#""clipboard": true"#, r#""process": true"#);
        assert!(Manifest::parse(&process).is_err());
        let typo = HELLO.replace(r#""main": "main.ts""#, r#""mian": "main.ts""#);
        assert!(Manifest::parse(&typo).is_err());
    }

    #[test]
    fn windows_are_surfaces_with_a_size_in_bounds() {
        let with = HELLO.replace(
            r#""main": "main.ts","#,
            r#""main": "main.ts", "windows": [{ "id": "tone", "title": "色調", "entry": "Tone.tsx", "width": 360 }],"#,
        );
        let m = Manifest::parse(&with).unwrap();
        assert!(m.has(&Surface::Window("tone".into())));
        assert_eq!(Surface::Window("tone".into()).file_name(), "window.tone.js");
        assert_eq!(m.windows[0].size(), (360, 560));
        let err = Manifest::parse(&with.replace(r#""width": 360"#, r#""width": 5000"#)).unwrap_err();
        assert!(err.contains("window `tone` is 5000x560"), "{err}");
        let only = r#"{ "id": "dev.example.w", "name": "W", "version": "0.1.0", "api": 2, "capabilities": {},
            "windows": [{ "id": "a", "title": "A", "entry": "A.tsx" }] }"#;
        assert!(Manifest::parse(only).is_ok(), "a window alone is an entry");
    }

    #[test]
    fn a_window_floats_above_others_only_when_it_says_so() {
        let with = |field: &str| {
            Manifest::parse(&HELLO.replace(
                r#""main": "main.ts","#,
                &format!(r#""main": "main.ts", "windows": [{{ "id": "tone", "title": "色調", "entry": "Tone.tsx"{field} }}],"#),
            ))
        };
        assert!(!with("").unwrap().windows[0].always_on_top);
        assert!(with(r#", "alwaysOnTop": true"#).unwrap().windows[0].always_on_top);
        assert!(with(r#", "alwaysOnTop": "yes""#).is_err());
    }

    #[test]
    fn a_panel_goes_in_the_player_unless_it_names_the_capture_window() {
        let m = Manifest::parse(HELLO).unwrap();
        assert_eq!(m.panels[0].place, Place::Player);
        let capture = HELLO.replace(r#""entry": "Panel.tsx" }"#, r#""entry": "Panel.tsx", "place": "capture" }"#);
        assert_eq!(Manifest::parse(&capture).unwrap().panels[0].place, Place::Capture);
        let elsewhere = HELLO.replace(r#""entry": "Panel.tsx" }"#, r#""entry": "Panel.tsx", "place": "guide" }"#);
        assert!(Manifest::parse(&elsewhere).is_err());
    }

    #[test]
    fn bad_ids_versions_and_api_are_reported_together() {
        let bad = HELLO
            .replace("dev.example.hello", "Hello")
            .replace(r#""version": "0.1.0""#, r#""version": "1""#)
            .replace(r#""api": 2"#, r#""api": 3"#);
        let err = Manifest::parse(&bad).unwrap_err();
        assert!(err.contains("id `Hello`") && err.contains("version `1`") && err.contains("api 3"), "{err}");
    }

    #[test]
    fn min_marin_version_validates_format_and_compares_semver() {
        let with = |min: &str| HELLO.replace(r#""api": 2,"#, &format!(r#""api": 2, "minMarinVersion": "{min}","#));
        let ok = Manifest::parse(&with("0.1.0")).unwrap();
        assert_eq!(ok.min_marin_version.as_deref(), Some("0.1.0"));
        assert!(ok.check_host_version("0.1.0").is_ok());
        assert!(ok.check_host_version("0.2.0").is_ok());
        assert!(ok.check_host_version("0.1.0-beta.9").unwrap_err().contains("requires marin 0.1.0"));

        let pre = Manifest::parse(&with("0.1.0-beta.9")).unwrap();
        assert!(pre.check_host_version("0.1.0-beta.9").is_ok());
        assert!(pre.check_host_version("0.1.0-beta.10").is_ok());
        assert!(pre.check_host_version("0.1.0").is_ok());
        assert!(pre.check_host_version("0.1.0-beta.8").is_err());

        let too_new = Manifest::parse(&with("99.0.0")).unwrap_err();
        assert!(too_new.contains("requires marin 99.0.0") && too_new.contains("update marin"), "{too_new}");

        let invalid = Manifest::parse(&with("not-a-version")).unwrap_err();
        assert!(invalid.contains("minMarinVersion `not-a-version`"), "{invalid}");
        assert!(Manifest::parse(&with("0.1.0-")).is_err());
    }

    #[test]
    fn ipc_capabilities_validate_and_match_patterns() {
        let with_ipc = |ipc: &str| HELLO.replace(r#""clipboard": true"#, &format!(r#""clipboard": true, "ipc": {ipc}"#));
        let m = Manifest::parse(&with_ipc(r#"["discord-ipc-*", "my_app.sock"]"#)).unwrap();
        assert!(m.capabilities.to_nsh().get("ipc").is_none());
        assert!(m.capabilities.allows_ipc("discord-ipc-0"));
        assert!(m.capabilities.allows_ipc("discord-ipc-9"));
        assert!(m.capabilities.allows_ipc("my_app.sock"));
        assert!(!m.capabilities.allows_ipc("other-ipc-0"));
        assert!(!m.capabilities.allows_ipc("my_app.sock2"));
        assert!(!Capabilities::default().allows_ipc("discord-ipc-0"));
        assert!(!Capabilities { ipc: vec!["*".into()], ..Default::default() }.allows_ipc("discord-ipc-0"));

        let long = format!("\"{}\"", "a".repeat(101));
        for bad in [r#"["*"]"#, r#"[""]"#, r#"["."]"#, r#"[".."]"#, r#"["a*b"]"#, r#"["a**"]"#, r#"["../x"]"#, r#"["a/b"]"#, r#"["x y"]"#, &format!("[{long}]")] {
            assert!(Manifest::parse(&with_ipc(bad)).is_err(), "{bad}");
        }
    }
}
