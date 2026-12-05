//! Shared data types exchanged between the host, capture pipeline, UI, and JS plugins.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgramInfo {
    /// The EPG program name, such as "灯台守のマリン #7「霧の夜に」".
    pub name: Option<String>,
    pub service: Option<String>,
    /// RFC 3339 in JST, from the stream's TOT.
    pub broadcast_time: Option<String>,
}

/// What an enricher adds. Empty fields mean "no opinion".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Enrichment {
    pub work: Option<String>,
    pub episode: Option<String>,
    pub tags: Vec<String>,
}

/// Everything known about a saved capture. Without the `program` permission the
/// host blanks work, episode, tags, program, service and source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureMeta {
    pub work: Option<String>,
    pub episode: Option<String>,
    pub tags: Vec<String>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayItem {
    pub corner: Corner,
    pub text: String,
    pub subtext: Option<String>,
    pub accent_rgba: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelRow {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelView {
    pub title: String,
    pub rows: Vec<PanelRow>,
    pub body: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
            "info" => Some(LogLevel::Info),
            "warn" | "warning" => Some(LogLevel::Warn),
            "error" => Some(LogLevel::Error),
            _ => None,
        }
    }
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
