//! `marin-plugin build <src> <out> [--release]` bundles a TSX plugin;
//! `marin-plugin types <dir>` writes the declarations of `nsh` and `@marin/host` and a
//! `tsconfig.base.json` resolving them into `<dir>`;
//! `marin-plugin dev [<src>]` builds the plugin into marin's developer folders on each change.

use std::path::Path;
use std::process::ExitCode;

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

fn dev(src: &Path) -> Result<(), String> {
    let root = marin_plugins::dev::state_dir().ok_or("marin's data folder is unknown; set MARIN_STATE_DIR")?.join("plugins-dev");
    println!("watching {}; turn on developer mode and the plugin in marin's プラグイン settings", src.display());
    marin_plugins::dev::watch(src, &root)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["build", src, out, rest @ ..] => marin_plugins::build::build(Path::new(src), Path::new(out), rest.contains(&"--release"))
            .map(|m| println!("built {} {} -> {out}", m.id, m.version)),
        ["types", dir] => write_types(Path::new(dir)),
        ["dev"] => dev(Path::new(".")),
        ["dev", src] => dev(Path::new(src)),
        _ => Err("usage: marin-plugin build <src> <out> [--release] | types <dir> | dev [<src>]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
