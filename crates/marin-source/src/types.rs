//! Mirakurun wire types, from `api.d.ts` in Chinachu/Mirakurun. Unknown fields are ignored.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

macro_rules! id {
    ($(#[$doc:meta])* $name:ident($inner:ty)) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub $inner);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id!(
    /// `Service.id`: networkId * 100000 + serviceId. Addresses `/api/services/{id}`.
    ServiceItemId(u64)
);
id!(
    /// `serviceId` inside one network. Not unique across networks.
    ServiceId(u16)
);
id!(NetworkId(u16));
id!(EventId(u16));
id!(
    /// `Program.id`: networkId * 10^10 + serviceId * 10^5 + eventId.
    ProgramId(u64)
);

impl ServiceItemId {
    pub fn new(network: NetworkId, service: ServiceId) -> Self {
        Self(u64::from(network.0) * 100_000 + u64::from(service.0))
    }
}

impl ProgramId {
    pub fn new(network: NetworkId, service: ServiceId, event: EventId) -> Self {
        Self(
            u64::from(network.0) * 10_000_000_000
                + u64::from(service.0) * 100_000
                + u64::from(event.0),
        )
    }

    /// The network, service and event ids `new` combined.
    pub fn parts(self) -> (NetworkId, ServiceId, EventId) {
        (
            NetworkId((self.0 / 10_000_000_000) as u16),
            ServiceId((self.0 / 100_000 % 100_000) as u16),
            EventId((self.0 % 100_000) as u16),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChannelType {
    GR,
    BS,
    CS,
    SKY,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Channel {
    #[serde(rename = "type")]
    pub kind: ChannelType,
    pub channel: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Service {
    pub id: ServiceItemId,
    pub service_id: ServiceId,
    pub network_id: NetworkId,
    pub name: String,
    /// ARIB service_type (0x01 digital TV, 0xC0 data, ...).
    #[serde(rename = "type")]
    pub service_type: u8,
    pub logo_id: Option<i64>,
    /// Whether `GET /api/services/{id}/logo` has a picture.
    #[serde(default)]
    pub has_logo_data: bool,
    pub remote_control_key_id: Option<u8>,
    pub channel: Option<Channel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Genre {
    pub lv1: u8,
    pub lv2: u8,
    pub un1: u8,
    pub un2: u8,
}

impl Genre {
    /// ARIB content_nibble_level_1 0x7: アニメ/特撮.
    pub const ANIME_LV1: u8 = 0x7;

    pub fn is_anime(&self) -> bool {
        self.lv1 == Self::ANIME_LV1
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramVideo {
    /// "mpeg2" | "h.264" | "h.265"
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// "480i" | "1080i" | ...
    pub resolution: Option<String>,
    pub stream_content: u8,
    pub component_type: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramAudio {
    pub component_type: u8,
    pub component_tag: u8,
    pub is_main: bool,
    pub sampling_rate: u32,
    #[serde(default)]
    pub langs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Program {
    pub id: ProgramId,
    pub event_id: EventId,
    pub service_id: ServiceId,
    pub network_id: NetworkId,
    /// Unix time in milliseconds.
    pub start_at: i64,
    /// Milliseconds.
    pub duration: i64,
    pub is_free: bool,
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub genres: Vec<Genre>,
    pub extended: Option<BTreeMap<String, String>>,
    pub video: Option<ProgramVideo>,
    #[serde(default)]
    pub audios: Vec<ProgramAudio>,
    #[serde(default)]
    pub related_items: Vec<RelatedItem>,
}

impl Program {
    pub fn is_anime(&self) -> bool {
        self.genres.iter().any(Genre::is_anime)
    }

    /// Unix time in milliseconds when the program ends.
    pub fn end_at(&self) -> i64 {
        self.start_at + self.duration
    }

    pub fn service_item_id(&self) -> ServiceItemId {
        ServiceItemId::new(self.network_id, self.service_id)
    }

    /// The event this one shares its content with. A subchannel simulcasting its main channel
    /// carries no name or description of its own, only this link. The main channel's event lists
    /// every sharing service including itself, so a programme that lists itself is the main one
    /// and shares with nothing.
    pub fn shared_with(&self) -> Option<ProgramId> {
        let mut shared = self
            .related_items
            .iter()
            .filter(|r| r.kind == RelatedKind::Shared)
            .map(|r| {
                let network = r.network_id.unwrap_or(self.network_id);
                ProgramId::new(network, r.service_id, r.event_id)
            });
        let first = shared.next()?;
        (first != self.id && shared.all(|id| id != self.id)).then_some(first)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelatedKind {
    Shared,
    Relay,
    Movement,
    #[serde(other)]
    Other,
}

/// ARIB event_group_descriptor entry: another event this one is grouped with.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelatedItem {
    #[serde(rename = "type")]
    pub kind: RelatedKind,
    /// Absent when the related event is in the same network.
    pub network_id: Option<NetworkId>,
    pub service_id: ServiceId,
    pub event_id: EventId,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunerUser {
    pub id: String,
    pub priority: i32,
    pub agent: Option<String>,
    pub url: Option<String>,
    pub disable_decoder: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunerDevice {
    pub index: u32,
    pub name: String,
    pub types: Vec<ChannelType>,
    pub users: Vec<TunerUser>,
    pub is_available: bool,
    pub is_free: bool,
    #[serde(default)]
    pub is_using: bool,
    #[serde(default)]
    pub is_fault: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventType {
    Create,
    Update,
    Remove,
}

/// One item of `/api/events/stream`. `data` is typed by `resource`.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub kind: EventType,
    /// Unix time in milliseconds.
    pub time: i64,
    pub data: EventData,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EventData {
    Program(Box<Program>),
    Service(Box<Service>),
    Tuner(Box<TunerDevice>),
    /// `job`, `job_schedule`, or a resource newer than this client.
    Other {
        resource: String,
        data: serde_json::Value,
    },
}

#[derive(Deserialize)]
struct RawEvent {
    resource: String,
    #[serde(rename = "type")]
    kind: EventType,
    data: serde_json::Value,
    time: i64,
}

impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let raw = RawEvent::deserialize(d)?;
        let data = match raw.resource.as_str() {
            "program" => {
                EventData::Program(serde_json::from_value(raw.data).map_err(D::Error::custom)?)
            }
            "service" => {
                EventData::Service(serde_json::from_value(raw.data).map_err(D::Error::custom)?)
            }
            "tuner" => {
                EventData::Tuner(serde_json::from_value(raw.data).map_err(D::Error::custom)?)
            }
            _ => EventData::Other {
                resource: raw.resource,
                data: raw.data,
            },
        };
        Ok(Event {
            kind: raw.kind,
            time: raw.time,
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_without_channel_and_with_unknown_fields_parses() {
        let s: Service = serde_json::from_str(
            r#"{"id":327361024,"serviceId":1024,"networkId":32736,"name":"x","type":1,"hasLogoData":false,"future":1}"#,
        )
        .unwrap();
        assert_eq!(s.id, ServiceItemId(327361024));
        assert!(s.channel.is_none());
    }

    #[test]
    fn shared_event_links_to_its_main_channel_program() {
        let p: Program = serde_json::from_str(
            r#"{"id":40023245294,"eventId":45294,"serviceId":232,"networkId":4,"startAt":0,"duration":1,"isFree":true,"relatedItems":[{"type":"shared","serviceId":231,"eventId":45294}]}"#,
        )
        .unwrap();
        assert_eq!(p.name, None);
        assert_eq!(p.shared_with(), Some(ProgramId(40023145294)));
        assert_eq!(p.service_item_id(), ServiceItemId(400232));
        assert_eq!(ProgramId::new(p.network_id, p.service_id, p.event_id), p.id);
        assert_eq!(p.id.parts(), (p.network_id, p.service_id, p.event_id));
        // The main channel's copy lists itself and the subchannel: it shares with nothing.
        let main: Program = serde_json::from_str(
            r#"{"id":327360102425407,"eventId":25407,"serviceId":1024,"networkId":32736,"startAt":0,"duration":1,"isFree":true,"name":"気象情報","relatedItems":[{"type":"shared","serviceId":1024,"eventId":25407},{"type":"shared","serviceId":1025,"eventId":25407}]}"#,
        )
        .unwrap();
        assert_eq!(main.shared_with(), None);
    }

    #[test]
    fn program_event_is_typed_and_job_event_is_kept_raw() {
        let p: Event = serde_json::from_str(
            r#"{"resource":"program","type":"remove","time":1,"data":{"id":1,"eventId":1,"serviceId":1,"networkId":1,"startAt":0,"duration":0,"isFree":true}}"#,
        )
        .unwrap();
        assert!(matches!(p.data, EventData::Program(_)));
        let j: Event = serde_json::from_str(
            r#"{"resource":"job","type":"create","time":1,"data":{"key":"k"}}"#,
        )
        .unwrap();
        assert!(matches!(j.data, EventData::Other { ref resource, .. } if resource == "job"));
    }
}
