//! Temp folders, JSON arguments, file copies and clocks.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;

/// A folder under the system temp dir, removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Result<TempDir, String> {
        static N: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "marin-plugin-{tag}-{}-{nanos}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(TempDir(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads a `<file|json>` argument: `@path` or an existing file is read as JSON, anything else
/// is parsed as JSON text.
pub fn json_arg(value: &str, what: &str) -> Result<serde_json::Value, String> {
    let (text, source) = if let Some(path) = value.strip_prefix('@') {
        let text = std::fs::read_to_string(path).map_err(|e| format!("--{what} {path}: {e}"))?;
        (text, path.to_string())
    } else if Path::new(value).is_file() {
        let text = std::fs::read_to_string(value).map_err(|e| format!("--{what} {value}: {e}"))?;
        (text, value.to_string())
    } else {
        (value.to_string(), "the argument".to_string())
    };
    serde_json::from_str(&text).map_err(|e| format!("--{what}: {source} is not valid JSON: {e}"))
}

/// [`json_arg`], then decoded into `T`.
pub fn typed_arg<T: DeserializeOwned>(value: &str, what: &str, shape: &str) -> Result<T, String> {
    let json = json_arg(value, what)?;
    serde_json::from_value(json).map_err(|e| format!("--{what} is not a valid {shape}: {e}"))
}

/// Whether a plugin folder entry is left out of copies and archives.
pub fn skipped(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules"
}

/// Copies the files of `src` into `dst`, skipping hidden entries, `node_modules` and links.
pub fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    for (rel, path) in plugin_files(src)? {
        let to = dst.join(&rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::copy(&path, &to).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Every regular file under `dir` as `(path relative to dir, path)`, sorted, skipping what
/// [`skipped`] names and symbolic links.
pub fn plugin_files(dir: &Path) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, PathBuf)>) -> Result<(), String> {
        let rd = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for entry in rd {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let name = entry.file_name();
            if skipped(&name.to_string_lossy()) {
                continue;
            }
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                out.push((rel, path));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `ms` since the Unix epoch as RFC 3339 in JST, such as `2026-12-06T16:00:00+09:00`.
pub fn rfc3339_jst(ms: u64) -> String {
    let secs = ms / 1000 + 9 * 3600;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+09:00",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// FNV-1a, 64 bit: a cheap fingerprint for frame bytes.
pub fn fnv1a(chunks: &[&[u8]]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in chunks {
        for &b in *chunk {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jst_timestamps() {
        assert_eq!(rfc3339_jst(0), "1970-01-01T09:00:00+09:00");
        assert_eq!(rfc3339_jst(1_798_786_800_000), "2027-01-01T16:00:00+09:00");
    }
}
