//! `marin-plugin-next build <src> <out> [--release]` bundles a TSX plugin;
//! `marin-plugin-next types <dir>` writes the declarations of `nsh` and `@marin/host` and a
//! `tsconfig.base.json` resolving them into `<dir>`.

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

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["build", src, out, rest @ ..] => marin_plugins::build::build(Path::new(src), Path::new(out), rest.contains(&"--release"))
            .map(|m| println!("built {} {} -> {out}", m.id, m.version)),
        ["types", dir] => write_types(Path::new(dir)),
        _ => Err("usage: marin-plugin-next build <src> <out> [--release] | types <dir>".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
