//! EDCB's channel list and programme data as the Mirakurun types.

use std::collections::{BTreeMap, HashMap};

use super::wire::{Malformed, Reader};
use crate::{
    Channel, ChannelType, EventId, Genre, NetworkId, Program, ProgramAudio, ProgramId,
    ProgramVideo, RelatedItem, RelatedKind, Service, ServiceId, ServiceItemId,
};

type Result<T> = std::result::Result<T, Malformed>;

const UNKNOWN_DURATION_SECS: i32 = 300;
/// Heading for extended text that starts without one, as broadcasters name it themselves.
const DEFAULT_HEADING: &str = "番組内容";

/// What EDCB needs to name a service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct ServiceKey {
    pub network: u16,
    pub transport_stream: u16,
    pub service: u16,
}

impl ServiceKey {
    pub(super) fn id(self) -> ServiceItemId {
        ServiceItemId::new(NetworkId(self.network), ServiceId(self.service))
    }

    /// The service in an `ENUM_PG_INFO_EX` query.
    pub(super) fn guide_key(self) -> i64 {
        i64::from(self.network) << 32
            | i64::from(self.transport_stream) << 16
            | i64::from(self.service)
    }

    fn read(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            network: r.u16()?,
            transport_stream: r.u16()?,
            service: r.u16()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ListedService {
    pub key: ServiceKey,
    pub name: String,
    pub service_type: u8,
    pub remote_control_key: Option<u8>,
}

/// `ChSet5.txt`. Lines that are not a channel are skipped; the first of several lines for one
/// service wins.
pub(super) fn channel_list(file: &[u8]) -> Vec<ListedService> {
    let mut services: Vec<ListedService> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for service in decode_text(file).lines().filter_map(channel_line) {
        if seen.insert(service.key.id()) {
            services.push(service);
        }
    }
    services
}

fn channel_line(line: &str) -> Option<ListedService> {
    let fields: Vec<&str> = line.split('\t').map(str::trim).collect();
    let [
        name,
        _network,
        onid,
        tsid,
        sid,
        service_type,
        _partial,
        _epg,
        _search,
        rest @ ..,
    ] = fields.as_slice()
    else {
        return None;
    };
    Some(ListedService {
        key: ServiceKey {
            network: onid.parse().ok()?,
            transport_stream: tsid.parse().ok()?,
            service: sid.parse().ok()?,
        },
        name: (*name).to_owned(),
        service_type: service_type.parse().ok()?,
        remote_control_key: rest
            .first()
            .and_then(|key| key.parse().ok())
            .filter(|&key| key != 0),
    })
}

/// Windows builds write CP932 or a Unicode file with a BOM, Linux builds UTF-8 without one.
fn decode_text(bytes: &[u8]) -> String {
    use encoding_rs::{SHIFT_JIS, UTF_8};
    let fallback = if std::str::from_utf8(bytes).is_ok() {
        UTF_8
    } else {
        SHIFT_JIS
    };
    // `decode` honours a BOM over the fallback encoding.
    fallback.decode(bytes).0.into_owned()
}

/// `(network, transport stream) -> remote control key` of an `ENUM_SERVICE` answer.
pub(super) fn remote_control_keys(body: &[u8]) -> Result<HashMap<(u16, u16), u8>> {
    let services = Reader::new(body).vector(|r| {
        let mut r = r.structure()?;
        let key = ServiceKey::read(&mut r)?;
        r.u8()?; // service type
        r.u8()?; // partial reception
        for _provider_service_network_stream_name in 0..4 {
            r.string()?;
        }
        Ok((key, r.u8()?))
    })?;
    Ok(services
        .into_iter()
        .filter(|&(_, remote)| remote != 0)
        .map(|(key, remote)| ((key.network, key.transport_stream), remote))
        .collect())
}

fn channel_type(network: u16) -> Option<ChannelType> {
    match network {
        0x7880..=0x7FE8 => Some(ChannelType::GR),
        4 => Some(ChannelType::BS),
        6 | 7 => Some(ChannelType::CS),
        1 | 3 | 10 => Some(ChannelType::SKY),
        _ => None,
    }
}

impl ListedService {
    pub(super) fn is_terrestrial(&self) -> bool {
        channel_type(self.key.network) == Some(ChannelType::GR)
    }

    /// The service types `marin_guide` shows.
    pub(super) fn is_tv(&self) -> bool {
        matches!(self.service_type, 0x01 | 0xA5 | 0xAD)
    }
}

impl From<ListedService> for Service {
    fn from(listed: ListedService) -> Self {
        let key = listed.key;
        Service {
            id: key.id(),
            service_id: ServiceId(key.service),
            network_id: NetworkId(key.network),
            name: listed.name,
            service_type: listed.service_type,
            logo_id: None,
            has_logo_data: false,
            remote_control_key_id: listed.remote_control_key,
            channel: channel_type(key.network).map(|kind| Channel {
                kind,
                channel: key.transport_stream.to_string(),
                name: None,
            }),
        }
    }
}

/// The programmes of an `ENUM_PG_INFO_EX` answer whose service `listed` accepts.
pub(super) fn programs(body: &[u8], listed: impl Fn(ServiceKey) -> bool) -> Result<Vec<Program>> {
    let services = Reader::new(body).vector(|r| {
        let mut r = r.structure()?;
        let key = ServiceKey::read(&mut r.structure()?)?;
        if !listed(key) {
            return Ok(Vec::new());
        }
        r.vector(event)
    })?;
    Ok(services.into_iter().flatten().flatten().collect())
}

/// `None` for an event without a start time: the guide has no place for it.
fn event(r: &mut Reader) -> Result<Option<Program>> {
    let mut r = r.structure()?;
    let key = ServiceKey::read(&mut r)?;
    let event = EventId(r.u16()?);
    let has_start = r.u8()? != 0;
    let start_at = system_time(&mut r)?.filter(|_| has_start);
    let has_duration = r.u8()? != 0;
    let duration = Some(r.i32()?).filter(|&secs| has_duration && secs >= 0);
    let (name, description) = match r.optional()? {
        Some(mut short) => (text(short.string()?), text(short.string()?)),
        None => (None, None),
    };
    let extended = match r.optional()? {
        Some(mut r) => extended(&r.string()?),
        None => None,
    };
    let genres = match r.optional()? {
        Some(mut r) => r.vector(genre)?,
        None => Vec::new(),
    };
    let video = r.optional()?.map(video).transpose()?;
    let audios = match r.optional()? {
        Some(mut r) => r.vector(audio)?,
        None => Vec::new(),
    };
    let mut related_items = Vec::new();
    for _group_then_relay in 0..2 {
        if let Some(group) = r.optional()? {
            related_items.extend(related(group, key.network)?);
        }
    }
    let is_free = r.u8()? == 0;

    let (network_id, service_id) = (NetworkId(key.network), ServiceId(key.service));
    Ok(start_at.map(|start_at| Program {
        id: ProgramId::new(network_id, service_id, event),
        event_id: event,
        service_id,
        network_id,
        start_at,
        duration: i64::from(duration.unwrap_or(UNKNOWN_DURATION_SECS)) * 1000,
        is_free,
        name,
        description,
        genres,
        extended,
        video,
        audios,
        related_items,
    }))
}

/// A `SYSTEMTIME` in Japan time as Unix milliseconds. `None` for a date that does not exist.
fn system_time(r: &mut Reader) -> Result<Option<i64>> {
    let mut fields = [0; 8];
    for field in &mut fields {
        *field = r.u16()?;
    }
    let [year, month, _weekday, day, hour, minute, second, millis] = fields;
    let small = |value: u16| i8::try_from(value).ok();
    let timestamp = || {
        let civil = jiff::civil::DateTime::new(
            i16::try_from(year).ok()?,
            small(month)?,
            small(day)?,
            small(hour)?,
            small(minute)?,
            small(second)?,
            i32::from(millis).checked_mul(1_000_000)?,
        )
        .ok()?;
        let time = jiff::tz::Offset::constant(9).to_timestamp(civil).ok()?;
        Some(time.as_millisecond())
    };
    Ok(timestamp())
}

fn text(s: String) -> Option<String> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.replace("\r\n", "\n"))
}

/// EDCB joins the extended items into one text of `- heading` lines, each followed by its body.
fn extended(text: &str) -> Option<BTreeMap<String, String>> {
    let mut items: Vec<(&str, String)> = Vec::new();
    for line in text.lines() {
        match line.strip_prefix("- ").map(str::trim) {
            // Broadcasters split a long body over items with a blank heading.
            Some("") if !items.is_empty() => {}
            Some("") => items.push((DEFAULT_HEADING, String::new())),
            Some(heading) => items.push((heading, String::new())),
            None => {
                if items.is_empty() {
                    items.push((DEFAULT_HEADING, String::new()));
                }
                let (_, body) = items.last_mut().expect("pushed above");
                body.push_str(line);
                body.push('\n');
            }
        }
    }
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (heading, body) in items {
        let body = body.trim();
        map.entry(heading.to_owned())
            .and_modify(|joined| {
                joined.push('\n');
                joined.push_str(body);
            })
            .or_insert_with(|| body.to_owned());
    }
    map.retain(|heading, body| heading != DEFAULT_HEADING || !body.is_empty());
    (!map.is_empty()).then_some(map)
}

fn genre(r: &mut Reader) -> Result<Genre> {
    let mut r = r.structure()?;
    let mut nibble = || r.u8().map(|b| b & 0xF);
    Ok(Genre {
        lv1: nibble()?,
        lv2: nibble()?,
        un1: nibble()?,
        un2: nibble()?,
    })
}

fn video(mut r: Reader) -> Result<ProgramVideo> {
    let stream_content = r.u8()?;
    let component_type = r.u8()?;
    let kind = match stream_content {
        0x1 => Some("mpeg2"),
        0x5 => Some("h.264"),
        0x9 => Some("h.265"),
        _ => None,
    };
    // ARIB STD-B10 component_type: the high nibble is the format, the low one (1..=4) the aspect.
    let resolution = match component_type {
        0x01..=0x04 => Some("480i"),
        0x83 => Some("4320p"),
        0x91..=0x94 => Some("2160p"),
        0xA1..=0xA4 => Some("480p"),
        0xB1..=0xB4 => Some("1080i"),
        0xC1..=0xC4 => Some("720p"),
        0xD1..=0xD4 => Some("240p"),
        0xE1..=0xE4 => Some("1080p"),
        0xF1..=0xF4 => Some("180p"),
        _ => None,
    };
    Ok(ProgramVideo {
        kind: kind.map(str::to_owned),
        resolution: resolution.map(str::to_owned),
        stream_content,
        component_type,
    })
}

fn audio(r: &mut Reader) -> Result<ProgramAudio> {
    let mut r = r.structure()?;
    let _stream_content = r.u8()?;
    let component_type = r.u8()?;
    let component_tag = r.u8()?;
    let _stream_type = r.u8()?;
    let _simulcast_group = r.u8()?;
    let _multilingual = r.u8()?;
    let is_main = r.u8()? != 0;
    let _quality = r.u8()?;
    let sampling_rate = match r.u8()? {
        1 => 16_000,
        2 => 22_050,
        3 => 24_000,
        5 => 32_000,
        6 => 44_100,
        7 => 48_000,
        _ => 0,
    };
    Ok(ProgramAudio {
        component_type,
        component_tag,
        is_main,
        sampling_rate,
        // EDCB does not pass the language codes on.
        langs: Vec::new(),
    })
}

fn related(mut r: Reader, network: u16) -> Result<Vec<RelatedItem>> {
    let kind = match r.u8()? {
        1 => RelatedKind::Shared,
        2 | 4 => RelatedKind::Relay,
        3 | 5 => RelatedKind::Movement,
        _ => RelatedKind::Other,
    };
    r.vector(|r| {
        let mut r = r.structure()?;
        let key = ServiceKey::read(&mut r)?;
        Ok(RelatedItem {
            kind,
            network_id: (key.network != network).then_some(NetworkId(key.network)),
            service_id: ServiceId(key.service),
            event_id: EventId(r.u16()?),
        })
    })
}
