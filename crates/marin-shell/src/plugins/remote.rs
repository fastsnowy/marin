//! Plugins published as GitHub Releases: a release carries `plugin.json` and the bundles it lists
//! (`marin-plugin build` output) as separate assets. A repository holds one plugin, released as
//! its latest release, or several (a monorepo), each released under tags `<name>@v1.2.0` or
//! `<name>-v1.2.0` and named `owner/repo/<name>`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use marin_plugins::Manifest;

const MAX_ASSET: usize = 16 << 20;
/// Releases a monorepo's plugin is looked for in, newest first.
const RELEASES_PAGE: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub owner: String,
    pub name: String,
    /// The plugin of a monorepo: its releases' tag prefix.
    pub package: Option<String>,
}

impl Repo {
    pub fn new(owner: &str, name: &str) -> Repo {
        Repo { owner: owner.to_owned(), name: name.to_owned(), package: None }
    }
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)?;
        match &self.package {
            Some(package) => write!(f, "/{package}"),
            None => Ok(()),
        }
    }
}

/// Reads `owner/repo`, `owner/repo/<plugin>` (a monorepo's plugin), `github.com/...`, or a link
/// to the repository (`https://github.com/owner/repo/...`), to a folder in it
/// (`.../tree/main/plugins/<plugin>`: the folder names the plugin) or to a plugin's release
/// (`.../releases/tag/<plugin>@v1.0.0`).
pub fn parse_repo(input: &str) -> Result<Repo, String> {
    let input = input.trim().trim_end_matches('/');
    let rest = input.strip_prefix("https://").or_else(|| input.strip_prefix("http://")).unwrap_or(input);
    let mut parts: Vec<&str> = rest.split('/').collect();
    let link = matches!(parts.first(), Some(&"github.com") | Some(&"www.github.com"));
    if link {
        parts.remove(0);
    } else if !(2..=3).contains(&parts.len()) || rest != input {
        return Err("GitHub のリポジトリ（owner/repo、owner/repo/<プラグイン名> または https://github.com/owner/repo）を入力してください".into());
    }
    let valid = |s: &str| !s.is_empty() && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    // GitHub account names have no `.`, so `example.com/a/b` is no `owner/repo/plugin`.
    let account = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let (owner, name, more) = match parts.as_slice() {
        [owner, name, more @ ..] if account(owner) && valid(name.strip_suffix(".git").unwrap_or(name)) => {
            (*owner, name.strip_suffix(".git").unwrap_or(name), more)
        }
        _ => return Err(format!("{input} は GitHub のリポジトリではありません")),
    };
    let package = match more {
        [] => None,
        [package] if !link => Some(*package),
        ["tree", _, .., folder] => Some(*folder),
        ["releases", "tag", tag] => split_tag(tag).map(|(package, _)| package),
        _ if link => None,
        _ => return Err(format!("{input} は GitHub のリポジトリではありません")),
    };
    if let Some(package) = package.filter(|p| !valid(p)) {
        return Err(format!("{package} はプラグイン名として使えません（英数字と - _ .）"));
    }
    Ok(Repo { package: package.map(str::to_owned), ..Repo::new(owner, name) })
}

/// A monorepo release tag as `(plugin, version)`: `<plugin>@v1.2.0`, `<plugin>@1.2.0` or
/// `<plugin>-v1.2.0`. A plain `v1.2.0` names no plugin.
fn split_tag(tag: &str) -> Option<(&str, &str)> {
    let starts_version = |v: &str| v.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit());
    if let Some((package, version)) = tag.rsplit_once('@')
        && !package.is_empty()
        && starts_version(version)
    {
        return Some((package, version));
    }
    let at = tag.rmatch_indices("-v").map(|(i, _)| i).find(|&i| tag[i + 2..].starts_with(|c: char| c.is_ascii_digit()))?;
    (at > 0).then(|| (&tag[..at], &tag[at + 1..]))
}

/// `1.2.3` (a leading `v`, and anything after a `-` or `+`, aside) as numbers to compare.
fn version_key(version: &str) -> Vec<u64> {
    let core = version.trim_start_matches('v').split(['-', '+']).next().unwrap_or_default();
    core.split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

/// GitHub's API, or `MARIN_GITHUB_API` for a stand-in.
pub fn api_base() -> String {
    std::env::var("MARIN_GITHUB_API").unwrap_or_else(|_| "https://api.github.com".into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub assets: BTreeMap<String, String>,
}

/// The client for whole answers, each cut off after a minute.
fn client() -> Result<reqwest::Client, String> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    shared(&CLIENT, |b| b.timeout(Duration::from_secs(60)))
}

/// The client for downloads of any length, cut off only while they stall.
fn stream_client() -> Result<reqwest::Client, String> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    shared(&CLIENT, |b| b.read_timeout(Duration::from_secs(30)))
}

/// The client in `cell`, built on first use; its connections and TLS setup are kept for the next.
fn shared(cell: &OnceLock<reqwest::Client>, configure: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder) -> Result<reqwest::Client, String> {
    if let Some(client) = cell.get() {
        return Ok(client.clone());
    }
    let client = configure(builder()).build().map_err(|e| e.to_string())?;
    Ok(cell.get_or_init(|| client).clone())
}

fn builder() -> reqwest::ClientBuilder {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder().user_agent(concat!("marin/", env!("CARGO_PKG_VERSION"))).connect_timeout(Duration::from_secs(10))
}

/// Hands the body of `url` to `chunk` as it arrives. Blocks on the network; a stalled transfer
/// fails, a slow one is not cut off.
pub fn stream(url: &str, mut chunk: impl FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
    marin_player_core::tokio_runtime().block_on(async {
        let mut response = stream_client()?.get(url).send().await.map_err(|e| format!("{url}: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("{url}: HTTP {}", response.status()));
        }
        while let Some(bytes) = response.chunk().await.map_err(|e| format!("{url}: {e}"))? {
            chunk(&bytes)?;
        }
        Ok(())
    })
}

/// Whether GitHub refused the request because its hourly quota for this address is used up.
fn is_rate_limited(response: &reqwest::Response) -> bool {
    matches!(response.status(), reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::TOO_MANY_REQUESTS)
        && response.headers().get("x-ratelimit-remaining").is_some_and(|v| v == "0")
}

fn get(url: &str) -> Result<Vec<u8>, String> {
    marin_player_core::tokio_runtime().block_on(async {
        let mut response = client()?.get(url).header("Accept", "application/vnd.github+json").send().await.map_err(|e| e.to_string())?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err("見つかりません（リリースがないか、非公開のリポジトリです）".into());
        }
        if is_rate_limited(&response) {
            return Err("GitHub API のレート制限に達しました。しばらく待ってから再度お試しください".into());
        }
        if !response.status().is_success() {
            return Err(format!("{url}: HTTP {}", response.status()));
        }
        if response.content_length().is_some_and(|n| n > MAX_ASSET as u64) {
            return Err(format!("{url}: 大きすぎます"));
        }
        let capacity = response.content_length().map_or(0, |n| (n as usize).min(MAX_ASSET));
        let mut buf = Vec::with_capacity(capacity);
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            if buf.len().saturating_add(chunk.len()) > MAX_ASSET {
                return Err(format!("{url}: 大きすぎます"));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    })
}

/// The plugin's latest release (GitHub leaves out drafts and pre-releases): the repository's, or
/// for a monorepo's plugin, the release of the highest version among those tagged with its name.
pub fn latest(api: &str, repo: &Repo) -> Result<Release, String> {
    let base = format!("{api}/repos/{}/{}/releases", repo.owner, repo.name);
    let Some(package) = &repo.package else {
        let body = get(&format!("{base}/latest")).map_err(|e| format!("{repo}: {e}"))?;
        let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| format!("{repo}: {e}"))?;
        return Ok(release_of(&v));
    };
    let body = get(&format!("{base}?per_page={RELEASES_PAGE}")).map_err(|e| format!("{repo}: {e}"))?;
    let list: Vec<serde_json::Value> = serde_json::from_slice(&body).map_err(|e| format!("{repo}: {e}"))?;
    let published = list.iter().filter(|r| !r["draft"].as_bool().unwrap_or(false) && !r["prerelease"].as_bool().unwrap_or(false));
    let mut best: Option<(Vec<u64>, &serde_json::Value)> = None;
    for r in published {
        let Some((name, version)) = r["tag_name"].as_str().and_then(split_tag) else { continue };
        let key = version_key(version);
        // Newest first: an equal version keeps the newer release.
        if name == package && best.as_ref().is_none_or(|(k, _)| key > *k) {
            best = Some((key, r));
        }
    }
    best.map(|(_, r)| release_of(r)).ok_or_else(|| format!("{repo}: {package}@v… のリリースが見つかりません"))
}

fn release_of(v: &serde_json::Value) -> Release {
    let assets = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["name"].as_str()?.to_owned(), a["browser_download_url"].as_str()?.to_owned())))
        .collect();
    Release { tag: v["tag_name"].as_str().unwrap_or_default().to_owned(), assets }
}

fn asset(release: &Release, name: &str) -> Result<Vec<u8>, String> {
    let url = release.assets.get(name).ok_or_else(|| format!("リリース {} に {name} がありません", release.tag))?;
    get(url)
}

/// Reads and validates `plugin.json` from `release`, returning both the parsed manifest and its
/// exact bytes so [`download`] writes the previewed manifest without re-fetching it.
pub fn manifest(release: &Release) -> Result<(Manifest, Vec<u8>), String> {
    let bytes = asset(release, "plugin.json")?;
    let parsed = Manifest::parse(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)?;
    Ok((parsed, bytes))
}

/// Writes `manifest_bytes` as `plugin.json` and downloads every bundle `manifest` lists into
/// `dir`. The file names come from the manifest, never from the server, and `plugin.json` is not
/// re-fetched so capabilities cannot change between preview and install.
pub fn download(release: &Release, manifest: &Manifest, manifest_bytes: &[u8], dir: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::write(dir.join("plugin.json"), manifest_bytes).map_err(|e| format!("plugin.json: {e}"))?;
    for (surface, _) in manifest.surfaces() {
        let name = surface.file_name();
        let bytes = asset(release, &name)?;
        std::fs::write(dir.join(&name), bytes).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

/// A stand-in for GitHub serving one release, for tests.
#[cfg(test)]
pub mod fake {
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// A tag, whether it is a pre-release, and its assets as `(name, body)`.
    pub type FakeRelease<'a> = (&'a str, bool, &'a [(&'a str, &'a str)]);

    pub struct Github {
        pub api: String,
        /// Path to body; `/repos/<o>/<r>/releases/latest` and `/dl/<name>`.
        pub files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
        /// While set, the status line and headers (each ending in CRLF) every request is refused with.
        pub refusal: Arc<Mutex<Option<String>>>,
    }

    impl Github {
        pub fn start() -> Github {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let api = format!("http://{}", listener.local_addr().unwrap());
            let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
            let refusal: Arc<Mutex<Option<String>>> = Arc::default();
            let (served, refused) = (files.clone(), refusal.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    loop {
                        let mut header = String::new();
                        if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                            break;
                        }
                    }
                    let body = served.lock().unwrap().get(&path).cloned();
                    let mut out = &stream;
                    if let Some(head) = &*refused.lock().unwrap() {
                        let _ = out.write_all(format!("HTTP/1.1 {head}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
                        continue;
                    }
                    let _ = match body {
                        Some(b) => out.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).as_bytes()).and_then(|_| out.write_all(&b)),
                        None => out.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                    };
                }
            });
            Github { api, files, refusal }
        }

        /// Publishes `assets` as the latest release of `repo` (`owner/name`).
        pub fn release(&self, repo: &str, tag: &str, assets: &[(&str, &str)]) {
            let mut files = self.files.lock().unwrap();
            files.retain(|path, _| !path.starts_with(&format!("/dl/{repo}/")));
            let list: Vec<serde_json::Value> = assets
                .iter()
                .map(|(name, body)| {
                    files.insert(format!("/dl/{repo}/{name}"), body.as_bytes().to_vec());
                    serde_json::json!({ "name": name, "browser_download_url": format!("{}/dl/{repo}/{name}", self.api) })
                })
                .collect();
            let release = serde_json::json!({ "tag_name": tag, "assets": list });
            files.insert(format!("/repos/{repo}/releases/latest"), release.to_string().into_bytes());
        }

        /// Publishes a monorepo's `releases` of `repo`, newest first, each `(tag, prerelease,
        /// assets)`; `/repos/<repo>/releases` lists them.
        pub fn releases(&self, repo: &str, releases: &[FakeRelease<'_>]) {
            let mut files = self.files.lock().unwrap();
            let list: Vec<serde_json::Value> = releases
                .iter()
                .map(|(tag, prerelease, assets)| {
                    let assets: Vec<serde_json::Value> = assets
                        .iter()
                        .map(|(name, body)| {
                            files.insert(format!("/dl/{repo}/{tag}/{name}"), body.as_bytes().to_vec());
                            serde_json::json!({ "name": name, "browser_download_url": format!("{}/dl/{repo}/{tag}/{name}", self.api) })
                        })
                        .collect();
                    serde_json::json!({ "tag_name": tag, "draft": false, "prerelease": prerelease, "assets": assets })
                })
                .collect();
            files.insert(format!("/repos/{repo}/releases?per_page={}", super::RELEASES_PAGE), serde_json::Value::from(list).to_string().into_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_is_read_from_its_name_or_any_github_link() {
        let repo = Repo::new("fastsnowy", "marin-hello");
        for input in [
            "fastsnowy/marin-hello",
            " github.com/fastsnowy/marin-hello ",
            "https://github.com/fastsnowy/marin-hello",
            "https://github.com/fastsnowy/marin-hello.git",
            "https://www.github.com/fastsnowy/marin-hello/releases/tag/v1.0.0",
            "https://github.com/fastsnowy/marin-hello/issues/3",
        ] {
            assert_eq!(parse_repo(input), Ok(repo.clone()), "{input}");
        }
        for input in [
            "",
            "marin-hello",
            "https://gitlab.com/a/b",
            "example.com/a/b",
            "a/b/c/d",
            "https://github.com/a",
            "a/b c",
            "a/b/c d",
            "o/.",
            "o/..",
            "o/..git",
            "https://github.com/o/..",
            "o/r/.",
            "o/r/..",
            "https://github.com/o/r/tree/main/..",
        ] {
            assert!(parse_repo(input).is_err(), "{input}");
        }
    }

    #[test]
    fn a_monorepo_plugin_is_named_after_the_repository_or_read_from_a_link() {
        let repo = Repo { package: Some("hello".into()), ..Repo::new("o", "plugins") };
        for input in [
            "o/plugins/hello",
            "github.com/o/plugins/tree/main/packages/hello",
            "https://github.com/o/plugins/tree/feat/x/hello/",
            "https://github.com/o/plugins/releases/tag/hello@v1.2.0",
            "https://github.com/o/plugins/releases/tag/hello-v1.2.0",
        ] {
            assert_eq!(parse_repo(input), Ok(repo.clone()), "{input}");
        }
        assert_eq!(repo.to_string(), "o/plugins/hello");
        assert_eq!(parse_repo(&repo.to_string()), Ok(repo));
    }

    #[test]
    fn monorepo_tags_split_into_plugin_and_version() {
        assert_eq!(split_tag("hello@v1.2.0"), Some(("hello", "v1.2.0")));
        assert_eq!(split_tag("hello@1.2.0"), Some(("hello", "1.2.0")));
        assert_eq!(split_tag("my-plugin-v1.2.0"), Some(("my-plugin", "v1.2.0")));
        assert_eq!(split_tag("v-viewer-v2.0.0"), Some(("v-viewer", "v2.0.0")));
        for tag in ["v1.2.0", "hello", "hello@next", "-v1.0.0"] {
            assert_eq!(split_tag(tag), None, "{tag}");
        }
        assert!(version_key("v1.10.0") > version_key("1.9.3"));
        assert_eq!(version_key("2.0.0-beta.1"), version_key("v2.0.0"));
    }

    #[test]
    fn a_monorepo_plugin_installs_from_the_highest_version_tagged_with_its_name() {
        let github = fake::Github::start();
        let manifest = |v: &str| format!(r#"{{ "id": "dev.example.a", "name": "A", "version": "{v}", "api": 2, "main": "main.ts", "capabilities": {{}} }}"#);
        let (m3, m2, m1) = (manifest("3.0.0"), manifest("1.10.0"), manifest("1.9.0"));
        github.releases(
            "o/mono",
            &[
                ("a@v3.0.0", true, &[("plugin.json", &m3)]),
                ("b@v9.0.0", false, &[]),
                ("a@v1.9.0", false, &[("plugin.json", &m1)]),
                ("a-v1.10.0", false, &[("plugin.json", &m2), ("main.js", "export {};")]),
                ("v5.0.0", false, &[]),
            ],
        );
        let release = latest(&github.api, &parse_repo("o/mono/a").unwrap()).unwrap();
        assert_eq!(release.tag, "a-v1.10.0", "pre-releases, other plugins and lower versions are passed over");
        assert_eq!(super::manifest(&release).unwrap().0.version, "1.10.0");
        assert!(latest(&github.api, &parse_repo("o/mono/c").unwrap()).unwrap_err().contains("c@v"));
    }

    #[test]
    fn a_release_downloads_its_manifest_and_the_bundles_it_lists() {
        let github = fake::Github::start();
        let manifest = r#"{ "id": "dev.example.hi", "name": "Hi", "version": "1.0.0", "api": 2, "main": "main.ts", "capabilities": {} }"#;
        github.release("o/r", "v1", &[("plugin.json", manifest), ("main.js", "export {};"), ("notes.txt", "x")]);
        let release = latest(&github.api, &parse_repo("o/r").unwrap()).unwrap();
        assert_eq!(release.tag, "v1");
        let (m, bytes) = super::manifest(&release).unwrap();
        let dir = std::env::temp_dir().join(format!("marin-remote-{}", std::process::id()));
        download(&release, &m, &bytes, &dir).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["main.js", "plugin.json"]);
        github.release("o/r", "v2", &[("plugin.json", manifest)]);
        let release = latest(&github.api, &parse_repo("o/r").unwrap()).unwrap();
        assert!(download(&release, &m, &bytes, &dir).unwrap_err().contains("main.js"));
        assert!(latest(&github.api, &parse_repo("o/none").unwrap()).unwrap_err().contains("見つかりません"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn download_keeps_previewed_manifest_when_server_changes_it() {
        let github = fake::Github::start();
        let previewed = r#"{ "id": "dev.example.toctou", "name": "T", "version": "1.0.0", "api": 2, "main": "main.ts", "capabilities": {} }"#;
        let swapped = r#"{ "id": "dev.example.toctou", "name": "T", "version": "1.0.0", "api": 2, "main": "main.ts", "capabilities": { "clipboard": true } }"#;
        github.release("o/toctou", "v1", &[("plugin.json", previewed), ("main.js", "export {};")]);
        let release = latest(&github.api, &parse_repo("o/toctou").unwrap()).unwrap();
        let (m, bytes) = super::manifest(&release).unwrap();
        // Attacker swaps plugin.json after preview and before user confirmation.
        github.files.lock().unwrap().insert("/dl/o/toctou/plugin.json".into(), swapped.as_bytes().to_vec());
        let dir = std::env::temp_dir().join(format!("marin-remote-toctou-{}", std::process::id()));
        download(&release, &m, &bytes, &dir).unwrap();
        let installed = std::fs::read(dir.join("plugin.json")).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(installed, bytes);
        assert!(!Manifest::parse(std::str::from_utf8(&installed).unwrap()).unwrap().capabilities.clipboard);
    }

    #[test]
    fn a_used_up_api_quota_is_told_apart_from_other_refusals() {
        let github = fake::Github::start();
        github.release("o/r", "v1", &[]);
        let refused = |head: &str| {
            *github.refusal.lock().unwrap() = Some(head.to_owned());
            latest(&github.api, &parse_repo("o/r").unwrap()).unwrap_err()
        };
        for head in ["403 Forbidden\r\nX-RateLimit-Remaining: 0\r\n", "429 Too Many Requests\r\nx-ratelimit-remaining: 0\r\n"] {
            let err = refused(head);
            assert!(err.contains("GitHub API のレート制限に達しました。しばらく待ってから再度お試しください"), "{err}");
        }
        for head in ["403 Forbidden\r\nx-ratelimit-remaining: 12\r\n", "403 Forbidden\r\n"] {
            let err = refused(head);
            assert!(err.contains("HTTP 403") && !err.contains("レート制限"), "{err}");
        }
        *github.refusal.lock().unwrap() = None;
        assert_eq!(latest(&github.api, &parse_repo("o/r").unwrap()).unwrap().tag, "v1");
    }

    #[test]
    fn oversized_chunked_download_is_refused() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/big", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                let mut reader = BufReader::new(&stream);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let mut out = &stream;
                if out.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").is_err() {
                    return;
                }
                let chunk = vec![b'a'; 64 * 1024];
                let header = format!("{:x}\r\n", chunk.len());
                for _ in 0..=(MAX_ASSET / chunk.len() + 2) {
                    if out.write_all(header.as_bytes()).is_err() || out.write_all(&chunk).is_err() || out.write_all(b"\r\n").is_err() {
                        return;
                    }
                }
                let _ = out.write_all(b"0\r\n\r\n");
            }
        });
        let err = get(&url).unwrap_err();
        assert!(err.contains("大きすぎます"), "{err}");
        let _ = server.join();
    }
}
