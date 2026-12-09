//! Where plugins live on disk and how they get there: signed packages under
//! `<marin data>/plugins/<id>/`, unsigned folders under `<marin data>/plugins-dev/<id>/`, the host's
//! own state (`plugins/host.json`) and the trust a package is verified against.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use marin_plugins::Manifest;
use marin_plugins::manifest::Capabilities;
use nsh_package::{PublicKey, TrustStore};
use serde_json::{Value, json};

/// The package file kept for each installed plugin, verified again on every start.
const PACKAGE: &str = "package.nshpkg";
const CONFIG: &str = "host.json";

/// The public keys of marin's offline roots, compiled in. Empty until the release key exists
/// (F1); until then every package goes through the trust prompt.
const MARIN_ROOTS: &[&str] = &[];

#[derive(Clone, Debug)]
pub struct Layout {
    /// Packages, the plugins' data and the host's state.
    pub root: PathBuf,
    /// Unsigned folders, loaded in developer mode only.
    pub dev: PathBuf,
}

impl Layout {
    pub fn new(state: &Path) -> Layout {
        Layout { root: state.join("plugins"), dev: state.join("plugins-dev") }
    }

    /// The plugin's data directory (`Plugin::set_data_dir`): its saved settings and storage, and
    /// for a package, the package and where it is unpacked.
    pub fn data(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    pub fn package(&self, id: &str) -> PathBuf {
        self.data(id).join(PACKAGE)
    }

    pub fn dev_dir(&self, id: &str) -> PathBuf {
        self.dev.join(id)
    }
}

/// What the host remembers: the plugins turned on, developer mode, and the roots the user trusted,
/// each for one plugin id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub enabled: BTreeSet<String>,
    pub dev_mode: bool,
    /// `(plugin id, root public key in base64)`.
    pub roots: Vec<(String, String)>,
}

impl Config {
    pub fn load(layout: &Layout) -> Config {
        let Ok(text) = std::fs::read_to_string(layout.root.join(CONFIG)) else { return Config::default() };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { return Config::default() };
        let strings = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        Config {
            enabled: strings(&v["enabled"]),
            dev_mode: v["devMode"].as_bool().unwrap_or(false),
            roots: v["trustedRoots"]
                .as_array()
                .map(|a| a.iter().filter_map(|r| Some((r["plugin"].as_str()?.to_owned(), r["key"].as_str()?.to_owned()))).collect())
                .unwrap_or_default(),
        }
    }

    pub fn save(&self, layout: &Layout) -> Result<(), String> {
        let roots: Vec<Value> = self.roots.iter().map(|(plugin, key)| json!({ "plugin": plugin, "key": key })).collect();
        let v = json!({ "enabled": self.enabled, "devMode": self.dev_mode, "trustedRoots": roots });
        write_atomic(&layout.root.join(CONFIG), serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?.as_slice())
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// An installed plugin found on disk.
#[derive(Debug, PartialEq)]
pub enum Found {
    Package { id: String },
    Dev { id: String },
}

/// The installed packages, and in developer mode the unsigned folders, by id. A folder holding
/// no package (a legacy plugin) is not a plugin of this host.
pub fn scan(layout: &Layout, dev_mode: bool) -> Vec<Found> {
    let ids = |dir: &Path, has: &dyn Fn(&Path) -> bool| -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| has(&e.path()))
            .filter_map(|e| e.file_name().to_str().map(str::to_owned))
            .collect();
        ids.sort();
        ids
    };
    let mut out: Vec<Found> = ids(&layout.root, &|p| p.join(PACKAGE).is_file()).into_iter().map(|id| Found::Package { id }).collect();
    if dev_mode {
        out.extend(ids(&layout.dev, &|p| p.join("plugin.json").is_file()).into_iter().map(|id| Found::Dev { id }));
    }
    out
}

/// What a package of `id` is verified against: marin's roots and the roots the user trusted for
/// that id, with the builds accepted before (rollback protection, `nsh-trust.json`).
pub fn trust_for(layout: &Layout, config: &Config, id: &str, extra: Option<&str>) -> Result<TrustStore, String> {
    let mut trust = TrustStore::open(&layout.root).map_err(|e| e.to_string())?;
    let keys = MARIN_ROOTS.iter().copied().chain(config.roots.iter().filter(|(p, _)| p == id).map(|(_, k)| k.as_str())).chain(extra);
    for key in keys {
        trust.add_root(PublicKey::from_base64(key).map_err(|e| e.to_string())?);
    }
    Ok(trust)
}

/// What the user is asked before trusting a self-signed package's root.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub path: PathBuf,
    pub id: String,
    pub name: String,
    pub version: String,
    /// The root key's id (the first 8 bytes of its SHA-256, in hex).
    pub fingerprint: String,
    pub capabilities: Vec<String>,
    /// The root's public key, base64.
    pub root: String,
}

/// A package checked before installing it.
#[derive(Clone, Debug, PartialEq)]
pub enum Inspection {
    /// Signed under a root marin or the user trusts already.
    Trusted,
    /// Signed under a root nobody trusted yet, shipped next to it (`<name>.root.pub` or
    /// `root.pub`): installs once the user accepts the prompt.
    NeedsTrust(Prompt),
}

/// Checks the package at `path` against the trust it would install with.
pub fn inspect(layout: &Layout, config: &Config, path: &Path) -> Result<Inspection, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let id = nsh_package::verify_signature(&bytes).map_err(|e| e.to_string())?.app().id.clone();
    let trust = trust_for(layout, config, &id, None)?;
    match trust.verify(&bytes, nsh_engine::BYTECODE_VERSION) {
        Ok(_) => return Ok(Inspection::Trusted),
        Err(nsh_package::Error::UntrustedKey(_)) => {}
        Err(e) => return Err(e.to_string()),
    }
    let root = shipped_root(path).ok_or("この署名のルート鍵を信頼していません（パッケージの隣に root.pub がありません）")?;
    let key = PublicKey::from_base64(root.trim()).map_err(|e| format!("root.pub: {e}"))?;
    let mut alone = TrustStore::new();
    alone.add_root(key);
    let package = alone.verify(&bytes, nsh_engine::BYTECODE_VERSION).map_err(|e| format!("同梱のルート鍵で検証できません: {e}"))?;
    let manifest = package
        .assets
        .iter()
        .find(|(p, _)| p == "plugin.json")
        .and_then(|(_, b)| std::str::from_utf8(b).ok())
        .ok_or("plugin.json がありません")
        .and_then(|text| Manifest::parse(text).map_err(|_| "plugin.json が正しくありません"))?;
    let capabilities = match &package.capabilities {
        Some(c) => Capabilities::from_nsh(c)?,
        None => Capabilities::default(),
    };
    Ok(Inspection::NeedsTrust(Prompt {
        path: path.to_path_buf(),
        id: package.app.id.clone(),
        name: manifest.name,
        version: package.app.version.clone(),
        fingerprint: key.id(),
        capabilities: capability_labels(&capabilities),
        root: key.to_base64(),
    }))
}

fn shipped_root(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let dir = path.parent()?;
    [dir.join(format!("{stem}.root.pub")), dir.join("root.pub")].iter().find_map(|p| std::fs::read_to_string(p).ok())
}

/// Verifies the package at `path` (with `root` trusted too, when the user just accepted it) and
/// keeps it as the plugin's package. Returns its id.
pub fn install_package(layout: &Layout, config: &Config, path: &Path, root: Option<&str>) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let id = nsh_package::verify_signature(&bytes).map_err(|e| e.to_string())?.app().id.clone();
    let mut trust = trust_for(layout, config, &id, root)?;
    let package = trust.verify(&bytes, nsh_engine::BYTECODE_VERSION).map_err(|e| e.to_string())?;
    write_atomic(&layout.package(&id), &bytes)?;
    trust.accept(&package).map_err(|e| e.to_string())?;
    Ok(id)
}

/// Copies the built plugin folder `src` (its `plugin.json` and bundles) to the developer folders.
/// Returns its id.
pub fn install_folder(layout: &Layout, src: &Path) -> Result<String, String> {
    let manifest = Manifest::read(&src.join("plugin.json"))?;
    if let Some((surface, _)) = manifest.surfaces().into_iter().find(|(s, _)| !src.join(s.file_name()).is_file()) {
        return Err(format!("{} がありません。先にビルドしてください", surface.file_name()));
    }
    let dest = layout.dev_dir(&manifest.id);
    let tmp = layout.dev.join(format!(".{}.tmp", manifest.id));
    let _ = std::fs::remove_dir_all(&tmp);
    copy_dir(src, &tmp).map_err(|e| format!("{}: {e}", src.display()))?;
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&tmp, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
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

/// Removes everything of plugin `id`: its package or folder, its settings and its storage.
pub fn uninstall(layout: &Layout, id: &str) -> Result<(), String> {
    for dir in [layout.data(id), layout.dev_dir(id)] {
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    }
    Ok(())
}

/// What a plugin may reach, in words for the plugin list and the trust prompt.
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
    use nsh_package::{App, Contents, SecretKey};

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marin-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const MANIFEST: &str = r#"{ "id": "dev.example.hi", "name": "Hi", "version": "1.0.0", "api": 1, "main": "main.ts",
        "capabilities": { "network": { "hosts": ["api.example.com"] } } }"#;

    fn signed_package(dir: &Path) -> (PathBuf, PublicKey) {
        let root = SecretKey::generate().unwrap();
        let release = SecretKey::generate().unwrap();
        let cert = nsh_package::certify(&root, &release.public(), &["dev.example.*".into()], 0, u64::MAX / 2);
        let contents = Contents {
            app: App { id: "dev.example.hi".into(), name: "Hi".into(), version: "1.0.0".into(), build: 1 },
            capabilities: Some(json!({ "network": { "hosts": ["api.example.com"] } })),
            source: "export {};".into(),
            bytecode: None,
            source_map: None,
            assets: vec![("plugin.json".into(), MANIFEST.as_bytes().to_vec())],
            min_runtime: None,
        };
        let bytes = nsh_package::build(&contents, &release, &cert).unwrap();
        let path = dir.join("hi.nshpkg");
        std::fs::write(&path, bytes).unwrap();
        (path, root.public())
    }

    #[test]
    fn a_self_signed_package_needs_the_users_trust_then_installs_and_verifies_again_on_its_own() {
        let dir = temp("trust");
        let layout = Layout::new(&dir.join("state"));
        let mut config = Config::default();
        let (path, root) = signed_package(&dir);
        assert!(inspect(&layout, &config, &path).unwrap_err().contains("root.pub"));
        std::fs::write(dir.join("root.pub"), root.to_base64()).unwrap();
        let Inspection::NeedsTrust(prompt) = inspect(&layout, &config, &path).unwrap() else { panic!("trusted without a prompt") };
        assert_eq!((prompt.id.as_str(), prompt.name.as_str(), prompt.fingerprint.clone()), ("dev.example.hi", "Hi", root.id()));
        assert_eq!(prompt.capabilities, vec!["ネットワーク: api.example.com"]);
        let http = Capabilities::from_nsh(&json!({ "network": { "http": [{ "host": "cal.syoboi.jp", "methods": ["GET"] }] } })).unwrap();
        assert_eq!(capability_labels(&http), vec!["ネットワーク: cal.syoboi.jp"]);
        assert!(install_package(&layout, &config, &path, None).is_err());
        let id = install_package(&layout, &config, &path, Some(&prompt.root)).unwrap();
        config.roots.push((id.clone(), prompt.root.clone()));
        config.save(&layout).unwrap();
        let config = Config::load(&layout);
        assert_eq!(inspect(&layout, &config, &path).unwrap(), Inspection::Trusted);
        assert_eq!(scan(&layout, false), vec![Found::Package { id: id.clone() }]);
        let other = Config { roots: vec![("dev.example.other".into(), prompt.root)], ..Config::default() };
        let bytes = std::fs::read(layout.package(&id)).unwrap();
        assert!(trust_for(&layout, &other, &id, None).unwrap().verify(&bytes, nsh_engine::BYTECODE_VERSION).is_err(), "a root is trusted for its own id only");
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
}
