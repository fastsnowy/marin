//! `marin-plugin install-dev`: validate, then copy a plugin into the app's plugins folder,
//! replacing the installed copy with the same id and keeping its `plugin-data`.

use std::path::{Path, PathBuf};

use marin_plugin_host::HostConfig;
use marin_plugin_host::install::Installer;

use crate::Outcome;
use crate::args::{Args, Spec};
use crate::load::{Source, absolute, sources};
use crate::util::{TempDir, copy_tree};

pub const SPEC: Spec = Spec {
    values: &["dir"],
    flags: &[],
};

pub const HELP: &str = "\
marin-plugin install-dev <path> [--dir <plugins-dir>]

Validates a plugin folder, single .js/.ts file or .zip, then copies it into marin's plugins
folder. An installed plugin with the same id is replaced; its settings and storage in
plugin-data/<id>/ are kept. Restart marin (or reload plugins) to pick it up.

Options:
  --dir <plugins-dir>  The plugins folder (default: $MARIN_STATE_DIR/plugins when
                       MARIN_STATE_DIR is set, else the app's platform plugins folder)
";

pub fn main(argv: &[String]) -> Outcome {
    let args = Args::parse(argv, &SPEC).map_err(crate::usage)?;
    let path = absolute(Path::new(args.one("path").map_err(crate::usage)?));
    let dir = match args.value("dir") {
        Some(d) => absolute(Path::new(d)),
        None => {
            default_dir().ok_or("cannot find the app's plugins folder; pass --dir".to_string())?
        }
    };
    for (id, target, replaced) in install(&path, &dir)? {
        match replaced {
            Some(old) => println!("✓ {id} → {} (replaced {})", target.display(), old.display()),
            None => println!("✓ {id} → {}", target.display()),
        }
    }
    Ok(())
}

fn default_dir() -> Option<PathBuf> {
    match std::env::var_os("MARIN_STATE_DIR") {
        Some(dir) => Some(PathBuf::from(dir).join("plugins")),
        None => HostConfig::platform_default().map(|c| c.plugins_dir),
    }
}

/// Returns `(id, installed path, replaced path)` per plugin.
pub fn install(path: &Path, dir: &Path) -> Result<Vec<(String, PathBuf, Option<PathBuf>)>, String> {
    let reports = crate::validate::check(path, None)?;
    let scratch = TempDir::new("install")?;
    let found = sources(path, scratch.path())?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let installer = Installer::new(&HostConfig::new(
        dir.to_path_buf(),
        dir.with_file_name("plugin-data"),
    ));
    let mut done = Vec::new();
    // `check` and `sources` find the plugins in the same order.
    for (report, source) in reports.iter().zip(&found) {
        let target = match source {
            Source::Folder(_) => dir.join(&report.id),
            Source::File(file) => {
                let ext = file
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("js")
                    .to_ascii_lowercase();
                dir.join(format!("{}.{ext}", report.id))
            }
        };
        let old = installer.installed().remove(&report.id).map(|i| i.path);
        if target.exists() && old.as_deref() != Some(target.as_path()) {
            return Err(format!(
                "{} already exists and is not {}; move it away first",
                target.display(),
                report.id
            ));
        }
        if let Some(old) = &old {
            let removed = if old.is_dir() {
                std::fs::remove_dir_all(old)
            } else {
                std::fs::remove_file(old)
            };
            removed.map_err(|e| format!("{}: {e}", old.display()))?;
        }
        match source {
            Source::Folder(src) => copy_tree(src, &target)?,
            Source::File(src) => {
                std::fs::copy(src, &target).map_err(|e| format!("{}: {e}", src.display()))?;
            }
        }
        done.push((report.id.clone(), target, old));
    }
    Ok(done)
}
