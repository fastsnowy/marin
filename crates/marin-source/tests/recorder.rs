//! EPGStation / KonomiTV clients and the HTTP Range reader against local mock HTTP servers.

use std::sync::{Arc, Mutex};

use marin_core::chapter::ChapterKind;
use marin_source::range_stream::CHUNK_SIZE;
use marin_source::{HttpRangeReader, ProgramId, RecorderClient, RecorderError, RecorderKind};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone)]
struct Request {
    method: String,
    /// Path without the query.
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn json_response(status: u16, body: Value) -> Response {
    Response {
        status,
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: body.to_string().into_bytes(),
    }
}

fn empty(status: u16) -> Response {
    Response {
        status,
        headers: vec![],
        body: vec![],
    }
}

type Handler = dyn Fn(&Request) -> Response + Send + Sync;

struct Mock {
    base: String,
    log: Arc<Mutex<Vec<Request>>>,
}

impl Mock {
    fn requests(&self) -> Vec<Request> {
        self.log.lock().unwrap().clone()
    }

    fn find(&self, method: &str, path: &str) -> Request {
        self.requests()
            .into_iter()
            .find(|r| r.method == method && r.path == path)
            .unwrap_or_else(|| panic!("no {method} {path} in {:?}", self.requests()))
    }
}

/// A minimal HTTP/1.1 server: one request per connection, `Connection: close`.
async fn serve(handler: impl Fn(&Request) -> Response + Send + Sync + 'static) -> Mock {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let handler: Arc<Handler> = Arc::new(handler);
    let server_log = log.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let handler = handler.clone();
            let log = server_log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let head_end = loop {
                    let mut chunk = [0u8; 4096];
                    let n = socket.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.split("\r\n");
                let mut start = lines.next().unwrap().split(' ');
                let method = start.next().unwrap().to_owned();
                let target = start.next().unwrap().to_owned();
                let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                let headers: Vec<(String, String)> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
                    .collect();
                let content_length: usize = headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                    .map_or(0, |(_, v)| v.parse().unwrap());
                let mut body = buf[head_end + 4..].to_vec();
                while body.len() < content_length {
                    let mut chunk = [0u8; 4096];
                    let n = socket.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..n]);
                }
                let request = Request {
                    method,
                    path: path.to_owned(),
                    query: query.to_owned(),
                    headers,
                    body,
                };
                let response = handler(&request);
                let is_head = request.method == "HEAD";
                log.lock().unwrap().push(request);

                let mut out = format!("HTTP/1.1 {} Mock\r\nConnection: close\r\n", response.status);
                let has_length = response
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
                if !has_length {
                    out.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
                }
                for (k, v) in &response.headers {
                    out.push_str(&format!("{k}: {v}\r\n"));
                }
                out.push_str("\r\n");
                let mut bytes = out.into_bytes();
                if !is_head {
                    bytes.extend_from_slice(&response.body);
                }
                let _ = socket.write_all(&bytes).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    Mock { base, log }
}

const MARIN_PROGRAM: ProgramId = ProgramId(32736 * 10_000_000_000 + 1024 * 100_000 + 11718);

// ---------------------------------------------------------------- EPGStation

fn epgstation_handler(request: &Request) -> Response {
    let reserve = |id: &str, id_value: Value, rule: Value| {
        json!({
            id: id_value,
            "programId": MARIN_PROGRAM.0,
            "ruleId": rule,
            "channelId": 3_273_601_024u64,
            "name": "[新]灯台守のマリン #01「はじまりの光」[字]",
            "startAt": 1_796_558_400_000i64,
            "endAt": 1_796_560_200_000i64,
        })
    };
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/api/version") => json_response(200, json!({ "version": "2.10.0" })),
        ("GET", "/api/channels") => json_response(
            200,
            json!([{ "id": 3_273_601_024u64, "name": "ＮＨＫ総合１・東京", "halfWidthName": "NHK総合1・東京" }]),
        ),
        ("GET", "/api/reserves") => json_response(
            200,
            json!({
                "reserves": [reserve("id", json!(1), Value::Null), reserve("reserveId", json!("2"), json!(5)), { "name": "no id" }],
                "total": 3,
            }),
        ),
        ("POST", "/api/reserves") => json_response(201, json!({ "reserveId": 9 })),
        ("GET", "/api/reserves/9") => json_response(200, reserve("id", json!(9), Value::Null)),
        ("DELETE", "/api/reserves/1") => empty(200),
        ("GET", "/api/recorded/101") => json_response(
            200,
            json!({
                "id": 101,
                "name": "アニメ テスト作品 第12話[終]",
                "startAt": 1_796_000_000_000i64,
                "endAt": 1_796_001_440_000i64,
                "videoFiles": [{ "id": 12, "name": "TS", "type": "ts", "size": 300 }],
            }),
        ),
        ("GET", "/api/recorded") => json_response(
            200,
            json!({
                "records": [
                    {
                        "id": 100,
                        "channelId": 3_273_601_024u64,
                        "name": "[新]灯台守のマリン #01「はじまりの光」[字]",
                        "description": "灯台の話",
                        "extended": "◇番組内容\n灯台守の少女の物語\n◇出演者\nマリン",
                        "startAt": 1_796_558_400_000i64,
                        "endAt": 1_796_560_200_000i64,
                        "thumbnails": [7],
                        "videoFiles": [
                            { "id": 11, "name": "MP4", "type": "encoded", "size": 100 },
                            { "id": 10, "name": "TS", "type": "TS", "size": 5_000_000 },
                        ],
                    },
                    {
                        "id": 101,
                        "name": "アニメ テスト作品 第12話[終]",
                        "startAt": 1_796_000_000_000i64,
                        "endAt": 1_796_001_440_000i64,
                        "thumbnails": [],
                        "videoFiles": [{ "id": 12, "name": "MP4", "type": "encoded", "size": 300 }],
                    },
                    { "id": 102, "name": "録画中", "startAt": 0, "endAt": 0 },
                ],
                "total": 3,
            }),
        ),
        _ => empty(404),
    }
}

#[tokio::test]
async fn epgstation_probe_reports_version_and_falls_back_to_config() {
    let mock = serve(epgstation_handler).await;
    let client =
        RecorderClient::new(RecorderKind::EpgStation, &format!("{}/api/", mock.base)).unwrap();
    assert_eq!(client.base_url().as_str(), format!("{}/", mock.base));
    let info = client.probe().await.unwrap();
    assert_eq!(info.kind, RecorderKind::EpgStation);
    assert_eq!(info.version, "2.10.0");
    assert!(info.can_reserve);
    assert!(!info.has_chapters);

    let old = serve(|r| match r.path.as_str() {
        "/api/config" => json_response(200, json!({ "enableEncode": false })),
        _ => empty(404),
    })
    .await;
    let client = RecorderClient::new(RecorderKind::EpgStation, &old.base).unwrap();
    assert_eq!(client.probe().await.unwrap().version, "unknown");

    let locked = serve(|_| empty(401)).await;
    let client = RecorderClient::new(RecorderKind::EpgStation, &locked.base).unwrap();
    assert_eq!(client.probe().await, Err(RecorderError::AuthRequired));
}

#[tokio::test]
async fn epgstation_reserves_add_and_delete() {
    let mock = serve(epgstation_handler).await;
    let client = RecorderClient::new(RecorderKind::EpgStation, &mock.base).unwrap();

    let reserves = client.reserves().await.unwrap();
    assert_eq!(reserves.len(), 2, "the item without an id is skipped");
    assert_eq!(reserves[0].id, "1");
    assert_eq!(reserves[0].program_id, Some(MARIN_PROGRAM));
    assert_eq!(reserves[0].channel_name, "NHK総合1・東京");
    assert_eq!(reserves[0].start_at, 1_796_558_400_000);
    assert_eq!(reserves[0].end_at, 1_796_560_200_000);
    assert!(!reserves[0].is_rule);
    assert_eq!(reserves[1].id, "2");
    assert!(reserves[1].is_rule);
    let list = mock.find("GET", "/api/reserves");
    assert!(list.query.contains("isHalfWidth=true") && list.query.contains("limit=300"));

    let added = client.add_reserve(MARIN_PROGRAM).await.unwrap();
    assert_eq!(added.id, "9");
    assert_eq!(added.title, "[新]灯台守のマリン #01「はじまりの光」[字]");
    let post = mock.find("POST", "/api/reserves");
    assert_eq!(post.header("content-type"), Some("application/json"));
    assert_eq!(
        post.json(),
        json!({ "programId": MARIN_PROGRAM.0, "allowEndLack": true })
    );

    client.delete_reserve("1").await.unwrap();
    mock.find("DELETE", "/api/reserves/1");
    assert!(matches!(
        client.delete_reserve("404").await,
        Err(RecorderError::Status(404, _))
    ));
}

#[tokio::test]
async fn epgstation_reserves_paginates_beyond_300_items() {
    let paged = serve(|r| {
        if r.path == "/api/channels" {
            return json_response(200, json!([]));
        }
        if r.path == "/api/reserves" {
            let offset: usize = r
                .query
                .split('&')
                .find_map(|kv| kv.strip_prefix("offset="))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let items: Vec<Value> = if offset == 0 {
                (0..300)
                    .map(|i| json!({ "id": i + 1, "channelId": 3_273_601_024u64, "name": format!("p{i}"), "startAt": 1000, "endAt": 2000 }))
                    .collect()
            } else {
                (300..305)
                    .map(|i| json!({ "id": i + 1, "channelId": 3_273_601_024u64, "name": format!("p{i}"), "startAt": 1000, "endAt": 2000 }))
                    .collect()
            };
            return json_response(200, json!({ "reserves": items, "total": 305 }));
        }
        empty(404)
    })
    .await;
    let paged_client = RecorderClient::new(RecorderKind::EpgStation, &paged.base).unwrap();
    let all = paged_client.reserves().await.unwrap();
    assert_eq!(all.len(), 305);
    assert_eq!(all[304].id, "305");
    assert_eq!(all[304].service_id, Some(marin_source::ServiceItemId(3_273_601_024)));

    // Servers that cap page size below 300 continue paginating until `total` is reached.
    let capped = serve(|r| {
        if r.path == "/api/channels" {
            return json_response(200, json!([]));
        }
        if r.path == "/api/reserves" {
            let offset: usize = r
                .query
                .split('&')
                .find_map(|kv| kv.strip_prefix("offset="))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let end = (offset + 2).min(5);
            let items: Vec<Value> = (offset..end)
                .map(|i| json!({ "id": i + 1, "channelId": 3_273_601_024u64, "name": format!("c{i}"), "startAt": 1000, "endAt": 2000 }))
                .collect();
            return json_response(200, json!({ "reserves": items, "total": 5 }));
        }
        empty(404)
    })
    .await;
    let capped_client = RecorderClient::new(RecorderKind::EpgStation, &capped.base).unwrap();
    let capped_all = capped_client.reserves().await.unwrap();
    assert_eq!(capped_all.len(), 5);
    assert_eq!(capped_all[4].id, "5");
}

#[tokio::test]
async fn epgstation_recorded_prefers_the_ts_file() {
    let mock = serve(epgstation_handler).await;
    let client = RecorderClient::new(RecorderKind::EpgStation, &mock.base).unwrap();
    let recorded = client.recorded(20, 40).await.unwrap();
    let query = mock.find("GET", "/api/recorded").query;
    assert!(
        query.contains("isHalfWidth=true")
            && query.contains("limit=20")
            && query.contains("offset=40")
    );
    assert_eq!(recorded.len(), 3);

    let marin = &recorded[0];
    assert_eq!(marin.id, "100");
    assert_eq!(marin.series_title, "灯台守のマリン");
    assert_eq!(marin.episode.as_deref(), Some("#01「はじまりの光」"));
    assert_eq!(marin.stream_url, format!("{}/api/videos/10", mock.base));
    assert!(marin.is_mpeg_ts);
    assert_eq!(marin.size_bytes, Some(5_000_000));
    assert_eq!(
        marin.thumbnail_url.as_deref(),
        Some(format!("{}/api/thumbnails/7", mock.base).as_str())
    );
    assert_eq!(marin.duration_ms, 1_800_000);
    assert_eq!(marin.channel_name.as_deref(), Some("NHK総合1・東京"));
    assert_eq!(marin.description.as_deref(), Some("灯台の話"));
    let extended = marin.extended.as_ref().unwrap();
    assert_eq!(extended["番組内容"], "灯台守の少女の物語");
    assert_eq!(extended["出演者"], "マリン");
    assert!(marin.chapters.is_empty());
    assert_eq!(marin.backend, RecorderKind::EpgStation);

    let encoded = &recorded[1];
    assert_eq!(encoded.series_title, "アニメ テスト作品");
    assert_eq!(encoded.stream_url, format!("{}/api/videos/12", mock.base));
    assert!(!encoded.is_mpeg_ts);
    assert_eq!(encoded.thumbnail_url, None);
    assert_eq!(encoded.channel_name, None);

    assert_eq!(recorded[2].stream_url, "");
    assert!(!recorded[2].is_mpeg_ts);
}

// ---------------------------------------------------------------- KonomiTV

fn konomitv_video(id: u64) -> Value {
    json!({
        "id": id,
        "title": format!("[新]灯台守のマリン #{id:02}「はじまりの光」[字]"),
        "description": "灯台の話",
        "detail": { "番組内容": "灯台守の少女の物語", "出演者": "マリン" },
        "start_time": "2026-12-06T21:00:00+09:00",
        "end_time": "2026-12-06T21:30:00+09:00",
        "duration": 1800.0,
        "channel": { "id": "NID32736-SID1024", "name": "NHK総合1・東京" },
        "recorded_video": {
            "id": id,
            "file_size": 2_000_000_000u64,
            "duration": 1800.2,
            "container_format": "MPEG-TS",
            "cm_sections": [
                { "start_time": 0.0, "end_time": 15.0 },
                { "start_time": 600.5, "end_time": 690.0 },
                { "start_time": 1790.0, "end_time": 1900.0 },
            ],
        },
    })
}

const KONOMI_TOTAL: u64 = 5;
const KONOMI_PAGE: u64 = 2;

fn konomitv_reservation() -> Value {
    json!({
        "id": 3,
        "channel": { "name": "NHK総合1・東京" },
        "program": {
            "id": "NID32736-SID1024-EID11718",
            "title": "[新]灯台守のマリン #01",
            "start_time": "2026-12-06T21:00:00+09:00",
            "end_time": "2026-12-06T21:30:00+09:00",
        },
        "is_recording_in_progress": false,
        "comment": "EPG自動予約(灯台)",
    })
}

/// KonomiTV with reservations only under `reservations_root`, answering `reservations_status`
/// there when it is not 200.
fn konomitv_handler(
    reservations_root: &'static str,
    reservations_status: u16,
) -> impl Fn(&Request) -> Response + Send + Sync + 'static {
    move |request| {
        let path = request.path.as_str();
        if let Some(rest) = path.strip_prefix(reservations_root) {
            if reservations_status != 200 {
                return json_response(reservations_status, json!({ "detail": "nope" }));
            }
            return match (request.method.as_str(), rest) {
                ("GET", "") => json_response(
                    200,
                    json!({ "total": 1, "reservations": [konomitv_reservation()] }),
                ),
                ("POST", "") => empty(201),
                ("DELETE", "/3") => empty(200),
                _ => json_response(
                    404,
                    json!({ "detail": "Specified reservation was not found" }),
                ),
            };
        }
        match (request.method.as_str(), path) {
            ("GET", "/api/version") => json_response(
                200,
                json!({ "version": "0.13.0", "latest_version": "0.13.0", "backend": "EDCB", "encoder": "FFmpeg" }),
            ),
            ("GET", "/api/videos") => {
                let page: u64 = request
                    .query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("page="))
                    .unwrap()
                    .parse()
                    .unwrap();
                assert!(request.query.contains("order=desc"));
                // Newest first: ids 5, 4, 3, 2, 1.
                let first = (page - 1) * KONOMI_PAGE;
                let items: Vec<Value> = (first..(first + KONOMI_PAGE).min(KONOMI_TOTAL))
                    .map(|i| konomitv_video(KONOMI_TOTAL - i))
                    .collect();
                json_response(
                    200,
                    json!({ "total": KONOMI_TOTAL, "recorded_programs": items }),
                )
            }
            ("GET", "/api/videos/3") => json_response(200, konomitv_video(3)),
            _ => json_response(404, json!({ "detail": "Not Found" })),
        }
    }
}

#[tokio::test]
async fn epgstation_recorded_program_by_id() {
    let mock = serve(epgstation_handler).await;
    let client = RecorderClient::new(RecorderKind::EpgStation, &mock.base).unwrap();
    let program = client.recorded_program("101").await.unwrap();
    assert!(
        mock.find("GET", "/api/recorded/101")
            .query
            .contains("isHalfWidth=true")
    );
    assert_eq!(program.id, "101");
    assert_eq!(program.stream_url, format!("{}/api/videos/12", mock.base));
    assert!(program.is_mpeg_ts);
    assert!(matches!(
        client.recorded_program("999").await,
        Err(RecorderError::Status(404, _))
    ));
}

#[tokio::test]
async fn konomitv_recorded_program_by_id() {
    let mock = serve(konomitv_handler("/api/recording/reservations", 200)).await;
    let client = RecorderClient::new(RecorderKind::KonomiTv, &mock.base).unwrap();
    let program = client.recorded_program("3").await.unwrap();
    assert_eq!(program.id, "3");
    assert_eq!(program.backend, RecorderKind::KonomiTv);
    assert!(client.recorded_program("99").await.is_err());
}

#[tokio::test]
async fn konomitv_probe_and_recorded_with_cm_chapters() {
    let mock = serve(konomitv_handler("/api/recording/reservations", 200)).await;
    let client = RecorderClient::new(RecorderKind::KonomiTv, &mock.base).unwrap();
    let info = client.probe().await.unwrap();
    assert_eq!(info.kind, RecorderKind::KonomiTv);
    assert_eq!(info.version, "0.13.0");
    assert!(info.can_reserve && info.has_chapters);

    let recorded = client.recorded(3, 1).await.unwrap();
    assert_eq!(
        recorded.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["4", "3", "2"]
    );
    let pages: Vec<String> = mock
        .requests()
        .iter()
        .filter(|r| r.path == "/api/videos")
        .map(|r| r.query.clone())
        .collect();
    assert_eq!(pages.len(), 2, "{pages:?}");

    let p = &recorded[0];
    assert_eq!(p.title, "[新]灯台守のマリン #04「はじまりの光」[字]");
    assert_eq!(p.series_title, "灯台守のマリン");
    assert_eq!(p.episode.as_deref(), Some("#04「はじまりの光」"));
    assert_eq!(p.start_at, 1_796_558_400_000);
    assert_eq!(p.duration_ms, 1_800_000);
    assert_eq!(p.size_bytes, Some(2_000_000_000));
    assert_eq!(p.channel_name.as_deref(), Some("NHK総合1・東京"));
    assert_eq!(p.extended.as_ref().unwrap()["出演者"], "マリン");
    assert_eq!(p.stream_url, format!("{}/api/videos/4/download", mock.base));
    assert_eq!(
        p.thumbnail_url.as_deref(),
        Some(format!("{}/api/videos/4/thumbnail", mock.base).as_str())
    );
    assert!(p.is_mpeg_ts);
    assert_eq!(p.backend, RecorderKind::KonomiTv);
    let chapters: Vec<(u64, Option<u64>, &str, ChapterKind)> = p
        .chapters
        .iter()
        .map(|c| (c.start_ms, c.end_ms, c.title.as_str(), c.kind))
        .collect();
    assert_eq!(
        chapters,
        [
            (0, Some(15_000), "CM 1", ChapterKind::Commercial),
            (15_000, Some(600_500), "本編 1", ChapterKind::Main),
            (600_500, Some(690_000), "CM 2", ChapterKind::Commercial),
            (690_000, Some(1_790_000), "本編 2", ChapterKind::Main),
            (1_790_000, Some(1_800_000), "CM 3", ChapterKind::Commercial),
        ]
    );

    // Tail of the list, past the total.
    let tail = client.recorded(10, 3).await.unwrap();
    assert_eq!(
        tail.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["2", "1"]
    );
    assert!(client.recorded(10, 50).await.unwrap().is_empty());
    assert!(client.recorded(0, 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn konomitv_reservations_on_the_recording_path() {
    let mock = serve(konomitv_handler("/api/recording/reservations", 200)).await;
    let client = RecorderClient::new(RecorderKind::KonomiTv, &mock.base).unwrap();

    let reserves = client.reserves().await.unwrap();
    assert_eq!(reserves.len(), 1);
    let r = &reserves[0];
    assert_eq!(r.id, "3");
    assert_eq!(r.program_id, Some(MARIN_PROGRAM));
    assert_eq!(r.channel_name, "NHK総合1・東京");
    assert_eq!(r.title, "[新]灯台守のマリン #01");
    assert_eq!(
        (r.start_at, r.end_at),
        (1_796_558_400_000, 1_796_560_200_000)
    );
    assert!(r.is_rule);

    let added = client.add_reserve(MARIN_PROGRAM).await.unwrap();
    assert_eq!(added.id, "3");
    let post = mock.find("POST", "/api/recording/reservations");
    assert_eq!(
        post.json(),
        json!({ "program_id": "NID32736-SID1024-EID11718", "record_settings": {} })
    );
    client.delete_reserve("3").await.unwrap();
    mock.find("DELETE", "/api/recording/reservations/3");
}

#[tokio::test]
async fn konomitv_reservations_fall_back_to_the_short_path() {
    let mock = serve(konomitv_handler("/api/reservations", 200)).await;
    let client = RecorderClient::new(RecorderKind::KonomiTv, &mock.base).unwrap();
    assert_eq!(client.reserves().await.unwrap()[0].id, "3");
    client.delete_reserve("3").await.unwrap();
    mock.find("DELETE", "/api/reservations/3");
}

#[tokio::test]
async fn konomitv_reservation_errors_are_classified() {
    for (status, auth) in [(401, true), (403, true), (422, false), (501, false)] {
        let mock = serve(konomitv_handler("/api/recording/reservations", status)).await;
        let client = RecorderClient::new(RecorderKind::KonomiTv, &mock.base).unwrap();
        let err = client.reserves().await.unwrap_err();
        if auth {
            assert_eq!(err, RecorderError::AuthRequired, "{status}");
        } else {
            assert!(
                matches!(err, RecorderError::Unsupported(_)),
                "{status}: {err:?}"
            );
        }
        assert!(client.add_reserve(MARIN_PROGRAM).await.is_err());
    }

    // No reservation API at all (a Mirakurun-backed build without the router).
    let mock = serve(konomitv_handler("/nowhere", 200)).await;
    let client = RecorderClient::new(RecorderKind::KonomiTv, &mock.base).unwrap();
    assert!(matches!(
        client.reserves().await,
        Err(RecorderError::Unsupported(_))
    ));
    assert!(matches!(
        client.delete_reserve("3").await,
        Err(RecorderError::Unsupported(_))
    ));
    assert_eq!(
        mock.requests().iter().filter(|r| r.method == "GET").count(),
        2,
        "both reservation roots are tried"
    );
}

#[tokio::test]
async fn unreachable_recorder_is_a_connect_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let client = RecorderClient::new(RecorderKind::KonomiTv, &format!("http://{addr}")).unwrap();
    assert!(matches!(
        client.probe().await,
        Err(RecorderError::Connect(_))
    ));
}

// ---------------------------------------------------------------- HttpRangeReader

fn payload(len: usize) -> Arc<Vec<u8>> {
    Arc::new((0..len).map(|i| (i * 7 % 251) as u8).collect())
}

/// Serves `data` at `/file.ts` with Range support; HEAD is answered only when `head` is set.
fn range_handler(
    data: Arc<Vec<u8>>,
    head: bool,
) -> impl Fn(&Request) -> Response + Send + Sync + 'static {
    move |request| {
        if request.path != "/file.ts" {
            return empty(404);
        }
        let len = data.len();
        match request.method.as_str() {
            "HEAD" if head => Response {
                status: 200,
                headers: vec![
                    ("Content-Length".into(), len.to_string()),
                    ("Accept-Ranges".into(), "bytes".into()),
                ],
                body: vec![],
            },
            "GET" => {
                let Some(range) = request
                    .header("range")
                    .and_then(|r| r.strip_prefix("bytes="))
                else {
                    return Response {
                        status: 200,
                        headers: vec![],
                        body: data.to_vec(),
                    };
                };
                let (start, end) = range.split_once('-').unwrap();
                let start: usize = start.parse().unwrap();
                let end: usize = end.parse::<usize>().unwrap().min(len - 1);
                Response {
                    status: 206,
                    headers: vec![("Content-Range".into(), format!("bytes {start}-{end}/{len}"))],
                    body: data[start..=end].to_vec(),
                }
            }
            _ => empty(405),
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn http_client() -> reqwest::Client {
    RecorderClient::new(RecorderKind::KonomiTv, "http://127.0.0.1")
        .unwrap()
        .http_client()
        .clone()
}

#[test]
fn range_reader_reads_through_a_chunk_cache() {
    let rt = runtime();
    let data = payload(4 * CHUNK_SIZE as usize + 1234);
    let mock = rt.block_on(serve(range_handler(data.clone(), true)));
    let url = format!("{}/file.ts", mock.base);
    let reader = HttpRangeReader::open(http_client(), rt.handle().clone(), url.clone()).unwrap();
    assert_eq!(reader.len(), data.len() as u64);
    assert!(!reader.is_empty());
    assert_eq!(reader.url(), url);
    assert_eq!(mock.requests()[0].method, "HEAD");
    assert_eq!(reader.fetch_count(), 0);

    let mut buf = vec![0u8; 188];
    assert_eq!(reader.read_at(0, &mut buf).unwrap(), 188);
    assert_eq!(buf, data[..188]);
    assert_eq!(reader.fetch_count(), 1);
    assert_eq!(
        mock.requests().last().unwrap().header("range"),
        Some(format!("bytes=0-{}", CHUNK_SIZE - 1).as_str())
    );

    // Same chunk again: served from the cache.
    let mut buf = vec![0u8; 1000];
    assert_eq!(reader.read_at(100, &mut buf).unwrap(), 1000);
    assert_eq!(buf, data[100..1100]);
    assert_eq!(reader.fetch_count(), 1);

    // Across a chunk boundary: one more chunk.
    let at = CHUNK_SIZE as usize - 10;
    let mut buf = vec![0u8; 20];
    assert_eq!(reader.read_at(at as u64, &mut buf).unwrap(), 20);
    assert_eq!(buf, data[at..at + 20]);
    assert_eq!(reader.fetch_count(), 2);

    // The short last chunk; reads past the end are clamped, then empty.
    let len = data.len();
    let mut buf = vec![0u8; 100];
    assert_eq!(reader.read_at(len as u64 - 5, &mut buf).unwrap(), 5);
    assert_eq!(buf[..5], data[len - 5..]);
    assert_eq!(
        mock.requests().last().unwrap().header("range"),
        Some(format!("bytes={}-{}", 4 * CHUNK_SIZE, len - 1).as_str())
    );
    assert_eq!(reader.read_at(len as u64, &mut buf).unwrap(), 0);
    assert_eq!(reader.read_at(u64::MAX, &mut buf).unwrap(), 0);
    assert_eq!(reader.read_at(0, &mut []).unwrap(), 0);

    // A read spanning the whole file assembles every chunk.
    let mut all = vec![0u8; len + 10];
    assert_eq!(reader.read_at(0, &mut all).unwrap(), len);
    assert_eq!(all[..len], data[..]);
    assert_eq!(
        reader.fetch_count(),
        5,
        "chunks 2 and 3 were the only misses"
    );
}

#[test]
fn range_reader_is_shared_across_threads() {
    let rt = runtime();
    let data = payload(3 * CHUNK_SIZE as usize);
    let mock = rt.block_on(serve(range_handler(data.clone(), true)));
    let reader = Arc::new(
        HttpRangeReader::open(
            http_client(),
            rt.handle().clone(),
            format!("{}/file.ts", mock.base),
        )
        .unwrap(),
    );
    let threads: Vec<_> = (0..4u64)
        .map(|t| {
            let reader = reader.clone();
            let data = data.clone();
            std::thread::spawn(move || {
                for i in 0..20u64 {
                    let at = (t * 997 + i * 65_537) % (data.len() as u64 - 4096);
                    let mut buf = vec![0u8; 4096];
                    assert_eq!(reader.read_at(at, &mut buf).unwrap(), 4096);
                    assert_eq!(buf, data[at as usize..at as usize + 4096]);
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    // At most one fetch per chunk per thread racing on the same miss.
    assert!(reader.fetch_count() <= 3 * 4, "{}", reader.fetch_count());
}

#[test]
fn range_reader_without_head_uses_content_range() {
    let rt = runtime();
    let data = payload(1000);
    let mock = rt.block_on(serve(range_handler(data.clone(), false)));
    let reader = HttpRangeReader::open(
        http_client(),
        rt.handle().clone(),
        format!("{}/file.ts", mock.base),
    )
    .unwrap();
    assert_eq!(reader.len(), 1000);
    let probe = mock.find("GET", "/file.ts");
    assert_eq!(probe.header("range"), Some("bytes=0-0"));
    let mut buf = vec![0u8; 2000];
    assert_eq!(reader.read_at(10, &mut buf).unwrap(), 990);
    assert_eq!(buf[..990], data[10..]);
}

#[test]
fn range_reader_rejects_servers_without_range_support() {
    let rt = runtime();
    let data = payload(1000);
    let mock = rt.block_on(serve(move |r| match r.method.as_str() {
        "HEAD" => Response {
            status: 200,
            headers: vec![("Content-Length".into(), "1000".into())],
            body: vec![],
        },
        _ => Response {
            status: 200,
            headers: vec![],
            body: data.to_vec(),
        },
    }));
    let reader = HttpRangeReader::open(
        http_client(),
        rt.handle().clone(),
        format!("{}/file.ts", mock.base),
    )
    .unwrap();
    let err = reader.read_at(0, &mut [0u8; 10]).unwrap_err();
    assert!(
        err.to_string().contains("ignored the Range request"),
        "{err}"
    );

    let missing = rt.block_on(serve(|_| empty(404)));
    assert!(matches!(
        HttpRangeReader::open(
            http_client(),
            rt.handle().clone(),
            format!("{}/file.ts", missing.base)
        ),
        Err(RecorderError::Status(404, _))
    ));
}
