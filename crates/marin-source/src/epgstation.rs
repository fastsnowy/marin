//! EPGStation v2 REST API. Program ids are Mirakurun's, so reservations need no id mapping.

use std::collections::{BTreeMap, HashMap};

use marin_core::title::{extract_episode, extract_series_title};
use serde_json::{Value, json};

use crate::{ProgramId, ServiceItemId};
use crate::recorder::{
    RecordedProgram, RecorderClient, RecorderError, RecorderInfo, RecorderKind, Reservation, array,
    decode, int, string, string_map, with_json,
};

pub(crate) async fn probe(client: &RecorderClient) -> Result<RecorderInfo, RecorderError> {
    let version = match client.get_json(client.endpoint(&["api", "version"])).await {
        Ok(v) => string(&v, "version").unwrap_or_else(|| "unknown".into()),
        // Builds without /api/version still answer /api/config.
        Err(RecorderError::Status(404, _)) => {
            client.get_json(client.endpoint(&["api", "config"])).await?;
            "unknown".into()
        }
        Err(e) => return Err(e),
    };
    Ok(RecorderInfo {
        kind: RecorderKind::EpgStation,
        version,
        can_reserve: true,
        has_chapters: false,
    })
}

const RESERVES_PAGE_LIMIT: usize = 300;
const RESERVES_MAX_PAGES: usize = 20;

pub(crate) async fn reserves(client: &RecorderClient) -> Result<Vec<Reservation>, RecorderError> {
    let channels = channel_names(client).await;
    let mut out = Vec::new();
    let mut offset = 0usize;
    for _ in 0..RESERVES_MAX_PAGES {
        let mut url = client.endpoint(&["api", "reserves"]);
        url.query_pairs_mut()
            .append_pair("isHalfWidth", "true")
            .append_pair("limit", &RESERVES_PAGE_LIMIT.to_string());
        if offset > 0 {
            url.query_pairs_mut()
                .append_pair("offset", &offset.to_string());
        }
        let body = client.get_json(url.clone()).await?;
        let items = array(&body, "reserves", &url)?;
        if items.is_empty() {
            break;
        }
        out.extend(items.iter().filter_map(|item| parse_reserve(item, &channels)));
        offset += items.len();
        let total = int(&body, "total")
            .and_then(|t| usize::try_from(t).ok())
            .unwrap_or(offset);
        if offset >= total || items.len() < RESERVES_PAGE_LIMIT {
            break;
        }
    }
    Ok(out)
}

pub(crate) async fn add_reserve(
    client: &RecorderClient,
    program_id: ProgramId,
) -> Result<Reservation, RecorderError> {
    let url = client.endpoint(&["api", "reserves"]);
    let request = with_json(
        client.http_client().post(url.clone()),
        &json!({ "programId": program_id.0, "allowEndLack": true }),
    );
    let body = decode(&url, &client.send(request).await?)?;
    let id = string(&body, "reserveId")
        .ok_or_else(|| RecorderError::Decode(format!("{url}: no `reserveId`")))?;

    // The POST answers only the id; fetch the rest, but the reservation exists either way.
    let mut detail_url = client.endpoint(&["api", "reserves", &id]);
    detail_url
        .query_pairs_mut()
        .append_pair("isHalfWidth", "true");
    if let Ok(detail) = client.get_json(detail_url).await {
        let channels = channel_names(client).await;
        if let Some(reservation) = parse_reserve(&detail, &channels) {
            return Ok(reservation);
        }
    }
    Ok(Reservation {
        id,
        program_id: Some(program_id),
        service_id: Some(ServiceItemId(program_id.0 / 100_000)),
        channel_name: String::new(),
        title: String::new(),
        start_at: 0,
        end_at: 0,
        is_rule: false,
    })
}

pub(crate) async fn delete_reserve(
    client: &RecorderClient,
    reserve_id: &str,
) -> Result<(), RecorderError> {
    let url = client.endpoint(&["api", "reserves", reserve_id]);
    client.send(client.http_client().delete(url)).await?;
    Ok(())
}

pub(crate) async fn recorded(
    client: &RecorderClient,
    limit: usize,
    offset: usize,
) -> Result<Vec<RecordedProgram>, RecorderError> {
    let mut url = client.endpoint(&["api", "recorded"]);
    url.query_pairs_mut()
        .append_pair("isHalfWidth", "true")
        .append_pair("limit", &limit.to_string())
        .append_pair("offset", &offset.to_string());
    let body = client.get_json(url.clone()).await?;
    let channels = channel_names(client).await;
    Ok(array(&body, "records", &url)?
        .iter()
        .filter_map(|item| parse_recorded(client, item, &channels))
        .collect())
}

pub(crate) async fn recorded_program(
    client: &RecorderClient,
    id: &str,
) -> Result<RecordedProgram, RecorderError> {
    let mut url = client.endpoint(&["api", "recorded", id]);
    url.query_pairs_mut().append_pair("isHalfWidth", "true");
    let body = client.get_json(url.clone()).await?;
    let channels = channel_names(client).await;
    parse_recorded(client, &body, &channels)
        .ok_or_else(|| RecorderError::Decode(format!("{url}: not a recorded program")))
}

/// Channel id -> display name from `/api/channels`. Best effort: reservations and recordings only
/// carry `channelId`, and a missing name is not worth failing the list for.
async fn channel_names(client: &RecorderClient) -> HashMap<String, String> {
    let Ok(Value::Array(channels)) = client.get_json(client.endpoint(&["api", "channels"])).await
    else {
        return HashMap::new();
    };
    channels
        .iter()
        .filter_map(|c| {
            let name = string(c, "halfWidthName").or_else(|| string(c, "name"))?;
            Some((string(c, "id")?, name))
        })
        .collect()
}

fn channel_name(item: &Value, channels: &HashMap<String, String>) -> Option<String> {
    channels.get(&string(item, "channelId")?).cloned()
}

fn parse_reserve(item: &Value, channels: &HashMap<String, String>) -> Option<Reservation> {
    let program_id = int(item, "programId")
        .and_then(|id| u64::try_from(id).ok())
        .filter(|&id| id >= 100_000)
        .map(ProgramId);
    let service_id = program_id
        .map(|id| ServiceItemId(id.0 / 100_000))
        .or_else(|| {
            int(item, "channelId")
                .and_then(|id| u64::try_from(id).ok())
                .filter(|&id| id >= 100_000)
                .map(ServiceItemId)
        });
    Some(Reservation {
        id: string(item, "id").or_else(|| string(item, "reserveId"))?,
        program_id,
        service_id,
        channel_name: channel_name(item, channels).unwrap_or_default(),
        title: string(item, "name").unwrap_or_default(),
        start_at: int(item, "startAt").unwrap_or(0),
        end_at: int(item, "endAt").unwrap_or(0),
        is_rule: item.get("ruleId").is_some_and(|r| !r.is_null()),
    })
}

fn parse_recorded(
    client: &RecorderClient,
    item: &Value,
    channels: &HashMap<String, String>,
) -> Option<RecordedProgram> {
    let id = string(item, "id")?;
    let title = string(item, "name").unwrap_or_default();
    let files = item
        .get("videoFiles")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let ts = files.iter().find(|f| {
        f.get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("ts"))
    });
    let file = ts.or(files.first());
    let stream_url = file
        .and_then(|f| string(f, "id"))
        .map(|file_id| client.endpoint(&["api", "videos", &file_id]).to_string())
        .unwrap_or_default();
    let thumbnail_url = item
        .get("thumbnails")
        .and_then(Value::as_array)
        .and_then(|t| t.first())
        .and_then(|t| match t {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) => Some(s.clone()),
            _ => None,
        })
        .map(|thumb| client.endpoint(&["api", "thumbnails", &thumb]).to_string());
    let start_at = int(item, "startAt").unwrap_or(0);
    let end_at = int(item, "endAt").unwrap_or(start_at);
    Some(RecordedProgram {
        series_title: extract_series_title(&title),
        episode: extract_episode(&title),
        description: string(item, "description"),
        extended: item.get("extended").and_then(parse_extended),
        channel_name: channel_name(item, channels),
        start_at,
        duration_ms: u64::try_from(end_at - start_at).unwrap_or(0),
        size_bytes: file
            .and_then(|f| int(f, "size"))
            .and_then(|s| u64::try_from(s).ok()),
        stream_url,
        is_mpeg_ts: ts.is_some(),
        thumbnail_url,
        chapters: Vec::new(),
        backend: RecorderKind::EpgStation,
        id,
        title,
    })
}

/// EPGStation flattens Mirakurun's extended map into one string of `◇heading\nbody` blocks; an
/// object (older builds) is taken as is. Text without headings goes under `詳細`.
fn parse_extended(value: &Value) -> Option<BTreeMap<String, String>> {
    let text = match value {
        Value::String(s) => s.trim(),
        other => return string_map(other),
    };
    if text.is_empty() {
        return None;
    }
    let mut map = BTreeMap::new();
    let mut heading: Option<String> = None;
    let mut body = String::new();
    let mut flush = |heading: &Option<String>, body: &mut String| {
        let text = body.trim();
        if !text.is_empty() {
            let key = heading.clone().unwrap_or_else(|| "詳細".into());
            map.insert(key, text.to_owned());
        }
        body.clear();
    };
    for line in text.lines() {
        if let Some(h) = line.strip_prefix('◇') {
            flush(&heading, &mut body);
            heading = Some(h.trim().to_owned());
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    flush(&heading, &mut body);
    (!map.is_empty()).then_some(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_string_splits_on_headings() {
        let map = parse_extended(&json!("◇番組内容\n灯台の話\n◇出演者\nマリン\nほか")).unwrap();
        assert_eq!(map["番組内容"], "灯台の話");
        assert_eq!(map["出演者"], "マリン\nほか");
        let plain = parse_extended(&json!("ただの説明")).unwrap();
        assert_eq!(plain["詳細"], "ただの説明");
        assert_eq!(parse_extended(&json!({"a": "b"})).unwrap()["a"], "b");
        assert!(parse_extended(&json!("")).is_none());
    }
}
