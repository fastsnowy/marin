//! Turns a plugin path (a folder holding `manifest.json`, or a `.zip`) into a loaded [`Host`]
//! that holds only those plugins, staged in a temp folder so the developer's files are never
//! touched.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use marin_plugin_host::install::Installer;
use marin_plugin_host::{Host, HostConfig, MANIFEST_FILE, Manifest, PluginId};

use crate::util::{TempDir, copy_tree, skipped};

/// The plugin folders `path` names, before anything is copied. A `.zip` is unpacked into
/// `scratch`.
pub fn sources(path: &Path, scratch: &Path) -> Result<Vec<PathBuf>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        if !path.join(MANIFEST_FILE).is_file() {
            return Err(format!("{} has no {MANIFEST_FILE}", path.display()));
        }
        return Ok(vec![path.to_path_buf()]);
    }
    let lower = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if lower.ends_with(".zip") {
        let dir = scratch.join("unzipped");
        unzip(path, &dir)?;
        let mut found = Vec::new();
        find(&dir, 0, &mut found);
        found.sort();
        if found.is_empty() {
            return Err(format!(
                "{}: no folder with a {MANIFEST_FILE}",
                path.display()
            ));
        }
        return Ok(found);
    }
    Err(format!(
        "{}: expected a plugin folder (holding {MANIFEST_FILE}) or a .zip",
        path.display()
    ))
}

/// The same search the installer runs on an unpacked archive.
fn find(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if dir.join(MANIFEST_FILE).is_file() {
        out.push(dir.to_path_buf());
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|k| k.is_dir()) && depth < 4 && !skipped(&name) {
            find(&entry.path(), depth + 1, out);
        }
    }
}

fn unzip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let bad = |e: &dyn std::fmt::Display| format!("{}: {e}", zip_path.display());
    let file = std::fs::File::open(zip_path).map_err(|e| bad(&e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| bad(&e))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| bad(&e))?;
        if entry.is_symlink() {
            continue;
        }
        let Some(rel) = entry.enclosed_name() else {
            return Err(bad(&format!(
                "unsafe path {}",
                String::from_utf8_lossy(entry.name_raw())
            )));
        };
        let out = dest.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| bad(&e))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| bad(&e))?;
        }
        let mut w = std::fs::File::create(&out).map_err(|e| bad(&e))?;
        std::io::copy(&mut entry, &mut w).map_err(|e| bad(&e))?;
    }
    Ok(())
}

#[derive(Default)]
pub struct Options {
    /// Persistent plugin data folder; a temp one when `None`.
    pub data_dir: Option<PathBuf>,
    pub ipc_overrides: BTreeMap<String, PathBuf>,
}

/// A host holding just the plugins from one path.
pub struct Loaded {
    pub host: Host,
    /// In load order.
    pub ids: Vec<PluginId>,
    /// Staged copy → original path, to show the developer's paths in messages.
    rewrites: Vec<(String, String)>,
    /// Kept alive while the host runs; holds the staged plugins and maybe the data folder.
    pub scratch: TempDir,
}

impl Loaded {
    pub fn open(path: &Path, opts: Options) -> Result<Loaded, String> {
        let scratch = TempDir::new("load")?;
        let path = absolute(path);
        let found = sources(&path, scratch.path())?;
        if path.is_file()
            && path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
        {
            check_installable(&path, scratch.path())?;
        }
        let plugins_dir = scratch.path().join("plugins");
        std::fs::create_dir_all(&plugins_dir).map_err(|e| e.to_string())?;
        let mut rewrites = Vec::new();
        for (n, dir) in found.iter().enumerate() {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "plugin".into());
            let to = plugins_dir.join(format!("{n}-{name}"));
            copy_tree(dir, &to)?;
            rewrites.push((display(&to), display(dir)));
        }
        let data_dir = match opts.data_dir {
            Some(d) => absolute(&d),
            None => scratch.path().join("plugin-data"),
        };
        let mut config = HostConfig::new(plugins_dir, data_dir);
        config.ipc_overrides = opts.ipc_overrides;
        let (host, errors) = Host::load(config)?;
        let mut loaded = Loaded {
            ids: host.manifests().map(|m| m.id.clone()).collect(),
            host,
            rewrites,
            scratch,
        };
        if !errors.is_empty() {
            let shown: Vec<String> = errors
                .iter()
                .map(|e| loaded.shown(&e.to_string()))
                .collect();
            return Err(shown.join("\n"));
        }
        // Load order follows the staged names, which follow `found`.
        let order: Vec<PathBuf> = loaded
            .rewrites
            .iter()
            .map(|(s, _)| PathBuf::from(s))
            .collect();
        loaded.ids.sort_by_key(|id| {
            let dir = &loaded.host.manifest(id).expect("loaded").dir;
            order.iter().position(|s| dir.starts_with(s))
        });
        Ok(loaded)
    }

    pub fn manifest(&self, id: &PluginId) -> &Manifest {
        self.host.manifest(id).expect("ids come from the host")
    }

    /// `text` with staged paths replaced by the developer's.
    pub fn shown(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (staged, original) in &self.rewrites {
            out = out.replace(staged.as_str(), original);
        }
        out
    }

    /// Starts a plugin the way enabling it in the app does; a failure names the developer's
    /// paths and carries the plugin's log.
    pub fn start(&self, id: &PluginId) -> Result<(), String> {
        let started = self.host.enable(id);
        started.map_err(|e| {
            let mut msg = format!("{id}: {}", self.shown(&e.to_string()));
            for l in self.host.logs(id) {
                msg.push_str(&format!(
                    "\n  [{}] {}",
                    l.level.as_str(),
                    self.shown(&l.message)
                ));
            }
            msg
        })
    }

    /// The only plugin, for commands that act on one.
    pub fn single(&self) -> Result<PluginId, String> {
        match self.ids.as_slice() {
            [one] => Ok(one.clone()),
            many => Err(format!(
                "this archive holds {} plugins ({}); run one at a time",
                many.len(),
                many.iter()
                    .map(PluginId::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }
}

/// Stages the archive the way the app's installer does, so a zip that validates also installs.
fn check_installable(zip: &Path, scratch: &Path) -> Result<(), String> {
    let root = scratch.join("install-check");
    let config = HostConfig::new(root.join("plugins"), root.join("plugin-data"));
    let staged = Installer::new(&config)
        .stage_path(zip)
        .map_err(|e| format!("the app would not install {}: {e}", zip.display()))?;
    if !staged.problems.is_empty() {
        return Err(format!(
            "the app would not install part of {}:\n{}",
            zip.display(),
            staged.problems.join("\n")
        ));
    }
    Ok(())
}

pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn display(p: &Path) -> String {
    p.display().to_string()
}
