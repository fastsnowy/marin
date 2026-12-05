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
//!
//! A plugin installed from a link gets `<data dir>/<id>/source.json` ([`InstallSource`]), which
//! [`Installer::check_updates`] reads to compare the installed version with the one the link
//! offers now.

use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone)]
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

/// Name of the file under `<data dir>/<id>/` that records where a plugin was installed from.
const SOURCE_FILE: &str = "source.json";

/// What kind of link a plugin was installed from.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstallSourceKind {
    /// `.../releases`, `.../releases/latest` or `.../releases/tag/<tag>`.
    GithubRelease,
    /// `https://github.com/owner/repo` or `owner/repo`: the default branch.
    GithubRepo,
    /// `.../tree/<ref>/<path>`.
    GithubTree,
    /// `.../blob/<ref>/<file>` or `.../raw/<ref>/<file>`.
    GithubBlob,
    /// A fixed file such as `.../releases/download/...` or `.../archive/...`. Not checked for
    /// updates.
    Direct,
}

/// Where an installed plugin came from, saved as `<data dir>/<id>/source.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallSource {
    /// The link as the user entered it.
    pub url: String,
    pub kind: InstallSourceKind,
    pub owner: Option<String>,
    pub repo: Option<String>,
    /// The branch, tag or commit of a tree or blob link.
    pub git_ref: Option<String>,
    /// The folder of a tree link or the file of a blob link.
    pub subpath: Option<String>,
    /// The release the plugin was downloaded from, for a releases link.
    pub release_tag: Option<String>,
    /// The manifest version that was installed.
    pub installed_version: String,
}

/// Result of [`Installer::check_updates`] for one plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    UpToDate,
    /// The link offers a higher version. Stage `source_url` with [`Installer::stage_url`] to
    /// update.
    Available {
        latest_version: String,
        release_tag: Option<String>,
        source_url: String,
    },
    /// Installed from a local file or a fixed download link, so there is nothing to check.
    Unsupported,
}

/// Where GitHub links are fetched from. Tests point these at a local server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubEndpoints {
    /// Releases API, `https://api.github.com`.
    pub api: String,
    /// Branch and tag archives, `https://codeload.github.com`.
    pub codeload: String,
    /// Single files, `https://raw.githubusercontent.com`.
    pub raw: String,
}

impl Default for GithubEndpoints {
    fn default() -> Self {
        GithubEndpoints {
            api: "https://api.github.com".into(),
            codeload: "https://codeload.github.com".into(),
            raw: "https://raw.githubusercontent.com".into(),
        }
    }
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
    /// The link this was staged from, `None` for a local file. `installed_version` is filled in
    /// per plugin by [`Installer::commit`].
    origin: Option<InstallSource>,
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
    github: GithubEndpoints,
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
            github: GithubEndpoints::default(),
        }
    }

    /// Fetches GitHub links from `github` instead of GitHub itself.
    pub fn with_github_endpoints(mut self, github: GithubEndpoints) -> Self {
        let trim = |s: String| s.trim_end_matches('/').to_owned();
        self.github = GithubEndpoints {
            api: trim(github.api),
            codeload: trim(github.codeload),
            raw: trim(github.raw),
        };
        self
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
            return fail(format!(
                "{} は .zip アーカイブではありません",
                path.display()
            ));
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
        let Resolved { fetch, mut source } = resolve(input, &self.github)?;
        let (url, subdir) = match fetch {
            Fetch::Direct { url, subdir } => (url, subdir),
            Fetch::GithubRelease { api } => {
                let (url, tag) = self.release_asset(&api)?;
                source.release_tag = tag;
                (url, None)
            }
        };
        self.stage_download(&url, subdir, source)
    }

    /// Downloads `url` into a new staging folder: a zip is unpacked and searched (below
    /// `subdir` if given), anything else is one plugin file.
    fn stage_download(
        &self,
        url: &str,
        subdir: Option<String>,
        source: InstallSource,
    ) -> Result<Staged, InstallError> {
        let bytes = self.download(url)?;
        let mut staged = self.new_staging(url.to_owned())?;
        staged.origin = Some(source);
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
            let name = file_name_for(url, &bytes)?;
            std::fs::write(src.join(&name), &bytes).map_err(io(&src))?;
            src
        };
        self.discover(&mut staged, &search)?;
        Ok(staged)
    }

    /// Removes an installed plugin (folder or single file) by id. When `remove_data` is true,
    /// its settings, storage and `source.json` under `data_dir/<id>` are also deleted. Returns
    /// `Ok(true)` if the plugin existed and was removed.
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
    ///
    /// Settings and storage are kept. `source.json` is rewritten for a plugin staged from a
    /// link and removed for one staged from a local file.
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
            if let Err(e) = self.write_source(staged.origin.as_ref(), &plugin.manifest) {
                return Err(partial(e.0, &done));
            }
        }
        Ok(done)
    }

    fn source_path(&self, id: &PluginId) -> PathBuf {
        self.data_dir.join(id.as_str()).join(SOURCE_FILE)
    }

    fn write_source(
        &self,
        origin: Option<&InstallSource>,
        manifest: &Manifest,
    ) -> Result<(), InstallError> {
        let path = self.source_path(&manifest.id);
        let Some(origin) = origin else {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&path)(e)),
                _ => Ok(()),
            };
        };
        let source = InstallSource {
            installed_version: manifest.version.to_string(),
            ..origin.clone()
        };
        let dir = path.parent().unwrap_or(&self.data_dir);
        std::fs::create_dir_all(dir).map_err(io(dir))?;
        let json = serde_json::to_vec_pretty(&source)
            .map_err(|e| InstallError(format!("{}: {e}", path.display())))?;
        std::fs::write(&path, json).map_err(io(&path))
    }

    /// Where an installed plugin came from, if it was installed from a link.
    pub fn read_source(&self, id: &PluginId) -> Option<InstallSource> {
        let bytes = std::fs::read(self.source_path(id)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Checks each `(id, installed version)` against the link it was installed from. Plugins
    /// without `source.json` or from a fixed link are [`UpdateStatus::Unsupported`]. Plugins
    /// from the same link share one remote check. Results come in the order of `installed`.
    ///
    /// A releases link is checked against the newest release (see [`newest_release`]), even
    /// when a specific tag was installed. When that release's tag is the one installed, the
    /// plugin is up to date and nothing is downloaded; otherwise its zip is staged and read.
    /// An update is available only when the remote manifest version is higher than the
    /// installed one, so a new tag that does not bump the version is not offered again.
    pub fn check_updates(
        &self,
        installed: &[(PluginId, String)],
    ) -> Vec<(PluginId, Result<UpdateStatus, InstallError>)> {
        let mut results: Vec<Option<Result<UpdateStatus, InstallError>>> =
            installed.iter().map(|_| None).collect();
        // Link to check, then the indexes into `installed` that share it.
        let mut groups: Vec<(String, Vec<(usize, InstallSource)>)> = Vec::new();
        for (i, (id, _)) in installed.iter().enumerate() {
            let Some((url, source)) = self
                .read_source(id)
                .and_then(|s| Some((update_url(&s)?, s)))
            else {
                results[i] = Some(Ok(UpdateStatus::Unsupported));
                continue;
            };
            match groups.iter_mut().find(|(u, _)| *u == url) {
                Some((_, members)) => members.push((i, source)),
                None => groups.push((url, vec![(i, source)])),
            }
        }
        for (url, members) in &groups {
            let latest = self.fetch_latest(url, members);
            for (i, source) in members {
                let (id, version) = &installed[*i];
                results[*i] = Some(match &latest {
                    Err(e) => Err(e.clone()),
                    Ok(latest) => latest.status(id, version, source, url),
                });
            }
        }
        installed
            .iter()
            .zip(results)
            .map(|((id, _), r)| (id.clone(), r.unwrap_or(Ok(UpdateStatus::Unsupported))))
            .collect()
    }

    /// One remote check for every plugin installed from `url`.
    fn fetch_latest(
        &self,
        url: &str,
        members: &[(usize, InstallSource)],
    ) -> Result<Latest, InstallError> {
        let Resolved { fetch, mut source } = resolve(url, &self.github)?;
        match fetch {
            Fetch::GithubRelease { api } => {
                let (zip, tag) = self.release_asset(&api)?;
                let all_current =
                    tag.is_some() && members.iter().all(|(_, s)| s.release_tag == tag);
                if all_current {
                    return Ok(Latest {
                        staged: None,
                        release_tag: tag,
                    });
                }
                source.release_tag = tag.clone();
                Ok(Latest {
                    staged: Some(self.stage_download(&zip, None, source)?),
                    release_tag: tag,
                })
            }
            Fetch::Direct { url, subdir } => Ok(Latest {
                staged: Some(self.stage_download(&url, subdir, source)?),
                release_tag: None,
            }),
        }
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
            origin: None,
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

    /// The zip to download and the release's tag. `api` names one release, or lists them (then
    /// see [`newest_release`]).
    fn release_asset(&self, api: &str) -> Result<(String, Option<String>), InstallError> {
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
        let tag = release["tag_name"].as_str().map(str::to_owned);
        match pick_release_zip(release) {
            Some(url) => Ok((url, tag)),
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

/// What a link offers now, shared by the plugins installed from it.
struct Latest {
    /// `None` when the newest release is the one every plugin in the group was installed from.
    staged: Option<Staged>,
    release_tag: Option<String>,
}

impl Latest {
    fn status(
        &self,
        id: &PluginId,
        installed: &str,
        source: &InstallSource,
        url: &str,
    ) -> Result<UpdateStatus, InstallError> {
        if self.release_tag.is_some() && source.release_tag == self.release_tag {
            return Ok(UpdateStatus::UpToDate);
        }
        let Some(staged) = &self.staged else {
            return Ok(UpdateStatus::UpToDate);
        };
        let installed = semver::Version::parse(installed)
            .map_err(|e| InstallError(format!("{id}: installed version {installed}: {e}")))?;
        let Some(remote) = staged.plugins.iter().find(|p| &p.manifest.id == id) else {
            let mut msg = format!("{id} is not in {url}");
            if !staged.problems.is_empty() {
                msg += &format!(" ({})", staged.problems.join("; "));
            }
            return fail(msg);
        };
        let latest = &remote.manifest.version;
        if *latest > installed {
            Ok(UpdateStatus::Available {
                latest_version: latest.to_string(),
                release_tag: self.release_tag.clone(),
                source_url: url.to_owned(),
            })
        } else {
            Ok(UpdateStatus::UpToDate)
        }
    }
}

/// The GitHub link to check a source against, which is also the link to stage the update from:
/// the same repository, folder or file, and for releases the newest one. `None` for a fixed
/// link.
fn update_url(source: &InstallSource) -> Option<String> {
    let base = format!(
        "https://github.com/{}/{}",
        source.owner.as_deref()?,
        source.repo.as_deref()?
    );
    match source.kind {
        InstallSourceKind::GithubRepo => Some(base),
        InstallSourceKind::GithubRelease => Some(format!("{base}/releases")),
        InstallSourceKind::GithubTree => {
            let r = source.git_ref.as_deref()?;
            Some(match source.subpath.as_deref() {
                Some(sub) => format!("{base}/tree/{r}/{sub}"),
                None => format!("{base}/tree/{r}"),
            })
        }
        InstallSourceKind::GithubBlob => Some(format!(
            "{base}/blob/{}/{}",
            source.git_ref.as_deref()?,
            source.subpath.as_deref()?
        )),
        InstallSourceKind::Direct => None,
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
        .filter(|r| {
            !r["tag_name"]
                .as_str()
                .is_some_and(|t| t.starts_with("ffmpeg-"))
        })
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

/// A link resolved to what to download and what to record about it.
struct Resolved {
    fetch: Fetch,
    /// `installed_version` is empty; `release_tag` is filled in once the release is known.
    source: InstallSource,
}

fn resolve(input: &str, gh: &GithubEndpoints) -> Result<Resolved, InstallError> {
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
    let source = |kind, git_ref: Option<&str>, subpath: Option<String>| InstallSource {
        url: input.to_owned(),
        kind,
        owner: Some((*owner).to_owned()),
        repo: Some(repo.to_owned()),
        git_ref: git_ref.map(str::to_owned),
        subpath,
        release_tag: None,
        installed_version: String::new(),
    };
    let codeload = |r: &str| format!("{}/{owner}/{repo}/zip/{r}", gh.codeload);
    // An empty tail lists the releases.
    let api = |tail: &str| Fetch::GithubRelease {
        api: match tail {
            "" => format!("{}/repos/{owner}/{repo}/releases?per_page=20", gh.api),
            t => format!("{}/repos/{owner}/{repo}/releases/{t}", gh.api),
        },
    };
    let resolved = |fetch, source| Ok(Resolved { fetch, source });
    let direct = |url: String| Fetch::Direct { url, subdir: None };
    match rest {
        [] => resolved(
            direct(codeload("HEAD")),
            source(InstallSourceKind::GithubRepo, None, None),
        ),
        ["tree", r, sub @ ..] => {
            for part in sub {
                if !matches!(
                    Path::new(part).components().next(),
                    Some(Component::Normal(_))
                ) {
                    return fail(format!("{text}: bad folder path"));
                }
            }
            let subdir = (!sub.is_empty()).then(|| sub.join("/"));
            resolved(
                Fetch::Direct {
                    url: codeload(r),
                    subdir: subdir.clone(),
                },
                source(InstallSourceKind::GithubTree, Some(r), subdir),
            )
        }
        ["blob" | "raw", r, file @ ..] if !file.is_empty() => {
            let file = file.join("/");
            resolved(
                direct(format!("{}/{owner}/{repo}/{r}/{file}", gh.raw)),
                source(InstallSourceKind::GithubBlob, Some(r), Some(file)),
            )
        }
        ["releases"] | ["releases", "latest"] => resolved(
            api(""),
            source(InstallSourceKind::GithubRelease, None, None),
        ),
        ["releases", "tag", tag] => resolved(
            api(&format!("tags/{tag}")),
            source(InstallSourceKind::GithubRelease, None, None),
        ),
        ["releases", "download", ..] | ["archive", ..] => resolved(
            direct(url.to_string()),
            source(InstallSourceKind::Direct, None, None),
        ),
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

    fn r(s: &str) -> Fetch {
        resolve(s, &GithubEndpoints::default()).unwrap().fetch
    }

    fn rejected(s: &str) -> bool {
        resolve(s, &GithubEndpoints::default()).is_err()
    }

    #[test]
    fn github_links_resolve_to_archives_raw_files_and_releases() {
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
        assert!(rejected("https://example.com/p.js"));
        assert!(rejected("https://example.com/p.zip"));
    }

    #[test]
    fn links_record_their_source_and_check_against_a_canonical_link() {
        let source = |s| resolve(s, &GithubEndpoints::default()).unwrap().source;
        let check = |s| update_url(&source(s));

        let repo = source(" o/r.git ");
        assert_eq!(repo.url, "o/r.git");
        assert_eq!(repo.kind, InstallSourceKind::GithubRepo);
        assert_eq!(
            (repo.owner.as_deref(), repo.repo.as_deref()),
            (Some("o"), Some("r"))
        );
        assert_eq!(
            check("github.com/o/r").as_deref(),
            Some("https://github.com/o/r")
        );

        let tree = source("https://github.com/o/r/tree/main/plugins/hud");
        assert_eq!(tree.kind, InstallSourceKind::GithubTree);
        assert_eq!(tree.git_ref.as_deref(), Some("main"));
        assert_eq!(tree.subpath.as_deref(), Some("plugins/hud"));
        assert_eq!(
            check("https://github.com/o/r/tree/main/plugins/hud/").as_deref(),
            Some("https://github.com/o/r/tree/main/plugins/hud")
        );

        let blob = source("https://github.com/o/r/raw/v1/x/p.ts");
        assert_eq!(blob.kind, InstallSourceKind::GithubBlob);
        assert_eq!(
            update_url(&blob).as_deref(),
            Some("https://github.com/o/r/blob/v1/x/p.ts")
        );

        // A pinned tag is checked against the newest release.
        for link in [
            "https://github.com/o/r/releases/latest",
            "https://github.com/o/r/releases/tag/v1.2",
        ] {
            assert_eq!(source(link).kind, InstallSourceKind::GithubRelease);
            assert_eq!(
                check(link).as_deref(),
                Some("https://github.com/o/r/releases")
            );
        }

        let asset = source("https://github.com/o/r/releases/download/v1/p.zip");
        assert_eq!(asset.kind, InstallSourceKind::Direct);
        assert_eq!(update_url(&asset), None);
    }

    #[test]
    fn endpoints_redirect_every_github_host() {
        let gh = GithubEndpoints {
            api: "http://127.0.0.1:1/api".into(),
            codeload: "http://127.0.0.1:1/codeload".into(),
            raw: "http://127.0.0.1:1/raw".into(),
        };
        let r = |s| resolve(s, &gh).unwrap().fetch;
        assert_eq!(
            r("o/r"),
            direct("http://127.0.0.1:1/codeload/o/r/zip/HEAD", None)
        );
        assert_eq!(
            r("https://github.com/o/r/blob/main/p.js"),
            direct("http://127.0.0.1:1/raw/o/r/main/p.js", None)
        );
        assert_eq!(
            r("https://github.com/o/r/releases"),
            Fetch::GithubRelease {
                api: "http://127.0.0.1:1/api/repos/o/r/releases?per_page=20".into()
            }
        );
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
        assert!(rejected(""));
        assert!(rejected("not a url"));
        assert!(rejected("ftp://example.com/p.zip"));
        assert!(rejected("https://github.com/o"));
        assert!(rejected("https://github.com/o/r/issues"));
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
