//! Plugins published as GitHub Releases: a repository's latest release carries `plugin.json` and
//! the bundles it lists (`marin-plugin build` output) as separate assets.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use marin_plugins::Manifest;

/// The most one asset may weigh.
const MAX_ASSET: usize = 16 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub owner: String,
    pub name: String,
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// Reads `owner/repo`, `github.com/owner/repo` or any `https://github.com/owner/repo/...` link.
pub fn parse_repo(input: &str) -> Result<Repo, String> {
    let input = input.trim().trim_end_matches('/');
    let rest = input.strip_prefix("https://").or_else(|| input.strip_prefix("http://")).unwrap_or(input);
    let mut parts: Vec<&str> = rest.split('/').collect();
    if matches!(parts.first(), Some(&"github.com") | Some(&"www.github.com")) {
        parts.remove(0);
    } else if parts.len() != 2 || rest != input {
        return Err("GitHub のリポジトリ（owner/repo または https://github.com/owner/repo）を入力してください".into());
    }
    let valid = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    match parts.as_slice() {
        [owner, name, ..] if valid(owner) && valid(name.trim_end_matches(".git")) => {
            Ok(Repo { owner: (*owner).to_owned(), name: name.trim_end_matches(".git").to_owned() })
        }
        _ => Err(format!("{input} は GitHub のリポジトリではありません")),
    }
}

/// GitHub's API, or `MARIN_GITHUB_API` for a stand-in.
pub fn api_base() -> String {
    std::env::var("MARIN_GITHUB_API").unwrap_or_else(|_| "https://api.github.com".into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    /// Asset name to download URL.
    pub assets: BTreeMap<String, String>,
}

fn client() -> Result<reqwest::Client, String> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .user_agent(concat!("marin/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

fn get(url: &str) -> Result<Vec<u8>, String> {
    marin_player_core::tokio_runtime().block_on(async {
        let response = client()?.get(url).header("Accept", "application/vnd.github+json").send().await.map_err(|e| e.to_string())?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err("見つかりません（リリースがないか、非公開のリポジトリです）".into());
        }
        if !response.status().is_success() {
            return Err(format!("{url}: HTTP {}", response.status()));
        }
        if response.content_length().is_some_and(|n| n as usize > MAX_ASSET) {
            return Err(format!("{url}: 大きすぎます"));
        }
        let bytes = response.bytes().await.map_err(|e| e.to_string())?;
        if bytes.len() > MAX_ASSET {
            return Err(format!("{url}: 大きすぎます"));
        }
        Ok(bytes.to_vec())
    })
}

/// The repository's latest release (GitHub leaves out drafts and pre-releases).
pub fn latest(api: &str, repo: &Repo) -> Result<Release, String> {
    let body = get(&format!("{api}/repos/{repo}/releases/latest")).map_err(|e| format!("{repo}: {e}"))?;
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| format!("{repo}: {e}"))?;
    let assets = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["name"].as_str()?.to_owned(), a["browser_download_url"].as_str()?.to_owned())))
        .collect();
    Ok(Release { tag: v["tag_name"].as_str().unwrap_or_default().to_owned(), assets })
}

fn asset(release: &Release, name: &str) -> Result<Vec<u8>, String> {
    let url = release.assets.get(name).ok_or_else(|| format!("リリース {} に {name} がありません", release.tag))?;
    get(url)
}

/// The release's `plugin.json`.
pub fn manifest(release: &Release) -> Result<Manifest, String> {
    let bytes = asset(release, "plugin.json")?;
    Manifest::parse(std::str::from_utf8(&bytes).map_err(|e| e.to_string())?)
}

/// Writes `plugin.json` and every bundle `manifest` lists into `dir`. The file names come from
/// the manifest, never from the server.
pub fn download(release: &Release, manifest: &Manifest, dir: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let names = std::iter::once("plugin.json".to_owned()).chain(manifest.surfaces().into_iter().map(|(s, _)| s.file_name()));
    for name in names {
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

    pub struct Github {
        pub api: String,
        /// Path to body; `/repos/<o>/<r>/releases/latest` and `/dl/<name>`.
        pub files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    }

    impl Github {
        pub fn start() -> Github {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let api = format!("http://{}", listener.local_addr().unwrap());
            let files: Arc<Mutex<BTreeMap<String, Vec<u8>>>> = Arc::default();
            let served = files.clone();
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
                    let _ = match body {
                        Some(b) => out.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).as_bytes()).and_then(|_| out.write_all(&b)),
                        None => out.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                    };
                }
            });
            Github { api, files }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_is_read_from_its_name_or_any_github_link() {
        let repo = Repo { owner: "fastsnowy".into(), name: "marin-hello".into() };
        for input in [
            "fastsnowy/marin-hello",
            " github.com/fastsnowy/marin-hello ",
            "https://github.com/fastsnowy/marin-hello",
            "https://github.com/fastsnowy/marin-hello.git",
            "https://www.github.com/fastsnowy/marin-hello/releases/tag/v1.0.0",
        ] {
            assert_eq!(parse_repo(input), Ok(repo.clone()), "{input}");
        }
        for input in ["", "marin-hello", "https://gitlab.com/a/b", "example.com/a/b", "a/b/c", "https://github.com/a", "a/b c"] {
            assert!(parse_repo(input).is_err(), "{input}");
        }
    }

    #[test]
    fn a_release_downloads_its_manifest_and_the_bundles_it_lists() {
        let github = fake::Github::start();
        let manifest = r#"{ "id": "dev.example.hi", "name": "Hi", "version": "1.0.0", "api": 1, "main": "main.ts", "capabilities": {} }"#;
        github.release("o/r", "v1", &[("plugin.json", manifest), ("main.js", "export {};"), ("notes.txt", "x")]);
        let release = latest(&github.api, &parse_repo("o/r").unwrap()).unwrap();
        assert_eq!(release.tag, "v1");
        let m = super::manifest(&release).unwrap();
        let dir = std::env::temp_dir().join(format!("marin-remote-{}", std::process::id()));
        download(&release, &m, &dir).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["main.js", "plugin.json"]);
        github.release("o/r", "v2", &[("plugin.json", manifest)]);
        let release = latest(&github.api, &parse_repo("o/r").unwrap()).unwrap();
        assert!(download(&release, &m, &dir).unwrap_err().contains("main.js"));
        assert!(latest(&github.api, &parse_repo("o/none").unwrap()).unwrap_err().contains("見つかりません"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
