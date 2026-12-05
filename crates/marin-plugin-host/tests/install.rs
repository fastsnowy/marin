//! Installing plugins from zips, files, folders and URLs, then loading what landed.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use marin_plugin_host::install::Installer;
use marin_plugin_host::types::ProgramInfo;
use marin_plugin_host::{Host, HostConfig, PipelineConfig};

const TS_ENRICHER: &str = r#"/* @marin-plugin
id = "dev.test.ts-tag"
name = "TS Tag"
version = "0.1.0"
app_min_version = "0.1.0"
world = "enricher"

[permissions]
program = true

[[extension]]
id = "tag"
label = "Tag"
*/

interface Answer { work: string | null; tags: string[] }

export function enrich(_id: string, program: { name: string | null }): Answer {
  const work: string | null = program.name ? program.name.trim() : null;
  return { work, tags: ["from-ts"] };
}
"#;

fn folder_manifest(version: &str) -> String {
    format!(
        r#"id = "dev.test.hud"
name = "HUD"
version = "{version}"
app_min_version = "0.1.0"
entry = "main.ts"
world = "overlay"

[[extension]]
id = "hud"
label = "HUD"
"#
    )
}

const FOLDER_MAIN: &str = r#"
type Item = { corner: string; text: string };
export function render(_id: string, _program: unknown, elapsedMs: number): Item[] {
  return [{ corner: "top-left", text: `t=${elapsedMs}` }];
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

fn load(config: HostConfig) -> Host {
    let (host, errors) = Host::load(config).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    host
}

#[test]
fn a_zip_with_a_folder_and_a_ts_file_installs_and_runs() {
    let (root, config) = fresh("zip");
    let manifest = folder_manifest("0.1.0");
    let zip = zip_of(&[
        ("bundle/hud/plugin.toml", &manifest),
        ("bundle/hud/main.ts", FOLDER_MAIN),
        ("bundle/tag.ts", TS_ENRICHER),
        ("bundle/broken/plugin.toml", "id = \"dev.test.broken\""),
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
            .join("dev.test.hud/plugin.toml")
            .is_file()
    );
    assert!(config.plugins_dir.join("dev.test.ts-tag.ts").is_file());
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
        service: None,
        broadcast_time: None,
    });
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(e.work.as_deref(), Some("作品"));
    assert_eq!(e.tags, ["from-ts"]);
    let (items, failures) = host.render_overlays(&p.overlays, &ProgramInfo::default(), 42);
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
    std::fs::write(old.join("plugin.toml"), folder_manifest("0.1.0")).unwrap();
    std::fs::write(old.join("main.ts"), FOLDER_MAIN).unwrap();
    let host = load(config.clone());
    let id = "dev.test.hud".to_string().try_into().unwrap();
    host.set_settings(&id, serde_json::json!({ "kept": true }))
        .unwrap();
    drop(host);

    let new = root.join("hud-0.2.0");
    std::fs::create_dir_all(&new).unwrap();
    std::fs::write(new.join("plugin.toml"), folder_manifest("0.2.0")).unwrap();
    std::fs::write(new.join("main.ts"), FOLDER_MAIN).unwrap();

    let installer = Installer::new(&config);
    let staged = installer.stage_path(&new).unwrap();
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
    let zip = zip_of(&[("../evil.js", TS_ENRICHER)]);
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
fn a_folder_without_plugins_says_so() {
    let (root, config) = fresh("empty");
    let dir = root.join("nothing");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.js"), "export const x = 1;").unwrap();
    let e = Installer::new(&config)
        .stage_path(&dir)
        .err()
        .expect("nothing found");
    assert!(e.0.contains("no marin plugin found"), "{e}");
}

/// Serves each path once from a fixed table, over plain HTTP on localhost.
fn serve(routes: Vec<(&'static str, Vec<u8>)>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            loop {
                let mut hdr = String::new();
                if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr == "\r\n" {
                    break;
                }
            }
            let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
            let (status, body) = match routes.iter().find(|(p, _)| *p == path) {
                Some((_, body)) => ("200 OK", body.clone()),
                None => ("404 Not Found", Vec::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    port
}

#[test]
fn urls_to_a_zip_and_to_a_ts_file_install() {
    let (_root, config) = fresh("url");
    let manifest = folder_manifest("0.1.0");
    let zip = zip_of(&[
        ("repo-main/hud/plugin.toml", &manifest),
        ("repo-main/hud/main.ts", FOLDER_MAIN),
    ]);
    let port = serve(vec![
        ("/p.zip", zip),
        ("/tag.ts", TS_ENRICHER.as_bytes().to_vec()),
    ]);
    let installer = Installer::new(&config);

    let staged = installer
        .stage_url(&format!("http://127.0.0.1:{port}/p.zip"))
        .unwrap();
    assert_eq!(staged.plugins[0].manifest.id.as_str(), "dev.test.hud");
    let ids = vec![staged.plugins[0].manifest.id.clone()];
    installer.commit(staged, &ids).unwrap();

    let staged = installer
        .stage_url(&format!("http://127.0.0.1:{port}/tag.ts"))
        .unwrap();
    let ids = vec![staged.plugins[0].manifest.id.clone()];
    installer.commit(staged, &ids).unwrap();

    let e = installer
        .stage_url(&format!("http://127.0.0.1:{port}/missing.zip"))
        .err()
        .expect("404");
    assert!(e.0.contains("HTTP 404"), "{e}");

    let host = load(config);
    assert_eq!(host.manifests().count(), 2);
}
