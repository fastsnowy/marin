//! Turns a plugin path (folder, single `.js`/`.ts` file or `.zip`) into a loaded [`Host`] that
//! holds only that plugin, staged in a temp folder so the developer's files are never touched.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use marin_plugin_host::install::{self, Installer};
use marin_plugin_host::{Host, HostConfig, Manifest, PluginId};

use crate::util::{TempDir, copy_tree, skipped};

/// Where a plugin lives on disk.
#[derive(Clone, Debug)]
pub enum Source {
    /// A folder with `plugin.toml`.
    Folder(PathBuf),
    /// A `.js`/`.ts` file with a `/* @marin-plugin */` header.
    File(PathBuf),
}

impl Source {
    pub fn path(&self) -> &Path {
        match self {
            Source::Folder(p) | Source::File(p) => p,
        }
    }
}

/// What `path` names, before anything is copied. A `.zip` is unpacked into `scratch`.
pub fn sources(path: &Path, scratch: &Path) -> Result<Vec<Source>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        if !path.join("plugin.toml").is_file() {
            return Err(format!("{} has no plugin.toml", path.display()));
        }
        return Ok(vec![Source::Folder(path.to_path_buf())]);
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
        found.sort_by(|a, b| a.path().cmp(b.path()));
        if found.is_empty() {
            return Err(format!(
                "{}: no folder with plugin.toml and no .js/.ts file with a /* @marin-plugin */ header",
                path.display()
            ));
        }
        return Ok(found);
    }
    if install::is_single_file_name(path) {
        return Ok(vec![Source::File(path.to_path_buf())]);
    }
    Err(format!(
        "{}: expected a plugin folder, a .js/.ts plugin file or a .zip",
        path.display()
    ))
}

/// The same search the installer runs on an unpacked archive.
fn find(dir: &Path, depth: usize, out: &mut Vec<Source>) {
    if dir.join("plugin.toml").is_file() {
        out.push(Source::Folder(dir.to_path_buf()));
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() && depth < 4 && !skipped(&name) {
            find(&path, depth + 1, out);
        } else if kind.is_file() && install::is_single_file_name(&path) && has_header(&path) {
            out.push(Source::File(path));
        }
    }
}

fn has_header(path: &Path) -> bool {
    let mut text = String::new();
    let ok = std::fs::File::open(path)
        .and_then(|f| f.take(64 << 10).read_to_string(&mut text))
        .is_ok();
    ok && text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .strip_prefix("/*")
        .is_some_and(|r| {
            r.trim_start_matches('*')
                .trim_start()
                .starts_with("@marin-plugin")
        })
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
        for (n, source) in found.iter().enumerate() {
            let name = source
                .path()
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "plugin".into());
            match source {
                Source::Folder(dir) => {
                    let to = plugins_dir.join(format!("{n}-{name}"));
                    copy_tree(dir, &to)?;
                    rewrites.push((display(&to), display(dir)));
                }
                Source::File(file) => {
                    let to = plugins_dir.join(format!("{n}-{name}"));
                    std::fs::copy(file, &to).map_err(|e| format!("{}: {e}", file.display()))?;
                    rewrites.push((display(&to), display(file)));
                }
            }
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
            let entry = &loaded.host.manifest(id).expect("loaded").entry;
            order.iter().position(|s| entry.starts_with(s))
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
