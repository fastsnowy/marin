//! One client for external recorders (EPGStation v2, KonomiTV): connection probing, recording
//! reservations and recorded programs. Backend-specific requests live in `epgstation` and
//! `konomitv`; this module holds the shared types and HTTP plumbing.

use std::collections::BTreeMap;
use std::time::Duration;

use bytes::Bytes;
use marin_core::chapter::Chapter;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::{ProgramId, ServiceItemId, epgstation, konomitv};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecorderKind {
    #[default]
    None,
    EpgStation,
    KonomiTv,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecorderError {
    #[error("invalid recorder URL: {0}")]
    InvalidUrl(String),
    #[error("cannot reach the recorder: {0}")]
    Connect(String),
    #[error("recorder returned HTTP {0}: {1}")]
    Status(u16, String),
    #[error("unexpected response from the recorder: {0}")]
    Decode(String),
    #[error("not supported by this recorder: {0}")]
    Unsupported(String),
    #[error("the recorder requires authentication")]
    AuthRequired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecorderInfo {
    pub kind: RecorderKind,
    pub version: String,
    /// Whether reservations can be listed and added (KonomiTV only with the EDCB backend).
    pub can_reserve: bool,
    /// Whether recorded programs come with CM chapters.
    pub has_chapters: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    pub id: String,
    /// The Mirakurun program id, which both backends can be mapped to.
    pub program_id: Option<ProgramId>,
    /// The Mirakurun service id (`networkId * 100000 + serviceId`), when the recorder names it.
    #[serde(default)]
    pub service_id: Option<ServiceItemId>,
    pub channel_name: String,
    pub title: String,
    /// Unix time in milliseconds.
    pub start_at: i64,
    /// Unix time in milliseconds.
    pub end_at: i64,
    /// Added by a keyword/rule rather than by hand.
    pub is_rule: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordedProgram {
    pub id: String,
    pub title: String,
    pub series_title: String,
    pub episode: Option<String>,
    pub description: Option<String>,
    pub extended: Option<BTreeMap<String, String>>,
    pub channel_name: Option<String>,
    /// Unix time in milliseconds.
    pub start_at: i64,
    pub duration_ms: u64,
    pub size_bytes: Option<u64>,
    /// Absolute URL of the video file; empty when the recorder has no file for the program.
    pub stream_url: String,
    /// `stream_url` is a raw MPEG-TS that marin's player can play (not an encoded MP4).
    pub is_mpeg_ts: bool,
    pub thumbnail_url: Option<String>,
    pub chapters: Vec<Chapter>,
    pub backend: RecorderKind,
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct RecorderClient {
    kind: RecorderKind,
    base: Url,
    http: reqwest::Client,
}

impl RecorderClient {
    /// `base_url` is the recorder's root (`http://host:8888`); a trailing `/api` is accepted.
    pub fn new(kind: RecorderKind, base_url: &str) -> Result<Self, RecorderError> {
        if kind == RecorderKind::None {
            return Err(RecorderError::Unsupported(
                "no recorder kind selected".into(),
            ));
        }
        let base = normalize_base(base_url)?;
        // ring instead of aws-lc-rs, as in the Mirakurun `Client`.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .user_agent(concat!("marin/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| RecorderError::Connect(e.to_string()))?;
        Ok(Self { kind, base, http })
    }

    pub fn kind(&self) -> RecorderKind {
        self.kind
    }

    /// The normalized root, always ending in `/` and without `/api`.
    pub fn base_url(&self) -> &Url {
        &self.base
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    pub async fn probe(&self) -> Result<RecorderInfo, RecorderError> {
        match self.kind {
            RecorderKind::EpgStation => epgstation::probe(self).await,
            RecorderKind::KonomiTv => konomitv::probe(self).await,
            RecorderKind::None => Err(no_kind()),
        }
    }

    pub async fn reserves(&self) -> Result<Vec<Reservation>, RecorderError> {
        match self.kind {
            RecorderKind::EpgStation => epgstation::reserves(self).await,
            RecorderKind::KonomiTv => konomitv::reserves(self).await,
            RecorderKind::None => Err(no_kind()),
        }
    }

    pub async fn add_reserve(&self, program_id: ProgramId) -> Result<Reservation, RecorderError> {
        match self.kind {
            RecorderKind::EpgStation => epgstation::add_reserve(self, program_id).await,
            RecorderKind::KonomiTv => konomitv::add_reserve(self, program_id).await,
            RecorderKind::None => Err(no_kind()),
        }
    }

    pub async fn delete_reserve(&self, reserve_id: &str) -> Result<(), RecorderError> {
        match self.kind {
            RecorderKind::EpgStation => epgstation::delete_reserve(self, reserve_id).await,
            RecorderKind::KonomiTv => konomitv::delete_reserve(self, reserve_id).await,
            RecorderKind::None => Err(no_kind()),
        }
    }

    /// Recorded programs, newest first.
    pub async fn recorded(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<RecordedProgram>, RecorderError> {
        match self.kind {
            RecorderKind::EpgStation => epgstation::recorded(self, limit, offset).await,
            RecorderKind::KonomiTv => konomitv::recorded(self, limit, offset).await,
            RecorderKind::None => Err(no_kind()),
        }
    }

    /// The recorded program `id`, as `recorded` lists it.
    pub async fn recorded_program(&self, id: &str) -> Result<RecordedProgram, RecorderError> {
        match self.kind {
            RecorderKind::EpgStation => epgstation::recorded_program(self, id).await,
            RecorderKind::KonomiTv => konomitv::recorded_program(self, id).await,
            RecorderKind::None => Err(no_kind()),
        }
    }

    /// `segments` appended to the base as escaped path segments: `["api", "videos", "12"]`.
    pub(crate) fn endpoint(&self, segments: &[&str]) -> Url {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("http base URL has path segments")
            .pop_if_empty()
            .extend(segments);
        url
    }

    /// Sends the request and returns the body of a 2xx response.
    pub(crate) async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<Bytes, RecorderError> {
        let response = request
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|e| RecorderError::Connect(e.to_string()))?;
        let status = response.status();
        let url = response.url().clone();
        let body = response
            .bytes()
            .await
            .map_err(|e| RecorderError::Connect(format!("{url}: {e}")))?;
        if status.is_success() {
            Ok(body)
        } else {
            Err(status_error(status.as_u16(), &url, &body))
        }
    }

    pub(crate) async fn get_json(&self, url: Url) -> Result<Value, RecorderError> {
        let body = self.send(self.http.get(url.clone())).await?;
        decode(&url, &body)
    }
}

fn no_kind() -> RecorderError {
    RecorderError::Unsupported("no recorder kind selected".into())
}

fn normalize_base(input: &str) -> Result<Url, RecorderError> {
    let invalid = |reason: String| RecorderError::InvalidUrl(format!("{input:?}: {reason}"));
    let mut url = Url::parse(input.trim()).map_err(|e| invalid(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid(format!(
            "scheme {} is not http or https",
            url.scheme()
        )));
    }
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix("/api").unwrap_or(path);
    let path = format!("{path}/");
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

pub(crate) fn status_error(status: u16, url: impl std::fmt::Display, body: &[u8]) -> RecorderError {
    if matches!(status, 401 | 403) {
        return RecorderError::AuthRequired;
    }
    let body = String::from_utf8_lossy(body);
    let excerpt: String = body.trim().chars().take(200).collect();
    if excerpt.is_empty() {
        RecorderError::Status(status, url.to_string())
    } else {
        RecorderError::Status(status, format!("{url}: {excerpt}"))
    }
}

/// A JSON request body (reqwest's `json` feature is not enabled).
pub(crate) fn with_json(request: reqwest::RequestBuilder, body: &Value) -> reqwest::RequestBuilder {
    request
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
}

pub(crate) fn decode(url: &Url, body: &[u8]) -> Result<Value, RecorderError> {
    serde_json::from_slice(body).map_err(|e| RecorderError::Decode(format!("{url}: {e}")))
}

/// The array under `key`, or a decode error naming the missing field.
pub(crate) fn array<'a>(
    value: &'a Value,
    key: &str,
    url: &Url,
) -> Result<&'a [Value], RecorderError> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| RecorderError::Decode(format!("{url}: no `{key}` array")))
}

/// A non-empty string field; numbers are stringified so ids work either way.
pub(crate) fn string(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(crate) fn int(value: &Value, key: &str) -> Option<i64> {
    match value.get(key)? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub(crate) fn float(value: &Value, key: &str) -> Option<f64> {
    match value.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A JSON object of strings as a map; non-string values are stringified, nulls dropped.
pub(crate) fn string_map(value: &Value) -> Option<BTreeMap<String, String>> {
    let map: BTreeMap<String, String> = value
        .as_object()?
        .iter()
        .filter_map(|(k, v)| match v {
            Value::String(s) => Some((k.clone(), s.clone())),
            Value::Null => None,
            other => Some((k.clone(), other.to_string())),
        })
        .collect();
    (!map.is_empty()).then_some(map)
}

/// Seconds of a CM section as milliseconds.
pub(crate) fn seconds_to_ms(seconds: f64) -> u64 {
    if seconds.is_finite() && seconds > 0.0 {
        (seconds * 1000.0).round() as u64
    } else {
        0
    }
}

/// Splits a Mirakurun program id into (network, service, event).
pub(crate) fn split_program_id(id: ProgramId) -> (u64, u64, u64) {
    (
        id.0 / 10_000_000_000,
        id.0 / 100_000 % 100_000,
        id.0 % 100_000,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_is_normalized_to_root() {
        for input in [
            "http://h:8888",
            "http://h:8888/",
            "http://h:8888/api",
            "http://h:8888/api/?x=1",
        ] {
            assert_eq!(
                normalize_base(input).unwrap().as_str(),
                "http://h:8888/",
                "{input}"
            );
        }
        assert_eq!(
            normalize_base("https://p/epg/api").unwrap().as_str(),
            "https://p/epg/"
        );
        assert!(matches!(
            normalize_base("ftp://h"),
            Err(RecorderError::InvalidUrl(_))
        ));
        assert!(matches!(
            RecorderClient::new(RecorderKind::None, "http://h"),
            Err(RecorderError::Unsupported(_))
        ));
    }

    #[test]
    fn endpoints_escape_segments() {
        let client = RecorderClient::new(RecorderKind::EpgStation, "http://h/epg").unwrap();
        assert_eq!(
            client.endpoint(&["api", "reserves", "1/2"]).as_str(),
            "http://h/epg/api/reserves/1%2F2"
        );
    }

    #[test]
    fn program_id_splits() {
        assert_eq!(
            split_program_id(ProgramId(32736 * 10_000_000_000 + 1024 * 100_000 + 11718)),
            (32736, 1024, 11718)
        );
    }
}
