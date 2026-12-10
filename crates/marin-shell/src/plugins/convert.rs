//! What the player knows, as plugins are told it (`marin_plugins::api`), and what plugins answer,
//! as the player uses it.

use marin_capture::Meta;
use marin_core::chapter::{Chapter, ChapterKind};
use marin_player_core::jst;
use marin_player_core::playback::PlaybackOrigin;
use marin_player_core::player::{NotifyLevel, PlayerCore};
use marin_plugins::api::{self, Enrichment, PlaybackMode, PlayerState, Program};
use marin_source::{ChannelType, Service};

/// What `Marin.player()` reports of `core`.
pub fn player_state<F: Send + 'static>(core: &PlayerCore<F>) -> PlayerState {
    let view = core.view();
    let meta = core.capture_meta();
    let mode = match (view.playing, core.playback()) {
        (false, _) => PlaybackMode::Idle,
        (true, PlaybackOrigin::Live) => PlaybackMode::Live,
        (true, _) => PlaybackMode::File,
    };
    PlayerState {
        mode,
        service: meta.service.unwrap_or_default(),
        title: meta.program.unwrap_or_default(),
        paused: view.paused,
        position_ms: view.position_ms.map_or(0.0, |(at, _)| at as f64),
        duration_ms: view.position_ms.map(|(_, d)| d as f64),
        recording: view.recording.is_some(),
        broadcast_time_ms: core.broadcast_time_ms().map(|t| t as f64),
    }
}

/// Whether `next` differs from `last` by more than the playback position or broadcast time moving
/// on by less than a second, so the coalesced `player` event is not re-queued every frame.
pub fn worth_emitting(last: &PlayerState, next: &PlayerState) -> bool {
    let moved = (last.position_ms - next.position_ms).abs() >= 1000.0;
    let aired = match (last.broadcast_time_ms, next.broadcast_time_ms) {
        (Some(a), Some(b)) => (a - b).abs() >= 1000.0,
        (a, b) => a.is_some() != b.is_some(),
    };
    moved || aired || PlayerState { position_ms: last.position_ms, broadcast_time_ms: last.broadcast_time_ms, ..next.clone() } != *last
}

/// The programme playing, as the guide or the recorder has it; `None` for a file.
pub fn program<F: Send + 'static>(core: &PlayerCore<F>) -> Option<Program> {
    match core.playback() {
        PlaybackOrigin::Live => {
            let live = core.live()?;
            let service = &live.service;
            let mut program = match live.on_air_program(service) {
                Some(p) => Program {
                    name: p.name.clone().unwrap_or_default(),
                    description: p.description.clone(),
                    extended: p.extended.clone().unwrap_or_default(),
                    genres: genre_labels(&p.genres),
                    start_at: Some(jst::rfc3339(p.start_at)),
                    duration_ms: Some(p.duration as f64),
                    event_id: Some(u32::from(p.event_id.0)),
                    ..Program::default()
                },
                None => Program::default(),
            };
            program.service = service.name.clone();
            program.network_id = Some(u32::from(service.network_id.0));
            program.service_id = Some(u32::from(service.service_id.0));
            program.channel_type = channel_type(service);
            Some(program)
        }
        PlaybackOrigin::Recorded(r) => {
            let p = &r.program;
            Some(Program {
                name: p.title.clone(),
                service: p.channel_name.clone().unwrap_or_default(),
                description: p.description.clone(),
                extended: p.extended.clone().unwrap_or_default(),
                start_at: (p.start_at > 0).then(|| jst::rfc3339(p.start_at)),
                duration_ms: (p.duration_ms > 0).then_some(p.duration_ms as f64),
                ..Program::default()
            })
        }
        PlaybackOrigin::File(_) => None,
    }
}

/// The `tune` event for `service`.
pub fn tune(service: &Service) -> api::Tune {
    api::Tune { service: service.name.clone(), network_id: Some(u32::from(service.network_id.0)), service_id: Some(u32::from(service.service_id.0)) }
}

fn channel_type(service: &Service) -> Option<String> {
    service.channel.as_ref().map(|c| {
        match c.kind {
            ChannelType::GR => "GR",
            ChannelType::BS => "BS",
            ChannelType::CS => "CS",
            ChannelType::SKY => "SKY",
        }
        .to_owned()
    })
}

/// ARIB STD-B10 main genre names, each once, in the programme's order.
fn genre_labels(genres: &[marin_source::Genre]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for label in genres.iter().filter_map(|g| marin_guide::Genre::from_lv1(g.lv1)).map(marin_guide::Genre::label) {
        if !out.iter().any(|l| l == label) {
            out.push(label.to_owned());
        }
    }
    out
}

/// Several enrichers' answers as one: the first plugin to name a field wins, tags are joined.
pub fn merge(into: &mut Enrichment, from: Enrichment) {
    into.work = into.work.take().or(from.work);
    into.episode = into.episode.take().or(from.episode);
    into.subtitle = into.subtitle.take().or(from.subtitle);
    for tag in from.tags {
        if !into.tags.contains(&tag) {
            into.tags.push(tag);
        }
    }
    for (k, v) in from.extra {
        into.extra.entry(k).or_insert(v);
    }
}

/// Fills the fields of capture metadata an enricher knows and the guide does not.
pub fn fill_meta(meta: &mut Meta, enrichment: &Enrichment) {
    if meta.work.is_none() {
        meta.work = enrichment.work.clone();
    }
    if meta.episode.is_none() {
        meta.episode = enrichment.episode.clone();
    }
    if meta.subtitle.is_none() {
        meta.subtitle = enrichment.subtitle.clone();
    }
    for tag in &enrichment.tags {
        if !meta.tags.contains(tag) {
            meta.tags.push(tag.clone());
        }
    }
    for (k, v) in &enrichment.extra {
        meta.extra.entry(k.clone()).or_insert_with(|| v.clone());
    }
}

/// A plugin's chapters as the player's timeline holds them; chapters without a usable start are
/// left out.
pub fn chapters(from: Vec<api::Chapter>) -> Vec<Chapter> {
    from.into_iter()
        .filter(|c| c.start_ms.is_finite() && c.start_ms >= 0.0)
        .map(|c| Chapter {
            start_ms: c.start_ms as u64,
            end_ms: c.end_ms.filter(|e| e.is_finite() && *e >= c.start_ms).map(|e| e as u64),
            title: c.title.unwrap_or_default(),
            kind: match c.kind {
                api::ChapterKind::Main => ChapterKind::Main,
                api::ChapterKind::Commercial => ChapterKind::Commercial,
                api::ChapterKind::Marker => ChapterKind::Marker,
            },
        })
        .collect()
}

pub fn level(level: api::NotifyLevel) -> NotifyLevel {
    match level {
        api::NotifyLevel::Info => NotifyLevel::Info,
        api::NotifyLevel::Warn => NotifyLevel::Warn,
        api::NotifyLevel::Error => NotifyLevel::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_player_event_follows_state_but_not_every_frame_of_position() {
        let last = PlayerState { title: "a".into(), position_ms: 1000.0, ..PlayerState::default() };
        assert!(!worth_emitting(&last, &PlayerState { position_ms: 1500.0, ..last.clone() }));
        assert!(worth_emitting(&last, &PlayerState { position_ms: 2000.0, ..last.clone() }));
        assert!(worth_emitting(&last, &PlayerState { paused: true, ..last.clone() }));
    }

    #[test]
    fn the_player_event_follows_the_broadcast_time_once_a_second() {
        let last = PlayerState { broadcast_time_ms: Some(1_000_000.0), ..PlayerState::default() };
        assert!(!worth_emitting(&last, &PlayerState { broadcast_time_ms: Some(1_000_500.0), ..last.clone() }));
        assert!(worth_emitting(&last, &PlayerState { broadcast_time_ms: Some(1_001_000.0), ..last.clone() }));
        assert!(worth_emitting(&last, &PlayerState { broadcast_time_ms: Some(940_000.0), ..last.clone() }), "a seek back");
        assert!(worth_emitting(&last, &PlayerState { broadcast_time_ms: None, ..last.clone() }));
    }

    #[test]
    fn enrichers_merge_first_wins_and_fill_only_what_the_capture_lacks() {
        let mut all = Enrichment { work: Some("A".into()), tags: vec!["x".into()], ..Enrichment::default() };
        merge(&mut all, Enrichment { work: Some("B".into()), episode: Some("3".into()), tags: vec!["x".into(), "y".into()], ..Enrichment::default() });
        assert_eq!((all.work.as_deref(), all.episode.as_deref(), all.tags.clone()), (Some("A"), Some("3"), vec!["x".to_owned(), "y".to_owned()]));
        let mut meta = Meta { episode: Some("1".into()), ..Meta::default() };
        fill_meta(&mut meta, &all);
        assert_eq!((meta.work.as_deref(), meta.episode.as_deref(), meta.tags.len()), (Some("A"), Some("1"), 2));
    }

    #[test]
    fn plugin_chapters_keep_their_kind_and_drop_bad_starts() {
        let got = chapters(vec![
            api::Chapter { start_ms: 0.0, end_ms: Some(500.0), kind: api::ChapterKind::Commercial, title: Some("CM".into()) },
            api::Chapter { start_ms: f64::NAN, end_ms: None, kind: api::ChapterKind::Main, title: None },
            api::Chapter { start_ms: 500.0, end_ms: Some(100.0), kind: api::ChapterKind::Main, title: None },
        ]);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].kind, got[0].end_ms, got[1].end_ms), (ChapterKind::Commercial, Some(500), None));
    }
}
