//! `manifest.json`: a plugin's metadata, permissions and settings schema, parsed once at
//! discovery. Unknown keys anywhere are errors, so a misspelled or invented permission never
//! loads silently.
//!
//! What a plugin does (its commands, panels, processors and so on) is not declared here: the
//! plugin registers those from its `onload()` at run time (see [`Extension`]).

use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::types::PixelFormat;

/// A plugin id such as `dev.marin.frame-filters`: 1-64 of `[a-z0-9._-]`, starting with a
/// letter or digit. It names the plugin's data folder, so it must be a safe file name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PluginId(String);

/// An extension id within one plugin, with the same rules as [`PluginId`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ExtensionId(String);

fn valid_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
        && !s.contains("..")
}

macro_rules! id_type {
    ($t:ident) => {
        impl TryFrom<String> for $t {
            type Error = String;
            fn try_from(s: String) -> Result<Self, String> {
                if valid_id(&s) {
                    Ok(Self(s))
                } else {
                    Err(format!(
                        "{s:?} is not a valid id (1-64 of a-z 0-9 . _ -, no \"..\")"
                    ))
                }
            }
        }
        impl From<$t> for String {
            fn from(id: $t) -> String {
                id.0
            }
        }
        impl $t {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}
id_type!(PluginId);
id_type!(ExtensionId);

/// What kind of work a registered extension does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum World {
    /// Edits captured frames (`addProcessor`).
    Processor,
    /// Fills capture metadata (`addEnricher`).
    Enricher,
    /// Receives saved captures (`addSink`).
    Sink,
    /// Draws corner badges over the video (`addOverlay`).
    Overlay,
    /// Shows a side panel (`addPanel`).
    Panel,
    /// Runs when the user invokes it (`addCommand`).
    Command,
    /// Supplies chapters for a source (`addChapterProvider`).
    Chapter,
}

impl World {
    pub const ALL: [World; 7] = [
        World::Processor,
        World::Enricher,
        World::Sink,
        World::Overlay,
        World::Panel,
        World::Command,
        World::Chapter,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            World::Processor => "processor",
            World::Enricher => "enricher",
            World::Sink => "sink",
            World::Overlay => "overlay",
            World::Panel => "panel",
            World::Command => "command",
            World::Chapter => "chapter",
        }
    }

    pub fn parse(s: &str) -> Option<World> {
        World::ALL.into_iter().find(|w| w.as_str() == s)
    }
}

impl fmt::Display for World {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One extension a running plugin registered (`this.addCommand({ id, name, ... })` and the
/// like).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extension {
    pub id: ExtensionId,
    pub world: World,
    /// The `name` it registered with.
    pub label: String,
    pub description: Option<String>,
    /// A processor's pixel format.
    pub format: Option<PixelFormat>,
    /// A command's default shortcuts, such as `mod+shift+c`.
    pub hotkeys: Vec<String>,
}

/// One `permissions.ipc` entry: `discord-ipc`, `discord-ipc-*` (prefix), or `*` (any target).
/// 1-64 of `[a-z0-9._-]` with at most one trailing `*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpcPattern {
    /// Without the trailing `*`.
    stem: String,
    wildcard: bool,
}

impl IpcPattern {
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = || format!("ipc: {s:?} is not 1-64 of a-z 0-9 . _ - with an optional trailing *");
        let ok_chars = |t: &str| {
            t.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
        };
        if !(1..=64).contains(&s.len()) || s.contains("..") {
            return Err(bad());
        }
        let (stem, wildcard) = match s.strip_suffix('*') {
            Some(stem) => (stem, true),
            None => (s, false),
        };
        if !ok_chars(stem) || (!wildcard && stem.is_empty()) {
            return Err(bad());
        }
        Ok(IpcPattern {
            stem: stem.to_string(),
            wildcard,
        })
    }

    pub fn matches(&self, target: &str) -> bool {
        if self.wildcard {
            target.starts_with(&self.stem)
        } else {
            target == self.stem
        }
    }
}

impl fmt::Display for IpcPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.stem)?;
        if self.wildcard {
            f.write_str("*")?;
        }
        Ok(())
    }
}

/// Whether `target` is a well-formed ipc target name (what a plugin passes to `marin.ipc.connect`).
pub(crate) fn valid_ipc_target(target: &str) -> bool {
    (1..=64).contains(&target.len())
        && !target.contains("..")
        && target
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
}

/// One `permissions.hosts` entry: `example.com`, `*.example.com` (subdomains only),
/// `localhost:41595`, or `*` (any host). Without a port it matches every port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPattern {
    host: HostMatch,
    port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HostMatch {
    Any,
    Exact(String),
    /// `*.example.com`, stored as `.example.com`.
    Subdomains(String),
}

impl HostPattern {
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = || format!("hosts: {s:?} is not host, host:port, *.domain or *");
        let lower = s.trim().to_ascii_lowercase();
        // An IPv6 literal keeps its brackets, as `Url::host_str` does.
        let split = match lower.strip_prefix('[') {
            Some(rest) => rest
                .split_once(']')
                .map(|(h, p)| (format!("[{h}]"), p.strip_prefix(':').unwrap_or(p))),
            None => Some(match lower.split_once(':') {
                Some((h, p)) => (h.to_string(), p),
                None => (lower.clone(), ""),
            }),
        };
        let (host, port) = split.ok_or_else(bad)?;
        let port = match port {
            "" => None,
            p => Some(p.parse::<u16>().map_err(|_| bad())?),
        };
        let label_ok = |h: &str| {
            !h.is_empty()
                && h.split('.').all(|l| {
                    !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                })
        };
        let host = if host == "*" {
            HostMatch::Any
        } else if let Some(domain) = host.strip_prefix("*.") {
            label_ok(domain)
                .then(|| HostMatch::Subdomains(format!(".{domain}")))
                .ok_or_else(bad)?
        } else if label_ok(&host) || (host.starts_with('[') && host.ends_with(']')) {
            HostMatch::Exact(host)
        } else {
            return Err(bad());
        };
        Ok(HostPattern { host, port })
    }

    /// `host` is lower case as [`url::Url::host_str`] gives it (IPv6 in brackets).
    pub fn matches(&self, host: &str, port: Option<u16>) -> bool {
        let host_ok = match &self.host {
            HostMatch::Any => true,
            HostMatch::Exact(h) => h == host,
            HostMatch::Subdomains(suffix) => host.ends_with(suffix.as_str()),
        };
        host_ok && self.port.is_none_or(|p| Some(p) == port)
    }
}

/// Written the way a manifest spells it, lower case.
impl fmt::Display for HostPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            HostMatch::Any => f.write_str("*")?,
            HostMatch::Exact(h) => f.write_str(h)?,
            HostMatch::Subdomains(suffix) => write!(f, "*{suffix}")?,
        }
        if let Some(p) = self.port {
            write!(f, ":{p}")?;
        }
        Ok(())
    }
}

/// `[permissions]`. Everything defaults to off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    /// Hosts `fetch` and `this.app.ws` may reach. Empty means no network.
    pub hosts: Vec<HostPattern>,
    /// Local sockets and pipes `marin.ipc` may open. Empty means none.
    pub ipc: Vec<IpcPattern>,
    /// `this.app.storage` works.
    pub storage: bool,
    /// The plugin receives captured images. Without it a sink gets none.
    pub capture: bool,
    /// The plugin learns what is being watched: program, guide, enrichment, captions and the
    /// capture's work, episode, tags and source. Without it an enricher sees no program.
    pub program: bool,
    /// `marin.clipboard.writeText` works.
    pub clipboard: bool,
    /// `marin.ui.notify` works.
    pub notify: bool,
    /// `marin.ui.saveFile` works.
    pub export: bool,
    /// `marin.player` works.
    pub control: bool,
}

impl Permissions {
    pub fn allows_host(&self, host: &str, port: Option<u16>) -> bool {
        self.hosts.iter().any(|p| p.matches(host, port))
    }

    pub fn allows_ipc(&self, target: &str) -> bool {
        self.ipc.iter().any(|p| p.matches(target))
    }
}

#[derive(Clone, Debug)]
pub struct Manifest {
    pub id: PluginId,
    pub name: String,
    pub version: semver::Version,
    /// `minAppVersion`.
    pub app_min_version: semver::Version,
    pub description: Option<String>,
    pub author: Option<String>,
    pub author_url: Option<String>,
    pub license: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    /// The plugin folder.
    pub dir: PathBuf,
    /// Absolute path of the entry module (`main`).
    pub entry: PathBuf,
    pub permissions: Permissions,
    /// JSON Schema for the settings object, when the plugin has settings.
    pub settings_schema: Option<serde_json::Value>,
}

#[derive(Debug)]
pub struct ManifestError(pub String);

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ManifestError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawManifest {
    id: PluginId,
    name: String,
    version: semver::Version,
    min_app_version: semver::Version,
    description: Option<String>,
    author: Option<String>,
    author_url: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
    repository: Option<String>,
    #[serde(default = "default_main")]
    main: PathBuf,
    #[serde(default)]
    permissions: RawPermissions,
    /// A path to a JSON file inside the plugin folder, or an inline object.
    settings_schema: Option<serde_json::Value>,
}

fn default_main() -> PathBuf {
    PathBuf::from("main.js")
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPermissions {
    #[serde(default)]
    hosts: Vec<String>,
    #[serde(default)]
    ipc: Vec<String>,
    #[serde(default)]
    storage: bool,
    #[serde(default)]
    capture: bool,
    #[serde(default)]
    program: bool,
    #[serde(default)]
    clipboard: bool,
    #[serde(default)]
    notify: bool,
    #[serde(default)]
    export: bool,
    #[serde(default)]
    control: bool,
}

/// A path inside the plugin folder: relative, no `..`.
fn inside(dir: &Path, rel: &Path, key: &str) -> Result<PathBuf, ManifestError> {
    let ok = rel
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !ok || rel.as_os_str().is_empty() {
        return Err(ManifestError(format!(
            "{key}: {} must be a relative path inside the plugin folder",
            rel.display()
        )));
    }
    Ok(dir.join(rel))
}

/// The file name of a plugin's manifest.
pub const MANIFEST_FILE: &str = "manifest.json";

/// Parses `manifest.json` text from the plugin folder `dir` against the running app version.
pub fn parse(
    text: &str,
    dir: &Path,
    app_version: &semver::Version,
) -> Result<Manifest, ManifestError> {
    let raw: RawManifest =
        serde_json::from_str(text).map_err(|e| ManifestError(format!("{MANIFEST_FILE}: {e}")))?;
    let err = |m: String| Err(ManifestError(format!("{}: {m}", raw.id)));

    if &raw.min_app_version > app_version {
        return err(format!(
            "needs marin {} or later, this is {app_version}",
            raw.min_app_version
        ));
    }
    let p = raw.permissions;
    let permissions = Permissions {
        hosts: p
            .hosts
            .iter()
            .map(|h| HostPattern::parse(h))
            .collect::<Result<_, _>>()
            .map_err(|m| ManifestError(format!("{}: {m}", raw.id)))?,
        ipc: p
            .ipc
            .iter()
            .map(|t| IpcPattern::parse(t))
            .collect::<Result<_, _>>()
            .map_err(|m| ManifestError(format!("{}: {m}", raw.id)))?,
        storage: p.storage,
        capture: p.capture,
        program: p.program,
        clipboard: p.clipboard,
        notify: p.notify,
        export: p.export,
        control: p.control,
    };
    let settings_schema = match raw.settings_schema {
        None => None,
        Some(serde_json::Value::String(rel)) => {
            let path = inside(dir, Path::new(&rel), "settingsSchema")?;
            let text = std::fs::read_to_string(&path)
                .map_err(|e| ManifestError(format!("{}: {e}", path.display())))?;
            let schema: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| ManifestError(format!("{}: {e}", path.display())))?;
            Some(schema)
        }
        Some(obj @ serde_json::Value::Object(_)) => Some(obj),
        Some(_) => {
            return err(
                "settingsSchema must be a path to a JSON file or a JSON Schema object".into(),
            );
        }
    };
    if settings_schema.as_ref().is_some_and(|s| !s.is_object()) {
        return err("settingsSchema must be a JSON object".into());
    }
    Ok(Manifest {
        id: raw.id.clone(),
        name: raw.name,
        version: raw.version,
        app_min_version: raw.min_app_version,
        description: raw.description,
        author: raw.author,
        author_url: raw.author_url,
        license: raw.license,
        homepage: raw.homepage,
        repository: raw.repository,
        dir: dir.to_path_buf(),
        entry: inside(dir, &raw.main, "main")?,
        permissions,
        settings_schema,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v010() -> semver::Version {
        semver::Version::new(0, 1, 0)
    }

    fn parse_with(permissions: &str) -> Result<Manifest, ManifestError> {
        let text = format!(
            r#"{{"id": "dev.example.m", "name": "M", "version": "0.1.0", "minAppVersion": "0.1.0",
               "main": "main.ts", "permissions": {{{permissions}}}}}"#
        );
        parse(&text, Path::new("/p"), &v010())
    }

    #[test]
    fn a_manifest_parses_with_defaults() {
        let m = parse(
            r#"{"id": "dev.example.m", "name": "M", "version": "0.2.0", "minAppVersion": "0.1.0",
                "authorUrl": "https://example.com"}"#,
            Path::new("/p"),
            &v010(),
        )
        .unwrap();
        assert_eq!(m.entry, PathBuf::from("/p/main.js"));
        assert_eq!(m.dir, PathBuf::from("/p"));
        assert_eq!(m.author_url.as_deref(), Some("https://example.com"));
        assert_eq!(m.permissions, Permissions::default());
    }

    #[test]
    fn an_unknown_key_or_permission_is_rejected() {
        let e = parse_with(r#""network": true"#).unwrap_err();
        assert!(e.0.contains("unknown field `network`"), "{e}");
        let e = parse(
            r#"{"id": "a", "name": "M", "version": "0.1.0", "minAppVersion": "0.1.0", "extension": []}"#,
            Path::new("/p"),
            &v010(),
        )
        .unwrap_err();
        assert!(e.0.contains("unknown field `extension`"), "{e}");
    }

    #[test]
    fn ipc_patterns_match_exact_prefix_and_any() {
        let m = parse_with(r#""ipc": ["discord-ipc", "obs-*"]"#).unwrap();
        let p = &m.permissions;
        assert!(p.allows_ipc("discord-ipc"));
        assert!(!p.allows_ipc("discord-ipc-0"));
        assert!(p.allows_ipc("obs-websocket"));
        assert!(!p.allows_ipc("other"));
        let shown: Vec<String> = p.ipc.iter().map(|i| i.to_string()).collect();
        assert_eq!(shown, ["discord-ipc", "obs-*"]);
        assert!(IpcPattern::parse("*").unwrap().matches("anything"));
        for bad in ["", "Discord", "a/b", "a\\b", "..", "a*b", "**"] {
            assert!(IpcPattern::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn host_patterns_match_hosts_and_ports() {
        let m = parse_with(r#""hosts": ["localhost:41595", "*.example.com", "API.test"]"#).unwrap();
        let p = &m.permissions;
        assert!(p.allows_host("localhost", Some(41595)));
        assert!(!p.allows_host("localhost", Some(8080)));
        assert!(p.allows_host("a.b.example.com", Some(443)));
        assert!(!p.allows_host("example.com", Some(443)));
        assert!(!p.allows_host("evilexample.com", Some(443)));
        assert!(p.allows_host("api.test", Some(80)));
        let v6 = parse_with(r#""hosts": ["[::1]:8080"]"#).unwrap();
        assert!(v6.permissions.allows_host("[::1]", Some(8080)));
        assert!(!v6.permissions.allows_host("[::1]", Some(80)));
        let shown: Vec<String> = p.hosts.iter().map(|h| h.to_string()).collect();
        assert_eq!(shown, ["localhost:41595", "*.example.com", "api.test"]);
        assert!(parse_with(r#""hosts": ["http://x"]"#).is_err());
    }

    #[test]
    fn paths_must_stay_in_the_plugin_folder() {
        let e = parse(
            r#"{"id": "a", "name": "M", "version": "0.1.0", "minAppVersion": "0.1.0", "main": "../evil.js"}"#,
            Path::new("/p"),
            &v010(),
        )
        .unwrap_err();
        assert!(e.0.contains("inside the plugin folder"), "{e}");
    }

    #[test]
    fn an_inline_settings_schema_is_kept() {
        let m = parse(
            r#"{"id": "a", "name": "M", "version": "0.1.0", "minAppVersion": "0.1.0",
                "settingsSchema": {"type": "object", "properties": {"n": {"type": "number"}}}}"#,
            Path::new("/p"),
            &v010(),
        )
        .unwrap();
        assert_eq!(
            m.settings_schema.unwrap()["properties"]["n"]["type"],
            "number"
        );
    }

    #[test]
    fn a_newer_min_app_version_is_rejected() {
        let e = parse(
            r#"{"id": "a", "name": "M", "version": "0.1.0", "minAppVersion": "9.0.0"}"#,
            Path::new("/p"),
            &v010(),
        )
        .unwrap_err();
        assert!(e.0.contains("needs marin 9.0.0"), "{e}");
    }

    #[test]
    fn worlds_round_trip_through_their_names() {
        for w in World::ALL {
            assert_eq!(World::parse(w.as_str()), Some(w));
        }
        assert_eq!(World::parse("hook"), None);
    }
}
