//! Built plugin folders under `<marin state>/plugins-dev/<id>/`, which marin loads in developer
//! mode, and `marin-plugin dev`, which rebuilds a plugin into its folder on each change.

use std::path::{Path, PathBuf};

/// Moves `src` to `dest`, replacing what was there only once the move succeeded. A reader sees the
/// old folder or the new one, never a half-written one.
pub fn replace_dir(src: &Path, dest: &Path) -> Result<(), String> {
    let name = dest.file_name().and_then(|n| n.to_str()).ok_or_else(|| format!("{}: no folder name", dest.display()))?;
    let parent = dest.parent().ok_or_else(|| format!("{}: no parent", dest.display()))?;
    let old = parent.join(format!(".{name}.old"));
    let _ = std::fs::remove_dir_all(&old);
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let had = dest.exists();
    if had {
        std::fs::rename(dest, &old).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    if let Err(e) = std::fs::rename(src, dest) {
        if had {
            let _ = std::fs::rename(&old, dest);
        }
        return Err(format!("{}: {e}", dest.display()));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// marin's state folder, as `marin_player_core::state::dir` finds it: `MARIN_STATE_DIR`, or the
/// platform's application data folder.
pub fn state_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("MARIN_STATE_DIR") {
        return Some(dir.into());
    }
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support/marin"))
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("marin"))
    } else {
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".local/state"))).map(|d| d.join("marin"))
    }
}

#[cfg(feature = "tooling")]
pub use tooling::*;

#[cfg(feature = "tooling")]
mod tooling {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use crate::manifest::Manifest;

    /// How often `watch` looks at the sources.
    const POLL_EVERY: Duration = Duration::from_millis(300);
    /// Folders in a plugin's source that are not its sources.
    const SKIPPED: [&str; 3] = ["node_modules", "dist", "target"];

    /// Every source file under a plugin folder with its size and modification time, so a save
    /// shows as a different value.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Fingerprint(Vec<(PathBuf, u64, Option<SystemTime>)>);

    impl Fingerprint {
        pub fn of(src: &Path) -> Fingerprint {
            let mut files = Vec::new();
            walk(src, &mut files);
            files.sort();
            Fingerprint(files)
        }
    }

    fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64, Option<SystemTime>)>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if !SKIPPED.contains(&name.as_ref()) {
                    walk(&entry.path(), out);
                }
            } else {
                out.push((entry.path(), meta.len(), meta.modified().ok()));
            }
        }
    }

    /// Builds the plugin in `src` and makes the result `<dev_root>/<id>/` in one move.
    pub fn publish(src: &Path, dev_root: &Path) -> Result<Manifest, String> {
        let id = Manifest::read(&src.join("plugin.json"))?.id;
        let tmp = dev_root.join(format!(".{id}.tmp"));
        let _ = std::fs::remove_dir_all(&tmp);
        let built = crate::build::build(src, &tmp, false).and_then(|m| {
            if m.id == id {
                Ok(m)
            } else {
                Err(format!("plugin.json changed during the build ({id} -> {})", m.id))
            }
        });
        let manifest = match built {
            Ok(m) => m,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(e);
            }
        };
        super::replace_dir(&tmp, &dev_root.join(&manifest.id))?;
        Ok(manifest)
    }

    /// Publishes the plugin in `src` to `dev_root` now and again after each change, until killed.
    pub fn watch(src: &Path, dev_root: &Path) -> ! {
        let mut seen = None;
        loop {
            let now = Fingerprint::of(src);
            if seen.as_ref() != Some(&now) {
                match publish(src, dev_root) {
                    Ok(m) => println!("built {} {} -> {}", m.id, m.version, dev_root.join(&m.id).display()),
                    Err(e) => eprintln!("build failed: {e}"),
                }
                seen = Some(now);
            }
            std::thread::sleep(POLL_EVERY);
        }
    }
}
