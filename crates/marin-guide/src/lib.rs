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
    /// programme it shares, and the extended text and streams it lacks, so a subchannel's grid
    /// cells and now/next read like its main channel's. Copies again on every call, so a renamed
    /// main programme reaches its copies.
    fn resolve_shared(&mut self, networks: &HashSet<NetworkId>) {
        if networks.is_empty() {
            return;
        }
        let in_networks = |c: &usize| networks.contains(&self.services[*c].network_id);
        let columns: Vec<usize> = (0..self.services.len()).filter(in_networks).collect();
        let programs = || columns.iter().flat_map(|&c| &self.programs[c]);
        let wanted: HashSet<ProgramId> = programs().filter_map(Program::shared_with).collect();
        let sources: HashMap<ProgramId, Program> = programs()
            .filter(|p| wanted.contains(&p.id) && p.shared_with().is_none())
            .map(|p| (p.id, p.clone()))
            .collect();
        for &c in &columns {
            for p in &mut self.programs[c] {
                let Some(main) = p.shared_with().and_then(|id| sources.get(&id)) else {
                    continue;
                };
                p.name = main.name.clone();
                p.description = main.description.clone();
                p.genres = main.genres.clone();
                if p.extended.is_none() {
                    p.extended = main.extended.clone();
                }
                if p.video.is_none() {
                    p.video = main.video.clone();
                }
                if p.audios.is_empty() {
                    p.audios = main.audios.clone();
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
/// half-width, so `ＮＨＫ` matches `nhk`; half-width katakana to full-width with its voiced marks
/// composed, so `ｶﾞﾝﾀﾞﾑ` matches `ガンダム`; and both wave dashes (`〜`, `～`) to `~`. EPG names mix
/// these spellings freely.
pub fn fold(s: &str) -> String {
    folded(s).collect()
}

/// U+FF61..=U+FF9F in full width.
const FULL_KANA: [char; 63] = [
    '。', '「', '」', '、', '・', 'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ', 'ー',
    'ア', 'イ', 'ウ', 'エ', 'オ', 'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ', 'ソ', 'タ',
    'チ', 'ツ', 'テ', 'ト', 'ナ', 'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'マ', 'ミ',
    'ム', 'メ', 'モ', 'ヤ', 'ユ', 'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ', 'ン', '゛', '゜',
];

/// The characters of [`fold`], without allocating.
fn folded(s: &str) -> impl Iterator<Item = char> + Clone {
    let mut chars = s.chars();
    std::iter::from_fn(move || {
        let c = chars.next()?;
        Some(match c {
            '\u{FF61}'..='\u{FF9F}' => {
                let full = FULL_KANA[c as usize - 0xFF61];
                match chars.clone().next().and_then(|mark| compose(full, mark)) {
                    Some(composed) => {
                        chars.next();
                        composed
                    }
                    None => full,
                }
            }
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0)
                .unwrap_or(c)
                .to_ascii_lowercase(),
            '\u{3000}' => ' ',
            '\u{301C}' => '~',
            _ => c.to_ascii_lowercase(),
        })
    })
}

/// `kana` with the half-width voiced (`ﾞ`) or semi-voiced (`ﾟ`) mark after it, if it takes one.
fn compose(kana: char, mark: char) -> Option<char> {
    let offset = match (kana, mark) {
        ('ッ', _) => return None,
        ('ウ', 'ﾞ') => return Some('ヴ'),
        ('カ'..='ト' | 'ハ'..='ホ', 'ﾞ') => 1,
        ('ハ'..='ホ', 'ﾟ') => 2,
        _ => return None,
    };
    char::from_u32(kana as u32 + offset)
}

/// Whether `text` holds `needle`, which is already folded, once folded itself.
fn folded_contains(text: &str, needle: &str) -> bool {
    let mut needle = needle.chars();
    let Some(first) = needle.next() else {
        return true;
    };
    let mut rest = folded(text);
    while rest.any(|c| c == first) {
        let mut at = rest.clone();
        if needle.clone().all(|c| at.next() == Some(c)) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
