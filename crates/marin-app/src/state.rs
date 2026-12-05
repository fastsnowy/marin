//! What marin remembers between runs: the last service watched on each Mirakurun.
//!
//! `MARIN_STATE_DIR` overrides the folder, so check scripts start from a known channel.

use std::path::PathBuf;

use marin_source::{BaseUrl, ServiceItemId};

const FILE: &str = "last-service";

fn dir() -> Option<PathBuf> {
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

/// One line per server: `<base url>\t<service id>`.
fn read() -> Vec<(String, String)> {
    let Some(text) = dir().and_then(|d| std::fs::read_to_string(d.join(FILE)).ok()) else { return Vec::new() };
    text.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.to_owned(), b.to_owned())).collect()
}

pub fn last_service(base: &BaseUrl) -> Option<ServiceItemId> {
    let base = base.to_string();
    read().into_iter().find(|(b, _)| *b == base).and_then(|(_, id)| id.parse().ok()).map(ServiceItemId)
}

/// Best effort: a read-only home folder only costs the memory of the channel.
pub fn save_last_service(base: &BaseUrl, id: ServiceItemId) {
    let Some(dir) = dir() else { return };
    let base = base.to_string();
    let mut lines = read();
    lines.retain(|(b, _)| *b != base);
    lines.push((base, id.to_string()));
    let text: String = lines.iter().map(|(b, id)| format!("{b}\t{id}\n")).collect();
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(FILE), text)) {
        eprintln!("marin: saving the last service in {}: {e}", dir.display());
    }
}
