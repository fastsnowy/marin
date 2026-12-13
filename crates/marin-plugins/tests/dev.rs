//! `marin-plugin dev`: each build replaces the plugin's developer folder whole, and a failed build
//! leaves the last good one; files a build read outside the plugin are watched too. A workspace
//! builds each of its plugins.

use std::path::{Path, PathBuf};

use marin_plugins::build::{build_workspace, find_plugins};
use marin_plugins::dev::{Fingerprint, publish, publish_sources};

const ID: &str = "dev.marin.test-dev";

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("marin-dev-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_plugin(src: &Path, main: &str) {
    std::fs::create_dir_all(src).unwrap();
    std::fs::write(src.join("plugin.json"), format!(r#"{{ "id": "{ID}", "name": "Dev", "version": "0.1.0", "api": 2, "main": "main.ts", "capabilities": {{}} }}"#)).unwrap();
    std::fs::write(src.join("main.ts"), main).unwrap();
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn each_build_replaces_the_developer_folder_and_a_failed_one_keeps_the_last() {
    let dir = temp("publish");
    let (src, root) = (dir.join("src"), dir.join("plugins-dev"));
    write_plugin(&src, r#"import { Marin } from "@marin/host"; Marin.notify("first");"#);

    assert_eq!(publish(&src, &root).unwrap().id, ID);
    let main = || std::fs::read_to_string(root.join(ID).join("main.js")).unwrap();
    assert!(main().contains("first"));
    assert!(root.join(ID).join("plugin.json").is_file());

    std::fs::write(src.join("main.ts"), r#"import { Marin } from "@marin/host"; Marin.notify("second");"#).unwrap();
    publish(&src, &root).unwrap();
    assert!(main().contains("second"));

    std::fs::write(src.join("main.ts"), "import { nope } from \"./missing\"; nope();").unwrap();
    assert!(publish(&src, &root).is_err());
    assert!(main().contains("second"));
    assert_eq!(names(&root), vec![ID.to_owned()], "no temporary folder is left");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_saved_source_changes_the_fingerprint_and_dependencies_do_not() {
    let dir = temp("fingerprint");
    write_plugin(&dir, "export {};");
    let before = Fingerprint::of(&dir);
    assert_eq!(Fingerprint::of(&dir), before);

    std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
    std::fs::write(dir.join("node_modules/x/index.js"), "x").unwrap();
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::write(dir.join("dist/main.js"), "x").unwrap();
    assert_eq!(Fingerprint::of(&dir), before);

    std::fs::write(dir.join("main.ts"), "export const a = 1;").unwrap();
    assert_ne!(Fingerprint::of(&dir), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_file_a_build_read_outside_the_plugin_changes_the_fingerprint() {
    let dir = temp("read");
    let (src, shared) = (dir.join("plugins/a"), dir.join("packages/shared"));
    write_plugin(&src, r#"import { Marin } from "@marin/host"; import { text } from "../../packages/shared/text"; Marin.notify(text);"#);
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("text.ts"), r#"export const text = "one";"#).unwrap();

    let built = publish_sources(&src, &dir.join("plugins-dev")).unwrap();
    let text = std::fs::canonicalize(shared.join("text.ts")).unwrap();
    assert!(built.sources.iter().any(|p| std::fs::canonicalize(p).is_ok_and(|p| p == text)), "{:?}", built.sources);
    let before = Fingerprint::with(&src, &built.sources);
    assert_eq!(Fingerprint::of(&src), Fingerprint::of(&src));
    std::fs::write(shared.join("text.ts"), r#"export const text = "two, longer";"#).unwrap();
    assert_ne!(Fingerprint::with(&src, &built.sources), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_workspace_builds_each_plugin_into_a_folder_of_its_name_and_skips_built_copies() {
    let dir = temp("workspace");
    let plugin = |path: &str, id: &str| {
        let src = dir.join(path);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("plugin.json"), format!(r#"{{ "id": "{id}", "name": "W", "version": "1.0.0", "api": 2, "main": "main.ts", "capabilities": {{}} }}"#)).unwrap();
        std::fs::write(src.join("main.ts"), "export {};").unwrap();
    };
    plugin("plugins/a", "dev.example.a");
    plugin("apps/nested/b", "dev.example.b");
    plugin("node_modules/dep", "dev.example.dep");
    plugin(".cache/c", "dev.example.c");

    let out = dir.join("out");
    let built = build_workspace(&dir, &out, false).unwrap();
    let ids: Vec<&str> = built.iter().map(|(_, m)| m.id.as_str()).collect();
    assert_eq!(ids, ["dev.example.b", "dev.example.a"]);
    assert!(out.join("a/main.js").is_file() && out.join("b/plugin.json").is_file());
    // The output holds plugin.json files but no sources: building again finds the same two.
    assert_eq!(find_plugins(&dir, None).len(), 2);
    assert_eq!(build_workspace(&dir, &out, false).unwrap().len(), 2);
    assert_eq!(find_plugins(&dir.join("plugins/a"), None), [dir.join("plugins/a")]);

    plugin("other/a", "dev.example.a2");
    assert!(build_workspace(&dir, &out, false).unwrap_err().contains("would both build into"));
    assert!(build_workspace(&dir.join("node_modules/missing"), &out, false).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
