//! What the guide shows: one band of services, and which of their programmes stand out.
//!
//! [`Filter`] is the whole query. The band picks the columns; genres, text and the quick
//! filters pick the programmes. A programme that does not match stays in the grid, dimmed,
//! unless `matching_only` drops every column without a match.

use std::collections::BTreeSet;

use marin_source::{ChannelType, Program, ProgramId, Service};

use crate::{Guide, Millis, fold, folded_contains};

/// ARIB content_nibble_level_1. The reserved values 0xC and 0xD and the extension value 0xE
/// name no genre and are left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Genre {
    News,
    Sports,
    Information,
    Drama,
    Music,
    Variety,
    Movie,
    Anime,
    Documentary,
    Theatre,
    Hobby,
    Welfare,
    Other,
}

impl Genre {
    pub const ALL: [Genre; 13] = [
        Genre::News,
        Genre::Sports,
        Genre::Information,
        Genre::Drama,
        Genre::Music,
        Genre::Variety,
        Genre::Movie,
        Genre::Anime,
        Genre::Documentary,
        Genre::Theatre,
        Genre::Hobby,
        Genre::Welfare,
        Genre::Other,
    ];

    pub fn lv1(self) -> u8 {
        match self {
            Genre::Other => 0xF,
            g => g as u8,
        }
    }

    pub fn from_lv1(lv1: u8) -> Option<Genre> {
        match lv1 {
            0x0..=0xB => Some(Genre::ALL[usize::from(lv1)]),
            0xF => Some(Genre::Other),
            _ => None,
        }
    }

    /// The programme's main genre: the first one it lists.
    pub fn of(p: &Program) -> Option<Genre> {
        p.genres.first().and_then(|g| Genre::from_lv1(g.lv1))
    }

    /// ARIB STD-B10's Japanese name.
    pub fn label(self) -> &'static str {
        match self {
            Genre::News => "ニュース/報道",
            Genre::Sports => "スポーツ",
            Genre::Information => "情報/ワイドショー",
            Genre::Drama => "ドラマ",
            Genre::Music => "音楽",
            Genre::Variety => "バラエティ",
            Genre::Movie => "映画",
            Genre::Anime => "アニメ/特撮",
            Genre::Documentary => "ドキュメンタリー/教養",
            Genre::Theatre => "劇場/公演",
            Genre::Hobby => "趣味/教育",
            Genre::Welfare => "福祉",
            Genre::Other => "その他",
        }
    }
}

/// A set of genres, one bit per lv1 value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GenreSet(u16);

impl GenreSet {
    pub fn only(g: Genre) -> Self {
        GenreSet(1 << g.lv1())
    }

    pub fn contains(self, g: Genre) -> bool {
        self.0 & (1 << g.lv1()) != 0
    }

    pub fn toggle(&mut self, g: Genre) {
        self.0 ^= 1 << g.lv1();
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    pub fn iter(self) -> impl Iterator<Item = Genre> {
        Genre::ALL.into_iter().filter(move |g| self.contains(*g))
    }

    /// Whether any of the programme's genres is in the set.
    fn matches(self, p: &Program) -> bool {
        p.genres.iter().any(|g| self.0 & (1 << (g.lv1 & 0xF)) != 0)
    }
}

/// A broadcast band: terrestrial, BS, or CS (SKY counts as CS).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Band {
    #[default]
    GR,
    BS,
    CS,
}

impl Band {
    pub const ALL: [Band; 3] = [Band::GR, Band::BS, Band::CS];

    /// A service without a channel is taken as terrestrial.
    pub fn of(service: &Service) -> Band {
        match service.channel.as_ref().map(|c| c.kind) {
            Some(ChannelType::BS) => Band::BS,
            Some(ChannelType::CS | ChannelType::SKY) => Band::CS,
            Some(ChannelType::GR) | None => Band::GR,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Band::GR => "地デジ",
            Band::BS => "BS",
            Band::CS => "CS",
        }
    }
}

/// One-click filters in the filter bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// Only programmes on air now.
    AiringNow,
    /// Only アニメ/特撮.
    Anime,
    /// Only programmes marked as a new series (`[新]` or 🈟 in the name).
    NewSeries,
    /// Only programmes with a recording reservation.
    Reserved,
}

impl Preset {
    pub const ALL: [Preset; 4] = [
        Preset::AiringNow,
        Preset::Anime,
        Preset::NewSeries,
        Preset::Reserved,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Preset::AiringNow => "放送中",
            Preset::Anime => "アニメ",
            Preset::NewSeries => "新番組",
            Preset::Reserved => "予約済み",
        }
    }
}

/// What the guide shows. The default shows every terrestrial programme undimmed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub band: Band,
    /// Programmes with any of these genres match. Empty matches every genre.
    pub genres: GenreSet,
    pub airing_now: bool,
    pub new_series: bool,
    pub reserved_only: bool,
    /// Drop the columns that have no matching programme from now on.
    pub matching_only: bool,
    reserved: BTreeSet<ProgramId>,
    text: String,
    /// `text` folded once, so matching a programme folds only its own text.
    needle: String,
}

impl Filter {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Matched against programme names, descriptions and extended items, ignoring ASCII case and
    /// full-width/half-width differences ([`fold`]). Empty matches every programme.
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_owned();
        self.needle = fold(text.trim());
    }

    /// Updates the set of reserved programme ids matched when `reserved_only` is on.
    pub fn set_reserved(&mut self, reserved: BTreeSet<ProgramId>) {
        self.reserved = reserved;
    }

    pub fn reserved(&self) -> &BTreeSet<ProgramId> {
        &self.reserved
    }

    /// Whether anything narrows the programmes. The band alone does not.
    pub fn narrows(&self) -> bool {
        !self.genres.is_empty()
            || self.airing_now
            || self.new_series
            || self.reserved_only
            || !self.needle.is_empty()
    }

    /// Whether the programme matches every criterion at time `now`. The band is not checked:
    /// it picks columns, see [`Guide::columns`].
    pub fn matches(&self, p: &Program, now: Millis) -> bool {
        (self.genres.is_empty() || self.genres.matches(p))
            && (!self.airing_now || (p.start_at <= now && now < p.end_at()))
            && (!self.new_series || p.name.as_deref().is_some_and(is_new_series))
            && (!self.reserved_only || self.reserved.contains(&p.id))
            && (self.needle.is_empty() || self.text_matches(p))
    }

    fn text_matches(&self, p: &Program) -> bool {
        let extended = p.extended.iter().flatten();
        [&p.name, &p.description]
            .into_iter()
            .flatten()
            .chain(extended.flat_map(|(heading, text)| [heading, text]))
            .any(|text| folded_contains(text, &self.needle))
    }

    pub fn preset_on(&self, preset: Preset) -> bool {
        match preset {
            Preset::AiringNow => self.airing_now,
            Preset::Anime => self.genres == GenreSet::only(Genre::Anime),
            Preset::NewSeries => self.new_series,
            Preset::Reserved => self.reserved_only,
        }
    }

    /// Turns a preset on, or off when it is on. Anime replaces the genre selection.
    pub fn toggle_preset(&mut self, preset: Preset) {
        let on = self.preset_on(preset);
        match preset {
            Preset::AiringNow => self.airing_now = !on,
            Preset::Anime => {
                self.genres = if on {
                    GenreSet::default()
                } else {
                    GenreSet::only(Genre::Anime)
                }
            }
            Preset::NewSeries => self.new_series = !on,
            Preset::Reserved => self.reserved_only = !on,
        }
    }

    /// Clears every criterion and keeps the band and known reservation set.
    pub fn clear(&mut self) {
        *self = Filter {
            band: self.band,
            reserved: std::mem::take(&mut self.reserved),
            ..Filter::default()
        };
    }
}

/// ARIB marks a new series with 新 in a box; Mirakurun writes it as 🈟 or `[新]`.
fn is_new_series(name: &str) -> bool {
    name.contains('\u{1F21F}') || name.contains("[新]")
}

impl Guide {
    /// The filter's band in service order. With `matching_only` and a filter that narrows,
    /// only the services with a matching programme that has not ended by `now`.
    pub fn columns(&self, filter: &Filter, now: Millis) -> Vec<&Service> {
        let hide = filter.matching_only && filter.narrows();
        self.services
            .iter()
            .zip(&self.programs)
            .filter(|(s, _)| Band::of(s) == filter.band)
            .filter(|(_, list)| {
                !hide
                    || list
                        .iter()
                        .any(|p| p.end_at() > now && filter.matches(p, now))
            })
            .map(|(s, _)| s)
            .collect()
    }
}
