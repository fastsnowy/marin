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
}

impl Program {
    pub fn is_anime(&self) -> bool {
        self.genres.iter().any(Genre::is_anime)
    }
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
