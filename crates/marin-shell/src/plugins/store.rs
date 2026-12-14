//! Where plugins live on disk and how they get there: plugins installed from a GitHub release
//! under `<marin data>/plugins/<id>/bundle/` with the release they came from in `source.json`,
//! built folders under `<marin data>/plugins-dev/<id>/` (developer mode), plugins shipped with marin
//! in its install folder (listed in its `bundled.json`), and the host's own state
//! (`plugins/host.json`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use marin_plugins::Manifest;
use marin_plugins::manifest::Capabilities;
use serde_json::{Value, json};

const CONFIG: &str = "host.json";
/// The list of the plugins shipped with marin, in the folder that holds them.
const BUNDLED_INDEX: &str = "bundled.json";

#[derive(Clone, Debug)]
pub struct Layout {
    /// Installed plugins, their data and the host's state.
    pub root: PathBuf,
    /// Built folders, loaded in developer mode only.
    pub dev: PathBuf,
    /// The plugins shipped with marin (read only).
    pub bundled: Option<PathBuf>,
}

impl Layout {
    pub fn new(state: &Path) -> Layout {
        Layout { root: state.join("plugins"), dev: state.join("plugins-dev"), bundled: None }
    }

    pub fn with_bundled(self, bundled: Option<PathBuf>) -> Layout {
        Layout { bundled, ..self }
    }

    /// The plugin's data directory (`Plugin::set_data_dir`): its saved settings and storage, and
    /// for an installed plugin, its bundles and where they came from.
    pub fn data(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    pub fn bundle(&self, id: &str) -> PathBuf {
        self.data(id).join("bundle")
    }

    /// Where a release of `id` is downloaded before it replaces the bundle.
    pub fn staging(&self, id: &str) -> PathBuf {
        self.root.join(format!(".{id}.download"))
    }

    pub fn dev_dir(&self, id: &str) -> PathBuf {
        self.dev.join(id)
    }
}

/// What the host remembers: the plugins turned on and developer mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub enabled: BTreeSet<String>,
    pub dev_mode: bool,
    /// The bundled plugins whose default (on or off) was applied once: the user's choice after
    /// that is kept, and a plugin first bundled by a later marin still gets its default.
    pub bundled_seen: BTreeSet<String>,
}

impl Config {
    pub fn load(layout: &Layout) -> Config {
        let Ok(text) = std::fs::read_to_string(layout.root.join(CONFIG)) else { return Config::default() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return Config::default() };
        let ids = |key: &str| v[key].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        Config { enabled: ids("enabled"), dev_mode: v["devMode"].as_bool().unwrap_or(false), bundled_seen: ids("bundledSeen") }
    }

    pub fn save(&self, layout: &Layout) -> Result<(), String> {
        let v = json!({ "enabled": self.enabled, "devMode": self.dev_mode, "bundledSeen": self.bundled_seen });
        write_atomic(&layout.root.join(CONFIG), serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?.as_slice())
    }

    /// Turns on the bundled plugins seen for the first time whose default is on. Returns whether
    /// anything changed.
    pub fn apply_bundled(&mut self, bundled: &[Bundled]) -> bool {
        let mut changed = false;
        for b in bundled {
            if !self.bundled_seen.insert(b.id.clone()) {
                continue;
            }
            if b.enabled {
                self.enabled.insert(b.id.clone());
            }
            changed = true;
        }
        changed
    }
}

/// A plugin shipped with marin.
#[derive(Clone, Debug, PartialEq)]
pub struct Bundled {
    pub id: String,
    /// Its built folder.
    pub dir: PathBuf,
    /// Whether it starts turned on.
    pub enabled: bool,
}

/// Where the plugins shipped with marin are: `MARIN_BUNDLED_PLUGINS`, else `plugins` in the app
/// bundle's `Resources` (macOS) or beside the executable (Windows).
pub fn bundled_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("MARIN_BUNDLED_PLUGINS").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    Some(if cfg!(target_os = "macos") { dir.parent()?.join("Resources/plugins") } else { dir.join("plugins") })
}

/// The bundled plugins `bundled.json` lists, whose folder holds a plugin. Only listed folders
/// count: unzipping a newer marin over an older one may leave a folder behind.
pub fn bundled(layout: &Layout) -> Vec<Bundled> {
    let Some(root) = &layout.bundled else { return Vec::new() };
    let Ok(text) = std::fs::read_to_string(root.join(BUNDLED_INDEX)) else { return Vec::new() };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        println!("plugins: {} is not JSON", root.join(BUNDLED_INDEX).display());
        return Vec::new();
    };
    v["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let dir = root.join(p["dir"].as_str()?);
            let manifest = Manifest::read(&dir.join("plugin.json")).map_err(|e| println!("plugins: bundled {}: {e}", dir.display())).ok()?;
            Some(Bundled { id: manifest.id, dir, enabled: p["enabled"].as_bool().unwrap_or(false) })
        })
        .collect()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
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

/// A plugin found on disk.
#[derive(Debug, PartialEq)]
pub enum Found {
    Installed { id: String },
    Dev { id: String },
    Bundled { id: String, dir: PathBuf },
}

/// One plugin per id, by id: a built folder (in developer mode) over an installed release over a
/// bundled plugin.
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
    let mut found: BTreeMap<String, Found> = bundled(layout).into_iter().map(|b| (b.id.clone(), Found::Bundled { id: b.id, dir: b.dir })).collect();
    found.extend(ids(&layout.root, &|p| p.join("bundle/plugin.json")).into_iter().map(|id| (id.clone(), Found::Installed { id })));
    if dev_mode {
        found.extend(ids(&layout.dev, &|p| p.join("plugin.json")).into_iter().map(|id| (id.clone(), Found::Dev { id })));
    }
    found.into_values().collect()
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
    // A bundled plugin runs without the install prompt, so a release must not take its id.
    if bundled(layout).iter().any(|b| b.id == id) {
        return Err(format!("{id} は marin に同梱されています。置き換えられるのは開発者モードのフォルダだけです"));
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
pub const ALWAYS: &str = "プレイヤーの操作、marin の設定の読み書き、ローカル IPC（ソケット・名前付きパイプ）";

pub fn capability_labels(c: &Capabilities) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(network) = &c.network {
        let mut hosts: Vec<String> = network["hosts"].as_array().map(|h| h.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        hosts.extend(network["http"].as_array().into_iter().flatten().filter_map(|rule| rule["host"].as_str().map(str::to_owned)));
        out.push(if hosts.is_empty() { "ネットワーク".to_owned() } else { format!("ネットワーク: {}", hosts.join(", ")) });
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
    out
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
    fn the_host_state_survives_a_restart_and_capabilities_read_in_words() {
        let dir = temp("config");
        let layout = Layout::new(&dir);
        let config = Config { enabled: ["dev.example.hi".to_owned()].into(), dev_mode: true, bundled_seen: ["dev.marin.x".to_owned()].into() };
        config.save(&layout).unwrap();
        assert_eq!(Config::load(&layout), config);
        let http = Capabilities::from_nsh(&json!({ "network": { "http": [{ "host": "cal.syoboi.jp", "methods": ["GET"] }] } })).unwrap();
        assert_eq!(capability_labels(&http), vec!["ネットワーク: cal.syoboi.jp"]);
        std::fs::remove_dir_all(&dir).unwrap();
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

    #[test]
    fn only_listed_bundled_folders_load_and_an_installed_or_built_one_takes_their_place() {
        let dir = temp("bundled");
        let shipped = dir.join("app");
        built(&shipped.join("hi"), "// bundled");
        built(&shipped.join("stale"), "// left by an older marin");
        std::fs::write(shipped.join("bundled.json"), r#"{ "plugins": [{ "dir": "hi", "enabled": true }, { "dir": "missing" }] }"#).unwrap();
        let layout = Layout::new(&dir.join("state")).with_bundled(Some(shipped.clone()));
        let bundled_hi = Found::Bundled { id: "dev.example.hi".into(), dir: shipped.join("hi") };
        assert_eq!(scan(&layout, true), vec![bundled_hi]);

        let source = Source { repo: "o/hi".into(), tag: "v1".into() };
        assert!(install_release(&layout, &built(&layout.staging("dev.example.hi"), "// v1"), &source).unwrap_err().contains("同梱"));
        std::fs::remove_dir_all(layout.staging("dev.example.hi")).unwrap();

        // A release installed before marin bundled the plugin stays in use.
        built(&layout.bundle("dev.example.hi"), "// installed");
        assert_eq!(scan(&layout, true), vec![Found::Installed { id: "dev.example.hi".into() }]);
        install_folder(&layout, &built(&dir.join("src"), "// dev")).unwrap();
        assert_eq!(scan(&layout, true), vec![Found::Dev { id: "dev.example.hi".into() }]);
        assert_eq!(scan(&layout, false), vec![Found::Installed { id: "dev.example.hi".into() }]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bundled_default_applies_once_and_the_users_choice_stays() {
        let bundled = |id: &str, enabled| Bundled { id: id.into(), dir: PathBuf::new(), enabled };
        let mut config = Config::default();
        assert!(config.apply_bundled(&[bundled("a", true), bundled("b", false)]));
        assert_eq!(config.enabled, BTreeSet::from(["a".to_owned()]));
        config.enabled.remove("a");
        assert!(!config.apply_bundled(&[bundled("a", true), bundled("b", false)]));
        assert!(config.apply_bundled(&[bundled("a", true), bundled("c", true)]));
        assert_eq!(config.enabled, BTreeSet::from(["c".to_owned()]));
    }
}
