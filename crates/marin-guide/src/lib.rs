//! The programme guide: the TV services of a Mirakurun and their programmes, held so that the
//! player's now/next line and the guide grid's visible window cost a few binary searches.
//!
//! Each service keeps its programmes in a `Vec` sorted by start time with no two overlapping,
//! the same invariant Mirakurun keeps (it removes conflicting programmes when an EIT update moves
//! one). Because nothing overlaps, end times are sorted too, so both ends of a time window are
//! binary searches. Mirakurun's change events are applied in place.

use std::collections::{HashMap, HashSet};

use marin_source::{
    Event, EventData, EventType, NetworkId, Program, ProgramId, Service, ServiceItemId,
};

mod filter;

pub use filter::{Band, Filter, Genre, GenreSet, Preset};

/// Unix time in milliseconds, as Mirakurun sends it.
pub type Millis = i64;

#[derive(Clone)]
pub struct Guide {
    services: Vec<Service>,
    /// One list per service, same order as `services`: sorted by start, never overlapping.
    programs: Vec<Vec<Program>>,
    column: HashMap<ServiceItemId, usize>,
}

/// What a service is airing at some time, and what follows it.
#[derive(Debug, Clone, Copy, Default)]
pub struct NowNext<'a> {
    pub now: Option<&'a Program>,
    pub next: Option<&'a Program>,
}

impl Guide {
    /// Keeps the services that carry TV (data and engineering services have no picture) and
    /// files each programme under its service. Programmes of other services are dropped.
    pub fn new(services: Vec<Service>, programs: Vec<Program>) -> Self {
        let services: Vec<Service> = services.into_iter().filter(is_tv).collect();
        let column = services
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id, i))
            .collect();
        let mut guide = Self {
            programs: vec![Vec::new(); services.len()],
            services,
            column,
        };
        for p in programs {
            if let Some(&c) = guide.column.get(&p.service_item_id()) {
                guide.programs[c].push(p);
            }
        }
        for list in &mut guide.programs {
            list.sort_by_key(|p| p.start_at);
            // A snapshot should not overlap; if one does, the earlier programme wins.
            let mut end = Millis::MIN;
            list.retain(|p| {
                let keep = p.start_at >= end;
                if keep {
                    end = p.end_at();
                }
                keep
            });
        }
        let networks: HashSet<NetworkId> = guide.services.iter().map(|s| s.network_id).collect();
        guide.resolve_shared(&networks);
        guide
    }

    pub fn services(&self) -> &[Service] {
        &self.services
    }

    pub fn service(&self, id: ServiceItemId) -> Option<&Service> {
        self.column.get(&id).map(|&c| &self.services[c])
    }

    pub fn program_count(&self) -> usize {
        self.programs.iter().map(Vec::len).sum()
    }

    /// The service's programmes, sorted by start.
    pub fn programs(&self, service: ServiceItemId) -> &[Program] {
        self.column
            .get(&service)
            .map_or(&[], |&c| &self.programs[c])
    }

    pub fn now_next(&self, service: ServiceItemId, t: Millis) -> NowNext<'_> {
        let list = self.programs(service);
        let first_ending_after = list.partition_point(|p| p.end_at() <= t);
        let rest = &list[first_ending_after..];
        match rest.first() {
            Some(p) if p.start_at <= t => NowNext {
                now: Some(p),
                next: rest.get(1),
            },
            next => NowNext { now: None, next },
        }
    }

    /// The service's programmes that overlap `[t0, t1)`, in order.
    pub fn window(&self, service: ServiceItemId, t0: Millis, t1: Millis) -> &[Program] {
        let list = self.programs(service);
        let first = list.partition_point(|p| p.end_at() <= t0);
        let end = list.partition_point(|p| p.start_at < t1).max(first);
        &list[first..end]
    }

    /// The earliest start and latest end of any programme.
    pub fn span(&self) -> Option<(Millis, Millis)> {
        let start = self
            .programs
            .iter()
            .filter_map(|l| l.first())
            .map(|p| p.start_at)
            .min()?;
        let end = self
            .programs
            .iter()
            .filter_map(|l| l.last())
            .map(Program::end_at)
            .max()?;
        Some((start, end))
    }

    pub fn find(&self, id: ProgramId) -> Option<&Program> {
        self.programs(service_of(id)).iter().find(|p| p.id == id)
    }

    /// The next programme in the filter's band that matches it and has not ended by `from`, in
    /// order of start time and then of service. With `after`, the first match after that
    /// programme, wrapping around to the first match when there is none after it.
    pub fn search(
        &self,
        filter: &Filter,
        from: Millis,
        after: Option<ProgramId>,
    ) -> Option<&Program> {
        let key = |p: &Program| (p.start_at, self.column[&p.service_item_id()]);
        let after = after.and_then(|id| self.find(id)).map(key);
        let mut first = None;
        let mut next = None;
        let band = self
            .services
            .iter()
            .zip(&self.programs)
            .filter(|(s, _)| Band::of(s) == filter.band);
        for p in band.flat_map(|(_, list)| list) {
            if p.end_at() <= from || !filter.matches(p, from) {
                continue;
            }
            let k = key(p);
            if first.is_none_or(|(f, _)| k < f) {
                first = Some((k, p));
            }
            if after.is_none_or(|a| k > a) && next.is_none_or(|(n, _)| k < n) {
                next = Some((k, p));
            }
        }
        next.or(first).map(|(_, p)| p)
    }

    /// Applies Mirakurun events: a created or updated programme replaces the one with its id and
    /// any it now overlaps, a removed one goes. Other resources are ignored. Returns whether
    /// anything changed. Applying the same events twice leaves the same guide.
    pub fn apply<'e>(&mut self, events: impl IntoIterator<Item = &'e Event>) -> bool {
        let mut touched = HashSet::new();
        for event in events {
            let EventData::Program(p) = &event.data else {
                continue;
            };
            let Some(&c) = self.column.get(&p.service_item_id()) else {
                continue;
            };
            let list = &mut self.programs[c];
            let before = list.len();
            match event.kind {
                EventType::Create | EventType::Update => {
                    list.retain(|q| {
                        q.id != p.id && (q.end_at() <= p.start_at || p.end_at() <= q.start_at)
                    });
                    let at = list.partition_point(|q| q.start_at < p.start_at);
                    list.insert(at, (**p).clone());
                }
                EventType::Remove => list.retain(|q| q.id != p.id),
            }
            if event.kind != EventType::Remove || list.len() != before {
                touched.insert(p.network_id);
            }
        }
        self.resolve_shared(&touched);
        !touched.is_empty()
    }

    /// Gives every shared event in these networks the name, description and genres of the
    /// programme it shares, so a subchannel's grid cells and now/next read like its main
    /// channel's. Copies again on every call, so a renamed main programme reaches its copies.
    fn resolve_shared(&mut self, networks: &HashSet<NetworkId>) {
        if networks.is_empty() {
            return;
        }
        let in_networks = |c: &usize| networks.contains(&self.services[*c].network_id);
        let columns: Vec<usize> = (0..self.services.len()).filter(in_networks).collect();
        let mut sources = HashMap::new();
        for &c in &columns {
            for p in self.programs[c]
                .iter()
                .filter(|p| p.shared_with().is_none())
            {
                sources.insert(
                    p.id,
                    (
                        p.name.clone(),
                        p.description.clone(),
                        p.genres.clone(),
                        p.video.clone(),
                        p.audios.clone(),
                    ),
                );
            }
        }
        for &c in &columns {
            for p in &mut self.programs[c] {
                let Some((name, description, genres, video, audios)) =
                    p.shared_with().and_then(|id| sources.get(&id))
                else {
                    continue;
                };
                p.name = name.clone();
                p.description = description.clone();
                p.genres = genres.clone();
                if p.video.is_none() {
                    p.video = video.clone();
                }
                if p.audios.is_empty() {
                    p.audios = audios.clone();
                }
            }
        }
    }
}

/// ARIB service_type: 0x01 digital TV, 0xA5 promotional video, 0xAD UHD TV.
fn is_tv(s: &Service) -> bool {
    matches!(s.service_type, 0x01 | 0xA5 | 0xAD)
}

/// `ProgramId` is `ServiceItemId * 10^5 + eventId`.
fn service_of(id: ProgramId) -> ServiceItemId {
    ServiceItemId(id.0 / 100_000)
}

/// Lower-cases ASCII and maps full-width ASCII (U+FF01..U+FF5E) and the ideographic space to
/// half-width, so `ＮＨＫ` matches `nhk`. EPG names mix both widths freely.
pub fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            _ => c,
        })
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests;
