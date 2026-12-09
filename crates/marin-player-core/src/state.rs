//! What marin remembers between runs, in one folder: the last service watched on each
//! Mirakurun (`last-service`) and the settings (`settings.json`).
//!
//! `MARIN_STATE_DIR` overrides the folder, so check scripts start from a known channel and
//! default settings, and find plugins in `$MARIN_STATE_DIR/plugins`.

#[cfg(feature = "legacy-plugins")]
use std::collections::BTreeSet;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[cfg(feature = "legacy-plugins")]
use marin_plugin_host::{PipelineConfig, PluginId, StepRef};
use marin_source::{BaseUrl, RecorderClient, RecorderKind, ServiceItemId};
use serde::{Deserialize, Serialize};

use crate::command::Command;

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

/// Whether ARIB captions are burned into saved/copied captures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureCaptionMode {
    /// Save clean image without captions.
    #[default]
    None,
    /// Burn active captions into the captured image (clean when no caption is present).
    Burned,
    /// Save both clean and caption-burned images when a caption is active.
    Both,
}

impl From<CaptureCaptionMode> for marin_capture::CaptionBurnMode {
    fn from(mode: CaptureCaptionMode) -> Self {
        match mode {
            CaptureCaptionMode::None => marin_capture::CaptionBurnMode::None,
            CaptureCaptionMode::Burned => marin_capture::CaptionBurnMode::Burned,
            CaptureCaptionMode::Both => marin_capture::CaptionBurnMode::Both,
        }
    }
}

/// Caption burn policy for external sink plugins (e.g. Eagle).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SinkCaptionMode {
    /// Follow `capture_caption_mode`.
    #[default]
    FollowSave,
    None,
    Burned,
    Both,
}

impl SinkCaptionMode {
    pub fn resolve(self, save_mode: CaptureCaptionMode) -> CaptureCaptionMode {
        match self {
            SinkCaptionMode::FollowSave => save_mode,
            SinkCaptionMode::None => CaptureCaptionMode::None,
            SinkCaptionMode::Burned => CaptureCaptionMode::Burned,
            SinkCaptionMode::Both => CaptureCaptionMode::Both,
        }
    }
}

/// The capture output resolution, as stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureSize {
    #[default]
    Fhd,
    Hd,
    Uhd,
    Source,
}

impl From<CaptureSize> for marin_capture::OutputSize {
    fn from(s: CaptureSize) -> Self {
        match s {
            CaptureSize::Fhd => marin_capture::OutputSize::Fhd,
            CaptureSize::Hd => marin_capture::OutputSize::Hd,
            CaptureSize::Uhd => marin_capture::OutputSize::Uhd,
            CaptureSize::Source => marin_capture::OutputSize::Source,
        }
    }
}

pub const DEFAULT_TIMESHIFT_BUFFER_MB: u32 = 1024;
pub const MIN_TIMESHIFT_BUFFER_MB: u32 = 256;
pub const MAX_TIMESHIFT_BUFFER_MB: u32 = 8192;

pub const DEFAULT_CAPTURE_WINDOW_MS: u32 = 1000;
pub const MIN_CAPTURE_WINDOW_MS: u32 = 250;
pub const MAX_CAPTURE_WINDOW_MS: u32 = 5000;

pub const DEFAULT_JPEG_QUALITY: u8 = marin_capture::DEFAULT_JPEG_QUALITY;
pub const MIN_JPEG_QUALITY: u8 = marin_capture::MIN_JPEG_QUALITY;
pub const MAX_JPEG_QUALITY: u8 = marin_capture::MAX_JPEG_QUALITY;

pub const DEFAULT_SEEK_STEP_SECS: u32 = 10;
pub const MIN_SEEK_STEP_SECS: u32 = 1;
pub const MAX_SEEK_STEP_SECS: u32 = 120;

pub const DEFAULT_CONTROLS_HIDE_MS: u32 = 2500;
pub const MIN_CONTROLS_HIDE_MS: u32 = 500;
pub const MAX_CONTROLS_HIDE_MS: u32 = 15_000;

/// Everything the settings panel changes. A missing or unreadable file gives the defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Mirakurun to watch when no source is given on the command line.
    pub mirakurun: Option<String>,
    /// Legacy single external recording server kind (fallback when `epgstation_url`/`konomitv_url` are unset).
    pub recorder_kind: RecorderKind,
    /// Legacy single external recording server URL.
    pub recorder_url: Option<String>,
    /// EPGStation base URL (used for recording reservations and optional recording list).
    pub epgstation_url: Option<String>,
    /// KonomiTV base URL (preferred for recording list, playback and CM chapter detection).
    pub konomitv_url: Option<String>,
    /// Custom UI font family; `None` uses the OS default.
    pub ui_font: Option<String>,
    /// Custom ARIB caption font family; `None` uses the OS default TV font (`Windows TV 丸ゴシック` on Windows, `Hiragino Maru Gothic ProN` on macOS).
    pub caption_font: Option<String>,
    /// Whether ARIB captions are burned into saved/copied captures.
    pub capture_caption_mode: CaptureCaptionMode,
    /// Whether ARIB captions are burned into captures sent to sink plugins (e.g. Eagle).
    pub sink_caption_mode: SinkCaptionMode,
    /// Automatically skip `Commercial` chapters during recorded / file playback.
    pub auto_skip_cm: bool,
    /// Save local recordings inside `<record_dir>/<series>/` subfolders.
    pub record_by_series: bool,
    /// Where captures go; `None` is `~/Pictures/marin` unless `--out` says otherwise.
    pub capture_dir: Option<PathBuf>,
    /// Where recordings go; `None` is `~/Movies/marin` (macOS) or `~/Videos/marin`.
    pub record_dir: Option<PathBuf>,
    /// Whether a recording stops when the programme on air at its start ends.
    pub record_stop_at_program_end: bool,
    /// Relative path template for saved captures, parsed where used.
    pub file_name_template: String,
    pub format: Format,
    /// JPEG encoding quality (clamped to `50..=100`).
    pub jpeg_quality: u8,
    /// Output resolution for saved/copied captures.
    pub capture_size: CaptureSize,
    /// Whether saving a capture also copies it to the clipboard.
    pub copy_on_save: bool,
    pub volume: f32,
    pub muted: bool,
    /// Whether ARIB closed captions are shown when the broadcast carries them.
    pub captions: bool,
    /// Whether the player window stays pinned above regular windows.
    pub always_on_top: bool,
    /// Timeshift ring buffer size in MiB (clamped to `256..=8192`).
    pub timeshift_buffer_mb: u32,
    /// Directory for the timeshift ring buffer file; `None` uses the system temp dir.
    pub buffer_dir: Option<PathBuf>,
    /// Seek back/forward step in seconds (clamped to `1..=120`).
    pub seek_step_secs: u32,
    /// Hover controls auto-hide delay in milliseconds (clamped to `500..=15000`).
    pub controls_hide_ms: u32,
    /// Half-width of the capture decode window in milliseconds (clamped to `250..=5000`).
    pub capture_window_ms: u32,
    /// The plugin extensions that run on a capture, in order per stage.
    #[cfg(feature = "legacy-plugins")]
    pub pipeline: PipelineConfig,
    /// Keyboard shortcut overrides; absent commands use defaults, an empty list unbinds.
    pub keys: BTreeMap<Command, Vec<String>>,
    /// Shortcuts the user gave TSX plugin commands, keyed `plugin-id/command-id`; absent commands
    /// use the shortcuts the plugin registered, an empty list unbinds.
    pub plugin_command_keys: BTreeMap<String, Vec<String>>,
    /// Keyboard shortcuts assigned to installed plugin extensions (`plugin-id/extension-id`).
    #[cfg(feature = "legacy-plugins")]
    pub plugin_keys: BTreeMap<StepRef, Vec<String>>,
    /// The plugins started at launch. A newly installed plugin is off until turned on.
    #[cfg(feature = "legacy-plugins")]
    pub enabled_plugins: BTreeSet<PluginId>,
    /// The legacy plugin settings, kept as they are when the legacy host is not built in.
    #[cfg(not(feature = "legacy-plugins"))]
    #[serde(flatten)]
    pub legacy_plugins: serde_json::Map<String, serde_json::Value>,
}

impl Settings {
    pub fn clamped_timeshift_buffer_mb(&self) -> u32 {
        self.timeshift_buffer_mb.clamp(MIN_TIMESHIFT_BUFFER_MB, MAX_TIMESHIFT_BUFFER_MB)
    }

    pub fn clamped_capture_window_ms(&self) -> u32 {
        self.capture_window_ms.clamp(MIN_CAPTURE_WINDOW_MS, MAX_CAPTURE_WINDOW_MS)
    }

    pub fn clamped_jpeg_quality(&self) -> u8 {
        self.jpeg_quality.clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY)
    }

    pub fn clamped_seek_step_secs(&self) -> u32 {
        self.seek_step_secs.clamp(MIN_SEEK_STEP_SECS, MAX_SEEK_STEP_SECS)
    }

    pub fn clamped_controls_hide_ms(&self) -> u32 {
        self.controls_hide_ms.clamp(MIN_CONTROLS_HIDE_MS, MAX_CONTROLS_HIDE_MS)
    }

    pub fn parsed_template(&self) -> marin_capture::NameTemplate {
        marin_capture::NameTemplate::parse(&self.file_name_template).unwrap_or_else(|e| {
            eprintln!("marin: invalid file_name_template {:?}: {e}; using default", self.file_name_template);
            marin_capture::NameTemplate::default()
        })
    }

    pub fn save_options(&self) -> marin_capture::SaveOptions {
        marin_capture::SaveOptions {
            format: self.format.into(),
            jpeg_quality: self.clamped_jpeg_quality(),
            size: self.capture_size.into(),
            template: self.parsed_template(),
        }
    }

    pub fn resolved_buffer_dir(&self) -> PathBuf {
        self.buffer_dir.clone().unwrap_or_else(std::env::temp_dir)
    }

    pub fn effective_epgstation_url(&self) -> Option<&str> {
        self.epgstation_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (self.recorder_kind == RecorderKind::EpgStation)
                    .then(|| self.recorder_url.as_deref().map(str::trim))
                    .flatten()
                    .filter(|s| !s.is_empty())
            })
    }

    pub fn effective_konomitv_url(&self) -> Option<&str> {
        self.konomitv_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (self.recorder_kind == RecorderKind::KonomiTv)
                    .then(|| self.recorder_url.as_deref().map(str::trim))
                    .flatten()
                    .filter(|s| !s.is_empty())
            })
    }

    /// Where recordings go: the saved folder, else `record::default_dir`.
    pub fn resolved_record_dir(&self) -> PathBuf {
        self.record_dir.clone().unwrap_or_else(crate::record::default_dir)
    }

    /// An EPGStation `RecorderClient` when configured and valid.
    pub fn epgstation_client(&self) -> Option<RecorderClient> {
        RecorderClient::new(RecorderKind::EpgStation, self.effective_epgstation_url()?).ok()
    }

    /// A KonomiTV `RecorderClient` when configured and valid.
    pub fn konomitv_client(&self) -> Option<RecorderClient> {
        RecorderClient::new(RecorderKind::KonomiTv, self.effective_konomitv_url()?).ok()
    }

    /// The recording-playback client: KonomiTV preferred for CM chapters, falling back to
    /// EPGStation.
    pub fn recorder_client(&self) -> Option<RecorderClient> {
        self.konomitv_client().or_else(|| self.epgstation_client())
    }

    /// The client for recording reservations: EPGStation first (native Mirakurun support),
    /// falling back to KonomiTV (EDCB backend).
    pub fn reservation_client(&self) -> Option<RecorderClient> {
        self.epgstation_client().or_else(|| self.konomitv_client())
    }

    pub fn effective_sink_caption_mode(&self) -> CaptureCaptionMode {
        self.sink_caption_mode.resolve(self.capture_caption_mode)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mirakurun: None,
            recorder_kind: RecorderKind::None,
            recorder_url: None,
            epgstation_url: None,
            konomitv_url: None,
            ui_font: None,
            caption_font: None,
            capture_caption_mode: CaptureCaptionMode::None,
            sink_caption_mode: SinkCaptionMode::FollowSave,
            auto_skip_cm: false,
            record_by_series: true,
            capture_dir: None,
            record_dir: None,
            record_stop_at_program_end: false,
            file_name_template: marin_capture::DEFAULT_TEMPLATE.to_owned(),
            format: Format::Png,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            capture_size: CaptureSize::Fhd,
            copy_on_save: true,
            volume: 1.0,
            muted: false,
            captions: false,
            always_on_top: false,
            timeshift_buffer_mb: DEFAULT_TIMESHIFT_BUFFER_MB,
            buffer_dir: None,
            seek_step_secs: DEFAULT_SEEK_STEP_SECS,
            controls_hide_ms: DEFAULT_CONTROLS_HIDE_MS,
            capture_window_ms: DEFAULT_CAPTURE_WINDOW_MS,
            #[cfg(feature = "legacy-plugins")]
            pipeline: PipelineConfig::default(),
            keys: BTreeMap::new(),
            plugin_command_keys: BTreeMap::new(),
            #[cfg(feature = "legacy-plugins")]
            plugin_keys: BTreeMap::new(),
            #[cfg(feature = "legacy-plugins")]
            enabled_plugins: BTreeSet::new(),
            #[cfg(not(feature = "legacy-plugins"))]
            legacy_plugins: serde_json::Map::new(),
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

    #[cfg(not(feature = "legacy-plugins"))]
    #[test]
    fn legacy_plugin_settings_survive_a_save_without_the_legacy_host() {
        let json = r#"{"enabled_plugins":["dev.marin.eagle-sink"],"plugin_keys":{"dev.marin.eagle-sink/send":["e"]}}"#;
        let loaded: Settings = serde_json::from_str(json).unwrap();
        let saved: serde_json::Value = serde_json::to_value(&loaded).unwrap();
        assert_eq!(saved["enabled_plugins"], serde_json::json!(["dev.marin.eagle-sink"]));
        assert_eq!(saved["plugin_keys"]["dev.marin.eagle-sink/send"], serde_json::json!(["e"]));
    }

    #[test]
    fn settings_round_trip_and_missing_fields_take_defaults() {
        #[cfg_attr(not(feature = "legacy-plugins"), allow(unused_mut))]
        let mut s = Settings {
            format: Format::Jpeg,
            volume: 0.4,
            captions: true,
            timeshift_buffer_mb: 2048,
            capture_window_ms: 2000,
            ..Settings::default()
        };
        #[cfg(feature = "legacy-plugins")]
        s.pipeline.processors.push("dev.example.filters/invert".parse().unwrap());
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), s);
        let partial: Settings = serde_json::from_str(r#"{"format":"jpeg"}"#).unwrap();
        assert_eq!(partial, Settings { format: Format::Jpeg, ..Settings::default() });
        assert!(!partial.captions);
        assert!(!partial.always_on_top);
        assert_eq!(partial.timeshift_buffer_mb, DEFAULT_TIMESHIFT_BUFFER_MB);
        assert_eq!(partial.capture_window_ms, DEFAULT_CAPTURE_WINDOW_MS);
        assert_eq!(partial.file_name_template, marin_capture::DEFAULT_TEMPLATE);
        assert_eq!(partial.jpeg_quality, DEFAULT_JPEG_QUALITY);
        assert_eq!(partial.capture_size, CaptureSize::Fhd);
        assert!(partial.copy_on_save);
        assert_eq!(partial.buffer_dir, None);
        assert_eq!(partial.record_dir, None);
        assert!(!partial.record_stop_at_program_end);
        assert_eq!(partial.seek_step_secs, DEFAULT_SEEK_STEP_SECS);
        assert_eq!(partial.controls_hide_ms, DEFAULT_CONTROLS_HIDE_MS);
        assert_eq!(partial.recorder_kind, RecorderKind::None);
        assert_eq!(partial.recorder_url, None);
        assert_eq!(partial.epgstation_url, None);
        assert_eq!(partial.konomitv_url, None);
        assert_eq!(partial.ui_font, None);
        assert_eq!(partial.caption_font, None);
        assert_eq!(partial.capture_caption_mode, CaptureCaptionMode::None);
        assert_eq!(partial.sink_caption_mode, SinkCaptionMode::FollowSave);
        assert!(!partial.auto_skip_cm);
        assert!(partial.record_by_series);
    }

    #[test]
    fn dual_recorder_urls_fall_back_to_legacy_single_recorder() {
        let legacy_epg = Settings {
            recorder_kind: RecorderKind::EpgStation,
            recorder_url: Some("http://epg.local:8888".into()),
            ..Settings::default()
        };
        assert_eq!(legacy_epg.effective_epgstation_url(), Some("http://epg.local:8888"));
        assert_eq!(legacy_epg.effective_konomitv_url(), None);

        let both = Settings {
            epgstation_url: Some("http://epg.local:8888".into()),
            konomitv_url: Some("http://konomi.local:7000".into()),
            ..Settings::default()
        };
        assert_eq!(both.effective_epgstation_url(), Some("http://epg.local:8888"));
        assert_eq!(both.effective_konomitv_url(), Some("http://konomi.local:7000"));

        assert_eq!(SinkCaptionMode::FollowSave.resolve(CaptureCaptionMode::Both), CaptureCaptionMode::Both);
        assert_eq!(SinkCaptionMode::Burned.resolve(CaptureCaptionMode::None), CaptureCaptionMode::Burned);
    }

    #[test]
    fn settings_defaults_and_clamping() {
        let defaults = Settings::default();
        assert_eq!(defaults.timeshift_buffer_mb, 1024);
        assert_eq!(defaults.capture_window_ms, 1000);
        assert_eq!(defaults.clamped_timeshift_buffer_mb(), 1024);
        assert_eq!(defaults.clamped_capture_window_ms(), 1000);
        assert_eq!(defaults.clamped_jpeg_quality(), 95);
        assert_eq!(defaults.clamped_seek_step_secs(), 10);
        assert_eq!(defaults.clamped_controls_hide_ms(), 2500);

        let low = Settings {
            timeshift_buffer_mb: 16,
            capture_window_ms: 50,
            jpeg_quality: 10,
            seek_step_secs: 0,
            controls_hide_ms: 10,
            ..Settings::default()
        };
        assert_eq!(low.clamped_timeshift_buffer_mb(), 256);
        assert_eq!(low.clamped_capture_window_ms(), 250);
        assert_eq!(low.clamped_jpeg_quality(), 50);
        assert_eq!(low.clamped_seek_step_secs(), 1);
        assert_eq!(low.clamped_controls_hide_ms(), 500);

        let high = Settings {
            timeshift_buffer_mb: 32768,
            capture_window_ms: 60000,
            jpeg_quality: 200,
            seek_step_secs: 999,
            controls_hide_ms: 999_999,
            ..Settings::default()
        };
        assert_eq!(high.clamped_timeshift_buffer_mb(), 8192);
        assert_eq!(high.clamped_capture_window_ms(), 5000);
        assert_eq!(high.clamped_jpeg_quality(), 100);
        assert_eq!(high.clamped_seek_step_secs(), 120);
        assert_eq!(high.clamped_controls_hide_ms(), 15_000);

        let bad_tpl = Settings { file_name_template: "{bad".into(), ..Settings::default() };
        assert_eq!(bad_tpl.parsed_template(), marin_capture::NameTemplate::default());
    }
}
