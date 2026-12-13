//! `marin-plugin build <src> <out> [--release]` bundles a TSX plugin, or, when `<src>` has no
//! `plugin.json`, every plugin under it (a monorepo) into `<out>/<folder name>/`;
//! `marin-plugin types <dir>` writes the declarations of `nsh` and `@marin/host` and a
//! `tsconfig.base.json` resolving them into `<dir>`;
//! `marin-plugin dev [<src>...]` builds the plugins at or under each `<src>` into marin's developer
//! folders on each change.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: marin-plugin build <src> <out> [--release] | types <dir> | dev [<src>...]";

fn write_types(dir: &Path) -> Result<(), String> {
    for (path, text) in marin_plugins::build::type_definitions() {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

fn build(src: &Path, out: &Path, release: bool) -> Result<(), String> {
    if src.join("plugin.json").is_file() {
        let m = marin_plugins::build::build(src, out, release)?;
        println!("built {} {} -> {}", m.id, m.version, out.display());
        return Ok(());
    }
    for (dest, m) in marin_plugins::build::build_workspace(src, out, release)? {
        println!("built {} {} -> {}", m.id, m.version, dest.display());
    }
    Ok(())
}

fn dev(srcs: &[&str]) -> Result<(), String> {
    let root = marin_plugins::dev::state_dir().ok_or("marin's data folder is unknown; set MARIN_STATE_DIR")?.join("plugins-dev");
    let srcs: Vec<&str> = if srcs.is_empty() { vec!["."] } else { srcs.to_vec() };
    let mut plugins: Vec<PathBuf> = Vec::new();
    for src in srcs {
        let found = marin_plugins::build::find_plugins(Path::new(src), None);
        if found.is_empty() {
            return Err(format!("{src}: no plugin.json here or in its folders"));
        }
        plugins.extend(found);
    }
    for src in &plugins {
        println!("watching {}", src.display());
    }
    println!("turn on developer mode and the plugins in marin's プラグイン settings");
    marin_plugins::dev::watch(&plugins, &root)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["build", src, out, rest @ ..] if rest.iter().all(|a| *a == "--release") => build(Path::new(src), Path::new(out), !rest.is_empty()),
        ["types", dir] => write_types(Path::new(dir)),
        ["dev", srcs @ ..] => dev(srcs),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
