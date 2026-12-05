//! Installing and uninstalling plugins from local `.zip` archives and GitHub links, while
//! keeping direct folder/file placement readable for local development.

use std::io::Write;
use std::path::{Path, PathBuf};

use marin_plugin_host::install::{Installer, looks_like_plugin};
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

    let new_zip = root.join("hud-0.2.0.zip");
    std::fs::write(
        &new_zip,
        zip_of(&[
            ("hud/plugin.toml", &folder_manifest("0.2.0")),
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
fn empty_zip_and_non_zip_or_non_github_sources_are_rejected() {
    let (root, config) = fresh("reject");
    let installer = Installer::new(&config);

    // A zip without any plugin reports that clearly.
    let empty_zip = root.join("nothing.zip");
    std::fs::write(&empty_zip, zip_of(&[("index.js", "export const x = 1;")])).unwrap();
    let e = installer.stage_path(&empty_zip).err().expect("nothing found");
    assert!(e.0.contains("no marin plugin found"), "{e}");

    // Local folders and standalone files are rejected by stage_path (direct placement is read by Host::load).
    let dir = root.join("local-folder");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.toml"), folder_manifest("0.1.0")).unwrap();
    std::fs::write(dir.join("main.ts"), FOLDER_MAIN).unwrap();
    assert!(!looks_like_plugin(&dir));
    assert!(installer.stage_path(&dir).is_err());

    let single = root.join("tag.ts");
    std::fs::write(&single, TS_ENRICHER).unwrap();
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
fn uninstall_removes_folder_and_single_file_plugins_and_optionally_data() {
    let (root, config) = fresh("uninstall");
    let manifest = folder_manifest("0.1.0");
    let zip_path = root.join("bundle.zip");
    std::fs::write(
        &zip_path,
        zip_of(&[
            ("bundle/hud/plugin.toml", &manifest),
            ("bundle/hud/main.ts", FOLDER_MAIN),
            ("bundle/tag.ts", TS_ENRICHER),
        ]),
    )
    .unwrap();

    let installer = Installer::new(&config);
    let staged = installer.stage_path(&zip_path).unwrap();
    let all: Vec<_> = staged.plugins.iter().map(|p| p.manifest.id.clone()).collect();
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

    // Uninstall single-file plugin while preserving data.
    assert!(installer.uninstall(&tag_id, false).unwrap());
    assert!(!config.plugins_dir.join("dev.test.ts-tag.ts").exists());
    assert!(config.data_dir.join("dev.test.ts-tag/settings.json").is_file());

    // Uninstalling an already-removed plugin is a clean no-op.
    assert!(!installer.uninstall(&hud_id, true).unwrap());

    let host = load(config);
    assert_eq!(host.manifests().count(), 0);
}
