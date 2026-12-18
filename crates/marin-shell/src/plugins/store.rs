//! Where plugins live on disk and how they get there: plugins installed from a GitHub release
//! under `<marin data>/plugins/<id>/bundle/` with the release they came from in `source.json`,
//! built folders under `<marin data>/plugins-dev/<id>/` (developer mode), the plugins marin ships
//! (written to the same place as an installed one on each start), and the host's own state
//! (`plugins/host.json`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use marin_plugins::Manifest;
use marin_plugins::manifest::Capabilities;
use serde_json::{Value, json};

const CONFIG: &str = "host.json";

#[derive(Clone, Debug)]
pub struct Layout {
    /// Installed plugins, their data and the host's state.
    pub root: PathBuf,
    /// Built folders, loaded in developer mode only.
    pub dev: PathBuf,
}

impl Layout {
    pub fn new(state: &Path) -> Layout {
        Layout { root: state.join("plugins"), dev: state.join("plugins-dev") }
    }

    /// The plugin's data directory (`Plugin::set_data_dir`): its saved settings and storage, and
    /// for an installed plugin, its bundles and where they came from.
    pub fn data(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    pub fn bundle(&self, id: &str) -> PathBuf {
        self.data(id).join("bundle")
    }

    /// Where a bundled plugin `id` is written before it replaces the bundle.
    pub fn staging(&self, id: &str) -> PathBuf {
        self.root.join(format!(".{id}.download"))
    }

    /// A new folder name for one download of a release of `id`, so downloads running at once
    /// never share one.
    pub fn download(&self, id: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        self.root.join(format!(".{id}.{}-{n}.download", std::process::id()))
    }

    pub fn dev_dir(&self, id: &str) -> PathBuf {
        self.dev.join(id)
    }
}

/// What the host remembers: the plugins turned on, in the order they load and their filters run,
/// and developer mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    /// Enabled plugin ids, first to last. They load in this order, and their native filters run in
    /// it too.
    pub enabled: Vec<String>,
    pub dev_mode: bool,
}

impl Config {
    pub fn load(layout: &Layout) -> Config {
        let Ok(text) = std::fs::read_to_string(layout.root.join(CONFIG)) else { return Config::default() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return Config::default() };
        let mut seen = BTreeSet::new();
        let enabled = v["enabled"]
            .as_array()
            .map(|a| a.iter().filter_map(|s| s.as_str()).filter(|id| !id.trim().is_empty() && seen.insert(*id)).map(str::to_owned).collect())
            .unwrap_or_default();
        Config { enabled, dev_mode: v["devMode"].as_bool().unwrap_or(false) }
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.enabled.iter().any(|p| p == id)
    }

    pub fn save(&self, layout: &Layout) -> Result<(), String> {
        let v = json!({ "enabled": self.enabled, "devMode": self.dev_mode });
        write_atomic(&layout.root.join(CONFIG), serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?.as_slice())
    }
}

/// The plugin order the settings page or a plugin asked for, followed by the enabled plugins it
/// leaves out, so an order that names only some of them still holds every one. Empty ids and
/// repeats go.
pub fn merged_plugin_order(order: Vec<String>, saved: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut order: Vec<String> = order.into_iter().filter(|id| !id.trim().is_empty() && seen.insert(id.clone())).collect();
    for id in saved {
        if !order.contains(id) {
            order.push(id.clone());
        }
    }
    order
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The plugins marin ships: their id and the files `marin-plugin build plugins/<name>
/// crates/marin-shell/bundled/<name>` wrote.
pub const BUNDLED: &[(&str, &[(&str, &str)])] = &[(
    "dev.marin.capture-tone",
    &[
        ("plugin.json", include_str!("../../bundled/capture-tone/plugin.json")),
        ("main.js", include_str!("../../bundled/capture-tone/main.js")),
        ("panel.tone.js", include_str!("../../bundled/capture-tone/panel.tone.js")),
    ],
)];

pub fn is_bundled(id: &str) -> bool {
    BUNDLED.iter().any(|(bundled, _)| *bundled == id)
}

/// Writes each plugin marin ships as an installed plugin's bundle, where it differs from what is
/// there. Its settings and data stay.
pub fn install_bundled(layout: &Layout) -> Result<(), String> {
    for (id, files) in BUNDLED {
        let dest = layout.bundle(id);
        let current = files.iter().all(|(name, text)| std::fs::read(dest.join(name)).is_ok_and(|on_disk| on_disk == text.as_bytes()));
        if current && Source::load(layout, id).is_none() {
            continue;
        }
        let staged = layout.staging(id);
        let _ = std::fs::remove_dir_all(&staged);
        std::fs::create_dir_all(&staged).map_err(|e| format!("{}: {e}", staged.display()))?;
        for (name, text) in *files {
            std::fs::write(staged.join(name), text).map_err(|e| format!("{}: {e}", staged.join(name).display()))?;
        }
        marin_plugins::dev::replace_dir(&staged, &dest)?;
        let _ = std::fs::remove_file(layout.data(id).join("source.json"));
    }
    Ok(())
}

/// The release an installed plugin came from (`source.json`).
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// `owner/name` on GitHub.
    pub repo: String,
    pub tag: String,
}

impl Source {
    pub fn load(layout: &Layout, id: &str) -> Option<Source> {
        let v: Value = serde_json::from_slice(&std::fs::read(layout.data(id).join("source.json")).ok()?).ok()?;
        Some(Source { repo: v["repo"].as_str()?.to_owned(), tag: v["tag"].as_str().unwrap_or_default().to_owned() })
    }

    fn save(&self, layout: &Layout, id: &str) -> Result<(), String> {
        let v = json!({ "repo": self.repo, "tag": self.tag });
        write_atomic(&layout.data(id).join("source.json"), v.to_string().as_bytes())
    }
}

/// An installed plugin found on disk.
#[derive(Debug, PartialEq)]
pub enum Found {
    Installed { id: String },
    Dev { id: String },
}

/// The installed plugins, and in developer mode the built folders, by id.
pub fn scan(layout: &Layout, dev_mode: bool) -> Vec<Found> {
    let ids = |dir: &Path, manifest: &dyn Fn(&Path) -> PathBuf| -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.') && manifest(&e.path()).is_file())
            .filter_map(|e| e.file_name().to_str().map(str::to_owned))
            .collect();
        ids.sort();
        ids
    };
    let mut out: Vec<Found> = ids(&layout.root, &|p| p.join("bundle/plugin.json")).into_iter().map(|id| Found::Installed { id }).collect();
    if dev_mode {
        out.extend(ids(&layout.dev, &|p| p.join("plugin.json")).into_iter().map(|id| Found::Dev { id }));
    }
    out
}

/// When the built folder `id` was last replaced: each build or copy writes a new `plugin.json`.
pub fn dev_stamp(layout: &Layout, id: &str) -> Option<SystemTime> {
    std::fs::metadata(layout.dev_dir(id).join("plugin.json")).and_then(|m| m.modified()).ok()
}

/// Makes the release downloaded to `staged` the bundle of its plugin, in place of an earlier
/// one, and records where it came from. A plugin installed from another repository keeps its id.
/// Returns the id.
pub fn install_release(layout: &Layout, staged: &Path, source: &Source) -> Result<String, String> {
    let id = check_built(staged)?.id;
    if is_bundled(&id) {
        return Err(format!("{id} は marin に同梱されています"));
    }
    if let Some(other) = Source::load(layout, &id).filter(|s| !s.repo.eq_ignore_ascii_case(&source.repo)) {
        return Err(format!("{id} は {} からインストール済みです。先に削除してください", other.repo));
    }
    marin_plugins::dev::replace_dir(staged, &layout.bundle(&id))?;
    source.save(layout, &id)?;
    Ok(id)
}

/// The manifest of the built folder `dir`, once every bundle it lists is there.
fn check_built(dir: &Path) -> Result<Manifest, String> {
    let manifest = Manifest::read(&dir.join("plugin.json"))?;
    if let Some((surface, _)) = manifest.surfaces().into_iter().find(|(s, _)| !dir.join(s.file_name()).is_file()) {
        return Err(format!("{} がありません。先にビルドしてください", surface.file_name()));
    }
    Ok(manifest)
}

/// Copies the built plugin folder `src` (its `plugin.json` and bundles) to the developer folders.
/// Returns its id.
pub fn install_folder(layout: &Layout, src: &Path) -> Result<String, String> {
    let manifest = check_built(src)?;
    let tmp = layout.dev.join(format!(".{}.tmp", manifest.id));
    let _ = std::fs::remove_dir_all(&tmp);
    copy_dir(src, &tmp).map_err(|e| format!("{}: {e}", src.display()))?;
    marin_plugins::dev::replace_dir(&tmp, &layout.dev_dir(&manifest.id))?;
    Ok(manifest.id)
}

fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest.join(entry.file_name()))?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), dest.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Removes everything of plugin `id`: its bundle or folder, its settings and its storage.
pub fn uninstall(layout: &Layout, id: &str) -> Result<(), String> {
    for dir in [layout.data(id), layout.dev_dir(id)] {
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    }
    Ok(())
}

/// What a plugin may reach, in words for the plugin list and the install prompt.
/// What every plugin may do without declaring it, for the install dialog and the plugin's row.
pub const ALWAYS: &str = "プレイヤーの操作、marin の設定の読み書き";

fn format_http_grant(rule: &nsh_core::access::HttpGrant) -> String {
    let target = match rule.port {
        Some(port) => format!("{}:{port}", rule.host.as_str()),
        None => rule.host.as_str().to_owned(),
    };
    let mut details = Vec::new();
    if !rule.schemes.is_empty() {
        details.push(rule.schemes.join("/"));
    }
    if !rule.methods.is_empty() {
        details.push(rule.methods.join(", "));
    }
    let mut paths = rule.paths.clone();
    paths.extend(rule.path_prefixes.iter().map(|p| format!("{p}*")));
    if !paths.is_empty() {
        details.push(paths.join(", "));
    }
    if details.is_empty() { target } else { format!("{target} ({})", details.join("; ")) }
}

fn network_items(c: &Capabilities) -> Vec<String> {
    let Some(network) = &c.network else { return Vec::new() };
    let mut items = Vec::new();
    if let Ok(parsed) = nsh_core::access::Capabilities::from_json(&c.to_nsh()) {
        items.extend(parsed.network.hosts.iter().map(|h| h.as_str().to_owned()));
        items.extend(parsed.network.http.iter().map(format_http_grant));
        items.extend(parsed.network.sockets.iter().map(|s| format!("TCP {}", s.to_string_form())));
    }
    if let Some(obj) = network.as_object() {
        for (k, v) in obj {
            if !matches!(k.as_str(), "hosts" | "http" | "sockets") {
                items.push(format!("{k}: {v}"));
            }
        }
    }
    items
}

pub fn capability_labels(c: &Capabilities) -> Vec<String> {
    let mut out = Vec::new();
    if c.network.is_some() {
        let items = network_items(c);
        out.push(if items.is_empty() { "ネットワーク".to_owned() } else { format!("ネットワーク: {}", items.join(", ")) });
    }
    if c.clipboard {
        out.push("クリップボード".to_owned());
    }
    if let Some(files) = &c.files {
        if !files.read.is_empty() {
            out.push(format!("ファイルの読み取り: {}", files.read.join(", ")));
        }
        if !files.write.is_empty() {
            out.push(format!("ファイルの書き込み: {}", files.write.join(", ")));
        }
    }
    if !c.ipc.is_empty() {
        out.push(format!("ローカル IPC: {}", c.ipc.join(", ")));
    }
    out
}

/// Capabilities `new` requests beyond `old`. Any widening of `network` (hosts, HTTP methods,
/// paths, schemes, ports, sockets, or extra keys), `clipboard`, `files`, or `ipc` is reported so
/// an update never grants more access silently.
pub fn added_capabilities(old: &Capabilities, new: &Capabilities) -> Vec<String> {
    let mut added = Vec::new();
    if let Some(new_net_json) = &new.network {
        match &old.network {
            None => {
                let items = network_items(new);
                added.push(if items.is_empty() { "ネットワーク".to_owned() } else { format!("ネットワーク: {}", items.join(", ")) });
            }
            Some(old_net_json) if old_net_json != new_net_json => {
                let mut items = Vec::new();
                match (
                    nsh_core::access::Capabilities::from_json(&old.to_nsh()),
                    nsh_core::access::Capabilities::from_json(&new.to_nsh()),
                ) {
                    (Ok(old_nsh), Ok(new_nsh)) => {
                        for host in &new_nsh.network.hosts {
                            if !old_nsh.network.hosts.contains(host) {
                                items.push(host.as_str().to_owned());
                            }
                        }
                        for rule in &new_nsh.network.http {
                            if !old_nsh.network.http.contains(rule) && !old_nsh.network.hosts.contains(&rule.host) {
                                items.push(format_http_grant(rule));
                            }
                        }
                        for sock in &new_nsh.network.sockets {
                            if !old_nsh.network.sockets.contains(sock) {
                                items.push(format!("TCP {}", sock.to_string_form()));
                            }
                        }
                        if let Some(new_obj) = new_net_json.as_object() {
                            let old_obj = old_net_json.as_object();
                            for (k, v) in new_obj {
                                if !matches!(k.as_str(), "hosts" | "http" | "sockets") && old_obj.and_then(|o| o.get(k)) != Some(v) {
                                    items.push(format!("{k}: {v}"));
                                }
                            }
                        }
                    }
                    _ => {
                        items = network_items(new);
                        if items.is_empty() {
                            items.push(new_net_json.to_string());
                        }
                    }
                }
                if !items.is_empty() {
                    added.push(format!("ネットワーク: {}", items.join(", ")));
                }
            }
            Some(_) => {}
        }
    }
    if new.clipboard && !old.clipboard {
        added.push("クリップボード".to_owned());
    }
    if let Some(new_files) = &new.files {
        let old_read = old.files.as_ref().map(|f| f.read.as_slice()).unwrap_or(&[]);
        let added_read: Vec<&str> = new_files.read.iter().filter(|p| !old_read.contains(p)).map(String::as_str).collect();
        if !added_read.is_empty() {
            added.push(format!("ファイルの読み取り: {}", added_read.join(", ")));
        }
        let old_write = old.files.as_ref().map(|f| f.write.as_slice()).unwrap_or(&[]);
        let added_write: Vec<&str> = new_files.write.iter().filter(|p| !old_write.contains(p)).map(String::as_str).collect();
        if !added_write.is_empty() {
            added.push(format!("ファイルの書き込み: {}", added_write.join(", ")));
        }
    }
    let added_ipc: Vec<&str> = new
        .ipc
        .iter()
        .filter(|p| {
            let base = p.strip_suffix('*').unwrap_or(p);
            !old.ipc.iter().any(|o| match o.strip_suffix('*') {
                Some(prefix) => base.starts_with(prefix),
                None => o == *p,
            })
        })
        .map(String::as_str)
        .collect();
    if !added_ipc.is_empty() {
        added.push(format!("ローカル IPC: {}", added_ipc.join(", ")));
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marin-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const MANIFEST: &str = r#"{ "id": "dev.example.hi", "name": "Hi", "version": "1.0.0", "api": 2, "main": "main.ts",
        "capabilities": { "network": { "hosts": ["api.example.com"] } } }"#;

    fn built(dir: &Path, main: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("plugin.json"), MANIFEST).unwrap();
        std::fs::write(dir.join("main.js"), main).unwrap();
        dir.to_path_buf()
    }

    #[test]
    fn a_release_installs_records_its_source_and_keeps_its_id_for_its_own_repository() {
        let dir = temp("release");
        let layout = Layout::new(&dir.join("state"));
        let source = Source { repo: "o/hi".into(), tag: "v1".into() };
        assert_eq!(install_release(&layout, &built(&layout.staging("dev.example.hi"), "// v1"), &source).unwrap(), "dev.example.hi");
        assert_eq!(scan(&layout, false), vec![Found::Installed { id: "dev.example.hi".into() }]);
        assert_eq!(Source::load(&layout, "dev.example.hi"), Some(source));
        assert!(!layout.staging("dev.example.hi").exists());
        std::fs::write(layout.data("dev.example.hi").join("settings.json"), "{}").unwrap();

        let v2 = Source { repo: "O/HI".into(), tag: "v2".into() };
        install_release(&layout, &built(&layout.staging("dev.example.hi"), "// v2"), &v2).unwrap();
        assert_eq!(std::fs::read_to_string(layout.bundle("dev.example.hi").join("main.js")).unwrap(), "// v2");
        assert!(layout.data("dev.example.hi").join("settings.json").is_file(), "an update keeps the settings");

        let other = Source { repo: "someone/else".into(), tag: "v9".into() };
        assert!(install_release(&layout, &built(&layout.staging("dev.example.hi"), "// evil"), &other).unwrap_err().contains("O/HI"));
        assert_eq!(std::fs::read_to_string(layout.bundle("dev.example.hi").join("main.js")).unwrap(), "// v2");

        uninstall(&layout, "dev.example.hi").unwrap();
        assert_eq!(scan(&layout, false), vec![]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn downloads_running_at_once_get_their_own_folders_that_are_not_plugins() {
        let dir = temp("downloads");
        let layout = Layout::new(&dir);
        let (first, second) = (layout.download("dev.example.hi"), layout.download("dev.example.hi"));
        assert_ne!(first, second);
        built(&first, "// v1");
        built(&second, "// v2");
        assert_eq!(scan(&layout, false), vec![]);
        let source = Source { repo: "o/hi".into(), tag: "v1".into() };
        install_release(&layout, &first, &source).unwrap();
        assert!(second.join("plugin.json").is_file(), "one install leaves the other download alone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bundled_plugin_installs_on_start_keeps_its_settings_and_is_written_again_when_changed() {
        let dir = temp("bundled");
        let layout = Layout::new(&dir);
        install_bundled(&layout).unwrap();
        let (id, files) = BUNDLED[0];
        assert!(scan(&layout, false).contains(&Found::Installed { id: id.into() }));
        let plugin = marin_plugins::Plugin::open(&layout.bundle(id)).unwrap();
        assert_eq!(plugin.manifest.id, id);
        assert!(plugin.manifest.surfaces().iter().all(|(s, _)| files.iter().any(|(name, _)| *name == s.file_name())), "every bundle is embedded");

        std::fs::write(layout.data(id).join("settings.json"), "{}").unwrap();
        std::fs::write(layout.bundle(id).join("main.js"), "// old").unwrap();
        install_bundled(&layout).unwrap();
        assert_eq!(std::fs::read_to_string(layout.bundle(id).join("main.js")).unwrap(), files.iter().find(|(n, _)| *n == "main.js").unwrap().1);
        assert!(layout.data(id).join("settings.json").is_file());

        let staged = built(&layout.staging(id), "// release");
        std::fs::write(staged.join("plugin.json"), MANIFEST.replace("dev.example.hi", id)).unwrap();
        assert!(install_release(&layout, &staged, &Source { repo: "o/x".into(), tag: "v1".into() }).unwrap_err().contains("同梱"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_host_state_survives_a_restart_and_capabilities_read_in_words() {
        let dir = temp("config");
        let layout = Layout::new(&dir);
        let config = Config { enabled: vec!["dev.example.hi".to_owned(), "dev.example.there".to_owned()], dev_mode: true };
        config.save(&layout).unwrap();
        assert_eq!(Config::load(&layout), config);
        let http = Capabilities::from_nsh(&json!({ "network": { "http": [{ "host": "cal.syoboi.jp", "methods": ["GET"] }] } })).unwrap();
        assert_eq!(capability_labels(&http), vec!["ネットワーク: cal.syoboi.jp (GET)"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn added_capabilities_detects_http_method_path_socket_clipboard_and_file_widening() {
        let caps = |v: Value| Capabilities::from_nsh(&v).unwrap();
        let get_v1 = caps(json!({ "network": { "http": [{ "host": "cal.syoboi.jp", "methods": ["GET"], "paths": ["/v1"] }] } }));
        assert!(added_capabilities(&get_v1, &get_v1).is_empty());

        let post_v1 = caps(json!({ "network": { "http": [{ "host": "cal.syoboi.jp", "methods": ["GET", "POST"], "paths": ["/v1"] }] } }));
        let added = added_capabilities(&get_v1, &post_v1);
        assert_eq!(added, vec!["ネットワーク: cal.syoboi.jp (GET, POST; /v1)"]);

        let get_v1_v2 = caps(json!({ "network": { "http": [{ "host": "cal.syoboi.jp", "methods": ["GET"], "paths": ["/v1", "/v2"] }] } }));
        assert_eq!(added_capabilities(&get_v1, &get_v1_v2), vec!["ネットワーク: cal.syoboi.jp (GET; /v1, /v2)"]);

        let unrestricted_host = caps(json!({ "network": { "hosts": ["cal.syoboi.jp"] } }));
        assert_eq!(added_capabilities(&get_v1, &unrestricted_host), vec!["ネットワーク: cal.syoboi.jp"]);

        let with_socket = caps(json!({ "network": { "http": [{ "host": "cal.syoboi.jp", "methods": ["GET"], "paths": ["/v1"] }], "sockets": ["cal.syoboi.jp:443"] } }));
        assert_eq!(added_capabilities(&get_v1, &with_socket), vec!["ネットワーク: TCP cal.syoboi.jp:443"]);

        let with_more = caps(json!({
            "network": { "http": [{ "host": "cal.syoboi.jp", "methods": ["GET"], "paths": ["/v1"] }] },
            "clipboard": true,
            "fs": { "read": ["${dataDir}"], "write": ["${dataDir}"] }
        }));
        assert_eq!(
            added_capabilities(&get_v1, &with_more),
            vec!["クリップボード", "ファイルの読み取り: ${dataDir}", "ファイルの書き込み: ${dataDir}"]
        );
    }

    #[test]
    fn ipc_capabilities_label_and_added_detection() {
        assert!(!ALWAYS.contains("IPC"));
        let empty = Capabilities::default();
        let exact = Capabilities { ipc: vec!["discord-ipc-0".into()], ..Default::default() };
        let wild = Capabilities { ipc: vec!["discord-ipc-*".into()], ..Default::default() };
        let two = Capabilities { ipc: vec!["discord-ipc-0".into(), "discord-ipc-1".into()], ..Default::default() };

        assert_eq!(capability_labels(&wild), vec!["ローカル IPC: discord-ipc-*"]);
        assert_eq!(added_capabilities(&empty, &wild), vec!["ローカル IPC: discord-ipc-*"]);
        assert_eq!(added_capabilities(&exact, &wild), vec!["ローカル IPC: discord-ipc-*"]);
        assert_eq!(added_capabilities(&exact, &two), vec!["ローカル IPC: discord-ipc-1"]);
        assert!(added_capabilities(&wild, &wild).is_empty());
        assert!(added_capabilities(&wild, &exact).is_empty(), "narrowing is not an added capability");
    }

    #[test]
    fn a_new_plugin_order_keeps_the_plugins_it_leaves_out_after_the_ones_it_names() {
        let saved = ["a".to_owned(), "b".to_owned(), "c".to_owned()];
        assert_eq!(merged_plugin_order(vec!["b".into()], &saved), ["b", "a", "c"]);
        assert_eq!(merged_plugin_order(vec!["a".into(), "a".into(), " ".into(), "b".into()], &saved), ["a", "b", "c"]);
        assert_eq!(merged_plugin_order(vec!["d".into()], &saved), ["d", "a", "b", "c"]);
    }

    #[test]
    fn a_built_folder_installs_as_a_dev_plugin_and_loads_only_in_developer_mode() {
        let dir = temp("folder");
        let src = dir.join("built");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("plugin.json"), MANIFEST).unwrap();
        let layout = Layout::new(&dir.join("state"));
        assert!(install_folder(&layout, &src).unwrap_err().contains("main.js"));
        std::fs::write(src.join("main.js"), "export {};").unwrap();
        assert_eq!(install_folder(&layout, &src).unwrap(), "dev.example.hi");
        assert_eq!(scan(&layout, false), vec![]);
        assert_eq!(scan(&layout, true), vec![Found::Dev { id: "dev.example.hi".into() }]);
        uninstall(&layout, "dev.example.hi").unwrap();
        assert_eq!(scan(&layout, true), vec![]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_rebuilt_folder_shows_as_replaced_and_one_being_written_is_not_a_plugin() {
        let dir = temp("rebuilt");
        let layout = Layout::new(&dir.join("state"));
        install_folder(&layout, &built(&dir.join("v1"), "// v1")).unwrap();
        let first = dev_stamp(&layout, "dev.example.hi");
        assert!(first.is_some());
        built(&layout.dev.join(".dev.example.hi.tmp"), "// half");
        assert_eq!(scan(&layout, true), vec![Found::Dev { id: "dev.example.hi".into() }]);

        std::thread::sleep(std::time::Duration::from_millis(20));
        install_folder(&layout, &built(&dir.join("v2"), "// v2")).unwrap();
        assert_ne!(dev_stamp(&layout, "dev.example.hi"), first);
        assert_eq!(std::fs::read_to_string(layout.dev_dir("dev.example.hi").join("main.js")).unwrap(), "// v2");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
