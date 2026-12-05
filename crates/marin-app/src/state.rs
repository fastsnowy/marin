//! What marin remembers between runs, in one folder: the last service watched on each
//! Mirakurun (`last-service`) and the settings (`settings.json`).
//!
//! `MARIN_STATE_DIR` overrides the folder, so check scripts start from a known channel and
//! default settings, and find plugins in `$MARIN_STATE_DIR/plugins`.

use std::path::PathBuf;

use marin_plugin_host::PipelineConfig;
use marin_source::{BaseUrl, ServiceItemId};
use serde::{Deserialize, Serialize};

const LAST_SERVICE: &str = "last-service";
const SETTINGS: &str = "settings.json";

pub fn dir() -> Option<PathBuf> {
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

/// The capture file format, as stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Png,
    Jpeg,
}

impl From<Format> for marin_capture::Format {
    fn from(f: Format) -> Self {
        match f {
            Format::Png => marin_capture::Format::Png,
            Format::Jpeg => marin_capture::Format::Jpeg,
        }
    }
}

pub const DEFAULT_TIMESHIFT_BUFFER_MB: u32 = 1024;
pub const MIN_TIMESHIFT_BUFFER_MB: u32 = 256;
pub const MAX_TIMESHIFT_BUFFER_MB: u32 = 8192;

pub const DEFAULT_CAPTURE_WINDOW_MS: u32 = 1000;
pub const MIN_CAPTURE_WINDOW_MS: u32 = 250;
pub const MAX_CAPTURE_WINDOW_MS: u32 = 5000;

/// Everything the settings panel changes. A missing or unreadable file gives the defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Mirakurun to watch when no source is given on the command line.
    pub mirakurun: Option<String>,
    /// Where captures go; `None` is `~/Pictures/marin` unless `--out` says otherwise.
    pub capture_dir: Option<PathBuf>,
    pub format: Format,
    pub volume: f32,
    pub muted: bool,
    /// Whether ARIB closed captions are shown when the broadcast carries them.
    pub captions: bool,
    /// Timeshift ring buffer size in MiB (clamped to `256..=8192`).
    pub timeshift_buffer_mb: u32,
    /// Half-width of the capture decode window in milliseconds (clamped to `250..=5000`).
    pub capture_window_ms: u32,
    /// The plugin extensions that run on a capture, in order per stage.
    pub pipeline: PipelineConfig,
}

impl Settings {
    pub fn clamped_timeshift_buffer_mb(&self) -> u32 {
        self.timeshift_buffer_mb.clamp(MIN_TIMESHIFT_BUFFER_MB, MAX_TIMESHIFT_BUFFER_MB)
    }

    pub fn clamped_capture_window_ms(&self) -> u32 {
        self.capture_window_ms.clamp(MIN_CAPTURE_WINDOW_MS, MAX_CAPTURE_WINDOW_MS)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mirakurun: None,
            capture_dir: None,
            format: Format::Png,
            volume: 1.0,
            muted: false,
            captions: false,
            timeshift_buffer_mb: DEFAULT_TIMESHIFT_BUFFER_MB,
            capture_window_ms: DEFAULT_CAPTURE_WINDOW_MS,
            pipeline: PipelineConfig::default(),
        }
    }
}

pub fn load_settings() -> Settings {
    let Some(path) = dir().map(|d| d.join(SETTINGS)) else { return Settings::default() };
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!("marin: {}: {e}; using the defaults", path.display());
            Settings::default()
        }),
        Err(_) => Settings::default(),
    }
}

/// Best effort, like the last service.
pub fn save_settings(settings: &Settings) {
    let Some(dir) = dir() else { return };
    let text = serde_json::to_string_pretty(settings).expect("settings serialize");
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(SETTINGS), text)) {
        eprintln!("marin: saving settings in {}: {e}", dir.display());
    }
}

/// One line per server: `<base url>\t<service id>`.
fn read() -> Vec<(String, String)> {
    let Some(text) = dir().and_then(|d| std::fs::read_to_string(d.join(LAST_SERVICE)).ok()) else { return Vec::new() };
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
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(LAST_SERVICE), text)) {
        eprintln!("marin: saving the last service in {}: {e}", dir.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_missing_fields_take_defaults() {
        let mut s = Settings {
            format: Format::Jpeg,
            volume: 0.4,
            captions: true,
            timeshift_buffer_mb: 2048,
            capture_window_ms: 2000,
            ..Settings::default()
        };
        s.pipeline.processors.push("dev.example.filters/invert".parse().unwrap());
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), s);
        let partial: Settings = serde_json::from_str(r#"{"format":"jpeg"}"#).unwrap();
        assert_eq!(partial, Settings { format: Format::Jpeg, ..Settings::default() });
        assert!(!partial.captions);
        assert_eq!(partial.timeshift_buffer_mb, DEFAULT_TIMESHIFT_BUFFER_MB);
        assert_eq!(partial.capture_window_ms, DEFAULT_CAPTURE_WINDOW_MS);
    }

    #[test]
    fn settings_defaults_and_clamping() {
        let defaults = Settings::default();
        assert_eq!(defaults.timeshift_buffer_mb, 1024);
        assert_eq!(defaults.capture_window_ms, 1000);
        assert_eq!(defaults.clamped_timeshift_buffer_mb(), 1024);
        assert_eq!(defaults.clamped_capture_window_ms(), 1000);

        let low = Settings { timeshift_buffer_mb: 16, capture_window_ms: 50, ..Settings::default() };
        assert_eq!(low.clamped_timeshift_buffer_mb(), 256);
        assert_eq!(low.clamped_capture_window_ms(), 250);

        let high = Settings { timeshift_buffer_mb: 32768, capture_window_ms: 60000, ..Settings::default() };
        assert_eq!(high.clamped_timeshift_buffer_mb(), 8192);
        assert_eq!(high.clamped_capture_window_ms(), 5000);
    }
}
