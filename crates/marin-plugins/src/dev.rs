//! Built plugin folders under `<marin state>/plugins-dev/<id>/`, which marin loads in developer
//! mode, and `marin-plugin dev`, which rebuilds each plugin it watches into its folder on each
//! change.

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

    use crate::build::{Built, SKIPPED};
    use crate::manifest::Manifest;

    /// How often `watch` looks at the sources.
    const POLL_EVERY: Duration = Duration::from_millis(300);

    /// Every source file under a plugin folder, and the files its last build read elsewhere, with
    /// their sizes and modification times, so a save shows as a different value.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Fingerprint(Vec<(PathBuf, u64, Option<SystemTime>)>);

    impl Fingerprint {
        pub fn of(src: &Path) -> Fingerprint {
            Fingerprint::with(src, &[])
        }

        /// The folder `src` and `read`: the files a build of it read (a workspace package it
        /// imports lies outside it, behind a `node_modules` link the walk skips).
        pub fn with(src: &Path, read: &[PathBuf]) -> Fingerprint {
            let mut files = Vec::new();
            walk(src, &mut files);
            for path in read {
                if let Ok(meta) = std::fs::metadata(path) {
                    files.push((path.clone(), meta.len(), meta.modified().ok()));
                }
            }
            files.sort();
            files.dedup_by(|a, b| a.0 == b.0);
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
        publish_sources(src, dev_root).map(|b| b.manifest)
    }

    /// [`publish`], also giving the files the build read.
    pub fn publish_sources(src: &Path, dev_root: &Path) -> Result<Built, String> {
        let id = Manifest::read(&src.join("plugin.json"))?.id;
        let tmp = dev_root.join(format!(".{id}.tmp"));
        let _ = std::fs::remove_dir_all(&tmp);
        let built = crate::build::build_sources(src, &tmp, false).and_then(|b| {
            if b.manifest.id == id {
                Ok(b)
            } else {
                Err(format!("plugin.json changed during the build ({id} -> {})", b.manifest.id))
            }
        });
        let built = match built {
            Ok(b) => b,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(e);
            }
        };
        super::replace_dir(&tmp, &dev_root.join(&built.manifest.id))?;
        Ok(built)
    }

    /// Publishes each plugin of `srcs` to `dev_root` now and again after each change to its
    /// folder or to a file its last good build read, until killed.
    pub fn watch(srcs: &[PathBuf], dev_root: &Path) -> ! {
        struct Watched {
            src: PathBuf,
            read: Vec<PathBuf>,
            seen: Option<Fingerprint>,
        }
        let mut plugins: Vec<Watched> = srcs.iter().map(|src| Watched { src: src.clone(), read: Vec::new(), seen: None }).collect();
        loop {
            for p in &mut plugins {
                // Taken before the build, so a save during it builds again.
                let now = Fingerprint::with(&p.src, &p.read);
                if p.seen.as_ref() == Some(&now) {
                    continue;
                }
                p.seen = Some(now);
                match publish_sources(&p.src, dev_root) {
                    Ok(b) => {
                        println!("built {} {} -> {}", b.manifest.id, b.manifest.version, dev_root.join(&b.manifest.id).display());
                        if b.sources != p.read {
                            // A new import: what it read is seen from now on, not changed.
                            p.read = b.sources;
                            p.seen = Some(Fingerprint::with(&p.src, &p.read));
                        }
                    }
                    Err(e) => eprintln!("{}: build failed: {e}", p.src.display()),
                }
            }
            std::thread::sleep(POLL_EVERY);
        }
    }
}
