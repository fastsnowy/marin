//! What marin remembers between runs, in one folder: the last service watched on each
//! server (`last-service`), the settings (`settings.json`) and the ids of the EDCB tuners it uses
//! (`edcb-tuner-N`).
//!
//! `MARIN_STATE_DIR` overrides the folder, so check scripts start from a known channel and
//! default settings, and find plugins in `$MARIN_STATE_DIR/plugins`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, TryLockError};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, mpsc};

use marin_source::{RecorderClient, RecorderKind, ServerUrl, ServiceItemId};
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

/// Where session (`marin.log`) and crash (`crash.log`) logs are written.
pub fn logs_dir() -> PathBuf {
    dir().unwrap_or_else(|| std::env::temp_dir().join("marin")).join("logs")
}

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

/// Customizable action buttons on the right side of the player window's bottom bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolbarItem {
    Tracks,
    Channels,
    Guide,
    Library,
    OpenFile,
    Info,
    Plugins,
    Record,
    Capture,
    Settings,
    AlwaysOnTop,
    Fullscreen,
}

impl ToolbarItem {
    pub const ALL: [ToolbarItem; 12] = [
        ToolbarItem::Tracks,
        ToolbarItem::Channels,
        ToolbarItem::Guide,
        ToolbarItem::Library,
        ToolbarItem::OpenFile,
        ToolbarItem::Info,
        ToolbarItem::Plugins,
        ToolbarItem::Record,
        ToolbarItem::Capture,
        ToolbarItem::Settings,
        ToolbarItem::AlwaysOnTop,
        ToolbarItem::Fullscreen,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ToolbarItem::Tracks => "トラック切替",
            ToolbarItem::Channels => "チャンネル",
            ToolbarItem::Guide => "番組表",
            ToolbarItem::Library => "ライブラリ",
            ToolbarItem::OpenFile => "ファイルを開く",
            ToolbarItem::Info => "番組情報",
            ToolbarItem::Plugins => "プラグイン",
            ToolbarItem::Record => "録画",
            ToolbarItem::Capture => "キャプチャ",
            ToolbarItem::Settings => "設定",
            ToolbarItem::AlwaysOnTop => "最前面に固定",
            ToolbarItem::Fullscreen => "フルスクリーン",
        }
    }

    /// Settings stays on the toolbar: hiding it would leave a shortcut as the only way back.
    pub fn hideable(self) -> bool {
        self != ToolbarItem::Settings
    }

    pub fn description(self) -> &'static str {
        match self {
            ToolbarItem::Tracks => "映像・音声・字幕の切替メニュー（切替可能な番組で表示）",
            ToolbarItem::Channels => "チャンネル一覧ドロワー（Mirakurun / EDCB 接続時に表示）",
            ToolbarItem::Guide => "番組表ウインドウを開く（Mirakurun / EDCB 接続時に表示）",
            ToolbarItem::Library => "録画ライブラリウインドウを開く",
            ToolbarItem::OpenFile => "ローカルの TS ファイルを開く",
            ToolbarItem::Info => "番組情報・チャプター一覧ドロワー",
            ToolbarItem::Plugins => "有効なプラグインのパネルとボタン",
            ToolbarItem::Record => "視聴中ストリームの録画開始・停止（ライブ視聴時に表示）",
            ToolbarItem::Capture => "現在のフレームをキャプチャ",
            ToolbarItem::Settings => "設定ウインドウを開く（ショートカットでも開けます）",
            ToolbarItem::AlwaysOnTop => "プレーヤーを常に最前面に表示",
            ToolbarItem::Fullscreen => "フルスクリーン表示を切り替え",
        }
    }
}

fn deserialize_toolbar_vec<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<ToolbarItem>, D::Error> {
    let raw = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

fn deserialize_toolbar_set<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeSet<ToolbarItem>, D::Error> {
    let raw = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw.into_iter().filter_map(|v| serde_json::from_value(v).ok()).filter(|&item: &ToolbarItem| item.hideable()).collect())
}

pub const DEFAULT_VOLUME: f32 = 1.0;

fn default_volume() -> f32 {
    DEFAULT_VOLUME
}

fn normalize_volume(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { DEFAULT_VOLUME }
}

fn deserialize_volume<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
    let raw = Option::<f32>::deserialize(deserializer)?;
    Ok(raw.map_or(DEFAULT_VOLUME, normalize_volume))
}

fn deserialize_keys<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<Command, Vec<String>>, D::Error> {
    let raw = BTreeMap::<String, Vec<String>>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|(k, v)| serde_json::from_value::<Command>(serde_json::Value::String(k)).ok().map(|cmd| (cmd, v)))
        .collect())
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
    /// The Mirakurun (`http://`) or EDCB (`tcp://`) to watch when no source is given on the
    /// command line.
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
    #[serde(default = "default_volume", deserialize_with = "deserialize_volume")]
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
    /// Kept so older `settings.json` files round-trip; capture decodes a fixed
    /// `DEFAULT_CAPTURE_WINDOW_MS` and ignores it.
    pub capture_window_ms: u32,
    /// Keyboard shortcut overrides; absent commands use defaults, an empty list unbinds.
    #[serde(default, deserialize_with = "deserialize_keys")]
    pub keys: BTreeMap<Command, Vec<String>>,
    /// Shortcuts the user gave TSX plugin commands, keyed `plugin-id/command-id`; absent commands
    /// use the shortcuts the plugin registered, an empty list unbinds.
    pub plugin_command_keys: BTreeMap<String, Vec<String>>,
    /// Ordered list of player bottom-bar action icons; empty uses [`ToolbarItem::ALL`].
    #[serde(default, deserialize_with = "deserialize_toolbar_vec")]
    pub toolbar_order: Vec<ToolbarItem>,
    /// Player bottom-bar action icons hidden by the user.
    #[serde(default, deserialize_with = "deserialize_toolbar_set")]
    pub toolbar_hidden: BTreeSet<ToolbarItem>,
    /// Whether a release build looks for a newer marin release shortly after it starts.
    pub check_updates_at_start: bool,
}

impl Settings {
    pub fn clamped_volume(&self) -> f32 {
        normalize_volume(self.volume)
    }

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

    /// The client of the recorder a recording came from, else [`Self::recorder_client`].
    pub fn recorder_client_for(&self, backend: RecorderKind) -> Option<RecorderClient> {
        match backend {
            RecorderKind::EpgStation => self.epgstation_client(),
            RecorderKind::KonomiTv => self.konomitv_client(),
            RecorderKind::None => None,
        }
        .or_else(|| self.recorder_client())
    }

    /// The client for recording reservations: EPGStation first (native Mirakurun support),
    /// falling back to KonomiTV (EDCB backend).
    pub fn reservation_client(&self) -> Option<RecorderClient> {
        self.epgstation_client().or_else(|| self.konomitv_client())
    }

    pub fn effective_sink_caption_mode(&self) -> CaptureCaptionMode {
        self.sink_caption_mode.resolve(self.capture_caption_mode)
    }

    pub fn effective_toolbar_order(&self) -> Vec<ToolbarItem> {
        let mut out = Vec::with_capacity(ToolbarItem::ALL.len());
        for &item in &self.toolbar_order {
            if !out.contains(&item) {
                out.push(item);
            }
        }
        for item in ToolbarItem::ALL {
            if !out.contains(&item) {
                out.push(item);
            }
        }
        out
    }

    pub fn visible_toolbar_items(&self) -> Vec<ToolbarItem> {
        self.effective_toolbar_order()
            .into_iter()
            .filter(|item| !self.toolbar_hidden.contains(item))
            .collect()
    }

    pub fn is_toolbar_item_visible(&self, item: ToolbarItem) -> bool {
        !self.toolbar_hidden.contains(&item)
    }

    pub fn set_toolbar_item_visible(&mut self, item: ToolbarItem, visible: bool) {
        if visible || !item.hideable() {
            self.toolbar_hidden.remove(&item);
        } else {
            self.toolbar_hidden.insert(item);
        }
    }

    /// Moves `item` to position `to` of the order, the others closing up behind it.
    pub fn move_toolbar_item(&mut self, item: ToolbarItem, to: usize) {
        let mut order = self.effective_toolbar_order();
        let Some(pos) = order.iter().position(|&i| i == item) else { return };
        order.remove(pos);
        order.insert(to.min(order.len()), item);
        if order == ToolbarItem::ALL {
            self.toolbar_order.clear();
        } else {
            self.toolbar_order = order;
        }
    }

    pub fn is_toolbar_customized(&self) -> bool {
        !self.toolbar_hidden.is_empty() || self.effective_toolbar_order() != ToolbarItem::ALL
    }

    pub fn reset_toolbar(&mut self) {
        self.toolbar_order.clear();
        self.toolbar_hidden.clear();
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
            volume: DEFAULT_VOLUME,
            muted: false,
            captions: false,
            always_on_top: false,
            timeshift_buffer_mb: DEFAULT_TIMESHIFT_BUFFER_MB,
            buffer_dir: None,
            seek_step_secs: DEFAULT_SEEK_STEP_SECS,
            controls_hide_ms: DEFAULT_CONTROLS_HIDE_MS,
            capture_window_ms: DEFAULT_CAPTURE_WINDOW_MS,
            keys: BTreeMap::new(),
            plugin_command_keys: BTreeMap::new(),
            toolbar_order: Vec::new(),
            toolbar_hidden: BTreeSet::new(),
            check_updates_at_start: true,
        }
    }
}

type Job = Box<dyn FnOnce() + Send>;

static WRITER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

/// Runs `job` on the one thread that writes the state files, in the order sent, so a slow disk
/// never stalls the caller.
fn write_later(job: impl FnOnce() + Send + 'static) {
    let writer = WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new().name("marin-state".into()).spawn(move || rx.into_iter().for_each(|job| job())).expect("spawn state thread");
        tx
    });
    if let Err(mpsc::SendError(job)) = writer.send(Box::new(job)) {
        job();
    }
}

/// Waits for the writes sent so far.
pub fn flush() {
    if WRITER.get().is_none() {
        return;
    }
    let (tx, rx) = mpsc::channel();
    write_later(move || {
        let _ = tx.send(());
    });
    let _ = rx.recv();
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let tmp = path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        NEXT_TMP.fetch_add(1, Ordering::Relaxed),
    ));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        #[cfg(windows)]
        {
            if path.exists() && std::fs::remove_file(path).is_ok() && std::fs::rename(&tmp, path).is_ok() {
                return Ok(());
            }
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn backup_corrupt_settings(path: &Path) -> Option<PathBuf> {
    let mut bak_name = path.file_name()?.to_os_string();
    bak_name.push(".bak");
    let bak = path.with_file_name(bak_name);
    match std::fs::copy(path, &bak) {
        Ok(_) => Some(bak),
        Err(e) => {
            eprintln!("marin: failed to back up corrupt settings {} to {}: {e}", path.display(), bak.display());
            None
        }
    }
}

fn load_settings_from(path: &Path) -> Settings {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
            Ok(mut settings) => {
                settings.volume = settings.clamped_volume();
                settings
            }
            Err(e) => {
                if let Some(bak) = backup_corrupt_settings(path) {
                    eprintln!(
                        "marin: {}: {e}; backed up corrupt file to {} and using the defaults",
                        path.display(),
                        bak.display(),
                    );
                } else {
                    eprintln!("marin: {}: {e}; using the defaults", path.display());
                }
                Settings::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => {
            eprintln!("marin: reading {}: {e}; using the defaults", path.display());
            Settings::default()
        }
    }
}

pub fn load_settings() -> Settings {
    flush();
    let Some(path) = dir().map(|d| d.join(SETTINGS)) else { return Settings::default() };
    load_settings_from(&path)
}

/// Best effort, like the last service.
pub fn save_settings(settings: &Settings) {
    let Some(dir) = dir() else { return };
    let mut sanitized = settings.clone();
    sanitized.volume = sanitized.clamped_volume();
    let text = serde_json::to_string_pretty(&sanitized).expect("settings serialize");
    write_later(move || {
        if let Err(e) = write_atomic(&dir.join(SETTINGS), text.as_bytes()) {
            eprintln!("marin: saving settings in {}: {e}", dir.display());
        }
    });
}

/// One line per server: `<server url>\t<service id>`.
fn read_last_services(dir: &Path) -> Vec<(String, String)> {
    let Some(text) = std::fs::read_to_string(dir.join(LAST_SERVICE)).ok() else { return Vec::new() };
    text.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.to_owned(), b.to_owned())).collect()
}

pub fn last_service(server: &ServerUrl) -> Option<ServiceItemId> {
    flush();
    let base = server.to_string();
    let dir = dir()?;
    read_last_services(&dir).into_iter().find(|(b, _)| *b == base).and_then(|(_, id)| id.parse().ok()).map(ServiceItemId)
}

/// Best effort: a read-only home folder only costs the memory of the channel.
pub fn save_last_service(server: &ServerUrl, id: ServiceItemId) {
    let Some(dir) = dir() else { return };
    let base = server.to_string();
    write_later(move || {
        let mut lines = read_last_services(&dir);
        lines.retain(|(b, _)| *b != base);
        lines.push((base, id.to_string()));
        let text: String = lines.iter().map(|(b, id)| format!("{b}\t{id}\n")).collect();
        if let Err(e) = write_atomic(&dir.join(LAST_SERVICE), text.as_bytes()) {
            eprintln!("marin: saving the last service in {}: {e}", dir.display());
        }
    });
}

const TUNER_SLOTS: u32 = 32;

/// The id this process opens its EDCB viewing tuner with. EDCB keeps a tuner running until its id
/// is closed, so an id is kept in a file and reused: after a crash the next marin takes over the
/// tuner left running. Marins running at the same time get different ids.
pub fn edcb_tuner_id() -> i32 {
    static ID: OnceLock<(i32, Option<File>)> = OnceLock::new();
    let (id, _) = ID.get_or_init(|| match dir().map(|dir| claim_tuner_slot(&dir)) {
        Some(Ok((id, lock))) => (id, Some(lock)),
        failed => {
            if let Some(Err(e)) = failed {
                eprintln!("marin: EDCB tuner id: {e}; using one for this run only");
            }
            (random_id(), None)
        }
    });
    *id
}

/// The id in the first slot file no other marin holds, and the file, which holds the slot until
/// it is closed.
fn claim_tuner_slot(dir: &Path) -> std::io::Result<(i32, File)> {
    std::fs::create_dir_all(dir)?;
    for slot in 0..TUNER_SLOTS {
        let mut file = File::options().read(true).write(true).create(true).truncate(false).open(dir.join(format!("edcb-tuner-{slot}")))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(e)) => return Err(e),
        }
        let mut saved = Vec::new();
        file.read_to_end(&mut saved)?;
        let saved = std::str::from_utf8(&saved).ok().and_then(|s| s.trim().parse().ok()).filter(|&id: &i32| id > 0);
        let id = match saved {
            Some(id) => id,
            None => {
                let id = random_id();
                file.set_len(0)?;
                file.rewind()?;
                file.write_all(id.to_string().as_bytes())?;
                file.sync_all()?;
                id
            }
        };
        return Ok((id, file));
    }
    Err(std::io::Error::other("every slot is in use"))
}

/// A random positive number. Other EDCB clients number their tuners from 0 up.
fn random_id() -> i32 {
    (RandomState::new().build_hasher().finish() as i32 & i32::MAX).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_missing_fields_take_defaults() {
        let s = Settings {
            format: Format::Jpeg,
            volume: 0.4,
            captions: true,
            timeshift_buffer_mb: 2048,
            capture_window_ms: 2000,
            ..Settings::default()
        };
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
    fn a_settings_file_from_before_the_option_checks_for_updates_at_start() {
        let old: Settings = serde_json::from_str(r#"{"format":"jpeg"}"#).unwrap();
        assert!(old.check_updates_at_start);
        let off: Settings = serde_json::from_str(r#"{"check_updates_at_start":false}"#).unwrap();
        assert!(!off.check_updates_at_start);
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
    fn a_recording_opens_with_the_client_of_its_own_recorder() {
        let kind = |settings: &Settings, backend| settings.recorder_client_for(backend).map(|c| c.kind());
        let konomitv = Settings { konomitv_url: Some("http://konomi.local:7000".into()), ..Settings::default() };
        let both = Settings { epgstation_url: Some("http://epg.local:8888".into()), ..konomitv.clone() };
        assert_eq!(kind(&both, RecorderKind::EpgStation), Some(RecorderKind::EpgStation));
        assert_eq!(kind(&both, RecorderKind::KonomiTv), Some(RecorderKind::KonomiTv));
        assert_eq!(kind(&both, RecorderKind::None), Some(RecorderKind::KonomiTv));
        assert_eq!(kind(&konomitv, RecorderKind::EpgStation), Some(RecorderKind::KonomiTv));
        assert_eq!(kind(&Settings::default(), RecorderKind::EpgStation), None);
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

    #[test]
    fn toolbar_order_and_visibility_customize_roundtrip_and_tolerate_unknown_items() {
        let mut s = Settings::default();
        assert_eq!(s.effective_toolbar_order(), ToolbarItem::ALL);
        assert_eq!(s.visible_toolbar_items(), ToolbarItem::ALL);
        assert!(!s.is_toolbar_customized());

        // Positions past the end move to the end; moving to where it is changes nothing.
        s.move_toolbar_item(ToolbarItem::Tracks, 0);
        s.move_toolbar_item(ToolbarItem::Fullscreen, 99);
        assert!(!s.is_toolbar_customized());

        // Dragging Fullscreen to the front shifts the rest one place right, then back.
        s.move_toolbar_item(ToolbarItem::Fullscreen, 0);
        assert!(s.is_toolbar_customized());
        let order = s.effective_toolbar_order();
        assert_eq!(order[0], ToolbarItem::Fullscreen);
        assert_eq!(&order[1..], &ToolbarItem::ALL[..ToolbarItem::ALL.len() - 1]);
        s.move_toolbar_item(ToolbarItem::Fullscreen, ToolbarItem::ALL.len() - 1);
        assert!(!s.is_toolbar_customized());
        assert!(s.toolbar_order.is_empty());

        // Settings cannot be hidden, nor loaded hidden from an older settings file.
        s.set_toolbar_item_visible(ToolbarItem::Settings, false);
        assert!(s.is_toolbar_item_visible(ToolbarItem::Settings));
        assert!(!s.is_toolbar_customized());
        let old: Settings = serde_json::from_str(r#"{"toolbar_hidden": ["settings"]}"#).unwrap();
        assert!(old.visible_toolbar_items().contains(&ToolbarItem::Settings));

        // Hide OpenFile and Pin: effective order keeps their positions while visible omits them.
        s.set_toolbar_item_visible(ToolbarItem::OpenFile, false);
        s.set_toolbar_item_visible(ToolbarItem::AlwaysOnTop, false);
        assert!(s.is_toolbar_customized());
        assert!(!s.is_toolbar_item_visible(ToolbarItem::OpenFile));
        assert!(s.is_toolbar_item_visible(ToolbarItem::Settings));
        assert_eq!(s.effective_toolbar_order().len(), ToolbarItem::ALL.len());
        assert_eq!(s.visible_toolbar_items().len(), ToolbarItem::ALL.len() - 2);
        assert!(!s.visible_toolbar_items().contains(&ToolbarItem::OpenFile));

        // Partial saved order + unknown future slugs append remaining known items without failing.
        let loaded: Settings = serde_json::from_str(
            r#"{
                "toolbar_order": ["fullscreen", "unknown-future-icon", "capture", "fullscreen"],
                "toolbar_hidden": ["open-file", "removed-icon"]
            }"#,
        )
        .unwrap();
        let eff = loaded.effective_toolbar_order();
        assert_eq!(eff[0], ToolbarItem::Fullscreen);
        assert_eq!(eff[1], ToolbarItem::Capture);
        assert_eq!(eff[2], ToolbarItem::Tracks);
        assert_eq!(eff.len(), ToolbarItem::ALL.len());
        assert!(!loaded.is_toolbar_item_visible(ToolbarItem::OpenFile));

        s.reset_toolbar();
        assert!(!s.is_toolbar_customized());
        assert_eq!(s.visible_toolbar_items(), ToolbarItem::ALL);
    }

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("marin-state-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_tuner_id_stays_the_same_across_runs_and_is_not_shared_while_held() {
        let dir = ScratchDir::new("tuner-slots");
        let (first, held) = claim_tuner_slot(&dir.0).unwrap();
        let (second, held_too) = claim_tuner_slot(&dir.0).unwrap();
        assert!(first > 0 && second > 0);
        assert_ne!(first, second);

        drop(held);
        let (again, held) = claim_tuner_slot(&dir.0).unwrap();
        assert_eq!(again, first, "the next marin takes over the tuner of one that is gone");
        drop((held, held_too));
        let (a, _held) = claim_tuner_slot(&dir.0).unwrap();
        let (b, _held_too) = claim_tuner_slot(&dir.0).unwrap();
        assert_eq!((a, b), (first, second));
    }

    #[test]
    fn a_tuner_slot_with_a_broken_file_gets_a_new_id() {
        let dir = ScratchDir::new("tuner-broken");
        for broken in [&b""[..], b"-5", b"0", b"\xff\xfe", b"99999999999"] {
            std::fs::write(dir.0.join("edcb-tuner-0"), broken).unwrap();
            let (id, held) = claim_tuner_slot(&dir.0).unwrap();
            assert!(id > 0);
            drop(held);
            assert_eq!(claim_tuner_slot(&dir.0).unwrap().0, id);
        }
    }

    #[test]
    fn write_atomic_saves_and_reloads_without_leaving_temp_files() {
        let dir = ScratchDir::new("atomic");
        let path = dir.0.join(SETTINGS);

        let first = Settings { volume: 0.35, format: Format::Jpeg, ..Settings::default() };
        write_atomic(&path, serde_json::to_string_pretty(&first).unwrap().as_bytes()).unwrap();
        assert_eq!(load_settings_from(&path), first);

        // Overwrite existing file atomically.
        let second = Settings { volume: 0.8, muted: true, ..Settings::default() };
        write_atomic(&path, serde_json::to_string_pretty(&second).unwrap().as_bytes()).unwrap();
        assert_eq!(load_settings_from(&path), second);

        let entries: Vec<_> = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(entries, vec![std::ffi::OsString::from(SETTINGS)]);
    }

    #[test]
    fn lenient_keys_skips_unknown_command_entries() {
        let loaded: Settings = serde_json::from_str(
            r#"{
                "keys": {
                    "toggle-pause": ["Space"],
                    "removed-legacy-command": ["X"],
                    "capture": ["S", "F12"],
                    "future-unknown-command": []
                }
            }"#,
        )
        .unwrap();
        assert_eq!(loaded.keys.len(), 2);
        assert_eq!(loaded.keys.get(&Command::TogglePause), Some(&vec!["Space".to_owned()]));
        assert_eq!(loaded.keys.get(&Command::Capture), Some(&vec!["S".to_owned(), "F12".to_owned()]));
    }

    #[test]
    fn volume_guards_non_finite_and_out_of_range_values() {
        assert_eq!(Settings { volume: f32::NAN, ..Settings::default() }.clamped_volume(), DEFAULT_VOLUME);
        assert_eq!(Settings { volume: f32::INFINITY, ..Settings::default() }.clamped_volume(), DEFAULT_VOLUME);
        assert_eq!(Settings { volume: f32::NEG_INFINITY, ..Settings::default() }.clamped_volume(), DEFAULT_VOLUME);
        assert_eq!(Settings { volume: -0.5, ..Settings::default() }.clamped_volume(), 0.0);
        assert_eq!(Settings { volume: 2.5, ..Settings::default() }.clamped_volume(), 1.0);

        // JSON null (e.g. from serialized NaN) and f32 overflow become DEFAULT_VOLUME; out-of-range clamps.
        let from_null: Settings = serde_json::from_str(r#"{"volume": null}"#).unwrap();
        assert_eq!(from_null.volume, DEFAULT_VOLUME);
        let from_inf: Settings = serde_json::from_str(r#"{"volume": 1e40}"#).unwrap();
        assert_eq!(from_inf.volume, DEFAULT_VOLUME);
        let from_neg: Settings = serde_json::from_str(r#"{"volume": -0.25}"#).unwrap();
        assert_eq!(from_neg.volume, 0.0);
        let from_high: Settings = serde_json::from_str(r#"{"volume": 1.75}"#).unwrap();
        assert_eq!(from_high.volume, 1.0);
        let from_missing: Settings = serde_json::from_str(r#"{}"#).unwrap();
        assert_eq!(from_missing.volume, DEFAULT_VOLUME);
    }

    #[test]
    fn corrupt_settings_creates_backup_before_falling_back_to_defaults() {
        let dir = ScratchDir::new("corrupt");
        let path = dir.0.join(SETTINGS);
        let corrupt = b"{ invalid json \xff";
        std::fs::write(&path, corrupt).unwrap();

        let loaded = load_settings_from(&path);
        assert_eq!(loaded, Settings::default());

        let bak = dir.0.join("settings.json.bak");
        assert!(bak.exists(), "expected corrupt settings backup at {}", bak.display());
        assert_eq!(std::fs::read(&bak).unwrap(), corrupt);

        // Subsequent atomic save to settings.json must not clobber the backup.
        write_atomic(&path, serde_json::to_string_pretty(&loaded).unwrap().as_bytes()).unwrap();
        assert_eq!(std::fs::read(&bak).unwrap(), corrupt);
    }
}
