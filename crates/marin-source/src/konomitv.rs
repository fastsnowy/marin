//! KonomiTV (FastAPI). Recorded programs carry CM sections, which become chapters. Reservations
//! exist only with the EDCB backend and use `NID{n}-SID{s}-EID{e}` program ids.

use bytes::Bytes;
use marin_core::chapter::chapters_from_cm_sections;
use marin_core::title::{extract_episode, extract_series_title};
use serde_json::{Value, json};
use url::Url;

use crate::{NetworkId, ProgramId, ServiceId, ServiceItemId};
use crate::recorder::{
    RecordedProgram, RecorderClient, RecorderError, RecorderInfo, RecorderKind, Reservation, array,
    decode, float, int, seconds_to_ms, split_program_id, string, string_map, with_json,
};

/// `/api/recording/reservations` is KonomiTV's path; `/api/reservations` covers proxies and forks
/// that expose the shorter one.
const RESERVATION_ROOTS: [&[&str]; 2] = [
    &["api", "recording", "reservations"],
    &["api", "reservations"],
];

pub(crate) async fn probe(client: &RecorderClient) -> Result<RecorderInfo, RecorderError> {
    let body = client
        .get_json(client.endpoint(&["api", "version"]))
        .await?;
    let backend = string(&body, "backend").unwrap_or_default();
    Ok(RecorderInfo {
        kind: RecorderKind::KonomiTv,
        version: string(&body, "version").unwrap_or_else(|| "unknown".into()),
        can_reserve: backend.eq_ignore_ascii_case("EDCB"),
        has_chapters: true,
    })
}

/// `/api/videos` pages by a 1-based `page` of a server-defined size, so the first page fetched
/// also tells the page size; `offset`/`limit` are mapped onto pages from it.
pub(crate) async fn recorded(
    client: &RecorderClient,
    limit: usize,
    offset: usize,
) -> Result<Vec<RecordedProgram>, RecorderError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let (total, first) = videos_page(client, 1).await?;
    let page_size = first.len();
    if page_size == 0 {
        return Ok(Vec::new());
    }
    let mut page = offset / page_size + 1;
    let mut skip = offset % page_size;
    let mut items = if page == 1 {
        first
    } else {
        videos_page(client, page).await?.1
    };
    let mut programs = Vec::with_capacity(limit.min(total));
    while !items.is_empty() {
        programs.extend(
            items
                .iter()
                .skip(skip)
                .filter_map(|item| parse_recorded(client, item))
                .take(limit - programs.len()),
        );
        skip = 0;
        if programs.len() >= limit || page * page_size >= total {
            break;
        }
        page += 1;
        items = videos_page(client, page).await?.1;
    }
    Ok(programs)
}

pub(crate) async fn recorded_program(
    client: &RecorderClient,
    id: &str,
) -> Result<RecordedProgram, RecorderError> {
    let url = client.endpoint(&["api", "videos", id]);
    let body = client.get_json(url.clone()).await?;
    parse_recorded(client, &body)
        .ok_or_else(|| RecorderError::Decode(format!("{url}: not a recorded program")))
}

pub(crate) async fn reserves(client: &RecorderClient) -> Result<Vec<Reservation>, RecorderError> {
    let (url, body) =
        reservation_request(client, None, |url| client.http_client().get(url)).await?;
    let body = decode(&url, &body)?;
    Ok(array(&body, "reservations", &url)?
        .iter()
        .filter_map(parse_reservation)
        .collect())
}

/// KonomiTV answers `201 Created` without the new id, so the reservation is looked up afterwards
/// by program id.
pub(crate) async fn add_reserve(
    client: &RecorderClient,
    program_id: ProgramId,
) -> Result<Reservation, RecorderError> {
    // Every RecordSettings field has a server-side default.
    let payload = json!({
        "program_id": konomitv_program_id(program_id),
        "record_settings": {},
    });
    let (url, body) = reservation_request(client, None, |url| {
        with_json(client.http_client().post(url), &payload)
    })
    .await?;
    if let Some(reservation) = decode(&url, &body)
        .ok()
        .as_ref()
        .and_then(parse_reservation)
    {
        return Ok(reservation);
    }
    reserves(client)
        .await?
        .into_iter()
        .find(|r| r.program_id == Some(program_id))
        .ok_or_else(|| {
            RecorderError::Decode(format!(
                "{url}: reservation for {} accepted but not listed",
                konomitv_program_id(program_id)
            ))
        })
}

pub(crate) async fn delete_reserve(
    client: &RecorderClient,
    reserve_id: &str,
) -> Result<(), RecorderError> {
    reservation_request(client, Some(reserve_id), |url| {
        client.http_client().delete(url)
    })
    .await?;
    Ok(())
}

/// `NID32736-SID1024-EID11718` for a Mirakurun program id.
pub fn konomitv_program_id(id: ProgramId) -> String {
    let (network, service, event) = split_program_id(id);
    format!("NID{network}-SID{service}-EID{event}")
}

/// The Mirakurun program id of a KonomiTV `NID{n}-SID{s}-EID{e}` id. EDCB's `0xFFFF` (`65535`)
/// sentinel marks a time-specified reservation with no event id and returns `None`.
pub fn parse_konomitv_program_id(s: &str) -> Option<ProgramId> {
    let mut parts = s.trim().split('-');
    let mut field = |prefix: &str, max: u64| -> Option<u64> {
        let value: u64 = parts.next()?.strip_prefix(prefix)?.parse().ok()?;
        (value <= max).then_some(value)
    };
    let network = field("NID", 65_535)?;
    let service = field("SID", 65_535)?;
    let event = field("EID", 65_534)?;
    parts.next().is_none().then_some(ProgramId(
        network * 10_000_000_000 + service * 100_000 + event,
    ))
}

/// The Mirakurun service id of a KonomiTV `NID{n}-SID{s}` (or `NID{n}-SID{s}-EID{e}`) id.
pub fn parse_konomitv_service_id(s: &str) -> Option<ServiceItemId> {
    let mut parts = s.trim().split('-');
    let mut field = |prefix: &str| -> Option<u16> {
        parts.next()?.strip_prefix(prefix)?.parse().ok()
    };
    let network = field("NID")?;
    let service = field("SID")?;
    match parts.next() {
        None => {}
        Some(rest) if rest.starts_with("EID") && parts.next().is_none() => {}
        _ => return None,
    }
    Some(ServiceItemId::new(NetworkId(network), ServiceId(service)))
}

/// Unix milliseconds of an ISO 8601 / RFC 3339 date-time (`2026-12-06T21:00:00+09:00`,
/// fractional seconds and `Z` accepted). A missing offset is taken as JST, KonomiTV's zone.
pub fn parse_iso8601_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date, rest) = s.split_at_checked(10)?;
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let rest = rest.strip_prefix(['T', 't', ' '])?;
    let zone_at = rest.find(['Z', 'z', '+', '-']).unwrap_or(rest.len());
    let (time, zone) = rest.split_at(zone_at);
    let mut time = time.split(':');
    let hour: i64 = time.next()?.parse().ok()?;
    let minute: i64 = time.next()?.parse().ok()?;
    let (second, millis) = match time.next() {
        Some(sec) => {
            let (whole, frac) = sec.split_once('.').unwrap_or((sec, ""));
            if !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let millis = format!("{frac:0<3}")[..3].parse::<i64>().ok()?;
            (whole.parse::<i64>().ok()?, millis)
        }
        None => (0, 0),
    };
    if time.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let offset_s = match zone {
        "" => 9 * 3600,
        "Z" | "z" => 0,
        _ => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let digits: String = zone[1..].chars().filter(|c| *c != ':').collect();
            if digits.len() != 2 && digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let hours: i64 = digits[..2].parse().ok()?;
            let minutes: i64 = digits.get(2..).map_or(Ok(0), str::parse).ok()?;
            sign * (hours * 3600 + minutes * 60)
        }
    };
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset_s;
    Some(seconds * 1000 + millis)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

async fn videos_page(
    client: &RecorderClient,
    page: usize,
) -> Result<(usize, Vec<Value>), RecorderError> {
    let mut url = client.endpoint(&["api", "videos"]);
    url.query_pairs_mut()
        .append_pair("order", "desc")
        .append_pair("page", &page.to_string());
    let body = client.get_json(url.clone()).await?;
    let items = array(&body, "recorded_programs", &url)?.to_vec();
    let total = int(&body, "total")
        .and_then(|t| usize::try_from(t).ok())
        .unwrap_or(items.len());
    Ok((total, items))
}

/// Sends to the first reservation root that exists. 401/403 is `AuthRequired`; 404 everywhere,
/// 422 and 501 are `Unsupported` (no EDCB backend, or a payload this server does not take).
async fn reservation_request(
    client: &RecorderClient,
    id: Option<&str>,
    build: impl Fn(Url) -> reqwest::RequestBuilder,
) -> Result<(Url, Bytes), RecorderError> {
    let mut not_found = String::new();
    for root in RESERVATION_ROOTS {
        let mut segments = root.to_vec();
        segments.extend(id);
        let url = client.endpoint(&segments);
        match client.send(build(url.clone())).await {
            Ok(body) => return Ok((url, body)),
            Err(RecorderError::Status(404, message)) => not_found = message,
            Err(RecorderError::Status(code @ (422 | 501), message)) => {
                return Err(RecorderError::Unsupported(format!(
                    "HTTP {code}: {message}"
                )));
            }
            Err(e) => return Err(e),
        }
    }
    Err(RecorderError::Unsupported(format!(
        "no reservation API (HTTP 404: {not_found})"
    )))
}

fn parse_recorded(client: &RecorderClient, item: &Value) -> Option<RecordedProgram> {
    let id = string(item, "id")?;
    let title = string(item, "title").unwrap_or_default();
    let video = item.get("recorded_video").unwrap_or(&Value::Null);
    let duration_ms = float(item, "duration")
        .or_else(|| float(video, "duration"))
        .map_or(0, seconds_to_ms);
    let start_at = string(item, "start_time")
        .or_else(|| string(video, "recording_start_time"))
        .and_then(|t| parse_iso8601_ms(&t))
        .unwrap_or(0);
    let cm_sections: Vec<(u64, u64)> = video
        .get("cm_sections")
        .and_then(Value::as_array)
        .map(|sections| {
            sections
                .iter()
                .filter_map(|s| {
                    Some((
                        seconds_to_ms(float(s, "start_time")?),
                        seconds_to_ms(float(s, "end_time")?),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let series_title = string(item, "series_title")
        .or_else(|| item.get("series").and_then(|s| string(s, "title")))
        .unwrap_or_else(|| extract_series_title(&title));
    Some(RecordedProgram {
        series_title,
        episode: extract_episode(&title),
        description: string(item, "description"),
        extended: item.get("detail").and_then(string_map),
        channel_name: item.get("channel").and_then(|c| string(c, "name")),
        start_at,
        duration_ms,
        size_bytes: int(video, "file_size").and_then(|s| u64::try_from(s).ok()),
        stream_url: client
            .endpoint(&["api", "videos", &id, "download"])
            .to_string(),
        is_mpeg_ts: video
            .get("container_format")
            .and_then(Value::as_str)
            .is_none_or(|f| f.eq_ignore_ascii_case("MPEG-TS")),
        thumbnail_url: Some(
            client
                .endpoint(&["api", "videos", &id, "thumbnail"])
                .to_string(),
        ),
        chapters: chapters_from_cm_sections(&cm_sections, duration_ms),
        backend: RecorderKind::KonomiTv,
        id,
        title,
    })
}

fn parse_reservation(item: &Value) -> Option<Reservation> {
    let program = item
        .get("program")
        .filter(|p| p.is_object())
        .unwrap_or(item);
    let channel = item
        .get("channel")
        .or_else(|| program.get("channel"))
        .filter(|c| c.is_object());
    let start_at = string(program, "start_time")
        .and_then(|t| parse_iso8601_ms(&t))
        .unwrap_or(0);
    let end_at = string(program, "end_time")
        .and_then(|t| parse_iso8601_ms(&t))
        .or_else(|| float(program, "duration").map(|d| start_at + seconds_to_ms(d) as i64))
        .unwrap_or(start_at);
    let program_id = program.get("id").and_then(|id| match id {
        Value::String(s) => parse_konomitv_program_id(s),
        Value::Number(n) => n.as_u64().filter(|&v| v >= 100_000).map(ProgramId),
        _ => None,
    });
    let service_id = program_id
        .map(|id| ServiceItemId(id.0 / 100_000))
        .or_else(|| channel.and_then(|c| string(c, "id")).and_then(|s| parse_konomitv_service_id(&s)))
        .or_else(|| {
            let c = channel?;
            let nid = u16::try_from(int(c, "network_id")?).ok()?;
            let sid = u16::try_from(int(c, "service_id")?).ok()?;
            Some(ServiceItemId::new(NetworkId(nid), ServiceId(sid)))
        })
        .or_else(|| string(program, "id").and_then(|s| parse_konomitv_service_id(&s)));
    Some(Reservation {
        id: string(item, "id")?,
        program_id,
        service_id,
        channel_name: channel
            .and_then(|c| string(c, "name"))
            .unwrap_or_default(),
        title: string(program, "title").unwrap_or_default(),
        start_at,
        end_at,
        is_rule: string(item, "comment").is_some_and(|c| c.contains("EPG自動予約")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_parses_offsets_and_fractions() {
        // 2026-12-06T12:00:00Z
        let noon_utc = 1_796_558_400_000;
        assert_eq!(parse_iso8601_ms("2026-12-06T12:00:00Z"), Some(noon_utc));
        assert_eq!(
            parse_iso8601_ms("2026-12-06T21:00:00+09:00"),
            Some(noon_utc)
        );
        assert_eq!(parse_iso8601_ms("2026-12-06T21:00:00"), Some(noon_utc));
        assert_eq!(
            parse_iso8601_ms("2026-12-06 07:00:00.25-0500"),
            Some(noon_utc + 250)
        );
        assert_eq!(
            parse_iso8601_ms("2026-12-06T21:00:00.123456+09:00"),
            Some(noon_utc + 123)
        );
        assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601_ms("2000-03-01T00:00:00Z"),
            Some(951_868_800_000)
        );
        for bad in [
            "",
            "2026-13-01T00:00:00Z",
            "2026-12-06",
            "2026-12-06T25:00:00Z",
            "2026-12-06T21:00:00+9",
        ] {
            assert_eq!(parse_iso8601_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn program_ids_round_trip() {
        let id = ProgramId(32736 * 10_000_000_000 + 1024 * 100_000 + 11718);
        assert_eq!(konomitv_program_id(id), "NID32736-SID1024-EID11718");
        assert_eq!(
            parse_konomitv_program_id("NID32736-SID1024-EID11718"),
            Some(id)
        );
        assert_eq!(parse_konomitv_program_id("NID1-SID2"), None);
        assert_eq!(parse_konomitv_program_id("NID1-SID2-EID3-X"), None);
        assert_eq!(parse_konomitv_program_id("NID99999999-SID2-EID3"), None);
        assert_eq!(parse_konomitv_program_id("NID32736-SID1024-EID65535"), None);
        assert_eq!(
            parse_konomitv_service_id("NID32736-SID1024"),
            Some(ServiceItemId(32736 * 100_000 + 1024))
        );
        assert_eq!(
            parse_konomitv_service_id("NID32736-SID1024-EID65535"),
            Some(ServiceItemId(32736 * 100_000 + 1024))
        );
    }
}
