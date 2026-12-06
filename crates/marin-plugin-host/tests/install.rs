//! Installing and uninstalling plugins from local `.zip` archives and GitHub links, while
//! keeping direct folder/file placement readable for local development.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use marin_plugin_host::install::{
    GithubEndpoints, InstallSource, InstallSourceKind, Installer, UpdateStatus, looks_like_plugin,
};
use marin_plugin_host::types::{PlaybackState, PlayerContext, ProgramInfo};
use marin_plugin_host::{Host, HostConfig, PipelineConfig, PluginId};

fn tag_manifest(version: &str) -> String {
    format!(
        r#"{{ "id": "dev.test.ts-tag", "name": "TS Tag", "version": "{version}",
             "minAppVersion": "0.1.0", "main": "main.ts", "permissions": {{ "program": true }} }}"#
    )
}

const TAG_MAIN: &str = r#"import { Plugin } from "marin";

interface Answer { work: string | null; tags: string[] }

function enrich(program: { name: string | null }): Answer {
  const work: string | null = program.name ? program.name.trim() : null;
  return { work, tags: ["from-ts"] };
}

export default class Tag extends Plugin {
  onload(): void {
    this.addEnricher({ id: "tag", name: "Tag", enrich });
  }
}
"#;

fn folder_manifest(version: &str) -> String {
    format!(
        r#"{{ "id": "dev.test.hud", "name": "HUD", "version": "{version}",
             "minAppVersion": "0.1.0", "main": "main.ts" }}"#
    )
}

const FOLDER_MAIN: &str = r#"import { Plugin } from "marin";
type Item = { corner: string; text: string };
type Ctx = { playback: { positionMs: number | null } };
function render(ctx: Ctx): Item[] {
  return [{ corner: "top-left", text: `t=${ctx.playback.positionMs}` }];
}
export default class Hud extends Plugin {
  onload(): void {
    this.addOverlay({ id: "hud", name: "HUD", render });
  }
}
"#;

fn fresh(test: &str) -> (PathBuf, HostConfig) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("install")
        .join(test);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let config = HostConfig::new(root.join("plugins"), root.join("plugin-data"));
    (root, config)
}

fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let mut w = zip::ZipWriter::new(&mut out);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(text.as_bytes()).unwrap();
    }
    w.finish().unwrap();
    out.into_inner()
}

/// Loads the plugins and enables each one.
fn load(config: HostConfig) -> Host {
    let (host, errors) = Host::load(config).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let ids: Vec<_> = host.manifests().map(|m| m.id.clone()).collect();
    for id in &ids {
        host.enable(id).unwrap();
    }
    host
}

#[test]
fn a_zip_with_two_plugin_folders_installs_and_runs() {
    let (root, config) = fresh("zip");
    let manifest = folder_manifest("0.1.0");
    let zip = zip_of(&[
        ("bundle/hud/manifest.json", &manifest),
        ("bundle/hud/main.ts", FOLDER_MAIN),
        ("bundle/tag/manifest.json", &tag_manifest("0.1.0")),
        ("bundle/tag/main.ts", TAG_MAIN),
        (
            "bundle/broken/manifest.json",
            r#"{"id": "dev.test.broken"}"#,
        ),
        ("bundle/README.md", "not a plugin"),
    ]);
    let zip_path = root.join("bundle.zip");
    std::fs::write(&zip_path, zip).unwrap();

    let installer = Installer::new(&config);
    let staged = installer.stage_path(&zip_path).unwrap();
    let mut ids: Vec<_> = staged
        .plugins
        .iter()
        .map(|p| p.manifest.id.to_string())
        .collect();
    ids.sort();
    assert_eq!(ids, ["dev.test.hud", "dev.test.ts-tag"]);
    assert_eq!(staged.problems.len(), 1, "{:?}", staged.problems);
    assert!(
        staged.problems[0].contains("broken"),
        "{:?}",
        staged.problems
    );
    assert!(staged.plugins.iter().all(|p| p.replaces.is_none()));

    let all: Vec<_> = staged
        .plugins
        .iter()
        .map(|p| p.manifest.id.clone())
        .collect();
    let done = installer.commit(staged, &all).unwrap();
    assert_eq!(done.len(), 2);
    assert!(
        config
            .plugins_dir
            .join("dev.test.hud/manifest.json")
            .is_file()
    );
    assert!(config.plugins_dir.join("dev.test.ts-tag/main.ts").is_file());
    let staging = config.plugins_dir.with_file_name("plugin-staging");
    assert_eq!(
        std::fs::read_dir(&staging).unwrap().count(),
        0,
        "staging is cleaned"
    );

    let host = load(config);
    let p: PipelineConfig = toml::from_str(
        r#"enrichers = ["dev.test.ts-tag/tag"]
           overlays = ["dev.test.hud/hud"]"#,
    )
    .unwrap();
    let (pipeline, errors) = host.pipeline(&p);
    assert!(errors.is_empty(), "{errors:?}");
    let (e, failures) = pipeline.enrich(&ProgramInfo {
        name: Some(" 作品 ".into()),
        ..ProgramInfo::default()
    });
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(e.work.as_deref(), Some("作品"));
    assert_eq!(e.tags, ["from-ts"]);
    let ctx = PlayerContext {
        playback: PlaybackState {
            position_ms: Some(42),
            ..PlaybackState::default()
        },
        ..PlayerContext::default()
    };
    let (items, failures) = host.render_overlays(&p.overlays, &ctx);
    assert!(failures.is_empty(), "{failures:?}");
    let texts: Vec<_> = items.iter().map(|i| i.text.clone()).collect();
    assert_eq!(texts, ["t=42"]);
}

#[test]
fn installing_the_same_id_replaces_the_old_folder_and_keeps_settings() {
    let (root, config) = fresh("update");
    // v0.1.0, installed by hand under a folder name that is not the id.
    let old = config.plugins_dir.join("my-hud");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("manifest.json"), folder_manifest("0.1.0")).unwrap();
    std::fs::write(old.join("main.ts"), FOLDER_MAIN).unwrap();
    let host = load(config.clone());
    let id = "dev.test.hud".to_string().try_into().unwrap();
    host.set_settings(&id, serde_json::json!({ "kept": true }))
        .unwrap();
    drop(host);

    let new_zip = root.join("hud-0.2.0.zip");
    std::fs::write(
        &new_zip,
        zip_of(&[
            ("hud/manifest.json", &folder_manifest("0.2.0")),
            ("hud/main.ts", FOLDER_MAIN),
        ]),
    )
    .unwrap();

    let installer = Installer::new(&config);
    let staged = installer.stage_path(&new_zip).unwrap();
    assert_eq!(staged.plugins.len(), 1);
    let replaces = staged.plugins[0].replaces.clone().expect("an update");
    assert_eq!(replaces.version, Some(semver::Version::new(0, 1, 0)));
    assert_eq!(replaces.path, old);
    installer.commit(staged, std::slice::from_ref(&id)).unwrap();

    assert!(!old.exists(), "the old folder is gone");
    let host = load(config);
    let m = host.manifest(&id).unwrap();
    assert_eq!(m.version, semver::Version::new(0, 2, 0));
    assert_eq!(
        host.settings(&id).unwrap(),
        serde_json::json!({ "kept": true })
    );
}

#[test]
fn a_zip_entry_that_climbs_out_is_refused() {
    let (root, config) = fresh("zip-slip");
    let zip = zip_of(&[("../evil.js", TAG_MAIN)]);
    let zip_path = root.join("evil.zip");
    std::fs::write(&zip_path, zip).unwrap();
    let e = Installer::new(&config)
        .stage_path(&zip_path)
        .err()
        .expect("refused");
    assert!(e.0.contains("unsafe path"), "{e}");
    assert!(!root.join("plugins").exists());
    assert!(!config.plugins_dir.with_file_name("evil.js").exists());
}

#[test]
fn empty_zip_and_non_zip_or_non_github_sources_are_rejected() {
    let (root, config) = fresh("reject");
    let installer = Installer::new(&config);

    // A zip without any plugin reports that clearly.
    let empty_zip = root.join("nothing.zip");
    std::fs::write(&empty_zip, zip_of(&[("index.js", "export const x = 1;")])).unwrap();
    let e = installer
        .stage_path(&empty_zip)
        .err()
        .expect("nothing found");
    assert!(e.0.contains("no marin plugin found"), "{e}");

    // Local folders and plain files are rejected by stage_path (direct placement is read by
    // Host::load).
    let dir = root.join("local-folder");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("manifest.json"), folder_manifest("0.1.0")).unwrap();
    std::fs::write(dir.join("main.ts"), FOLDER_MAIN).unwrap();
    assert!(!looks_like_plugin(&dir));
    assert!(installer.stage_path(&dir).is_err());

    let single = root.join("main.ts");
    std::fs::write(&single, TAG_MAIN).unwrap();
    assert!(!looks_like_plugin(&single));
    assert!(installer.stage_path(&single).is_err());
    assert!(looks_like_plugin(&empty_zip));

    // Non-GitHub URLs are rejected.
    let e = installer
        .stage_url("https://example.com/plugin.zip")
        .err()
        .expect("non-github rejected");
    assert!(e.0.contains("GitHub"), "{e}");
}

#[test]
fn uninstall_removes_plugin_folders_and_optionally_data() {
    let (root, config) = fresh("uninstall");
    let manifest = folder_manifest("0.1.0");
    let zip_path = root.join("bundle.zip");
    std::fs::write(
        &zip_path,
        zip_of(&[
            ("bundle/hud/manifest.json", &manifest),
            ("bundle/hud/main.ts", FOLDER_MAIN),
            ("bundle/tag/manifest.json", &tag_manifest("0.1.0")),
            ("bundle/tag/main.ts", TAG_MAIN),
        ]),
    )
    .unwrap();

    let installer = Installer::new(&config);
    let staged = installer.stage_path(&zip_path).unwrap();
    let all: Vec<_> = staged
        .plugins
        .iter()
        .map(|p| p.manifest.id.clone())
        .collect();
    installer.commit(staged, &all).unwrap();

    let hud_id: marin_plugin_host::PluginId = "dev.test.hud".to_string().try_into().unwrap();
    let tag_id: marin_plugin_host::PluginId = "dev.test.ts-tag".to_string().try_into().unwrap();
    let host = load(config.clone());
    host.set_settings(&hud_id, serde_json::json!({ "corner": "top-left" }))
        .unwrap();
    host.set_settings(&tag_id, serde_json::json!({ "flag": true }))
        .unwrap();
    drop(host);

    // Uninstall folder plugin and delete its data.
    assert!(installer.uninstall(&hud_id, true).unwrap());
    assert!(!config.plugins_dir.join("dev.test.hud").exists());
    assert!(!config.data_dir.join("dev.test.hud").exists());

    // Uninstall the other plugin while preserving its data.
    assert!(installer.uninstall(&tag_id, false).unwrap());
    assert!(!config.plugins_dir.join("dev.test.ts-tag").exists());
    assert!(
        config
            .data_dir
            .join("dev.test.ts-tag/settings.json")
            .is_file()
    );

    // Uninstalling an already-removed plugin is a clean no-op.
    assert!(!installer.uninstall(&hud_id, true).unwrap());

    let host = load(config);
    assert_eq!(host.manifests().count(), 0);
}

fn id(s: &str) -> PluginId {
    s.to_string().try_into().unwrap()
}

/// A local stand-in for api.github.com and codeload.github.com:
/// answers GET requests from `files` (keyed by path and query) and records each request.
struct MockGithub {
    base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl MockGithub {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let (served, seen) = (files.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                }
                let target = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                seen.lock().unwrap().push(target.clone());
                let body = served.lock().unwrap().get(&target).cloned();
                let (status, body) = match body {
                    Some(b) => ("200 OK", b),
                    None => ("404 Not Found", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        MockGithub {
            base,
            files,
            requests,
        }
    }

    fn endpoints(&self) -> GithubEndpoints {
        GithubEndpoints {
            api: format!("{}/api", self.base),
            codeload: format!("{}/codeload", self.base),
        }
    }

    fn serve(&self, path: &str, body: Vec<u8>) {
        self.files.lock().unwrap().insert(path.to_owned(), body);
    }

    /// Serves a release list whose newest release is `tag`, with `zip` as its plugin asset.
    fn release(&self, tag: &str, zip: Vec<u8>) {
        let asset = format!("/assets/{tag}/marin-plugins.zip");
        let list = serde_json::json!([{
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "assets": [{ "browser_download_url": format!("{}{asset}", self.base) }],
            "zipball_url": format!("{}/api/repos/o/r/zipball/{tag}", self.base),
        }]);
        self.serve(
            "/api/repos/o/r/releases?per_page=20",
            serde_json::to_vec(&list).unwrap(),
        );
        self.serve(&asset, zip);
    }

    fn take_requests(&self) -> Vec<String> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

fn install_all(installer: &Installer, link: &str) -> Vec<PluginId> {
    let staged = installer.stage_url(link).unwrap();
    assert!(staged.problems.is_empty(), "{:?}", staged.problems);
    let all: Vec<_> = staged
        .plugins
        .iter()
        .map(|p| p.manifest.id.clone())
        .collect();
    installer.commit(staged, &all).unwrap()
}

#[test]
fn a_release_install_records_its_source_and_checks_the_release_tag_first() {
    let (_root, config) = fresh("update-release");
    let gh = MockGithub::start();
    let release = |hud: &str, tag: &str| {
        zip_of(&[
            ("hud/manifest.json", &folder_manifest(hud)),
            ("hud/main.ts", FOLDER_MAIN),
            ("tag/manifest.json", &tag_manifest(tag)),
            ("tag/main.ts", TAG_MAIN),
        ])
    };
    gh.release("v1", release("0.1.0", "0.1.0"));
    let installer = Installer::new(&config).with_github_endpoints(gh.endpoints());

    let link = "https://github.com/o/r/releases";
    let mut done = install_all(&installer, link);
    done.sort();
    assert_eq!(done, [id("dev.test.hud"), id("dev.test.ts-tag")]);
    assert_eq!(
        installer.read_source(&id("dev.test.hud")),
        Some(InstallSource {
            url: link.into(),
            kind: InstallSourceKind::GithubRelease,
            owner: Some("o".into()),
            repo: Some("r".into()),
            git_ref: None,
            subpath: None,
            release_tag: Some("v1".into()),
            installed_version: "0.1.0".into(),
        })
    );
    assert!(
        config
            .data_dir
            .join("dev.test.ts-tag/source.json")
            .is_file()
    );
    gh.take_requests();

    // Same tag: answered from the release list alone, one request for both plugins.
    let installed = [
        (id("dev.test.hud"), "0.1.0".to_string()),
        (id("dev.test.ts-tag"), "0.1.0".to_string()),
    ];
    let statuses = installer.check_updates(&installed);
    for (_, status) in &statuses {
        assert_eq!(status.as_ref().unwrap(), &UpdateStatus::UpToDate);
    }
    assert_eq!(gh.take_requests(), ["/api/repos/o/r/releases?per_page=20"]);

    // v2 bumps only the HUD: the zip is downloaded once and only the HUD is offered.
    gh.release("v2", release("0.2.0", "0.1.0"));
    let statuses = installer.check_updates(&installed);
    assert_eq!(statuses[0].0, id("dev.test.hud"));
    assert_eq!(
        statuses[0].1.as_ref().unwrap(),
        &UpdateStatus::Available {
            latest_version: "0.2.0".into(),
            release_tag: Some("v2".into()),
            source_url: "https://github.com/o/r/releases".into(),
        }
    );
    assert_eq!(statuses[1].1.as_ref().unwrap(), &UpdateStatus::UpToDate);
    assert_eq!(
        gh.take_requests(),
        [
            "/api/repos/o/r/releases?per_page=20",
            "/assets/v2/marin-plugins.zip"
        ]
    );

    // Updating from the offered link keeps settings and storage and rewrites source.json.
    let hud = id("dev.test.hud");
    let host = load(config.clone());
    host.set_settings(&hud, serde_json::json!({ "kept": true }))
        .unwrap();
    drop(host);
    let storage = config.data_dir.join("dev.test.hud/storage");
    std::fs::create_dir_all(&storage).unwrap();
    std::fs::write(storage.join("cache"), "x").unwrap();
    let UpdateStatus::Available { source_url, .. } = statuses[0].1.as_ref().unwrap() else {
        unreachable!()
    };
    let staged = installer.stage_url(source_url).unwrap();
    installer
        .commit(staged, std::slice::from_ref(&hud))
        .unwrap();
    let source = installer.read_source(&hud).unwrap();
    assert_eq!(source.release_tag.as_deref(), Some("v2"));
    assert_eq!(source.installed_version, "0.2.0");
    assert_eq!(source.url, "https://github.com/o/r/releases");
    let host = load(config.clone());
    assert_eq!(
        host.manifest(&hud).unwrap().version,
        semver::Version::new(0, 2, 0)
    );
    assert_eq!(
        host.settings(&hud).unwrap(),
        serde_json::json!({ "kept": true })
    );
    assert!(storage.join("cache").is_file());
    drop(host);

    // A newer tag without a version bump is not offered again.
    let installed = [
        (hud.clone(), "0.2.0".to_string()),
        (id("dev.test.ts-tag"), "0.1.0".to_string()),
    ];
    for (_, status) in installer.check_updates(&installed) {
        assert_eq!(status.unwrap(), UpdateStatus::UpToDate);
    }
}

#[test]
fn a_repo_install_is_checked_against_its_default_branch_and_local_installs_are_unsupported() {
    let (root, config) = fresh("update-repo");
    let gh = MockGithub::start();
    let archive = |version: &str| {
        zip_of(&[
            (
                "r2-main/plugins/hud/manifest.json",
                &folder_manifest(version),
            ),
            ("r2-main/plugins/hud/main.ts", FOLDER_MAIN),
        ])
    };
    gh.serve("/codeload/o/r2/zip/HEAD", archive("0.1.0"));
    let installer = Installer::new(&config).with_github_endpoints(gh.endpoints());
    let hud = id("dev.test.hud");
    assert_eq!(install_all(&installer, "o/r2"), std::slice::from_ref(&hud));
    let source = installer.read_source(&hud).unwrap();
    assert_eq!(source.kind, InstallSourceKind::GithubRepo);
    assert_eq!(source.url, "o/r2");
    assert_eq!(source.release_tag, None);

    // A plugin from a local zip and one placed by hand have no source to check.
    let zip_path = root.join("tag.zip");
    std::fs::write(
        &zip_path,
        zip_of(&[
            ("tag/manifest.json", &tag_manifest("0.1.0")),
            ("tag/main.ts", TAG_MAIN),
        ]),
    )
    .unwrap();
    let staged = installer.stage_path(&zip_path).unwrap();
    installer.commit(staged, &[id("dev.test.ts-tag")]).unwrap();
    assert_eq!(installer.read_source(&id("dev.test.ts-tag")), None);

    let installed = [
        (hud.clone(), "0.1.0".to_string()),
        (id("dev.test.ts-tag"), "0.1.0".to_string()),
        (id("dev.test.by-hand"), "1.0.0".to_string()),
    ];
    gh.take_requests();
    let statuses = installer.check_updates(&installed);
    let only: Vec<_> = statuses.into_iter().map(|(_, s)| s.unwrap()).collect();
    assert_eq!(
        only,
        [
            UpdateStatus::UpToDate,
            UpdateStatus::Unsupported,
            UpdateStatus::Unsupported
        ]
    );
    assert_eq!(gh.take_requests(), ["/codeload/o/r2/zip/HEAD"]);

    gh.serve("/codeload/o/r2/zip/HEAD", archive("0.3.0"));
    assert_eq!(
        installer.check_updates(&installed[..1])[0]
            .1
            .as_ref()
            .unwrap(),
        &UpdateStatus::Available {
            latest_version: "0.3.0".into(),
            release_tag: None,
            source_url: "https://github.com/o/r2".into(),
        }
    );

    // A failed check is reported per plugin.
    gh.files.lock().unwrap().clear();
    let e = installer.check_updates(&installed[..1])[0]
        .1
        .clone()
        .unwrap_err();
    assert!(e.0.contains("HTTP 404"), "{e}");

    // Reinstalling from a local zip drops the link, and uninstalling with data removes it.
    let staged = installer
        .stage_path(&{
            let p = root.join("hud.zip");
            std::fs::write(
                &p,
                zip_of(&[
                    ("hud/manifest.json", &folder_manifest("0.1.0")),
                    ("hud/main.ts", FOLDER_MAIN),
                ]),
            )
            .unwrap();
            p
        })
        .unwrap();
    installer
        .commit(staged, std::slice::from_ref(&hud))
        .unwrap();
    assert_eq!(installer.read_source(&hud), None);

    gh.serve("/codeload/o/r2/zip/HEAD", archive("0.1.0"));
    install_all(&installer, "o/r2");
    assert!(installer.read_source(&hud).is_some());
    assert!(installer.uninstall(&hud, true).unwrap());
    assert!(!config.data_dir.join("dev.test.hud").exists());
    assert_eq!(installer.read_source(&hud), None);
}
