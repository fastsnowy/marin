//! `plugin.toml`: parsed once at discovery into typed values. Unknown keys anywhere are errors,
//! so a misspelled or invented permission never loads silently.
//!
//! Every `[[extension]]` names its own `world`, so one plugin can, for example, enrich captures
//! and also show a panel.

use std::collections::HashSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::types::HookEventKind;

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

/// What kind of work an extension does. One plugin may declare extensions of several worlds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum World {
    /// Edits captured frames (`processors[id]`: `accepts`, `process`).
    Processor,
    /// Fills capture metadata (`enrichers[id]`: `enrich`).
    Enricher,
    /// Receives saved captures (`sinks[id]`: `send`).
    Sink,
    /// Draws corner badges over the video (`overlays[id]`: `render`).
    Overlay,
    /// Shows a side panel (`panels[id]`: `render`, `onAction`).
    Panel,
    /// Runs when the user invokes it (`commands[id]`: `run`).
    Command,
    /// Reacts to player events (`hooks[id]`: `onEvent`).
    Hook,
    /// Supplies chapters for a source (`chapters[id]`: `provide`).
    Chapter,
}

impl World {
    pub const ALL: [World; 8] = [
        World::Processor,
        World::Enricher,
        World::Sink,
        World::Overlay,
        World::Panel,
        World::Command,
        World::Hook,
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
            World::Hook => "hook",
            World::Chapter => "chapter",
        }
    }

    /// The property of the plugin's default export that holds this world's extensions.
    pub fn collection(self) -> &'static str {
        match self {
            World::Processor => "processors",
            World::Enricher => "enrichers",
            World::Sink => "sinks",
            World::Overlay => "overlays",
            World::Panel => "panels",
            World::Command => "commands",
            World::Hook => "hooks",
            World::Chapter => "chapters",
        }
    }

    /// The functions every extension of this world must have.
    pub fn required_functions(self) -> &'static [&'static str] {
        match self {
            World::Processor => &["accepts", "process"],
            World::Enricher => &["enrich"],
            World::Sink => &["send"],
            World::Overlay | World::Panel => &["render"],
            World::Command => &["run"],
            World::Hook => &["onEvent"],
            World::Chapter => &["provide"],
        }
    }
}

impl fmt::Display for World {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One `[[extension]]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extension {
    pub id: ExtensionId,
    pub world: World,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    /// The events a hook receives. Required for hooks, not allowed for other worlds.
    #[serde(default)]
    pub events: Vec<HookEventKind>,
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
    /// Hosts `marin.http` and `marin.ws` may reach. Empty means no network.
    pub hosts: Vec<HostPattern>,
    /// Local sockets and pipes `marin.ipc` may open. Empty means none.
    pub ipc: Vec<IpcPattern>,
    /// `marin.storage` works.
    pub storage: bool,
    /// The plugin receives captured images. Required for sinks.
    pub capture: bool,
    /// The plugin learns what is being watched: program, guide, enrichment, captions and the
    /// capture's work, episode, tags and source. Required for enrichers.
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
    /// The plugin API the plugin is written against. Only `1` exists.
    pub api_version: u32,
    pub id: PluginId,
    pub name: String,
    pub version: semver::Version,
    pub app_min_version: semver::Version,
    pub description: Option<String>,
    pub author: Option<String>,
    pub license: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    /// Absolute path of the plugin JavaScript entry file.
    pub entry: PathBuf,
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

    /// The worlds the plugin's extensions cover, each once, in [`World::ALL`] order.
    pub fn worlds(&self) -> Vec<World> {
        World::ALL
            .into_iter()
            .filter(|w| self.has_world(*w))
            .collect()
    }

    pub fn has_world(&self, world: World) -> bool {
        self.extensions.iter().any(|e| e.world == world)
    }

    pub fn extensions_for(&self, world: World) -> impl Iterator<Item = &Extension> {
        self.extensions.iter().filter(move |e| e.world == world)
    }

    /// Every extension is a processor, so the plugin only ever runs inside `process`.
    pub fn is_processor_only(&self) -> bool {
        self.extensions.iter().all(|e| e.world == World::Processor)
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
    #[serde(default = "default_api_version")]
    api_version: u32,
    id: PluginId,
    name: String,
    version: semver::Version,
    app_min_version: semver::Version,
    description: Option<String>,
    author: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
    repository: Option<String>,
    #[serde(default = "default_entry")]
    entry: PathBuf,
    #[serde(default)]
    permissions: RawPermissions,
    #[serde(default, rename = "extension")]
    extensions: Vec<Extension>,
    /// A path to a JSON file inside the plugin folder, or an inline table.
    settings_schema: Option<toml::Value>,
}

fn default_api_version() -> u32 {
    1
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

/// Parses `plugin.toml` text from the plugin folder `dir` against the running app version.
pub fn parse(
    text: &str,
    dir: &Path,
    app_version: &semver::Version,
) -> Result<Manifest, ManifestError> {
    let raw: RawManifest = toml::from_str(text).map_err(|e| ManifestError(e.to_string()))?;
    let err = |m: String| Err(ManifestError(format!("{}: {m}", raw.id)));

    if raw.api_version != 1 {
        return err(format!(
            "api_version {} is not supported; this marin supports api_version 1",
            raw.api_version
        ));
    }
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
    for e in &raw.extensions {
        match (e.world == World::Hook, e.events.is_empty()) {
            (true, true) => {
                return err(format!(
                    "hook extension {} must list the events it receives in `events`",
                    e.id
                ));
            }
            (false, false) => {
                return err(format!(
                    "extension {} is a {}, only hooks take `events`",
                    e.id, e.world
                ));
            }
            _ => {}
        }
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
    let mut manifest = Manifest {
        api_version: raw.api_version,
        id: raw.id.clone(),
        name: raw.name,
        version: raw.version,
        app_min_version: raw.app_min_version,
        description: raw.description,
        author: raw.author,
        license: raw.license,
        homepage: raw.homepage,
        repository: raw.repository,
        entry: inside(dir, &raw.entry, "entry")?,
        extensions: raw.extensions,
        permissions,
        settings_schema: None,
    };
    check_permissions(&manifest).map_err(|m| ManifestError(format!("{}: {m}", raw.id)))?;
    manifest.settings_schema = match raw.settings_schema {
        None => None,
        Some(toml::Value::String(rel)) => {
            let path = inside(dir, Path::new(&rel), "settings_schema")?;
            let text = std::fs::read_to_string(&path)
                .map_err(|e| ManifestError(format!("{}: {e}", path.display())))?;
            let schema: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| ManifestError(format!("{}: {e}", path.display())))?;
            Some(schema)
        }
        Some(table @ toml::Value::Table(_)) => Some(
            serde_json::to_value(table)
                .map_err(|e| ManifestError(format!("{}: settings_schema: {e}", raw.id)))?,
        ),
        Some(_) => {
            return err(
                "settings_schema must be a path to a JSON file or a [settings_schema] table".into(),
            );
        }
    };
    if manifest
        .settings_schema
        .as_ref()
        .is_some_and(|s| !s.is_object())
    {
        return err("settings_schema must be a JSON object".into());
    }
    Ok(manifest)
}

/// Permissions that every world needs, and ones a processor-only plugin can never use.
fn check_permissions(m: &Manifest) -> Result<(), String> {
    let p = &m.permissions;
    if m.has_world(World::Sink) && !p.capture {
        return Err("a sink receives captures, so it must set permissions.capture = true".into());
    }
    if m.has_world(World::Enricher) && !p.program {
        return Err(
            "an enricher reads program info, so it must set permissions.program = true".into(),
        );
    }
    if m.is_processor_only() {
        let unusable = [
            (!p.hosts.is_empty(), "hosts"),
            (!p.ipc.is_empty(), "ipc"),
            (p.storage, "storage"),
            (p.clipboard, "clipboard"),
            (p.notify, "notify"),
            (p.export, "export"),
            (p.control, "control"),
        ];
        if let Some((_, name)) = unusable.iter().find(|(set, _)| *set) {
            return Err(format!(
                "a processor-only plugin cannot use side effects while it runs, so \
                 permissions.{name} cannot apply"
            ));
        }
    }
    Ok(())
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
        [[extension]]
        id = "send"
        world = "sink"
        label = "Send"
    "#;

    fn v010() -> semver::Version {
        semver::Version::new(0, 1, 0)
    }

    fn parse_with(permissions: &str) -> Result<Manifest, ManifestError> {
        let text = format!("{BASE}\n[permissions]\n{permissions}");
        parse(&text, Path::new("/p"), &v010())
    }

    fn manifest(extensions: &str, permissions: &str) -> Result<Manifest, ManifestError> {
        let text = format!(
            r#"id = "dev.example.m"
            name = "M"
            version = "0.1.0"
            app_min_version = "0.1.0"
            {extensions}
            [permissions]
            {permissions}"#
        );
        parse(&text, Path::new("/p"), &v010())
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
    fn a_top_level_world_is_rejected_and_every_extension_needs_one() {
        let text = BASE.replace(
            "entry = \"sink.js\"",
            "entry = \"sink.js\"\nworld = \"sink\"",
        );
        let e = parse(
            &format!("{text}\n[permissions]\ncapture = true"),
            Path::new("/p"),
            &v010(),
        )
        .unwrap_err();
        assert!(e.0.contains("unknown field `world`"), "{e}");
        let e = manifest("[[extension]]\nid = \"a\"\nlabel = \"A\"", "").unwrap_err();
        assert!(e.0.contains("missing field `world`"), "{e}");
    }

    #[test]
    fn only_api_version_1_loads() {
        let ok = parse_with("capture = true").unwrap();
        assert_eq!(ok.api_version, 1);
        let text = format!("api_version = 2\n{BASE}\n[permissions]\ncapture = true");
        let e = parse(&text, Path::new("/p"), &v010()).unwrap_err();
        assert!(e.0.contains("api_version 2 is not supported"), "{e}");
    }

    #[test]
    fn one_plugin_can_declare_several_worlds() {
        let m = manifest(
            r#"description = "All in one"
            author = "marin"
            license = "MIT"
            homepage = "https://example.com"
            repository = "https://github.com/example/m"
            [[extension]]
            id = "panel"
            world = "panel"
            label = "Panel"
            [[extension]]
            id = "enrich"
            world = "enricher"
            label = "Enrich"
            description = "Fills the work"
            [[extension]]
            id = "on-program"
            world = "hook"
            label = "Hook"
            events = ["program-changed", "tick"]
            [[extension]]
            id = "panel2"
            world = "panel"
            label = "Panel 2""#,
            "program = true\nnotify = true",
        )
        .unwrap();
        assert_eq!(m.worlds(), [World::Enricher, World::Panel, World::Hook]);
        assert!(m.has_world(World::Panel));
        assert!(!m.has_world(World::Sink));
        assert_eq!(m.extensions_for(World::Panel).count(), 2);
        assert!(!m.is_processor_only());
        assert_eq!(m.description.as_deref(), Some("All in one"));
        assert_eq!(m.license.as_deref(), Some("MIT"));
        let hook = m
            .extension(&"on-program".to_string().try_into().unwrap())
            .unwrap();
        assert_eq!(
            hook.events,
            [HookEventKind::ProgramChanged, HookEventKind::Tick]
        );
    }

    #[test]
    fn hooks_need_events_and_other_worlds_take_none() {
        let e = manifest(
            "[[extension]]\nid = \"h\"\nworld = \"hook\"\nlabel = \"H\"",
            "",
        )
        .unwrap_err();
        assert!(e.0.contains("must list the events"), "{e}");
        let e = manifest(
            "[[extension]]\nid = \"c\"\nworld = \"command\"\nlabel = \"C\"\nevents = [\"tick\"]",
            "",
        )
        .unwrap_err();
        assert!(e.0.contains("only hooks take `events`"), "{e}");
        let e = manifest(
            "[[extension]]\nid = \"h\"\nworld = \"hook\"\nlabel = \"H\"\nevents = [\"bogus\"]",
            "",
        )
        .unwrap_err();
        assert!(e.0.contains("bogus"), "{e}");
    }

    #[test]
    fn processor_only_plugins_may_read_the_program_but_have_no_side_effects() {
        let proc = "[[extension]]\nid = \"p\"\nworld = \"processor\"\nlabel = \"P\"";
        assert!(
            manifest(proc, "program = true")
                .unwrap()
                .is_processor_only()
        );
        for perm in [
            "storage = true",
            "hosts = [\"a.test\"]",
            "ipc = [\"discord-ipc\"]",
            "clipboard = true",
            "notify = true",
            "export = true",
            "control = true",
        ] {
            let e = manifest(proc, perm).unwrap_err();
            assert!(e.0.contains("processor-only"), "{perm}: {e}");
        }
        // A processor next to a panel may use them, outside `process`.
        let mixed = format!("{proc}\n[[extension]]\nid = \"x\"\nworld = \"panel\"\nlabel = \"X\"");
        assert!(manifest(&mixed, "storage = true").is_ok());
    }

    #[test]
    fn an_enricher_needs_the_program_permission() {
        let e = manifest(
            "[[extension]]\nid = \"e\"\nworld = \"enricher\"\nlabel = \"E\"",
            "",
        )
        .unwrap_err();
        assert!(e.0.contains("permissions.program"), "{e}");
    }

    #[test]
    fn ipc_patterns_match_exact_prefix_and_any() {
        let m = manifest(
            "[[extension]]\nid = \"c\"\nworld = \"command\"\nlabel = \"C\"",
            r#"ipc = ["discord-ipc", "obs-*"]"#,
        )
        .unwrap();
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
        let e = parse(&text, Path::new("/p"), &v010()).unwrap_err();
        assert!(e.0.contains("inside the plugin folder"), "{e}");
    }

    #[test]
    fn an_inline_settings_schema_table_becomes_json() {
        let text = format!(
            r#"{BASE}
            [permissions]
            capture = true
            [settings_schema]
            type = "object"
            required = ["url"]
            [settings_schema.properties.url]
            type = "string"
            "#
        );
        let m = parse(&text, Path::new("/p"), &v010()).unwrap();
        assert_eq!(
            m.settings_schema.unwrap(),
            serde_json::json!({
                "type": "object",
                "required": ["url"],
                "properties": { "url": { "type": "string" } }
            })
        );
    }

    #[test]
    fn single_file_js_plugin_parses_frontmatter() {
        let src = r#"/* @marin-plugin
id = "dev.user.quick"
name = "Quick Enricher"
version = "0.1.0"
app_min_version = "0.1.0"

[permissions]
program = true

[[extension]]
id = "quick"
world = "enricher"
label = "Quick"
*/
export default { enrichers: { quick: { enrich() { return {}; } } } };
"#;
        let m = parse_single_file(src, Path::new("/plugins/quick.js"), &v010()).unwrap();
        assert_eq!(m.id.as_str(), "dev.user.quick");
        assert_eq!(m.entry, PathBuf::from("/plugins/quick.js"));
        assert_eq!(m.worlds(), [World::Enricher]);
    }

    #[test]
    fn a_newer_app_min_version_is_rejected() {
        let text = BASE.replace("app_min_version = \"0.1.0\"", "app_min_version = \"9.0.0\"");
        let text = format!("{text}\n[permissions]\ncapture = true");
        let e = parse(&text, Path::new("/p"), &v010()).unwrap_err();
        assert!(e.0.contains("needs marin 9.0.0"), "{e}");
    }
}
