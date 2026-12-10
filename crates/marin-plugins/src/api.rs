//! The values the player and a plugin exchange: event payloads, extension point arguments and
//! results. Each is a plain object in JS (`JsObject`) and in JSON (serde), with the same camel case
//! field names.

use std::collections::BTreeMap;

use nsh_core::JsonValue;
use nsh_core::element::{JsObject, JsValue, PropEnum, PropError, TsTypes};
use serde::{Deserialize, Serialize};

/// What the player is doing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackMode {
    #[default]
    Idle,
    Live,
    File,
}

/// What the player shows now.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlayerState {
    /// Idle, a live service, or a file.
    pub mode: PlaybackMode,
    /// The service (channel) name, empty when nothing is tuned.
    pub service: String,
    /// The title of the programme on air or of the file.
    pub title: String,
    /// Whether playback is paused.
    pub paused: bool,
    /// The playback position in milliseconds.
    pub position_ms: f64,
    /// The length of the file in milliseconds; `null` when live or unknown.
    pub duration_ms: Option<f64>,
    /// Whether a recording is running.
    pub recording: bool,
    /// When the frame on screen went on air, in Unix milliseconds from the stream's TOT; `null`
    /// when the stream has no TOT yet.
    pub broadcast_time_ms: Option<f64>,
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

/// A button a plugin adds to the capture window.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureActionSpec {
    /// Unique within the plugin: 1–64 of `a-z 0-9 . _ -`.
    pub id: String,
    /// The button's text.
    pub label: String,
}

/// The frame selected in the capture window, rendered as a save would render it, handed to a
/// capture action. Nothing is written to the capture folder.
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
    /// When the frame went on air, in Unix milliseconds from the stream's TOT.
    pub broadcast_time_ms: Option<f64>,
    pub program: Option<Program>,
    pub enrichment: Option<Enrichment>,
}

/// A recording started or stopped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PropEnum, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordingState {
    #[default]
    Started,
    Stopped,
}

/// The `recording` event.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
    pub state: RecordingState,
    /// The file being written.
    pub path: String,
    /// Set when it stopped.
    pub duration_ms: Option<f64>,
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

/// The `tune` event: the player switched to a live service.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tune {
    /// The service name.
    pub service: String,
    pub network_id: Option<u32>,
    pub service_id: Option<u32>,
}

/// A command the user runs from the palette or a shortcut.
#[derive(Debug, Clone, Default, PartialEq, JsObject, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandSpec {
    /// Unique within the plugin: 1–64 of `a-z 0-9 . _ -`.
    pub id: String,
    /// Shown in the palette and the shortcut settings.
    pub label: String,
    /// Default shortcuts in marin's keymap syntax (`secondary-shift-h`); the user can change them.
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
    /// A filter marin ships (`delogo`, `color`).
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
                 export type FilterSpec = DelogoFilter | ColorFilter | InvertFilter;\n\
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
                 /** Test filter: inverts the luma of its region. */\n\
                 export interface InvertFilter {{ name: \"invert\"; params?: null; region?: {region} | null; scope?: FilterScope }}"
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
    Player(PlayerState),
    Program(Option<Program>),
    Recording(Recording),
    CaptureSaved(CaptureSaved),
    Tune(Tune),
    Settings(SettingValues),
}

impl Event {
    /// Its name in `Marin.on(name, ...)`.
    pub fn name(&self) -> &'static str {
        match self {
            Event::Player(_) => "player",
            Event::Program(_) => "program",
            Event::Recording(_) => "recording",
            Event::CaptureSaved(_) => "captureSaved",
            Event::Tune(_) => "tune",
            Event::Settings(_) => "settings",
        }
    }

    /// A state event: a newer one replaces one still queued.
    pub fn coalesces(&self) -> bool {
        matches!(self, Event::Player(_) | Event::Program(_) | Event::Settings(_))
    }

    /// Its payload, as the listener gets it.
    pub fn data(&self) -> JsonValue {
        let value = match self {
            Event::Player(v) => serde_json::to_value(v),
            Event::Program(v) => serde_json::to_value(v),
            Event::Recording(v) => serde_json::to_value(v),
            Event::CaptureSaved(v) => serde_json::to_value(v),
            Event::Tune(v) => serde_json::to_value(v),
            Event::Settings(v) => Ok(JsonValue::Object(v.0.clone())),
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
