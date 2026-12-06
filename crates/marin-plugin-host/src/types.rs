//! Shared data types exchanged between the host, capture pipeline, UI, and JS plugins.
//!
//! Types that cross into JavaScript serialize with camelCase field names, which is also the
//! JSON shape tools such as the plugin CLI read and write.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::manifest::PluginId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PixelFormat {
    /// Planar 4:2:0: Y at full size, then U and V at half width and half height.
    Yuv420p,
    /// Packed R, G, B bytes in one plane.
    Rgb8,
}

impl PixelFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            PixelFormat::Yuv420p => "yuv420p",
            PixelFormat::Rgb8 => "rgb8",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "yuv420p" => Some(PixelFormat::Yuv420p),
            "rgb8" => Some(PixelFormat::Rgb8),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plane {
    pub data: Vec<u8>,
    /// Bytes from the start of one row to the start of the next.
    pub stride: u32,
}

/// One picture. `Yuv420p` has three planes (Y, U, V); `Rgb8` has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub planes: Vec<Plane>,
}

/// What the program being watched is, as far as the host knows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProgramInfo {
    /// The EPG program name, such as "灯台守のマリン #7「霧の夜に」".
    pub name: Option<String>,
    pub service: Option<String>,
    /// RFC 3339 in JST, from the stream's TOT.
    pub broadcast_time: Option<String>,
    /// The EPG description.
    pub description: Option<String>,
    /// EPG extended descriptor items, such as "出演者" → names.
    pub extended: BTreeMap<String, String>,
    /// Genre names, most specific last.
    pub genres: Vec<String>,
    /// RFC 3339 start of the program.
    pub start_at: Option<String>,
    pub duration_ms: Option<u64>,
    pub service_id: Option<u16>,
    pub network_id: Option<u16>,
    pub event_id: Option<u16>,
    /// `GR`, `BS`, `CS` or `SKY`.
    pub channel_type: Option<String>,
}

/// What an enricher adds. Empty fields mean "no opinion".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Enrichment {
    pub work: Option<String>,
    pub episode: Option<String>,
    /// The episode title, such as "霧の夜に".
    pub subtitle: Option<String>,
    pub tags: Vec<String>,
    /// Free-form string facts, keyed by a plugin-chosen name.
    pub extra: BTreeMap<String, String>,
}

/// Everything known about a saved capture. Without the `program` permission the host blanks
/// work, episode, subtitle, tags, extra, program, service and source.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CaptureMeta {
    pub work: Option<String>,
    pub episode: Option<String>,
    pub subtitle: Option<String>,
    pub tags: Vec<String>,
    pub extra: BTreeMap<String, String>,
    pub program: Option<String>,
    pub service: Option<String>,
    /// A file path or a Mirakurun stream URL.
    pub source: String,
    pub pts90k: u64,
    /// RFC 3339 in JST, from the stream's TOT.
    pub broadcast_time: Option<String>,
    /// RFC 3339 in JST.
    pub captured_at: String,
    pub width: u32,
    pub height: u32,
}

impl CaptureMeta {
    /// This meta as a plugin without the `program` permission sees it.
    pub fn without_program(&self) -> CaptureMeta {
        CaptureMeta {
            work: None,
            episode: None,
            subtitle: None,
            tags: Vec::new(),
            extra: BTreeMap::new(),
            program: None,
            service: None,
            source: String::new(),
            ..self.clone()
        }
    }
}

/// A capture after the host wrote it to disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    /// Absolute path of the saved file.
    pub path: String,
    /// `"image/png"` or `"image/jpeg"`.
    pub mime: String,
    /// The encoded file, byte for byte.
    pub data: Vec<u8>,
    pub meta: CaptureMeta,
}

/// One broadcast service in the guide.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceInfo {
    /// Mirakurun's service item id (network id × 100000 + service id).
    pub id: u64,
    pub service_id: u16,
    pub network_id: u16,
    pub name: String,
    pub channel_type: Option<String>,
    pub remote_control_key_id: Option<u16>,
}

/// One program in the guide.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuideEntry {
    /// The [`ServiceInfo::id`] it airs on.
    pub service_item_id: u64,
    /// Unix milliseconds.
    pub start_ms: i64,
    pub duration_ms: u64,
    pub program: ProgramInfo,
}

impl GuideEntry {
    pub fn end_ms(&self) -> i64 {
        self.start_ms
            .saturating_add(i64::try_from(self.duration_ms).unwrap_or(i64::MAX))
    }
}

/// What is airing now and next on one service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowNext {
    pub service: ServiceInfo,
    pub now: Option<GuideEntry>,
    pub next: Option<GuideEntry>,
}

/// The guide as the app last loaded it. `marin.guide` answers from this copy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuideSnapshot {
    pub services: Vec<ServiceInfo>,
    pub entries: Vec<GuideEntry>,
}

impl GuideSnapshot {
    pub fn services(&self) -> &[ServiceInfo] {
        &self.services
    }

    /// Per service, the entry airing at `now_ms` and the one after it.
    pub fn now_next(&self, now_ms: i64) -> Vec<NowNext> {
        self.services
            .iter()
            .map(|service| {
                let mut on: Vec<&GuideEntry> = self
                    .entries
                    .iter()
                    .filter(|e| e.service_item_id == service.id && e.end_ms() > now_ms)
                    .collect();
                on.sort_by_key(|e| e.start_ms);
                let now = on.first().filter(|e| e.start_ms <= now_ms).copied();
                let next = on.iter().find(|e| e.start_ms > now_ms).copied();
                NowNext {
                    service: service.clone(),
                    now: now.cloned(),
                    next: next.cloned(),
                }
            })
            .collect()
    }

    /// Entries of one service that have not ended at `now_ms`, in start order.
    pub fn programs(&self, service_item_id: u64, now_ms: i64, limit: usize) -> Vec<GuideEntry> {
        let mut out: Vec<GuideEntry> = self
            .entries
            .iter()
            .filter(|e| e.service_item_id == service_item_id && e.end_ms() > now_ms)
            .cloned()
            .collect();
        out.sort_by_key(|e| e.start_ms);
        out.truncate(limit);
        out
    }

    /// Entries whose name or description contains `query`, ignoring case, in start order.
    pub fn search(&self, query: &str, limit: usize) -> Vec<GuideEntry> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let hit = |s: &Option<String>| s.as_deref().is_some_and(|s| s.to_lowercase().contains(&q));
        let mut out: Vec<GuideEntry> = self
            .entries
            .iter()
            .filter(|e| hit(&e.program.name) || hit(&e.program.description))
            .cloned()
            .collect();
        out.sort_by_key(|e| e.start_ms);
        out.truncate(limit);
        out
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackMode {
    /// Nothing is playing.
    #[default]
    Idle,
    /// A live Mirakurun service.
    Live,
    /// A local TS file.
    File,
    /// A recording made by marin.
    Recorded,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlaybackState {
    pub mode: PlaybackMode,
    pub paused: bool,
    /// Position from the start of the source.
    pub position_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    /// The [`ServiceInfo::id`] being watched live.
    pub service_item_id: Option<u64>,
    pub recording: bool,
    /// What is playing: a file path or a Mirakurun stream URL, the same string
    /// [`MediaInfo::source`] and [`CaptureMeta::source`] carry. `None` while idle.
    pub source: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChapterKind {
    #[default]
    Main,
    Commercial,
    Marker,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChapterInfo {
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    pub kind: ChapterKind,
    pub title: Option<String>,
}

/// What overlays, panels, commands and hooks see of the player. Without the `program`
/// permission the host blanks program, next program, enrichment, caption text and the playback
/// source.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlayerContext {
    pub program: Option<ProgramInfo>,
    pub next_program: Option<ProgramInfo>,
    pub enrichment: Option<Enrichment>,
    pub playback: PlaybackState,
    pub caption_text: Option<String>,
    pub chapters: Vec<ChapterInfo>,
}

impl PlayerContext {
    pub(crate) fn without_program(&self) -> PlayerContext {
        PlayerContext {
            program: None,
            next_program: None,
            enrichment: None,
            caption_text: None,
            playback: PlaybackState {
                source: None,
                ..self.playback.clone()
            },
            ..self.clone()
        }
    }
}

/// The media a chapter extension is asked about.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaInfo {
    /// A file path or a stream URL.
    pub source: String,
    pub title: Option<String>,
    pub duration_ms: Option<u64>,
    pub program: Option<ProgramInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "top-left" => Some(Corner::TopLeft),
            "top-right" => Some(Corner::TopRight),
            "bottom-left" => Some(Corner::BottomLeft),
            "bottom-right" => Some(Corner::BottomRight),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayItem {
    pub corner: Corner,
    pub text: String,
    #[serde(default)]
    pub subtext: Option<String>,
    /// `0xRRGGBBAA`.
    #[serde(default)]
    pub accent_rgba: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelRow {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelProgress {
    /// 0.0 to 1.0.
    pub value: f64,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelBadge {
    pub text: String,
    #[serde(default)]
    pub accent_rgba: Option<u32>,
}

/// A button. Pressing it calls the panel's `onAction(id, payload, ctx)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelAction {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}

/// A one-line text field. Submitting it calls `onAction(actionId, { id, value }, ctx)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelInput {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub initial_value: Option<String>,
    #[serde(default)]
    pub submit_label: Option<String>,
    pub action_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelItemAction {
    pub id: String,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}

/// One entry of a list; clicking it runs its action. A secondary action shows as a small
/// button at the right end of the entry and runs alone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelItem {
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub action: Option<PanelItemAction>,
    #[serde(default)]
    pub secondary_action: Option<PanelAction>,
}

/// An `http(s)` link the app opens in the browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelLink {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelView {
    pub title: String,
    #[serde(default)]
    pub badges: Vec<PanelBadge>,
    #[serde(default)]
    pub progress: Option<PanelProgress>,
    #[serde(default)]
    pub rows: Vec<PanelRow>,
    #[serde(default)]
    pub inputs: Vec<PanelInput>,
    #[serde(default)]
    pub items: Vec<PanelItem>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub actions: Vec<PanelAction>,
    #[serde(default)]
    pub links: Vec<PanelLink>,
}

/// The events a `hook` extension can subscribe to in its manifest `events`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HookEventKind {
    ProgramChanged,
    EnrichmentChanged,
    PlaybackChanged,
    RecordingStarted,
    RecordingFinished,
    CaptureSaved,
    Caption,
    ChapterChanged,
    Tick,
}

/// One event delivered to hooks as `onEvent(event, ctx)`; `event.type` names the kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum PluginEvent {
    ProgramChanged {
        program: Option<ProgramInfo>,
    },
    EnrichmentChanged {
        enrichment: Enrichment,
    },
    PlaybackChanged {
        playback: PlaybackState,
    },
    RecordingStarted {
        path: String,
    },
    RecordingFinished {
        path: String,
        duration_ms: Option<u64>,
    },
    CaptureSaved {
        path: String,
        meta: CaptureMeta,
    },
    Caption {
        text: String,
        /// The PTS of the audio being heard when the caption was on screen.
        #[serde(default)]
        pts90k: Option<u64>,
    },
    ChapterChanged {
        chapter: Option<ChapterInfo>,
    },
    Tick {
        /// Unix milliseconds.
        now_ms: u64,
    },
}

impl PluginEvent {
    pub fn kind(&self) -> HookEventKind {
        match self {
            PluginEvent::ProgramChanged { .. } => HookEventKind::ProgramChanged,
            PluginEvent::EnrichmentChanged { .. } => HookEventKind::EnrichmentChanged,
            PluginEvent::PlaybackChanged { .. } => HookEventKind::PlaybackChanged,
            PluginEvent::RecordingStarted { .. } => HookEventKind::RecordingStarted,
            PluginEvent::RecordingFinished { .. } => HookEventKind::RecordingFinished,
            PluginEvent::CaptureSaved { .. } => HookEventKind::CaptureSaved,
            PluginEvent::Caption { .. } => HookEventKind::Caption,
            PluginEvent::ChapterChanged { .. } => HookEventKind::ChapterChanged,
            PluginEvent::Tick { .. } => HookEventKind::Tick,
        }
    }

    /// The event as a plugin without the `program` permission sees it.
    pub(crate) fn without_program(&self) -> PluginEvent {
        match self {
            PluginEvent::ProgramChanged { .. } => PluginEvent::ProgramChanged { program: None },
            PluginEvent::EnrichmentChanged { .. } => PluginEvent::EnrichmentChanged {
                enrichment: Enrichment::default(),
            },
            PluginEvent::CaptureSaved { path, meta } => PluginEvent::CaptureSaved {
                path: path.clone(),
                meta: meta.without_program(),
            },
            PluginEvent::Caption { pts90k, .. } => PluginEvent::Caption {
                text: String::new(),
                pts90k: *pts90k,
            },
            PluginEvent::PlaybackChanged { playback } => PluginEvent::PlaybackChanged {
                playback: PlaybackState {
                    source: None,
                    ..playback.clone()
                },
            },
            other => other.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "debug" => Some(LogLevel::Debug),
            "info" | "log" => Some(LogLevel::Info),
            "warn" | "warning" => Some(LogLevel::Warn),
            "error" => Some(LogLevel::Error),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }
}

/// One line of a plugin's log, kept in its ring buffer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// Unix milliseconds.
    pub timestamp_ms: u64,
    pub level: LogLevel,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyLevel {
    #[default]
    Info,
    Warn,
    Error,
}

impl NotifyLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "info" => Some(NotifyLevel::Info),
            "warn" | "warning" => Some(NotifyLevel::Warn),
            "error" => Some(NotifyLevel::Error),
            _ => None,
        }
    }
}

/// What a plugin asked the player to do through `marin.player`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "kebab-case")]
pub enum PlayerCommand {
    Pause,
    Resume,
    TogglePause,
    SeekMs(u64),
    SeekRelativeMs(i64),
    NextChapter,
    PrevChapter,
    NextChannel,
    PrevChannel,
    /// A [`ServiceInfo::id`].
    TuneService(u64),
    Capture,
    ToggleRecording,
    RefreshChapters,
    RefreshEnrichment,
    /// An `http` or `https` URL.
    OpenUrl(String),
}

/// A request from a plugin that the app carries out on its own thread. Collected with
/// [`crate::Host::drain_effects`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum HostEffect {
    Notify {
        plugin: PluginId,
        level: NotifyLevel,
        message: String,
    },
    CopyText {
        plugin: PluginId,
        text: String,
    },
    SaveFile {
        plugin: PluginId,
        suggested_name: String,
        content: Vec<u8>,
        mime: Option<String>,
    },
    Player {
        plugin: PluginId,
        command: PlayerCommand,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Head,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "GET" => Some(Method::Get),
            "HEAD" => Some(Method::Head),
            "POST" => Some(Method::Post),
            "PUT" => Some(Method::Put),
            "PATCH" => Some(Method::Patch),
            "DELETE" => Some(Method::Delete),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Head => "HEAD",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Shorter or longer than the host default, within the call's own deadline.
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StorageError {
    /// The manifest does not set `storage = true`.
    Denied,
    /// The key is not 1-128 characters of `[A-Za-z0-9._-]`, or the value is over 1 MiB.
    Invalid(String),
    Io(String),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StorageError::Denied => f.write_str("storage permission denied"),
            StorageError::Invalid(m) => write!(f, "invalid storage argument: {m}"),
            StorageError::Io(m) => write!(f, "storage io error: {m}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpError {
    /// The URL's host is not in `permissions.hosts`. Nothing was sent.
    Denied(String),
    InvalidRequest(String),
    /// Connection, TLS or timeout failure.
    Transport(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Denied(h) => write!(f, "network access to {h} denied"),
            HttpError::InvalidRequest(m) => write!(f, "invalid http request: {m}"),
            HttpError::Transport(m) => write!(f, "http transport error: {m}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IpcError {
    /// The target is not in `permissions.ipc`. Nothing was opened.
    Denied(String),
    Invalid(String),
    /// No socket or pipe answered for the target.
    NotFound(String),
    /// The plugin already has the maximum number of connections open.
    TooMany,
    /// No open connection has this handle.
    BadHandle(u32),
    /// The other end closed the connection.
    Closed,
    Io(String),
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IpcError::Denied(t) => write!(f, "ipc access to {t} denied"),
            IpcError::Invalid(m) => write!(f, "invalid ipc request: {m}"),
            IpcError::NotFound(t) => write!(f, "no ipc endpoint found for {t}"),
            IpcError::TooMany => f.write_str("too many open ipc connections"),
            IpcError::BadHandle(h) => write!(f, "ipc handle {h} is not open"),
            IpcError::Closed => f.write_str("ipc connection closed by the other end"),
            IpcError::Io(m) => write!(f, "ipc io error: {m}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsError {
    /// The URL's host is not in `permissions.hosts`. Nothing was sent.
    Denied(String),
    Invalid(String),
    /// The plugin already has the maximum number of connections open.
    TooMany,
    /// No open connection has this handle.
    BadHandle(u32),
    /// Connection, TLS, handshake or protocol failure.
    Transport(String),
}

impl std::fmt::Display for WsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WsError::Denied(h) => write!(f, "network access to {h} denied"),
            WsError::Invalid(m) => write!(f, "invalid websocket request: {m}"),
            WsError::TooMany => f.write_str("too many open websocket connections"),
            WsError::BadHandle(h) => write!(f, "websocket handle {h} is not open"),
            WsError::Transport(m) => write!(f, "websocket error: {m}"),
        }
    }
}

/// One message read from a WebSocket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    /// The connection is closed; the handle is no longer open.
    Closed {
        code: Option<u16>,
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_serialize_with_a_kebab_type_and_camel_fields() {
        let e = PluginEvent::RecordingFinished {
            path: "/r.ts".into(),
            duration_ms: Some(5),
        };
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            serde_json::json!({ "type": "recording-finished", "path": "/r.ts", "durationMs": 5 })
        );
        assert_eq!(e.kind(), HookEventKind::RecordingFinished);
    }

    #[test]
    fn captions_parse_without_a_pts_and_redact_only_the_text() {
        let bare: PluginEvent =
            serde_json::from_value(serde_json::json!({ "type": "caption", "text": "x" })).unwrap();
        assert_eq!(
            bare,
            PluginEvent::Caption {
                text: "x".into(),
                pts90k: None
            }
        );
        let timed = PluginEvent::Caption {
            text: "x".into(),
            pts90k: Some(90_000),
        };
        assert_eq!(
            serde_json::to_value(timed.without_program()).unwrap(),
            serde_json::json!({ "type": "caption", "text": "", "pts90k": 90_000 })
        );
    }

    #[test]
    fn the_playback_source_needs_the_program_permission() {
        let playback = PlaybackState {
            mode: PlaybackMode::File,
            source: Some("/rec/a.ts".into()),
            ..PlaybackState::default()
        };
        let ctx = PlayerContext {
            playback: playback.clone(),
            ..PlayerContext::default()
        };
        assert_eq!(ctx.without_program().playback.source, None);
        assert_eq!(ctx.without_program().playback.mode, PlaybackMode::File);
        let event = PluginEvent::PlaybackChanged { playback };
        match event.without_program() {
            PluginEvent::PlaybackChanged { playback } => assert_eq!(playback.source, None),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_guide_answers_now_next_programs_and_search() {
        let entry = |id: u64, start: i64, name: &str| GuideEntry {
            service_item_id: id,
            start_ms: start,
            duration_ms: 100,
            program: ProgramInfo {
                name: Some(name.into()),
                ..ProgramInfo::default()
            },
        };
        let g = GuideSnapshot {
            services: vec![ServiceInfo {
                id: 1,
                name: "A".into(),
                ..ServiceInfo::default()
            }],
            entries: vec![
                entry(1, 200, "Later"),
                entry(1, 0, "Past"),
                entry(1, 100, "Now Show"),
            ],
        };
        let nn = g.now_next(150);
        assert_eq!(
            nn[0].now.as_ref().unwrap().program.name.as_deref(),
            Some("Now Show")
        );
        assert_eq!(
            nn[0].next.as_ref().unwrap().program.name.as_deref(),
            Some("Later")
        );
        assert_eq!(g.programs(1, 150, 10).len(), 2);
        assert_eq!(g.programs(1, 150, 1)[0].start_ms, 100);
        assert_eq!(g.search("now", 10).len(), 1);
        assert!(g.search("  ", 10).is_empty());
    }
}
