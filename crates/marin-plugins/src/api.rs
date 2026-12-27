//! The values the player and a plugin exchange: event payloads, extension point arguments and
//! results. Each is a plain object in JS (`JsObject`) and in JSON (serde), with the same camel case
//! field names.

use std::collections::BTreeMap;

use nsh_core::JsonValue;
use nsh_core::element::{JsObject, JsValue, PropEnum, PropError, TsTypes};
use serde::{Deserialize, Serialize};

/// What plays.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackMode {
    #[default]
    Idle,
    /// A live service from Mirakurun or EDCB.
    Live,
    /// A local file.
    File,
    /// A recording from EPGStation or KonomiTV.
    Recorded,
}

/// A service (channel).
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub name: String,
    pub network_id: u32,
    pub service_id: u32,
    /// `"GR"`, `"BS"`, `"CS"` or `"SKY"`.
    pub channel_type: Option<String>,
}

/// A video, audio or caption stream of what plays.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub pid: u32,
    /// The ARIB component tag.
    pub component_tag: Option<u32>,
    /// Audio: one stream carrying two mono programmes (二か国語, 主/副音声).
    #[prop(default)]
    #[serde(default)]
    pub dual_mono: bool,
    /// Captions: the language codes (`"jpn"`, `"eng"`) in tag order.
    #[prop(default)]
    #[serde(default)]
    pub languages: Vec<String>,
}

/// Which programme of a dual mono stream plays.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DualMono {
    #[default]
    Main,
    Sub,
    Both,
}

/// The streams of what plays and the ones picked.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Tracks {
    #[prop(default)]
    pub video: Vec<Track>,
    #[prop(default)]
    pub audio: Vec<Track>,
    #[prop(default)]
    pub captions: Vec<Track>,
    /// The video PID picked; `null`: the first.
    pub video_pid: Option<u32>,
    /// The audio PID picked; `null`: the first.
    pub audio_pid: Option<u32>,
    #[prop(default)]
    pub dual_mono: DualMono,
    /// The caption PID shown; `null`: captions off.
    pub caption_pid: Option<u32>,
    /// The caption language tag shown (0 is the first).
    #[prop(default)]
    pub caption_language: u32,
}

/// The timeshift buffer of a live service, in milliseconds of stream.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timeshift {
    /// The oldest frame held.
    pub oldest_ms: f64,
    /// The newest frame: the live edge.
    pub live_ms: f64,
    /// The frame on screen.
    pub at_ms: f64,
    /// Whether the frame on screen is at the live edge.
    pub at_live: bool,
}

/// A recording in progress.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingInfo {
    pub elapsed_ms: f64,
    /// When it stops by itself at the programme's end, Unix ms.
    pub stop_at_ms: Option<f64>,
    /// Stopping, finishing the file.
    pub stopping: bool,
}

/// Everything the player shows: `Marin.state()` and the `state` event.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct State {
    pub mode: PlaybackMode,
    /// The programme on air, the recording's title, or the file's name.
    pub title: String,
    pub paused: bool,
    /// A tune or open is in progress.
    pub busy: bool,
    /// Nothing plays because the last tune or open failed.
    pub failed: bool,
    /// The position in a file or recording, ms.
    pub position_ms: Option<f64>,
    /// The length of a file or recording, ms.
    pub duration_ms: Option<f64>,
    /// When the frame on screen went on air, Unix ms from the stream's TOT.
    pub broadcast_time_ms: Option<f64>,
    /// The timeshift buffer while a live service plays.
    pub timeshift: Option<Timeshift>,
    #[prop(default)]
    pub chapters: Vec<Chapter>,
    #[prop(default)]
    pub tracks: Tracks,
    /// The live service tuned.
    pub service: Option<Service>,
    /// The programme playing, as the guide or the recorder has it.
    pub program: Option<Program>,
    /// What the enabled enrichers say of `program`.
    pub enrichment: Option<Enrichment>,
    pub recording: Option<RecordingInfo>,
    /// A capture session is being decoded.
    pub capturing: bool,
    /// The frame selected in the capture window while it is open.
    pub capture: Option<CaptureSelection>,
    /// The programme guide window's view and filters while it is open.
    pub guide: Option<GuideView>,
    /// The settings window while it is open.
    pub settings_window: Option<SettingsWindow>,
    /// The URL or path of what plays.
    pub source: Option<String>,
    /// The volume, 0 to 1.
    pub volume: f64,
    pub muted: bool,
    /// The player window floats above other windows.
    pub always_on_top: bool,
}

/// The settings window while it is open (`state.settingsWindow`).
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsWindow {
    /// It floats above other windows.
    pub always_on_top: bool,
}

/// One of marin's windows, for `Marin.run({ type: "setAlwaysOnTop" })`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppWindow {
    #[default]
    Player,
    Capture,
    Settings,
}

/// The capture window's selected frame and visible timeline viewport.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CaptureSelection {
    /// Its place among the session's frames, from 0.
    pub index: u32,
    pub count: u32,
    /// How far it is from the frame the capture was taken at, ms (negative: before it).
    pub offset_ms: f64,
    /// Its position in the file or recording it was captured from, ms; `null` while live.
    pub position_ms: Option<f64>,
    /// When it went on air, Unix ms from the stream's TOT.
    pub broadcast_time_ms: Option<f64>,
    /// The preview playback / shuttle rate (`0`: paused, `1`: 1x forward, negative: reverse).
    pub shuttle_rate: f64,
    /// Start of the visible timeline viewport, ms (recording time, or `Timeshift` ms while live).
    pub view_start_ms: f64,
    /// End of the visible timeline viewport, ms (recording time, or `Timeshift` ms while live).
    pub view_end_ms: f64,
    /// Earliest available time on the capture timeline, ms.
    pub domain_start_ms: f64,
    /// Latest available time on the capture timeline, ms.
    pub domain_end_ms: f64,
    /// Width of the visible timeline viewport (`viewEndMs - viewStartMs`), ms.
    pub zoom_span_ms: Option<f64>,
    /// The capture window floats above other windows.
    pub always_on_top: bool,
}

/// The programme guide window's view and filters while it is open (`state.guide`).
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuideView {
    /// Active broadcast band: `"GR"`, `"BS"` or `"CS"`.
    pub band: String,
    /// Time at the top edge of the visible grid, Unix ms.
    pub top_ms: f64,
    /// Whether the 予約済み filter is active.
    pub reserved_only: bool,
    /// Whether the 録画予約一覧 pane is open.
    pub reservations_open: bool,
    /// Whether the 日時へ移動 popover is open.
    pub date_jump_open: bool,
    /// Selected programme in the details pane, when one is open.
    pub selected_network_id: Option<u32>,
    pub selected_service_id: Option<u32>,
    pub selected_event_id: Option<u32>,
}

/// Where the library's recordings come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordingSource {
    /// `.ts` files in the recording folder.
    #[default]
    Local,
    Epgstation,
    Konomitv,
}

/// A recording the library lists (`Marin.recordings()`).
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
    /// For `run({ type: "playRecording", source, id })`: the file's path, or the recorder's id.
    pub id: String,
    pub source: RecordingSource,
    pub title: String,
    /// The series the library groups it under.
    pub series_title: String,
    pub channel: Option<String>,
    /// When it went on air (else the file's modification time), Unix ms.
    pub start_at_ms: f64,
    pub duration_ms: Option<f64>,
    pub size_bytes: Option<f64>,
    /// How many chapters it has.
    pub chapters: u32,
    /// Whether marin's player can play it: local files always, a recorder's only as MPEG-TS.
    pub playable: bool,
}

/// A saved capture the library lists (`Marin.captures()`), with the metadata marin wrote into it.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureFile {
    pub path: String,
    /// The series the library groups it under.
    pub series_title: String,
    pub modified_ms: f64,
    pub work: Option<String>,
    pub episode: Option<String>,
    pub program: Option<String>,
    pub service: Option<String>,
    /// As written into the file (RFC 3339).
    pub captured_at: Option<String>,
}

/// What `Marin.checkUpdate()` finds: marin's running version and its latest release on GitHub.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdate {
    /// The running version, e.g. `0.1.0-beta7`; a build made outside a release ends in `-dev`.
    pub current: String,
    /// The latest release's version.
    pub latest: String,
    /// Whether the latest release differs from the running one. Always false for a `-dev` build.
    pub available: bool,
    /// The latest release's page.
    pub url: String,
}

/// A recording reservation on the recorder the guide reserves with (EPGStation, else KonomiTV).
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reservation {
    /// For `Marin.cancelReservation(id)`.
    pub id: String,
    /// The programme reserved, when the recorder names it.
    pub network_id: Option<u32>,
    pub service_id: Option<u32>,
    pub event_id: Option<u32>,
    pub channel: String,
    pub title: String,
    /// Unix ms.
    pub start_at_ms: f64,
    pub end_at_ms: f64,
    /// Made by a recorder's rule rather than by hand.
    pub by_rule: bool,
}

/// A built-in or plugin command, as `Marin.commands()` lists it.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandInfo {
    /// The command's id for `Marin.run({ type: "command" })`, with `plugin` for a plugin's.
    pub id: String,
    pub label: String,
    /// The settings group, for a built-in command.
    pub group: Option<String>,
    /// The plugin that registered it; `null` for a built-in command.
    pub plugin: Option<String>,
    /// The keys bound to it now, in marin's keymap syntax.
    #[prop(default)]
    pub shortcuts: Vec<String>,
}

/// The pages of marin's settings window, for `Marin.run({ type: "openSettings" })`.
pub const SETTINGS_PAGES: &[&str] = &["appearance", "connection", "playback", "capture", "fileName", "keyboard", "plugins", "about"];

/// The ids of the built-in commands, as the keymap names them.
pub const BUILTIN_COMMANDS: &[&str] = &[
    "toggle-pause",
    "prev-channel",
    "next-channel",
    "capture",
    "quick-capture",
    "quick-copy",
    "toggle-recording",
    "toggle-always-on-top",
    "open-guide",
    "open-library",
    "open-file",
    "open-settings",
    "toggle-program-info",
    "prev-chapter",
    "next-chapter",
    "close-panel",
    "close-guide",
    "guide-up",
    "guide-down",
    "guide-page-up",
    "guide-page-down",
    "guide-left",
    "guide-right",
    "guide-now",
    "next-band",
    "toggle-anime",
    "open-search",
    "guide-prev-day",
    "guide-next-day",
    "open-guide-date-jump",
    "toggle-guide-reserved",
    "toggle-guide-reservations",
    "prev-frame",
    "next-frame",
    "back-second",
    "forward-second",
    "save-frame",
    "copy-frame",
    "close-capture",
    "capture-live",
    "scene-back",
    "scene-forward",
    "timeshift-back",
    "timeshift-forward",
    "capture-toggle-play",
    "capture-shuttle-back",
    "capture-shuttle-stop",
    "capture-shuttle-forward",
    "capture-zoom-in",
    "capture-zoom-out",
];

/// What a plugin asks the player to do (`Marin.run`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Action {
    /// A built-in command, as its key would run it, or with `plugin` that plugin's command.
    Command {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin: Option<String>,
    },
    SetPaused { paused: bool },
    /// 0 to 1.
    SetVolume { volume: f64 },
    SetMuted { muted: bool },
    ToggleFullscreen,
    /// Tunes or opens again after a failure.
    Retry,
    /// To a position of a file or recording, or of the timeshift buffer while live.
    SeekTo { position_ms: f64 },
    /// Forward (positive) or back.
    SeekBy { ms: f64 },
    /// Back to the live edge of the timeshift buffer.
    GoLive,
    Tune { network_id: u32, service_id: u32 },
    OpenFile { path: String },
    /// Picks streams; a field left out keeps its pick. `captionPid: null` turns captions off.
    SelectTracks {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        video_pid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_pid: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dual_mono: Option<DualMono>,
        #[serde(default, with = "double_option", skip_serializing_if = "Option::is_none")]
        caption_pid: Option<Option<u32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption_language: Option<u32>,
    },
    /// Puts the enabled plugins in this order: they load in it, and their native filters
    /// (`setFilters`) run in it. Enabled plugins left out follow in their earlier order; any left
    /// outside `enabled` follow by id. `Marin.pluginOrder()` reads the order back.
    SetPluginOrder { order: Vec<String> },
    /// Changes one of marin's own settings (`Marin.appSettings()`); a value it does not accept is
    /// refused.
    SetAppSetting { key: String, value: JsonValue },
    /// Opens marin's settings window, at a page.
    OpenSettings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<String>,
    },
    /// Floats a window of marin above other windows, or stops it, as its pin button does. The
    /// player's is its setting `always_on_top`; the others must be open. A plugin's own window
    /// takes `Marin.setWindowAlwaysOnTop`.
    SetAlwaysOnTop { window: AppWindow, always_on_top: bool },
    /// Plays a recording of `Marin.recordings()`, as the library's play button does; with
    /// `new_window`, in a new player window as its 新しいウインドウで再生 does.
    PlayRecording {
        source: RecordingSource,
        id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        new_window: bool,
    },
    /// Opens a capture session on the frame on screen without waiting for the frames after it, as
    /// the capture window's 現在の再生位置 button does.
    CaptureNow,
    /// Selects frame `index` of the open capture window's session (`state.capture`).
    SelectCaptureFrame { index: u32 },
    /// Opens the capture window's session around `position_ms` (a file or recording's time, or
    /// `Timeshift` ms while live).
    SeekCapture { position_ms: f64 },
    /// Saves (or with `copy_only`, copies to the clipboard) the frame on screen without opening the
    /// capture window.
    QuickCapture {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        copy_only: bool,
    },
    /// Sets the open capture window's visible timeline viewport: `span_ms` sets the visible span
    /// (centered on the playhead unless `start_ms` places the left edge), `start_ms` alone moves
    /// the current span, and omitting both fits the full available timeline range.
    SetCaptureZoom {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span_ms: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_ms: Option<f64>,
    },
    /// Pans the open capture window's visible timeline viewport by `delta_ms` (positive: later,
    /// negative: earlier), clamped to the available timeline range.
    PanCapture { delta_ms: f64 },
    /// Sets the open capture window's preview playback / shuttle rate (`0` pauses, `1` plays 1x,
    /// negative plays in reverse).
    SetCaptureShuttle { rate: f64 },
    /// Scrolls the open programme guide window so `at_ms` (Unix ms) sits at its top edge (with
    /// `network_id` and `service_id`, also switches to that service's band and column), or with
    /// `network_id`, `service_id` and `event_id` reveals (30 min below the top) and selects that
    /// programme in the guide.
    SeekGuide {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at_ms: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network_id: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        service_id: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        event_id: Option<u32>,
    },
}

/// Validates the arguments of [`Action::SeekGuide`].
pub fn validate_seek_guide(
    at_ms: Option<f64>,
    network_id: Option<u32>,
    service_id: Option<u32>,
    event_id: Option<u32>,
) -> Result<(), String> {
    if let Some(ms) = at_ms
        && !ms.is_finite()
    {
        return Err(format!("guide time {ms}"));
    }
    if network_id.is_some() != service_id.is_some() {
        return Err("seekGuide requires both networkId and serviceId".into());
    }
    if event_id.is_some() && network_id.is_none() {
        return Err("seekGuide eventId requires networkId and serviceId".into());
    }
    for (name, value) in [("networkId", network_id), ("serviceId", service_id), ("eventId", event_id)] {
        if let Some(v) = value
            && u16::try_from(v).is_err()
        {
            return Err(format!("seekGuide {name} {v} exceeds 65535"));
        }
    }
    if at_ms.is_none() && event_id.is_none() {
        return Err("seekGuide requires atMs or networkId, serviceId and eventId".into());
    }
    Ok(())
}

mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Option<u32>>, s: S) -> Result<S::Ok, S::Error> {
        value.flatten().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<u32>>, D::Error> {
        Option::<u32>::deserialize(d).map(Some)
    }
}

impl JsValue for Action {
    fn ts_type(types: &mut TsTypes) -> String {
        let dual = DualMono::ts_type(types);
        let source = RecordingSource::ts_type(types);
        let window = AppWindow::ts_type(types);
        types.declare("Action", |_| {
            let commands = BUILTIN_COMMANDS.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join(" | ");
            let pages = SETTINGS_PAGES.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join(" | ");
            format!(
                "/** A built-in command's id, as the keymap names it. */\n\
                 export type BuiltinCommand = {commands};\n\
                 /** What a plugin asks the player to do (`Marin.run`). */\n\
                 export type Action =\n\
                 \x20 /** A built-in command, as its key would run it. */\n\
                 \x20 | {{ type: \"command\"; command: BuiltinCommand }}\n\
                 \x20 /** A plugin's command, as `Marin.commands()` lists it. */\n\
                 \x20 | {{ type: \"command\"; plugin: string; command: string }}\n\
                 \x20 | {{ type: \"setPaused\"; paused: boolean }}\n\
                 \x20 /** 0 to 1. */\n\
                 \x20 | {{ type: \"setVolume\"; volume: number }}\n\
                 \x20 | {{ type: \"setMuted\"; muted: boolean }}\n\
                 \x20 | {{ type: \"toggleFullscreen\" }}\n\
                 \x20 /** Tunes or opens again after a failure. */\n\
                 \x20 | {{ type: \"retry\" }}\n\
                 \x20 /** To a position of a file or recording, or of the timeshift buffer while live (`Timeshift` ms). */\n\
                 \x20 | {{ type: \"seekTo\"; positionMs: number }}\n\
                 \x20 /** Forward (positive) or back, in ms. */\n\
                 \x20 | {{ type: \"seekBy\"; ms: number }}\n\
                 \x20 | {{ type: \"goLive\" }}\n\
                 \x20 | {{ type: \"tune\"; networkId: number; serviceId: number }}\n\
                 \x20 | {{ type: \"openFile\"; path: string }}\n\
                 \x20 /** Picks streams; a field left out keeps its pick. `captionPid: null` turns captions off. */\n\
                 \x20 | {{ type: \"selectTracks\"; videoPid?: number; audioPid?: number; dualMono?: {dual}; captionPid?: number | null; captionLanguage?: number }}\n\
                 \x20 /** Puts the enabled plugins in this order: they load in it and their filters (`setFilters`) run in it (omitted enabled ones keep their earlier order after them). */\n\
                 \x20 | {{ type: \"setPluginOrder\"; order: string[] }}\n\
                 \x20 /** Changes one of marin's own settings (`Marin.appSettings()`). */\n\
                 \x20 | {{ type: \"setAppSetting\"; key: string; value: unknown }}\n\
                 \x20 /** Opens marin's settings window, at a page (the first without one). */\n\
                 \x20 | {{ type: \"openSettings\"; page?: SettingsPage }}\n\
                 \x20 /** Floats a window of marin above other windows, or stops it, as its pin button does; the capture and settings windows must be open. A plugin's own window takes `Marin.setWindowAlwaysOnTop`. */\n\
                 \x20 | {{ type: \"setAlwaysOnTop\"; window: {window}; alwaysOnTop: boolean }}\n\
                 \x20 /** Plays a recording of `Marin.recordings()`, as the library's play button does; with `newWindow`, in a new player window. */\n\
                 \x20 | {{ type: \"playRecording\"; source: {source}; id: string; newWindow?: boolean }}\n\
                 \x20 /** Opens a capture session on the frame on screen without waiting for the frames after it. */\n\
                 \x20 | {{ type: \"captureNow\" }}\n\
                 \x20 /** Selects frame `index` of the open capture window's session (`state.capture`). */\n\
                 \x20 | {{ type: \"selectCaptureFrame\"; index: number }}\n\
                 \x20 /** Opens the capture window's session around `positionMs` (a file or recording's time, or `Timeshift` ms while live). */\n\
                 \x20 | {{ type: \"seekCapture\"; positionMs: number }}\n\
                 \x20 /** Saves (or with `copyOnly`, copies to the clipboard) the frame on screen without opening the capture window. */\n\
                 \x20 | {{ type: \"quickCapture\"; copyOnly?: boolean }}\n\
                 \x20 /** Sets the open capture window's visible timeline viewport: `spanMs` sets the visible span (centered on the playhead unless `startMs` places the left edge), `startMs` alone moves the current span, and omitting both fits the full available range. */\n\
                 \x20 | {{ type: \"setCaptureZoom\"; spanMs?: number | null; startMs?: number | null }}\n\
                 \x20 /** Pans the open capture window's visible timeline viewport by `deltaMs` (positive: later, negative: earlier), clamped to the available timeline range. */\n\
                 \x20 | {{ type: \"panCapture\"; deltaMs: number }}\n\
                 \x20 /** Sets the open capture window's preview playback / shuttle rate (`0` pauses, `1` plays 1x, negative plays in reverse). */\n\
                 \x20 | {{ type: \"setCaptureShuttle\"; rate: number }}\n\
                 \x20 /** Scrolls the open guide window to `atMs` (Unix ms; with `networkId` and `serviceId`, also switches to that service's band and column), or with `networkId`, `serviceId` and `eventId` reveals and selects that programme. */\n\
                 \x20 | {{ type: \"seekGuide\"; atMs?: number; networkId?: number; serviceId?: number; eventId?: number }};\n\
                 /** A page of marin's settings window. */\n\
                 export type SettingsPage = {pages};"
            )
        })
    }

    fn from_js(value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
        serde_json::from_value(JsonValue::from_js(value)?).map_err(|e| PropError(format!("action: {e}")))
    }

    fn to_js<'a>(&self, host: &'a dyn nsh_core::element::JsHost) -> Result<nsh_core::element::JsOwned<'a>, PropError> {
        serde_json::to_value(self).map_err(|e| PropError(e.to_string()))?.to_js(host)
    }
}

/// A programme as the guide (EPG) has it.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Program {
    /// The EPG title.
    pub name: String,
    /// The service (channel) name.
    pub service: String,
    /// The EPG description.
    pub description: Option<String>,
    /// The EPG extended items, keyed by heading.
    pub extended: BTreeMap<String, String>,
    /// Genre names, the most specific last.
    pub genres: Vec<String>,
    /// The start, RFC 3339 in JST.
    pub start_at: Option<String>,
    /// The length in milliseconds.
    pub duration_ms: Option<f64>,
    pub network_id: Option<u32>,
    pub service_id: Option<u32>,
    pub event_id: Option<u32>,
    /// `"GR"`, `"BS"`, `"CS"` or `"SKY"`.
    pub channel_type: Option<String>,
}

/// Metadata an enricher adds to a programme.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Enrichment {
    /// The work (series) title.
    pub work: Option<String>,
    /// The episode number as shown (`"#1"`, `"第1話"`).
    pub episode: Option<String>,
    /// The episode subtitle.
    pub subtitle: Option<String>,
    #[prop(default)]
    pub tags: Vec<String>,
    /// Free-form values keyed by names the plugin chooses.
    #[prop(default)]
    pub extra: BTreeMap<String, String>,
}

/// An EPG title as marin's own rules read it (`Marin.normalizeTitle`).
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedTitle {
    /// The series name: width-folded (`ＳＴＥＰ　ＵＰ` is `STEP UP`), without broadcast markers
    /// (`[新]`, `(再)`, `🈑`) or the episode part.
    pub series: String,
    /// The episode part (`"#12「題」"`, `"第12話"`), if the title has one.
    pub episode: Option<String>,
    /// What the library groups series by: two series with one key are one series (`第2期` and
    /// `Season 2`, `STEP UP` and `Step Up`).
    pub key: String,
}

/// What a title normalizer reads from a title; a field left out is marin's own reading.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TitleParts {
    /// The series the library groups it under and recordings are saved in.
    pub series: Option<String>,
    /// The episode part.
    pub episode: Option<String>,
}

/// What a chapter marks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChapterKind {
    #[default]
    Main,
    Commercial,
    Marker,
}

/// One chapter on the player's timeline.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    /// Milliseconds from the start of the file.
    pub start_ms: f64,
    /// Where it ends; `null`: where the next one starts.
    pub end_ms: Option<f64>,
    #[prop(default)]
    #[serde(default)]
    pub kind: ChapterKind,
    pub title: Option<String>,
}

/// The file a chapter provider is asked about.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaInfo {
    /// A local file path or a stream URL.
    pub source: String,
    pub title: Option<String>,
    pub duration_ms: Option<f64>,
    /// The programme the file holds, when known.
    pub program: Option<Program>,
}

/// What a sink is handed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SinkKind {
    #[default]
    Capture,
    Recording,
}

/// A saved capture or recording handed to a sink.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SinkFile {
    pub kind: SinkKind,
    /// The absolute path of the saved file.
    pub path: String,
    /// `image/png`, `image/jpeg` or `video/mp2t`.
    pub mime: String,
    /// The file's bytes: a capture's; `null` for a recording, whose file can be gigabytes.
    pub data: Option<Vec<u8>>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// A recording's length in milliseconds.
    pub duration_ms: Option<f64>,
    pub program: Option<Program>,
    pub enrichment: Option<Enrichment>,
}

/// Where a plugin's button shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    /// The player's control bar.
    #[default]
    Player,
    /// The capture window's bottom bar; the button gets the selected frame.
    Capture,
}

/// A button a plugin adds to marin's windows.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ButtonSpec {
    /// Unique within the plugin: 1–64 of `a-z 0-9 . _ -`.
    pub id: String,
    /// The button's text.
    pub label: String,
    pub place: Place,
}

/// A region of a frame the player showed, as it was decoded (before any filter): yuv420p, the Y,
/// U and V planes in turn (`Marin.sampleFrames`).
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct FrameSample {
    pub data: Vec<u8>,
    /// The region's size, which `sampleFrames` evened and clipped to the frame.
    pub width: u32,
    pub height: u32,
    /// The frame's presentation time in the stream, ms.
    pub pts_ms: f64,
}

/// How `Marin.sampleFrames` samples.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SampleOptions {
    /// How many frames, 1 to 300 (default 1).
    pub count: Option<u32>,
    /// The least time between two of them, ms (default 0: every frame).
    pub every_ms: Option<f64>,
    /// How long to wait for them before answering with those in, ms (default 30 000, at most
    /// 600 000).
    pub timeout_ms: Option<f64>,
}

/// How `Marin.captureImage` treats the caption on the frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CaptureImageCaption {
    /// Clean image without captions.
    #[default]
    None,
    /// Burn the frame's caption when present.
    Burned,
}

/// How `Marin.captureImages` treats the caption on the frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CaptureCaption {
    /// Clean image without captions.
    #[default]
    None,
    /// Burn the frame's caption when present.
    Burned,
    /// Both clean and caption-burned images when a caption is present.
    Both,
}

impl From<CaptureImageCaption> for CaptureCaption {
    fn from(value: CaptureImageCaption) -> Self {
        match value {
            CaptureImageCaption::None => CaptureCaption::None,
            CaptureImageCaption::Burned => CaptureCaption::Burned,
        }
    }
}

/// Options for `Marin.captureImage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
pub struct CaptureImageOptions {
    /// Whether to burn the caption; omit to follow the capture window's current setting.
    pub caption: Option<CaptureImageCaption>,
}

/// Options for `Marin.captureImages`.
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
pub struct CaptureImagesOptions {
    /// How to handle captions; omit to follow the capture window's current setting.
    pub caption: Option<CaptureCaption>,
}

/// The frame selected in the capture window, rendered as a save would render it, handed to a
/// capture button. Nothing is written to the capture folder. A view shows it with
/// `URL.createObjectURL(new Blob([image.data], { type: image.mime }))` as an `Image`'s `src`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct CaptureImage {
    /// The encoded image.
    pub data: Vec<u8>,
    /// `image/png` or `image/jpeg`, as the capture settings choose.
    pub mime: String,
    /// The file name a save would use, without its folder.
    pub name: String,
    /// The same bytes in a temporary file named `name`, for apps that import by path. It is
    /// removed about ten minutes later.
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// Whether an ARIB caption was burned into this image.
    pub captioned: bool,
    /// When the frame went on air, in Unix milliseconds from the stream's TOT.
    pub broadcast_time_ms: Option<f64>,
    pub program: Option<Program>,
    pub enrichment: Option<Enrichment>,
}

/// The `opened` event: a tune or open finished.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub mode: PlaybackMode,
    /// A file path or a stream URL.
    pub source: String,
}

/// The `recordingStarted` and `recordingStopped` events.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingFile {
    /// The file being written.
    pub path: String,
    /// Set when it stopped.
    pub duration_ms: Option<f64>,
}

/// The `caption` event: the caption on screen changed.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Caption {
    /// Its text, lines joined by `\n`; empty when the caption cleared.
    pub text: String,
    /// When its frame went on air, Unix ms.
    pub broadcast_time_ms: Option<f64>,
}

/// The `captureSaved` event.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSaved {
    pub path: String,
    pub mime: String,
    pub width: u32,
    pub height: u32,
    pub program: Option<Program>,
}

/// A command the user runs from the palette or a shortcut.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandSpec {
    /// Unique within the plugin: 1–64 of `a-z 0-9 . _ -`.
    pub id: String,
    /// Shown in the palette and the shortcut settings.
    pub label: String,
    /// Default shortcuts in marin's keymap syntax (`secondary-shift-h`; the mouse buttons are
    /// `mousemiddle`, `mouseback` and `mouseforward`, as in `shift-mouseback`); the user can
    /// change them.
    #[prop(default)]
    #[serde(default)]
    pub shortcuts: Vec<String>,
}

/// How a notification looks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NotifyLevel {
    #[default]
    Info,
    Warn,
    Error,
}

/// A rectangle of a frame, in pixels of the decoded frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Which frames a native filter runs on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FilterScope {
    /// The frames shown and the frames captured.
    #[default]
    All,
    Playback,
    Capture,
}

impl FilterScope {
    /// Whether a filter of this scope runs on frames of `stage` (`Playback` or `Capture`).
    pub fn covers(self, stage: FilterScope) -> bool {
        self == FilterScope::All || self == stage
    }
}

/// A native filter a plugin turns on: which one, its parameters and where it applies.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterSpec {
    /// A filter marin ships (`delogo`, `color`, `sharpen`).
    pub name: String,
    /// The filter's own parameters.
    #[serde(default)]
    pub params: JsonValue,
    /// Where it applies; `null`: the whole frame.
    #[serde(default)]
    pub region: Option<Region>,
    /// Which frames it runs on.
    #[serde(default)]
    pub scope: FilterScope,
}

impl JsValue for FilterSpec {
    fn ts_type(types: &mut TsTypes) -> String {
        let region = Region::ts_type(types);
        types.declare("FilterSpec", |_| {
            format!(
                "/** A native filter a plugin turns on: which one, its parameters, where it applies \
                 (`null`: the whole frame) and which frames it runs on (default `\"all\"`). */\n\
                 export type FilterSpec = DelogoFilter | ColorFilter | SharpenFilter;\n\
                 /** `\"playback\"`: only the frames shown; `\"capture\"`: only captures and the capture window's preview. */\n\
                 export type FilterScope = \"all\" | \"playback\" | \"capture\";\n\
                 /** Removes a semi-transparent logo described by an AviUtl `.lgd` / `.lgd2` file. */\n\
                 export interface DelogoFilter {{ name: \"delogo\"; params: DelogoParams; region?: {region} | null; scope?: FilterScope }}\n\
                 export interface DelogoParams {{\n\
                 \x20 /** Path of the `.lgd` / `.lgd2` file, typically a `file` setting's value. */\n\
                 \x20 lgd: string;\n\
                 \x20 /** Which logo of the file (default 0). */\n\
                 \x20 logoIndex?: number;\n\
                 \x20 /** 0 to 100 (default 100). */\n\
                 \x20 strength?: number;\n\
                 \x20 /** Moves the logo from where the file puts it, in pixels. */\n\
                 \x20 offsetX?: number;\n\
                 \x20 offsetY?: number;\n\
                 }}\n\
                 /** Adjusts brightness, contrast, saturation and gamma of limited-range video. */\n\
                 export interface ColorFilter {{ name: \"color\"; params: ColorParams; region?: {region} | null; scope?: FilterScope }}\n\
                 export interface ColorParams {{\n\
                 \x20 /** -100 to 100 (default 0): added to the luma as a percentage of its range. */\n\
                 \x20 brightness?: number;\n\
                 \x20 /** 0 to 200 (default 100): the luma's spread around mid grey, in percent. */\n\
                 \x20 contrast?: number;\n\
                 \x20 /** 0 to 200 (default 100): the chroma's distance from grey, in percent. */\n\
                 \x20 saturation?: number;\n\
                 \x20 /** 0.1 to 10 (default 1): above 1 lifts the mid tones. */\n\
                 \x20 gamma?: number;\n\
                 }}\n\
                 /** Sharpens the luma with an unsharp mask (3×3 Gaussian). */\n\
                 export interface SharpenFilter {{ name: \"sharpen\"; params: SharpenParams; region?: {region} | null; scope?: FilterScope }}\n\
                 export interface SharpenParams {{\n\
                 \x20 /** 0 to 300 (default 100): the detail added back, in percent; 0 leaves the frame alone. */\n\
                 \x20 amount?: number;\n\
                 }}"
            )
        })
    }

    fn from_js(value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
        serde_json::from_value(JsonValue::from_js(value)?).map_err(|e| PropError(format!("filter: {e}")))
    }

    fn to_js<'a>(&self, host: &'a dyn nsh_core::element::JsHost) -> Result<nsh_core::element::JsOwned<'a>, PropError> {
        serde_json::to_value(self).map_err(|e| PropError(e.to_string()))?.to_js(host)
    }
}

/// A plugin's settings, as the user saved them over the manifest's defaults.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingValues(pub serde_json::Map<String, JsonValue>);

impl JsValue for SettingValues {
    fn ts_type(types: &mut TsTypes) -> String {
        types.declare("SettingValues", |_| {
            "/** A plugin's settings, keyed as its manifest's `settings` declares them. */\n\
             export type SettingValues = Record<string, string | number | boolean>;"
                .into()
        })
    }

    fn from_js(value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
        match JsonValue::from_js(value)? {
            JsonValue::Object(map) => Ok(SettingValues(map)),
            _ => Err(PropError("settings are an object".into())),
        }
    }

    fn to_js<'a>(&self, host: &'a dyn nsh_core::element::JsHost) -> Result<nsh_core::element::JsOwned<'a>, PropError> {
        JsonValue::Object(self.0.clone()).to_js(host)
    }
}

/// What the player tells a plugin's engines.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    State(Box<State>),
    Settings(SettingValues),
    Tuned(Service),
    Opened(Opened),
    Stopped,
    RecordingStarted(RecordingFile),
    RecordingStopped(RecordingFile),
    CaptureSaved(Box<CaptureSaved>),
    Caption(Caption),
    /// marin's own settings changed (`Marin.appSettings()`).
    AppSettings(JsonValue),
    /// Another engine of the same plugin posted it (`Marin.postMessage`).
    Message(JsonValue),
}

impl Event {
    /// Its name in `Marin.on(name, ...)`.
    pub fn name(&self) -> &'static str {
        match self {
            Event::State(_) => "state",
            Event::Settings(_) => "settings",
            Event::Tuned(_) => "tuned",
            Event::Opened(_) => "opened",
            Event::Stopped => "stopped",
            Event::RecordingStarted(_) => "recordingStarted",
            Event::RecordingStopped(_) => "recordingStopped",
            Event::CaptureSaved(_) => "captureSaved",
            Event::Caption(_) => "caption",
            Event::AppSettings(_) => "appSettings",
            Event::Message(_) => "message",
        }
    }

    /// A state event: a newer one replaces one still queued.
    pub fn coalesces(&self) -> bool {
        matches!(self, Event::State(_) | Event::Settings(_) | Event::AppSettings(_))
    }

    /// Its payload, as the listener gets it.
    pub fn data(&self) -> JsonValue {
        let value = match self {
            Event::State(v) => serde_json::to_value(v),
            Event::Settings(v) => Ok(JsonValue::Object(v.0.clone())),
            Event::Tuned(v) => serde_json::to_value(v),
            Event::Opened(v) => serde_json::to_value(v),
            Event::Stopped => Ok(JsonValue::Null),
            Event::RecordingStarted(v) | Event::RecordingStopped(v) => serde_json::to_value(v),
            Event::CaptureSaved(v) => serde_json::to_value(v),
            Event::Caption(v) => serde_json::to_value(v),
            Event::AppSettings(v) | Event::Message(v) => Ok(v.clone()),
        };
        value.unwrap_or_default()
    }
}

/// A callback result that may be a promise (`T | Promise<T>` in TypeScript).
pub struct MaybeAsync<T>(pub T);

impl<T: JsValue> nsh_core::element::CallbackRet for MaybeAsync<T> {
    fn ts_type(types: &mut TsTypes) -> String {
        let t = T::ts_type(types);
        format!("{t} | Promise<{t}>")
    }

    fn from_js(value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
        T::from_js(value).map(MaybeAsync)
    }
}

/// A callback that returns nothing or a promise of nothing.
pub struct Settles;

impl nsh_core::element::CallbackRet for Settles {
    fn ts_type(_types: &mut TsTypes) -> String {
        "void | Promise<void>".into()
    }

    fn from_js(_value: nsh_core::element::JsIn<'_>) -> Result<Self, PropError> {
        Ok(Settles)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Action, RecordingSource};

    #[test]
    fn play_recording_takes_new_window_and_leaves_it_out_when_false() {
        let new = json!({ "type": "playRecording", "source": "konomitv", "id": "3", "newWindow": true });
        let action: Action = serde_json::from_value(new.clone()).unwrap();
        assert_eq!(action, Action::PlayRecording { source: RecordingSource::Konomitv, id: "3".into(), new_window: true });
        assert_eq!(serde_json::to_value(&action).unwrap(), new);

        let here = json!({ "type": "playRecording", "source": "epgstation", "id": "12" });
        let action: Action = serde_json::from_value(here.clone()).unwrap();
        assert_eq!(action, Action::PlayRecording { source: RecordingSource::Epgstation, id: "12".into(), new_window: false });
        assert_eq!(serde_json::to_value(&action).unwrap(), here);
    }
}
