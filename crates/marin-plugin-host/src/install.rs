//! Adding and removing plugins without touching the plugins folder by hand.
//!
//! Installing is two steps, so the user sees what a plugin may do before it lands:
//! 1. [`Installer::stage_path`] / [`Installer::stage_url`] fetch a local `.zip` or a GitHub link
//!    into a staging folder and parse every plugin found there. No plugin code runs.
//! 2. [`Installer::commit`] moves the chosen plugins into the plugins folder, replacing an
//!    installed plugin with the same id. Settings and storage live under the id in the data
//!    folder, so they survive an update.
//!
//! For local development, plugins can also be placed directly in the plugins folder as
//! `<plugins dir>/<name>/plugin.toml` or `<plugins dir>/<name>.{js,ts}` and loaded by [`Host`].
//! [`Installer::uninstall`] removes any installed plugin by id.

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::manifest::{self, Manifest, PluginId};
use crate::{HostConfig, typescript};

/// Largest download or local zip.
const MAX_DOWNLOAD: u64 = 64 << 20;
/// Largest total of extracted or copied files.
const MAX_UNPACKED: u64 = 256 << 20;
const MAX_ENTRIES: usize = 10_000;
/// How deep the search for plugins goes below the archive or folder root.
const MAX_DEPTH: usize = 6;
/// Largest single-file plugin read while looking for its manifest header.
const MAX_SCRIPT: u64 = 8 << 20;

#[derive(Debug)]
pub struct InstallError(pub String);

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InstallError {}

fn fail<T>(m: impl Into<String>) -> Result<T, InstallError> {
    Err(InstallError(m.into()))
}

fn io(what: &Path) -> impl Fn(std::io::Error) -> InstallError + '_ {
    move |e| InstallError(format!("{}: {e}", what.display()))
}

/// Whether a file in the plugins folder is loaded as a single-file plugin: `.js`, `.mjs`, `.ts`
/// or `.mts`, but not a `.d.ts` type declaration.
pub fn is_single_file_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".d.ts") || lower.ends_with(".d.mts") {
        return false;
    }
    [".js", ".mjs", ".ts", ".mts"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Whether a dropped path is a local plugin archive (`.zip`).
pub fn looks_like_plugin(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().ends_with(".zip"))
}

/// Plugins found in a staging folder, ready for [`Installer::commit`]. Dropping it deletes the
/// staging folder.
pub struct Staged {
    root: PathBuf,
    /// What was staged, for messages: a path or the URL actually downloaded.
    pub source: String,
    pub plugins: Vec<StagedPlugin>,
    /// Plugin-looking entries that cannot be installed, as `path: reason`.
    pub problems: Vec<String>,
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub struct StagedPlugin {
    /// Parsed from the staging folder; its paths point there.
    pub manifest: Manifest,
    /// The version installed under the same id, when this is an update.
    pub replaces: Option<Installed>,
    path: PathBuf,
    folder: bool,
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub path: PathBuf,
    /// `None` when the installed manifest has no readable version.
    pub version: Option<semver::Version>,
}

pub struct Installer {
    plugins_dir: PathBuf,
    data_dir: PathBuf,
    staging_dir: PathBuf,
    app_version: semver::Version,
    http: ureq::Agent,
}

impl Installer {
    /// Stages in `<plugins dir>/../plugin-staging/`, next to the plugins folder so a commit is
    /// a rename on the same volume.
    pub fn new(config: &HostConfig) -> Self {
        let http = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(120)))
            .user_agent(concat!("marin/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Installer {
            plugins_dir: config.plugins_dir.clone(),
            data_dir: config.data_dir.clone(),
            staging_dir: config.plugins_dir.with_file_name("plugin-staging"),
            app_version: config.app_version.clone(),
            http,
        }
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    /// Stages a local `.zip` archive holding one or more plugins.
    pub fn stage_path(&self, path: &Path) -> Result<Staged, InstallError> {
        let meta = std::fs::metadata(path).map_err(io(path))?;
        if meta.is_dir() {
            return fail(
                "ローカルファイルからの追加は .zip のみ対応しています（開発時はプラグインフォルダに直接配置してください）",
            );
        }
        if meta.len() > MAX_DOWNLOAD {
            return fail(format!(
                "{} is larger than {} MiB",
                path.display(),
                MAX_DOWNLOAD >> 20
            ));
        }
        let bytes = std::fs::read(path).map_err(io(path))?;
        if !is_zip(&bytes) {
            return fail(format!("{} は .zip アーカイブではありません", path.display()));
        }
        let mut staged = self.new_staging(path.display().to_string())?;
        let src = staged.root.join("src");
        std::fs::create_dir_all(&src).map_err(io(&src))?;
        unzip(&bytes, &src)?;
        self.discover(&mut staged, &src)?;
        Ok(staged)
    }

    /// Stages from a GitHub URL: a repository (`https://github.com/owner/repo`, also
    /// `owner/repo`), a folder in one (`.../tree/<branch>/<path>`), a file in one
    /// (`.../blob/<branch>/<file>.js`), or its releases (`.../releases`, `.../releases/tag/<tag>`,
    /// `.../releases/download/...`).
    pub fn stage_url(&self, input: &str) -> Result<Staged, InstallError> {
        let plan = resolve(input)?;
        let (url, subdir) = match plan {
            Fetch::Direct { url, subdir } => (url, subdir),
            Fetch::GithubRelease { api } => (self.release_asset(&api)?, None),
        };
        let bytes = self.download(&url)?;
        let mut staged = self.new_staging(url.clone())?;
        let src = staged.root.join("src");
        std::fs::create_dir_all(&src).map_err(io(&src))?;
        let search = if is_zip(&bytes) {
            unzip(&bytes, &src)?;
            let root = single_top_dir(&src)?;
            match subdir {
                None => root,
                Some(sub) => {
                    let dir = root.join(&sub);
                    if !dir.is_dir() {
                        return fail(format!("{sub} is not a folder in the downloaded archive"));
                    }
                    dir
                }
            }
        } else {
            let name = file_name_for(&url, &bytes)?;
            std::fs::write(src.join(&name), &bytes).map_err(io(&src))?;
            src
        };
        self.discover(&mut staged, &search)?;
        Ok(staged)
    }

    /// Removes an installed plugin (folder or single file) by id. When `remove_data` is true,
    /// its settings and storage under `data_dir/<id>` are also deleted. Returns `Ok(true)` if
    /// the plugin existed and was removed.
    pub fn uninstall(&self, id: &PluginId, remove_data: bool) -> Result<bool, InstallError> {
        let installed = self.installed();
        let Some(entry) = installed.get(id.as_str()) else {
            return Ok(false);
        };
        if entry.path.is_dir() {
            std::fs::remove_dir_all(&entry.path).map_err(io(&entry.path))?;
        } else if entry.path.exists() {
            std::fs::remove_file(&entry.path).map_err(io(&entry.path))?;
        }
        if remove_data {
            let data = self.data_dir.join(id.as_str());
            if data.is_dir() {
                std::fs::remove_dir_all(&data).map_err(io(&data))?;
            } else if data.exists() {
                std::fs::remove_file(&data).map_err(io(&data))?;
            }
        }
        Ok(true)
    }

    /// Moves the staged plugins with these ids into the plugins folder. Stops at the first one
    /// that fails; the ones before it stay installed and the failed one is rolled back.
    pub fn commit(&self, staged: Staged, ids: &[PluginId]) -> Result<Vec<PluginId>, InstallError> {
        std::fs::create_dir_all(&self.plugins_dir).map_err(io(&self.plugins_dir))?;
        let installed = self.installed();
        let backups = staged.root.join("replaced");
        let mut done = Vec::new();
        for (n, plugin) in staged
            .plugins
            .iter()
            .filter(|p| ids.contains(&p.manifest.id))
            .enumerate()
        {
            let id = &plugin.manifest.id;
            let target = if plugin.folder {
                self.plugins_dir.join(id.as_str())
            } else {
                let ext = plugin
                    .path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("js")
                    .to_ascii_lowercase();
                self.plugins_dir.join(format!("{}.{ext}", id.as_str()))
            };
            let old = installed.get(id.as_str()).map(|i| i.path.clone());
            if target.exists() && old.as_deref() != Some(target.as_path()) {
                let msg = format!(
                    "{} already exists and is not {id}; move it away first",
                    target.display()
                );
                return Err(partial(msg, &done));
            }
            let backup = backups.join(n.to_string());
            if let Some(old) = &old {
                std::fs::create_dir_all(&backups).map_err(io(&backups))?;
                if let Err(e) = std::fs::rename(old, &backup) {
                    return Err(partial(format!("{}: {e}", old.display()), &done));
                }
            }
            if let Err(e) = move_path(&plugin.path, &target) {
                if let Some(old) = &old {
                    let _ = std::fs::rename(&backup, old);
                }
                return Err(partial(e.0, &done));
            }
            done.push(id.clone());
        }
        Ok(done)
    }

    /// Ids of the plugins in the plugins folder and where they are, read without the full
    /// manifest checks so even a plugin this app version rejects can be replaced.
    pub fn installed(&self) -> HashMap<String, Installed> {
        let mut out = HashMap::new();
        let Ok(rd) = std::fs::read_dir(&self.plugins_dir) else {
            return out;
        };
        for path in rd.filter_map(|e| e.ok().map(|e| e.path())) {
            let text = if path.is_dir() {
                std::fs::read_to_string(path.join("plugin.toml")).ok()
            } else if is_single_file_name(&path) {
                std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|s| manifest::extract_manifest_block(&s).map(str::to_owned))
            } else {
                None
            };
            let Some(table) = text.and_then(|t| t.parse::<toml::Table>().ok()) else {
                continue;
            };
            let Some(id) = table.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let version = table
                .get("version")
                .and_then(|v| v.as_str())
                .and_then(|v| v.parse().ok());
            out.insert(id.to_owned(), Installed { path, version });
        }
        out
    }

    fn new_staging(&self, source: String) -> Result<Staged, InstallError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = self.staging_dir.join(format!(
            "{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).map_err(io(&root))?;
        Ok(Staged {
            root,
            source,
            plugins: Vec::new(),
            problems: Vec::new(),
        })
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, InstallError> {
        let mut resp = self
            .http
            .get(url)
            .call()
            .map_err(|e| InstallError(format!("{url}: {e}")))?;
        let status = resp.status().as_u16();
        if status != 200 {
            let hint = if status == 404 {
                " (not found; a private repository cannot be downloaded)"
            } else {
                ""
            };
            return fail(format!("{url}: HTTP {status}{hint}"));
        }
        let mut bytes = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(MAX_DOWNLOAD + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| InstallError(format!("{url}: {e}")))?;
        if bytes.len() as u64 > MAX_DOWNLOAD {
            return fail(format!("{url}: larger than {} MiB", MAX_DOWNLOAD >> 20));
        }
        Ok(bytes)
    }

    /// `api` names one release, or lists them (then see [`newest_release`]).
    fn release_asset(&self, api: &str) -> Result<String, InstallError> {
        let bytes = self.download(api)?;
        let body: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| InstallError(format!("{api}: {e}")))?;
        let release = if body.is_array() {
            match newest_release(&body) {
                Some(r) => r,
                None => return fail(format!("{api}: the repository has no releases")),
            }
        } else {
            &body
        };
        match pick_release_zip(release) {
            Some(url) => Ok(url),
            None => fail(format!("{api}: the release has no zip")),
        }
    }

    /// Finds plugin folders (`plugin.toml`) and single-file plugins below `dir`.
    fn discover(&self, staged: &mut Staged, dir: &Path) -> Result<(), InstallError> {
        let installed = self.installed();
        let mut found = Vec::new();
        walk(dir, 0, &mut found);
        found.sort();
        for (path, folder) in found {
            let shown = path
                .strip_prefix(dir)
                .unwrap_or(&path)
                .display()
                .to_string();
            let shown = if shown.is_empty() {
                ".".to_owned()
            } else {
                shown
            };
            match self.parse_found(&path, folder) {
                Ok(manifest) => {
                    if staged.plugins.iter().any(|p| p.manifest.id == manifest.id) {
                        staged
                            .problems
                            .push(format!("{shown}: {} appears twice", manifest.id));
                        continue;
                    }
                    let replaces = installed.get(manifest.id.as_str()).cloned();
                    staged.plugins.push(StagedPlugin {
                        manifest,
                        replaces,
                        path,
                        folder,
                    });
                }
                Err(reason) => staged.problems.push(format!("{shown}: {reason}")),
            }
        }
        if staged.plugins.is_empty() && staged.problems.is_empty() {
            return fail(
                "no marin plugin found: no folder with plugin.toml and no .js/.ts file that \
                 starts with a /* @marin-plugin */ header",
            );
        }
        Ok(())
    }

    fn parse_found(&self, path: &Path, folder: bool) -> Result<Manifest, String> {
        let manifest = if folder {
            let text = std::fs::read_to_string(path.join("plugin.toml"))
                .map_err(|e| format!("plugin.toml: {e}"))?;
            manifest::parse(&text, path, &self.app_version).map_err(|e| e.to_string())?
        } else {
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            manifest::parse_single_file(&text, path, &self.app_version)
                .map_err(|e| e.to_string())?
        };
        let entry = &manifest.entry;
        let source = std::fs::read_to_string(entry).map_err(|e| {
            let shown = entry.strip_prefix(path).unwrap_or(entry);
            format!("{}: {e}", shown.display())
        })?;
        if typescript::is_typescript(entry) {
            let name = entry
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("plugin.ts");
            typescript::strip_types(&source, name)?;
        }
        Ok(manifest)
    }
}

/// The newest stable release in a GitHub release list (newest first), else the newest
/// pre-release, ignoring internal dependency releases (`ffmpeg-*`). GitHub's own
/// `releases/latest` skips pre-releases, so a project with only pre-releases would have nothing
/// to install.
fn newest_release(list: &serde_json::Value) -> Option<&serde_json::Value> {
    let published: Vec<&serde_json::Value> = list
        .as_array()?
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter(|r| !r["tag_name"].as_str().is_some_and(|t| t.starts_with("ffmpeg-")))
        .collect();
    published
        .iter()
        .find(|r| !r["prerelease"].as_bool().unwrap_or(false))
        .or(published.first())
        .copied()
}

/// A release's `.zip` asset, preferring one named like `*plugin*` (a release can also ship
/// the app as a zip), else its source archive.
fn pick_release_zip(release: &serde_json::Value) -> Option<String> {
    let zips: Vec<&str> = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["browser_download_url"].as_str())
        .filter(|u| u.to_ascii_lowercase().ends_with(".zip"))
        .collect();
    let named = |u: &&str| {
        u.rsplit('/')
            .next()
            .is_some_and(|n| n.to_ascii_lowercase().contains("plugin"))
    };
    zips.iter()
        .copied()
        .find(named)
        .or(zips.first().copied())
        .map(str::to_owned)
        .or_else(|| release["zipball_url"].as_str().map(str::to_owned))
}

fn partial(msg: String, done: &[PluginId]) -> InstallError {
    if done.is_empty() {
        InstallError(msg)
    } else {
        let names: Vec<&str> = done.iter().map(|id| id.as_str()).collect();
        InstallError(format!("{msg} (already installed: {})", names.join(", ")))
    }
}

fn walk(dir: &Path, depth: usize, found: &mut Vec<(PathBuf, bool)>) {
    if dir.join("plugin.toml").is_file() {
        found.push((dir.to_path_buf(), true));
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.filter_map(|e| e.ok()) {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth < MAX_DEPTH && !name.starts_with('.') && name != "node_modules" {
                walk(&path, depth + 1, found);
            }
        } else if kind.is_file() && is_single_file_name(&path) && has_header(&path) {
            found.push((path, false));
        }
    }
}

fn has_header(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut text = String::new();
    if file.take(MAX_SCRIPT).read_to_string(&mut text).is_err() {
        return false;
    }
    manifest::extract_manifest_block(&text).is_some()
}

fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
}

/// GitHub archives wrap everything in one `<repo>-<ref>/` folder; look inside it.
fn single_top_dir(dir: &Path) -> Result<PathBuf, InstallError> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(io(dir))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    match entries.as_slice() {
        [only] if only.is_dir() => Ok(only.clone()),
        _ => Ok(dir.to_path_buf()),
    }
}

fn unzip(bytes: &[u8], dest: &Path) -> Result<(), InstallError> {
    let bad = |e: zip::result::ZipError| InstallError(format!("zip: {e}"));
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(bad)?;
    if archive.len() > MAX_ENTRIES {
        return fail(format!("zip: more than {MAX_ENTRIES} entries"));
    }
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(bad)?;
        if file.is_symlink() {
            continue;
        }
        let name = String::from_utf8_lossy(file.name_raw()).into_owned();
        let Some(rel) = file.enclosed_name() else {
            return fail(format!("zip: unsafe path {name}"));
        };
        let out = dest.join(rel);
        if file.is_dir() {
            std::fs::create_dir_all(&out).map_err(io(&out))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(io(parent))?;
        }
        let mut w = std::fs::File::create(&out).map_err(io(&out))?;
        let n = std::io::copy(&mut (&mut file).take(MAX_UNPACKED - total + 1), &mut w)
            .map_err(|e| InstallError(format!("zip: {name}: {e}")))?;
        total += n;
        if total > MAX_UNPACKED {
            return fail(format!(
                "zip: unpacks to more than {} MiB",
                MAX_UNPACKED >> 20
            ));
        }
        w.flush().map_err(io(&out))?;
    }
    Ok(())
}

#[derive(Default)]
struct Budget {
    bytes: u64,
    entries: usize,
}

/// Copies a folder, leaving out symlinks, dot-folders and `node_modules`.
fn copy_dir(from: &Path, to: &Path, budget: &mut Budget) -> Result<(), InstallError> {
    std::fs::create_dir_all(to).map_err(io(to))?;
    for entry in std::fs::read_dir(from).map_err(io(from))? {
        let entry = entry.map_err(io(from))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(io(&path))?;
        budget.entries += 1;
        if budget.entries > MAX_ENTRIES {
            return fail(format!("{}: more than {MAX_ENTRIES} files", from.display()));
        }
        let name = entry.file_name();
        if kind.is_dir() {
            let s = name.to_string_lossy();
            if !s.starts_with('.') && s != "node_modules" {
                copy_dir(&path, &to.join(&name), budget)?;
            }
        } else if kind.is_file() {
            budget.bytes += entry.metadata().map_err(io(&path))?.len();
            if budget.bytes > MAX_UNPACKED {
                return fail(format!(
                    "{}: more than {} MiB",
                    from.display(),
                    MAX_UNPACKED >> 20
                ));
            }
            std::fs::copy(&path, to.join(&name)).map_err(io(&path))?;
        }
    }
    Ok(())
}

/// Renames, or copies and deletes when the staging folder is on another volume.
fn move_path(from: &Path, to: &Path) -> Result<(), InstallError> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if from.is_dir() {
        copy_dir(from, to, &mut Budget::default())?;
        let _ = std::fs::remove_dir_all(from);
    } else {
        std::fs::copy(from, to).map_err(io(from))?;
        let _ = std::fs::remove_file(from);
    }
    Ok(())
}

/// A downloaded non-zip is one plugin file; keep its name when it has a plugin extension.
fn file_name_for(url: &str, bytes: &[u8]) -> Result<String, InstallError> {
    let last = url::Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_owned))
        .unwrap_or_default();
    if is_single_file_name(Path::new(&last)) {
        return Ok(last);
    }
    let text = String::from_utf8_lossy(bytes);
    if manifest::extract_manifest_block(&text).is_some() {
        return Ok("plugin.js".to_owned());
    }
    fail(format!("{url} is not a .zip, .js or .ts file"))
}

#[derive(Debug, PartialEq)]
enum Fetch {
    /// Download this; a zip is unpacked (and searched below `subdir`), anything else is one
    /// plugin file.
    Direct { url: String, subdir: Option<String> },
    /// Ask the GitHub API for a release.
    GithubRelease { api: String },
}

fn resolve(input: &str) -> Result<Fetch, InstallError> {
    let input = input.trim();
    if input.is_empty() {
        return fail("enter a URL");
    }
    let owner_repo = |s: &str| {
        let mut parts = s.split('/');
        let ok = |p: Option<&str>| {
            p.is_some_and(|p| {
                !p.is_empty()
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            })
        };
        ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
    };
    let text = if input.contains("://") {
        input.to_owned()
    } else if input.starts_with("github.com/") || input.starts_with("www.github.com/") {
        format!("https://{input}")
    } else if owner_repo(input) {
        format!("https://github.com/{input}")
    } else {
        return fail(format!("{input} is not a URL"));
    };
    let url = url::Url::parse(&text).map_err(|e| InstallError(format!("{text}: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return fail(format!("{text}: only http and https links work"));
    }
    let direct = |url: String| Ok(Fetch::Direct { url, subdir: None });
    if !matches!(url.host_str(), Some("github.com" | "www.github.com")) {
        return fail(format!(
            "{text}: GitHub のリンクのみ対応しています (https://github.com/owner/repo または owner/repo)"
        ));
    }
    let segs: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let [owner, repo, rest @ ..] = segs.as_slice() else {
        return fail(format!("{text} is not a GitHub repository link"));
    };
    let repo = repo.trim_end_matches(".git");
    let codeload = |r: &str| format!("https://codeload.github.com/{owner}/{repo}/zip/{r}");
    // An empty tail lists the releases.
    let api = |tail: &str| Fetch::GithubRelease {
        api: match tail {
            "" => format!("https://api.github.com/repos/{owner}/{repo}/releases?per_page=20"),
            t => format!("https://api.github.com/repos/{owner}/{repo}/releases/{t}"),
        },
    };
    match rest {
        [] => direct(codeload("HEAD")),
        ["tree", r, sub @ ..] => {
            for part in sub {
                if !matches!(
                    Path::new(part).components().next(),
                    Some(Component::Normal(_))
                ) {
                    return fail(format!("{text}: bad folder path"));
                }
            }
            Ok(Fetch::Direct {
                url: codeload(r),
                subdir: (!sub.is_empty()).then(|| sub.join("/")),
            })
        }
        ["blob" | "raw", r, file @ ..] if !file.is_empty() => direct(format!(
            "https://raw.githubusercontent.com/{owner}/{repo}/{r}/{}",
            file.join("/")
        )),
        ["releases"] | ["releases", "latest"] => Ok(api("")),
        ["releases", "tag", tag] => Ok(api(&format!("tags/{tag}"))),
        ["releases", "download", ..] | ["archive", ..] => direct(url.to_string()),
        _ => fail(format!(
            "{text}: use the repository, a tree/blob link, or a releases link"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(url: &str, subdir: Option<&str>) -> Fetch {
        Fetch::Direct {
            url: url.into(),
            subdir: subdir.map(Into::into),
        }
    }

    #[test]
    fn github_links_resolve_to_archives_raw_files_and_releases() {
        let r = |s| resolve(s).unwrap();
        assert_eq!(
            r("https://github.com/o/r"),
            direct("https://codeload.github.com/o/r/zip/HEAD", None)
        );
        assert_eq!(
            r("o/r"),
            direct("https://codeload.github.com/o/r/zip/HEAD", None)
        );
        assert_eq!(
            r("github.com/o/r.git"),
            direct("https://codeload.github.com/o/r/zip/HEAD", None)
        );
        assert_eq!(
            r("https://github.com/o/r/tree/main/plugins/hud"),
            direct(
                "https://codeload.github.com/o/r/zip/main",
                Some("plugins/hud")
            )
        );
        assert_eq!(
            r("https://github.com/o/r/blob/main/x/p.ts"),
            direct("https://raw.githubusercontent.com/o/r/main/x/p.ts", None)
        );
        assert_eq!(
            r("https://github.com/o/r/releases"),
            Fetch::GithubRelease {
                api: "https://api.github.com/repos/o/r/releases?per_page=20".into()
            }
        );
        assert_eq!(
            r("https://github.com/o/r/releases/tag/v1.2"),
            Fetch::GithubRelease {
                api: "https://api.github.com/repos/o/r/releases/tags/v1.2".into()
            }
        );
        let asset = "https://github.com/o/r/releases/download/v1/p.zip";
        assert_eq!(r(asset), direct(asset, None));
        assert!(resolve("https://example.com/p.js").is_err());
        assert!(resolve("https://example.com/p.zip").is_err());
    }

    #[test]
    fn the_newest_stable_release_wins_and_a_prerelease_is_the_fallback() {
        let list = serde_json::json!([
            { "tag_name": "v3", "draft": true, "prerelease": false },
            { "tag_name": "v2-beta", "draft": false, "prerelease": true },
            { "tag_name": "v1", "draft": false, "prerelease": false },
        ]);
        assert_eq!(newest_release(&list).unwrap()["tag_name"], "v1");
        let only_pre = serde_json::json!([
            { "tag_name": "ffmpeg-9.1", "prerelease": true },
            { "tag_name": "v0.1.0-beta.2", "prerelease": true },
        ]);
        assert_eq!(
            newest_release(&only_pre).unwrap()["tag_name"],
            "v0.1.0-beta.2"
        );
        assert!(newest_release(&serde_json::json!([])).is_none());
    }

    #[test]
    fn a_release_prefers_the_plugin_zip_over_the_app_zip() {
        let base = "https://github.com/o/r/releases/download/v1";
        let release = serde_json::json!({
            "assets": [
                { "browser_download_url": format!("{base}/marin-v0.1.0-beta.2-macos-arm64.dmg") },
                { "browser_download_url": format!("{base}/marin-v0.1.0-beta.2-windows-x86_64.zip") },
                { "browser_download_url": format!("{base}/marin-v0.1.0-beta.2-plugins.zip") },
            ],
            "zipball_url": "https://api.github.com/repos/o/r/zipball/v1",
        });
        assert_eq!(
            pick_release_zip(&release).as_deref(),
            Some(format!("{base}/marin-v0.1.0-beta.2-plugins.zip").as_str())
        );
        let one = serde_json::json!({
            "assets": [{ "browser_download_url": format!("{base}/hud.zip") }],
            "zipball_url": "z",
        });
        assert_eq!(
            pick_release_zip(&one).as_deref(),
            Some(format!("{base}/hud.zip").as_str())
        );
        let none = serde_json::json!({ "assets": [], "zipball_url": "z" });
        assert_eq!(pick_release_zip(&none).as_deref(), Some("z"));
    }

    #[test]
    fn non_links_and_odd_github_pages_are_refused() {
        assert!(resolve("").is_err());
        assert!(resolve("not a url").is_err());
        assert!(resolve("ftp://example.com/p.zip").is_err());
        assert!(resolve("https://github.com/o").is_err());
        assert!(resolve("https://github.com/o/r/issues").is_err());
    }

    #[test]
    fn only_zip_archives_look_like_dropped_plugins() {
        let dir = std::env::temp_dir().join(format!("marin-looks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("recording.ts");
        std::fs::write(&video, [0x47u8, 0x40, 0x00, 0x10, 0xff, 0xfe]).unwrap();
        let plugin = dir.join("p.ts");
        std::fs::write(&plugin, "/* @marin-plugin\nid = \"a\"\n*/\n").unwrap();
        let archive = dir.join("plugins.zip");
        std::fs::write(&archive, b"PK\x03\x04").unwrap();
        assert!(!looks_like_plugin(&video));
        assert!(!looks_like_plugin(&plugin));
        assert!(!looks_like_plugin(&dir));
        assert!(looks_like_plugin(&archive));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_file_names_exclude_type_declarations() {
        assert!(is_single_file_name(Path::new("p.js")));
        assert!(is_single_file_name(Path::new("p.TS")));
        assert!(is_single_file_name(Path::new("p.mjs")));
        assert!(!is_single_file_name(Path::new("marin-plugin.d.ts")));
        assert!(!is_single_file_name(Path::new("p.json")));
    }
}
