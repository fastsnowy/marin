//! `plugin.json`: what a plugin is, its entries, what it may reach and its settings.

use std::path::Path;

use nsh_core::JsonValue;
use serde::{Deserialize, Serialize};

use crate::api::Place;
use crate::settings::SettingField;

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

    /// Converts from nsh's capability JSON; unsupported nsh keys are refused.
    pub fn from_nsh(value: &JsonValue) -> Result<Capabilities, String> {
        let mut obj = value.as_object().cloned().ok_or("capabilities are not an object")?;
        if let Some(fs) = obj.remove("fs") {
            obj.insert("files".into(), fs);
        }
        serde_json::from_value(JsonValue::Object(obj)).map_err(|e| format!("capabilities: {e}"))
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
        Ok(manifest)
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

fn valid_version(version: &str) -> bool {
    let core = version.split_once('-').map_or(version, |(core, _)| core);
    let parts: Vec<_> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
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
}
