//! `plugin.toml`: parsed once at discovery into typed values. Unknown keys anywhere are errors,
//! so a misspelled or invented permission never loads silently.

use std::collections::HashSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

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

/// The extension world the plugin implements. One plugin implements one world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum World {
    Processor,
    Sink,
    Enricher,
    Overlay,
    Panel,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extension {
    pub id: ExtensionId,
    pub label: String,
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
    fn parse(s: &str) -> Result<Self, String> {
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
    /// Hosts `http-request` may reach. Empty means no network.
    pub hosts: Vec<HostPattern>,
    /// `storage-get` and `storage-set` work.
    pub storage: bool,
    /// The plugin receives captured images. Required for sinks.
    pub capture: bool,
    /// The plugin learns what is being watched: program, service, work, episode, tags and
    /// source. Required for enrichers; a sink without it gets those fields blanked.
    pub program: bool,
}

impl Permissions {
    pub fn allows_host(&self, host: &str, port: Option<u16>) -> bool {
        self.hosts.iter().any(|p| p.matches(host, port))
    }
}

#[derive(Clone, Debug)]
pub struct Manifest {
    pub id: PluginId,
    pub name: String,
    pub version: semver::Version,
    pub app_min_version: semver::Version,
    /// Absolute path of the plugin JavaScript entry file.
    pub entry: PathBuf,
    pub world: World,
    /// At least one, ids unique.
    pub extensions: Vec<Extension>,
    pub permissions: Permissions,
    /// JSON Schema for the settings object, when the plugin has settings.
    pub settings_schema: Option<serde_json::Value>,
}

impl Manifest {
    pub fn extension(&self, id: &ExtensionId) -> Option<&Extension> {
        self.extensions.iter().find(|e| &e.id == id)
    }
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
#[serde(deny_unknown_fields)]
struct RawManifest {
    id: PluginId,
    name: String,
    version: semver::Version,
    app_min_version: semver::Version,
    #[serde(default = "default_entry")]
    entry: PathBuf,
    world: World,
    #[serde(default)]
    permissions: RawPermissions,
    #[serde(default, rename = "extension")]
    extensions: Vec<Extension>,
    settings_schema: Option<PathBuf>,
}

fn default_entry() -> PathBuf {
    PathBuf::from("main.js")
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPermissions {
    #[serde(default)]
    hosts: Vec<String>,
    #[serde(default)]
    storage: bool,
    #[serde(default)]
    capture: bool,
    #[serde(default)]
    program: bool,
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

/// Parses `plugin.toml` text from the plugin folder `dir` against the running app version.
pub fn parse(
    text: &str,
    dir: &Path,
    app_version: &semver::Version,
) -> Result<Manifest, ManifestError> {
    let raw: RawManifest = toml::from_str(text).map_err(|e| ManifestError(e.to_string()))?;
    let err = |m: String| Err(ManifestError(format!("{}: {m}", raw.id)));

    if &raw.app_min_version > app_version {
        return err(format!(
            "needs marin {} or later, this is {app_version}",
            raw.app_min_version
        ));
    }
    if raw.extensions.is_empty() {
        return err("declares no [[extension]]".into());
    }
    let mut seen = HashSet::new();
    if let Some(dup) = raw.extensions.iter().find(|e| !seen.insert(&e.id)) {
        return err(format!("extension id {} appears twice", dup.id));
    }
    let p = raw.permissions;
    let permissions = Permissions {
        hosts: p
            .hosts
            .iter()
            .map(|h| HostPattern::parse(h))
            .collect::<Result<_, _>>()
            .map_err(|m| ManifestError(format!("{}: {m}", raw.id)))?,
        storage: p.storage,
        capture: p.capture,
        program: p.program,
    };
    match raw.world {
        World::Processor if !permissions.hosts.is_empty() || permissions.storage => {
            return err(
                "a processor has no host imports, so hosts and storage cannot apply".into(),
            );
        }
        World::Sink if !permissions.capture => {
            return err(
                "a sink receives captures, so it must set permissions.capture = true".into(),
            );
        }
        World::Enricher if !permissions.program => {
            return err(
                "an enricher reads program info, so it must set permissions.program = true".into(),
            );
        }
        _ => {}
    }
    let entry = inside(dir, &raw.entry, "entry")?;
    let settings_schema = match raw.settings_schema {
        None => None,
        Some(rel) => {
            let path = inside(dir, &rel, "settings_schema")?;
            let text = std::fs::read_to_string(&path)
                .map_err(|e| ManifestError(format!("{}: {e}", path.display())))?;
            let schema: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| ManifestError(format!("{}: {e}", path.display())))?;
            if !schema.is_object() {
                return err("settings_schema must be a JSON object".into());
            }
            Some(schema)
        }
    };
    Ok(Manifest {
        id: raw.id,
        name: raw.name,
        version: raw.version,
        app_min_version: raw.app_min_version,
        entry,
        world: raw.world,
        extensions: raw.extensions,
        permissions,
        settings_schema,
    })
}

/// Extracts and parses a `/* @marin-plugin ... */` TOML manifest block from a standalone `.js`
/// file so users can drop a single `.js` file directly into the plugins directory.
pub fn parse_single_file(
    source: &str,
    file_path: &Path,
    app_version: &semver::Version,
) -> Result<Manifest, ManifestError> {
    let toml_text = extract_manifest_block(source).ok_or_else(|| {
        ManifestError(
            "single-file plugin must start with a /* @marin-plugin ... */ TOML block".into(),
        )
    })?;
    let dir = file_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = file_path
        .file_name()
        .ok_or_else(|| ManifestError("plugin path has no file name".into()))?;
    let mut manifest = parse(toml_text, dir, app_version)?;
    manifest.entry = dir.join(file_name);
    Ok(manifest)
}

pub(crate) fn extract_manifest_block(source: &str) -> Option<&str> {
    let trimmed = source.trim_start_matches('\u{feff}').trim_start();
    let rest = trimmed
        .strip_prefix("/*")?
        .trim_start_matches('*')
        .trim_start();
    let rest = rest.strip_prefix("@marin-plugin")?;
    if !rest.starts_with(['\n', '\r', ' ', '\t']) {
        return None;
    }
    let end = rest.find("*/")?;
    Some(rest[..end].trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
        id = "dev.example.sink"
        name = "Example"
        version = "0.1.0"
        app_min_version = "0.1.0"
        entry = "sink.js"
        world = "sink"
        [[extension]]
        id = "send"
        label = "Send"
    "#;

    fn parse_with(permissions: &str) -> Result<Manifest, ManifestError> {
        let text = format!("{BASE}\n[permissions]\n{permissions}");
        parse(&text, Path::new("/p"), &semver::Version::new(0, 1, 0))
    }

    #[test]
    fn an_unknown_permission_is_rejected() {
        let e = parse_with("capture = true\nnetwork = true").unwrap_err();
        assert!(e.0.contains("unknown field `network`"), "{e}");
    }

    #[test]
    fn a_sink_needs_the_capture_permission() {
        let e = parse_with("").unwrap_err();
        assert!(e.0.contains("permissions.capture"), "{e}");
    }

    #[test]
    fn host_patterns_match_hosts_and_ports() {
        let m = parse_with(
            r#"capture = true
            hosts = ["localhost:41595", "*.example.com", "API.test"]"#,
        )
        .unwrap();
        let p = &m.permissions;
        assert!(p.allows_host("localhost", Some(41595)));
        assert!(!p.allows_host("localhost", Some(8080)));
        assert!(p.allows_host("a.b.example.com", Some(443)));
        assert!(!p.allows_host("example.com", Some(443)));
        assert!(!p.allows_host("evilexample.com", Some(443)));
        assert!(p.allows_host("api.test", Some(80)));
        let v6 = parse_with(
            r#"capture = true
            hosts = ["[::1]:8080"]"#,
        )
        .unwrap();
        assert!(v6.permissions.allows_host("[::1]", Some(8080)));
        let shown: Vec<String> = p.hosts.iter().map(|h| h.to_string()).collect();
        assert_eq!(shown, ["localhost:41595", "*.example.com", "api.test"]);
        assert!(!v6.permissions.allows_host("[::1]", Some(80)));
        assert!(
            parse_with(
                r#"capture = true
            hosts = ["http://x"]"#
            )
            .is_err()
        );
    }

    #[test]
    fn paths_must_stay_in_the_plugin_folder() {
        let text = BASE.replace("sink.js", "../evil.js");
        let text = format!("{text}\n[permissions]\ncapture = true");
        let e = parse(&text, Path::new("/p"), &semver::Version::new(0, 1, 0)).unwrap_err();
        assert!(e.0.contains("inside the plugin folder"), "{e}");
    }

    #[test]
    fn single_file_js_plugin_parses_frontmatter() {
        let src = r#"/* @marin-plugin
id = "dev.user.quick"
name = "Quick Enricher"
version = "0.1.0"
app_min_version = "0.1.0"
world = "enricher"

[permissions]
program = true

[[extension]]
id = "quick"
label = "Quick"
*/
export function enrich(id, program) { return {}; }
"#;
        let m = parse_single_file(
            src,
            Path::new("/plugins/quick.js"),
            &semver::Version::new(0, 1, 0),
        )
        .unwrap();
        assert_eq!(m.id.as_str(), "dev.user.quick");
        assert_eq!(m.entry, PathBuf::from("/plugins/quick.js"));
        assert_eq!(m.world, World::Enricher);
    }

    #[test]
    fn a_newer_app_min_version_is_rejected() {
        let text = BASE.replace("app_min_version = \"0.1.0\"", "app_min_version = \"9.0.0\"");
        let text = format!("{text}\n[permissions]\ncapture = true");
        let e = parse(&text, Path::new("/p"), &semver::Version::new(0, 1, 0)).unwrap_err();
        assert!(e.0.contains("needs marin 9.0.0"), "{e}");
    }
}
