//! The plugins marin ships (`crates/marin-shell/bundled/<name>/`) are what their sources in
//! `plugins/<name>/` build to. Rebuild one with
//! `marin-plugin build plugins/<name> crates/marin-shell/bundled/<name>`.

use std::path::{Path, PathBuf};

fn files(dir: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(e.path()).unwrap().replace("\r\n", "\n")))
        .collect();
    out.sort();
    out
}

#[test]
fn every_bundled_plugin_matches_a_build_of_its_source() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundled = root.join("crates/marin-shell/bundled");
    let out: PathBuf = std::env::temp_dir().join(format!("marin-bundled-{}", std::process::id()));
    let mut names: Vec<_> = std::fs::read_dir(&bundled).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    assert!(!names.is_empty());
    for name in names {
        let _ = std::fs::remove_dir_all(&out);
        marin_plugins::build::build(&root.join("plugins").join(&name), &out, false).unwrap();
        assert!(
            files(&out) == files(&bundled.join(&name)),
            "crates/marin-shell/bundled/{0} is out of date: run marin-plugin build plugins/{0} crates/marin-shell/bundled/{0}",
            name.to_string_lossy()
        );
    }
    let _ = std::fs::remove_dir_all(&out);
}
