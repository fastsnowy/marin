//! A fake Mirakurun serving services, programs, tuners, events and a looping TS stream.
//! Wire shapes follow Mirakurun's `api.d.ts` and `src/Mirakurun/api/*`.

pub mod edcb;
mod logo;
pub mod ts;

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;

pub use ts::TsSource;

pub const DEFAULT_CONFIG: &str = include_str!("default.toml");

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub event_interval_ms: u64,
    pub services: Vec<ServiceConfig>,
    pub tuners: Vec<TunerConfig>,
    pub schedule: Vec<SlotConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServiceConfig {
    pub network_id: u16,
    pub service_id: u16,
    pub name: String,
    pub channel_type: String,
    pub channel: String,
    pub remote_control_key_id: Option<u8>,
    /// The service_id of a service in the same network whose events this one simulcasts. Its
    /// programs then carry only a `shared` related item, as a real subchannel's do.
    pub shares: Option<u16>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TunerConfig {
    pub name: String,
    pub types: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AudioConfig {
    pub component_type: u8,
    pub component_tag: u8,
    pub is_main: bool,
    pub sampling_rate: u32,
    pub langs: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SlotConfig {
    pub name: String,
    pub description: String,
    pub minutes: u32,
    pub genre: [u8; 2],
    #[serde(default)]
    pub audios: Vec<AudioConfig>,
}

impl Config {
    pub fn parse(toml_text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(toml_text)
    }

    pub fn default_config() -> Self {
        Self::parse(DEFAULT_CONFIG).expect("bundled default.toml parses")
    }
}

impl ServiceConfig {
    /// Mirakurun's ServiceItemId: networkId * 100000 + serviceId.
    pub fn item_id(&self) -> u64 {
        u64::from(self.network_id) * 100_000 + u64::from(self.service_id)
    }
}

struct AppState {
    config: Config,
    ts: TsSource,
}

pub fn router(config: Config, ts: TsSource) -> Router {
    Router::new()
        .route("/api/services", get(services))
        .route("/api/services/{id}/stream", get(stream))
        .route("/api/services/{id}/logo", get(logo))
        .route("/api/programs", get(programs))
        .route("/api/tuners", get(tuners))
        .route("/api/events/stream", get(events))
        .with_state(Arc::new(AppState { config, ts }))
}

pub async fn serve(listener: TcpListener, app: Router) -> std::io::Result<()> {
    axum::serve(listener, app).await
}

fn service_json((index, s): (usize, &ServiceConfig)) -> Value {
    json!({
        "id": s.item_id(),
        "serviceId": s.service_id,
        "networkId": s.network_id,
        "name": s.name,
        "type": 1,
        "logoId": index,
        "hasLogoData": true,
        "remoteControlKeyId": s.remote_control_key_id,
        "epgReady": true,
        "epgUpdatedAt": now_ms(),
        "channel": { "type": s.channel_type, "channel": s.channel },
    })
}

fn tuner_json(index: usize, t: &TunerConfig) -> Value {
    json!({
        "index": index,
        "name": t.name,
        "types": t.types,
        "command": "fake",
        "pid": null,
        "users": [],
        "isAvailable": true,
        "isRemote": false,
        "isFree": true,
        "isUsing": false,
        "isFault": false,
    })
}

async fn services(State(st): State<Arc<AppState>>) -> impl IntoResponse {
    axum::Json(
        st.config
            .services
            .iter()
            .enumerate()
            .map(service_json)
            .collect::<Vec<_>>(),
    )
}

async fn tuners(State(st): State<Arc<AppState>>) -> impl IntoResponse {
    let list: Vec<_> = st
        .config
        .tuners
        .iter()
        .enumerate()
        .map(|(i, t)| tuner_json(i, t))
        .collect();
    axum::Json(list)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgramQuery {
    network_id: Option<u16>,
    service_id: Option<u16>,
}

async fn programs(
    State(st): State<Arc<AppState>>,
    Query(q): Query<ProgramQuery>,
) -> impl IntoResponse {
    let now = now_ms();
    let list: Vec<Value> = st
        .config
        .services
        .iter()
        .filter(|s| q.network_id.is_none_or(|n| n == s.network_id))
        .filter(|s| q.service_id.is_none_or(|n| n == s.service_id))
        .flat_map(|s| schedule_around(s, &st.config.schedule, now))
        .collect();
    axum::Json(list)
}

const HOUR_MS: u64 = 3_600_000;

/// The schedule repeats from a cycle boundary, so ids and times are stable between requests.
/// Covers two hours before `now` to twelve hours after.
fn schedule_around(s: &ServiceConfig, slots: &[SlotConfig], now: u64) -> Vec<Value> {
    let cycle: u64 = slots.iter().map(|p| u64::from(p.minutes) * 60_000).sum();
    if cycle == 0 {
        return Vec::new();
    }
    let mut start = (now - 2 * HOUR_MS) / cycle * cycle;
    let mut out = Vec::new();
    for slot in slots.iter().cycle() {
        if start >= now + 12 * HOUR_MS {
            break;
        }
        let duration = u64::from(slot.minutes) * 60_000;
        if start + duration > now - 2 * HOUR_MS {
            out.push(program_json(s, slot, start, duration));
        }
        start += duration;
    }
    out
}

fn program_json(s: &ServiceConfig, slot: &SlotConfig, start: u64, duration: u64) -> Value {
    let event_id = (start / 60_000 % 65_535) as u16;
    let id = s.item_id() * 100_000 + u64::from(event_id);
    let [lv1, lv2] = slot.genre;
    let audios = if slot.audios.is_empty() {
        json!([{
            "componentType": 3, "componentTag": 16, "isMain": true,
            "samplingRate": 48000, "langs": ["jpn"]
        }])
    } else {
        json!(slot.audios.iter().map(|a| json!({
            "componentType": a.component_type,
            "componentTag": a.component_tag,
            "isMain": a.is_main,
            "samplingRate": a.sampling_rate,
            "langs": a.langs,
        })).collect::<Vec<_>>())
    };
    let mut program = json!({
        "id": id,
        "eventId": event_id,
        "serviceId": s.service_id,
        "networkId": s.network_id,
        "startAt": start,
        "duration": duration,
        "isFree": true,
        "video": { "type": "mpeg2", "resolution": "1080i", "streamContent": 1, "componentType": 179 },
        "audios": audios,
    });
    let content = match s.shares {
        Some(main) => json!({
            "relatedItems": [{ "type": "shared", "serviceId": main, "eventId": event_id }],
        }),
        None => json!({
            "name": slot.name,
            "description": slot.description,
            "genres": [{ "lv1": lv1, "lv2": lv2, "un1": 15, "un2": 15 }],
            "extended": { "番組内容": slot.description },
        }),
    };
    if let (Value::Object(fields), Value::Object(content)) = (&mut program, content) {
        fields.extend(content);
    }
    program
}

/// `GET /api/services/{id}/logo`: a generated PNG, as Mirakurun serves the logo it received.
async fn logo(State(st): State<Arc<AppState>>, Path(id): Path<u64>) -> Response {
    match st.config.services.iter().position(|s| s.item_id() == id) {
        Some(index) => ([(header::CONTENT_TYPE, "image/png")], logo::png(index)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "code": 404, "reason": "Not Found" })),
        )
            .into_response(),
    }
}

/// `decode` and `X-Mirakurun-Priority` are accepted and ignored: the file is already decoded.
async fn stream(
    State(st): State<Arc<AppState>>,
    Path(id): Path<u64>,
    headers: HeaderMap,
) -> Response {
    if !st.config.services.iter().any(|s| s.item_id() == id) {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "code": 404, "reason": "Not Found" })),
        )
            .into_response();
    }
    let priority = headers
        .get("x-mirakurun-priority")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("0");
    let body = Body::from_stream(st.ts.paced().map(Ok::<_, Infallible>));
    Response::builder()
        .header(header::CONTENT_TYPE, "video/MP2T")
        .header(
            "X-Mirakurun-Tuner-User-ID",
            format!("fake:{id}:p{priority}"),
        )
        .body(body)
        .expect("static headers are valid")
}

/// Same framing as Mirakurun: `[\n`, then `<json>\n,\n` per event. Emits a tuner update
/// every `event_interval_ms`, cycling through the tuners.
async fn events(
    State(st): State<Arc<AppState>>,
    Query(filter): Query<HashMap<String, String>>,
) -> Response {
    let wants = |key: &str, value: &str| filter.get(key).is_none_or(|v| v == value);
    let tick = Duration::from_millis(st.config.event_interval_ms.max(1));
    let tuner_events =
        wants("resource", "tuner") && wants("type", "update") && !st.config.tuners.is_empty();
    let head = futures_util::stream::once(async { "[\n".to_string() });
    let body = futures_util::stream::unfold(0usize, move |i| {
        let st = st.clone();
        async move {
            tokio::time::sleep(tick).await;
            let tuner = &st.config.tuners[i % st.config.tuners.len()];
            let event = json!({
                "resource": "tuner",
                "type": "update",
                "data": tuner_json(i % st.config.tuners.len(), tuner),
                "time": now_ms(),
            });
            Some((format!("{event}\n,\n"), i + 1))
        }
    });
    let body = if tuner_events {
        head.chain(body).boxed()
    } else {
        head.chain(futures_util::stream::pending()).boxed()
    };
    Response::builder()
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from_stream(body.map(Ok::<_, Infallible>)))
        .expect("static headers are valid")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_covers_now_and_is_stable() {
        let cfg = Config::default_config();
        let now = 1_765_000_000_123;
        let a = schedule_around(&cfg.services[0], &cfg.schedule, now);
        let b = schedule_around(&cfg.services[0], &cfg.schedule, now + 1000);
        assert_eq!(a, b);
        let on_air = a.iter().any(|p| {
            let start = p["startAt"].as_u64().unwrap();
            start <= now && now < start + p["duration"].as_u64().unwrap()
        });
        assert!(on_air);
    }
}
