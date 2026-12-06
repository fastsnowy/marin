//! `marin-plugin install-dev`: validate, then copy or link a plugin into the app's plugins
//! folder, replacing the installed copy with the same id and keeping its `plugin-data`.

use std::path::{Path, PathBuf};

use marin_plugin_host::HostConfig;
use marin_plugin_host::install::Installer;

use crate::Outcome;
use crate::args::{Args, Spec};
use crate::load::{absolute, sources};
use crate::util::{TempDir, copy_tree};

pub const SPEC: Spec = Spec {
    values: &["dir"],
    flags: &["link"],
};

pub const HELP: &str = "\
marin-plugin install-dev <path> [--link] [--dir <plugins-dir>]

Validates a plugin folder or .zip, then copies it into marin's plugins folder. An installed
plugin with the same id is replaced; its settings and storage in plugin-data/<id>/ are kept.
marin picks up the installed plugin automatically; turn it on in 設定 → プラグイン.

Options:
  --link               Link the folder instead of copying it (folders only). marin watches a
                       linked plugin and reloads it whenever one of its files changes, so
                       `npm run dev` (or editing a minimal plugin) shows up without a restart.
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
    let link = args.flag("link");
    for (id, target, replaced) in install(&path, &dir, link)? {
        let how = if link { "linked" } else { "copied" };
        match replaced {
            Some(old) => println!(
                "✓ {id} {how} → {} (replaced {})",
                target.display(),
                old.display()
            ),
            None => println!("✓ {id} {how} → {}", target.display()),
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
pub fn install(
    path: &Path,
    dir: &Path,
    link: bool,
) -> Result<Vec<(String, PathBuf, Option<PathBuf>)>, String> {
    if link && !path.is_dir() {
        return Err(format!(
            "--link takes a plugin folder, not {}",
            path.display()
        ));
    }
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
    for (i, (report, src)) in reports.iter().zip(&found).enumerate() {
        let target = dir.join(&report.id);
        let old = installer.installed().remove(&report.id).map(|i| i.path);
        let is_link = target
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink());
        if (target.exists() || is_link) && old.as_deref() != Some(target.as_path()) {
            return Err(format!(
                "{} already exists and is not {}; move it away first",
                target.display(),
                report.id
            ));
        }
        if link {
            if let Some(old) = &old {
                remove(old)?;
            }
            symlink_dir(src, &target)
                .map_err(|e| format!("linking {} → {}: {e}", target.display(), src.display()))?;
        } else {
            // Stage under a dot-folder first so a running app watching `dir` never sees a
            // half-copied plugin folder.
            let stage = dir.join(format!(".marin-install-{}-{i}", std::process::id()));
            let _ = std::fs::remove_dir_all(&stage);
            if let Err(e) = copy_tree(src, &stage) {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(e);
            }
            if let Some(old) = &old
                && let Err(e) = remove(old)
            {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(e);
            }
            if let Err(e) = std::fs::rename(&stage, &target) {
                let _ = std::fs::remove_dir_all(&stage);
                return Err(format!("{}: {e}", target.display()));
            }
        }
        done.push((report.id.clone(), target, old));
    }
    Ok(done)
}

/// Removes an installed plugin folder, or just the link when it is one.
fn remove(path: &Path) -> Result<(), String> {
    let meta = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let removed = if meta.file_type().is_symlink() {
        std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path))
    } else if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    removed.map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(unix)]
fn symlink_dir(src: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, link)
}

#[cfg(windows)]
fn symlink_dir(src: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(src, link)
}
