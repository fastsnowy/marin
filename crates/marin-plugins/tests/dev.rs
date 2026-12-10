//! `marin-plugin dev`: each build replaces the plugin's developer folder whole, and a failed build
//! leaves the last good one.

use std::path::{Path, PathBuf};

use marin_plugins::dev::{Fingerprint, publish};

const ID: &str = "dev.marin.test-dev";

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("marin-dev-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_plugin(src: &Path, main: &str) {
    std::fs::create_dir_all(src).unwrap();
    std::fs::write(src.join("plugin.json"), format!(r#"{{ "id": "{ID}", "name": "Dev", "version": "0.1.0", "api": 1, "main": "main.ts", "capabilities": {{}} }}"#)).unwrap();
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
