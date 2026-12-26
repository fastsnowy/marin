//! What the player knows, as plugins are told it (`marin_plugins::api`), and what plugins answer,
//! as the player uses it.

use marin_capture::Meta;
use marin_core::chapter::{Chapter, ChapterKind};
use marin_player_core::jst;
use marin_player_core::playback::PlaybackOrigin;
use marin_player_core::player::{NotifyLevel, PlayerCore, PlayerView};
use marin_plugins::api::{self, Enrichment, PlaybackMode, Program, State};
use marin_media::DualMono;
use marin_source::{ChannelType, Service};

/// What `Marin.state()` reports of `core`, with the programme and enrichment the host keeps.
pub fn state<F: Send + 'static>(core: &PlayerCore<F>, program: Option<Program>, enrichment: Option<Enrichment>) -> State {
    let view = core.view();
    let mode = match (view.playing, core.playback()) {
        (false, _) => PlaybackMode::Idle,
        (true, PlaybackOrigin::Live) => PlaybackMode::Live,
        (true, PlaybackOrigin::File(_)) => PlaybackMode::File,
        (true, PlaybackOrigin::Recorded(_)) => PlaybackMode::Recorded,
    };
    let ms = |ticks: i64| ticks as f64 / 90.0;
    State {
        mode,
        title: core.capture_meta().program.unwrap_or_default(),
        paused: view.paused,
        busy: view.busy_tuning,
        failed: view.failed,
        position_ms: view.position_ms.map(|(at, _)| at as f64),
        duration_ms: view.position_ms.map(|(_, d)| d as f64),
        broadcast_time_ms: core.broadcast_time_ms().map(|t| t as f64),
        timeshift: view
            .timeline
            .filter(|_| view.live_source)
            .map(|t| api::Timeshift { oldest_ms: ms(t.oldest), live_ms: ms(t.live), at_ms: ms(t.at), at_live: view.at_live }),
        chapters: view.chapters.iter().map(chapter).collect(),
        tracks: tracks(view, core.settings().captions),
        service: core.live().filter(|_| mode == PlaybackMode::Live).map(|l| service(&l.service)),
        program,
        enrichment,
        recording: view.recording.as_ref().map(|r| api::RecordingInfo {
            elapsed_ms: r.elapsed.as_millis() as f64,
            stop_at_ms: r.stop_at.map(|t| t as f64),
            stopping: r.stopping,
        }),
        capturing: view.capturing,
        capture: crate::capture::selection(),
        guide: crate::guide::view_state(),
        settings_window: crate::settings::window_state(),
        source: core.media_source(),
        volume: decimal(core.settings().volume),
        muted: core.settings().muted,
        always_on_top: core.settings().always_on_top,
    }
}

fn chapter(c: &Chapter) -> api::Chapter {
    api::Chapter {
        start_ms: c.start_ms as f64,
        end_ms: c.end_ms.map(|e| e as f64),
        kind: match c.kind {
            ChapterKind::Main => api::ChapterKind::Main,
            ChapterKind::Commercial => api::ChapterKind::Commercial,
            ChapterKind::Marker => api::ChapterKind::Marker,
        },
        title: (!c.title.is_empty()).then(|| c.title.clone()),
    }
}

fn tracks(view: &PlayerView, captions_on: bool) -> api::Tracks {
    let tracks = view.tracks.clone().unwrap_or_default();
    let sel = &view.selection;
    api::Tracks {
        video: tracks
            .video
            .iter()
            .map(|v| api::Track { pid: u32::from(v.pid.value()), component_tag: v.component_tag.map(u32::from), dual_mono: false, languages: Vec::new() })
            .collect(),
        video_pid: sel.video.map(|p| u32::from(p.value())),
        audio: tracks
            .audio
            .iter()
            .map(|a| api::Track { pid: u32::from(a.pid.value()), component_tag: a.component_tag.map(u32::from), dual_mono: a.dual_mono, languages: Vec::new() })
            .collect(),
        captions: tracks
            .captions
            .iter()
            .map(|c| api::Track {
                pid: u32::from(c.pid.value()),
                component_tag: c.component_tag.map(u32::from),
                dual_mono: false,
                languages: c.languages.iter().map(|l| String::from_utf8_lossy(&l.code).into_owned()).collect(),
            })
            .collect(),
        audio_pid: sel.audio.map(|p| u32::from(p.value())),
        dual_mono: match sel.dual_mono {
            DualMono::Main => api::DualMono::Main,
            DualMono::Sub => api::DualMono::Sub,
            DualMono::Both => api::DualMono::Both,
        },
        caption_pid: sel.caption.filter(|_| captions_on).map(|p| u32::from(p.value())),
        caption_language: u32::from(sel.caption_language),
    }
}

/// Whether `next` differs from `last` by more than the time fields moving on by less than a
/// second, so the coalesced `state` event is not re-queued every frame.
pub fn worth_emitting(last: &State, next: &State) -> bool {
    let far = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() >= 1000.0,
        (a, b) => a.is_some() != b.is_some(),
    };
    let shift = |s: &State| s.timeshift.as_ref().map(|t| (t.oldest_ms, t.live_ms, t.at_ms));
    let shift_far = match (shift(last), shift(next)) {
        (Some(a), Some(b)) => far(Some(a.0), Some(b.0)) || far(Some(a.1), Some(b.1)) || far(Some(a.2), Some(b.2)),
        (a, b) => a.is_some() != b.is_some(),
    };
    let elapsed = |s: &State| s.recording.as_ref().map(|r| r.elapsed_ms);
    let moved = far(last.position_ms, next.position_ms) || far(last.broadcast_time_ms, next.broadcast_time_ms) || shift_far || far(elapsed(last), elapsed(next));
    moved || without_time(last) != without_time(next)
}

fn without_time(s: &State) -> State {
    let mut s = s.clone();
    s.position_ms = None;
    s.broadcast_time_ms = None;
    if let Some(t) = &mut s.timeshift {
        (t.oldest_ms, t.live_ms, t.at_ms) = (0.0, 0.0, 0.0);
    }
    if let Some(r) = &mut s.recording {
        r.elapsed_ms = 0.0;
    }
    s
}

/// `value` as the decimal it is written as (`0.3`, not `0.30000001192092896`).
fn decimal(value: f32) -> f64 {
    value.to_string().parse().unwrap_or_default()
}

/// marin's settings as plugins read them (`Marin.appSettings()`): `settings.json`, with each `f32`
/// as the decimal it is saved as.
pub fn app_settings(settings: &marin_player_core::state::Settings) -> serde_json::Value {
    serde_json::to_string(settings).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// The programme playing, as the guide or the recorder has it; `None` for a file.
pub fn program<F: Send + 'static>(core: &PlayerCore<F>) -> Option<Program> {
    match core.playback() {
        PlaybackOrigin::Live => {
            let live = core.live()?;
            let service = &live.service;
            Some(match live.on_air_program(service) {
                Some(p) => guide_program(service, p),
                None => Program {
                    service: service.name.clone(),
                    network_id: Some(u32::from(service.network_id.0)),
                    service_id: Some(u32::from(service.service_id.0)),
                    channel_type: channel_type(service),
                    ..Program::default()
                },
            })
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

/// `service` as plugins see it.
pub fn service(service: &Service) -> api::Service {
    api::Service {
        name: service.name.clone(),
        network_id: u32::from(service.network_id.0),
        service_id: u32::from(service.service_id.0),
        channel_type: channel_type(service),
    }
}

/// A guide programme of `service` as plugins see it.
pub fn guide_program(service: &Service, p: &marin_source::Program) -> Program {
    Program {
        name: p.name.clone().unwrap_or_default(),
        service: service.name.clone(),
        description: p.description.clone(),
        extended: p.extended.clone().unwrap_or_default(),
        genres: genre_labels(&p.genres),
        start_at: Some(jst::rfc3339(p.start_at)),
        duration_ms: Some(p.duration as f64),
        network_id: Some(u32::from(service.network_id.0)),
        service_id: Some(u32::from(service.service_id.0)),
        event_id: Some(u32::from(p.event_id.0)),
        channel_type: channel_type(service),
    }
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

/// Applies metadata an enricher plugin provides over the capture's extracted defaults.
pub fn fill_meta(meta: &mut Meta, enrichment: &Enrichment) {
    if let Some(work) = &enrichment.work {
        meta.work = Some(work.clone());
    }
    if let Some(episode) = &enrichment.episode {
        meta.episode = Some(episode.clone());
    }
    if let Some(subtitle) = &enrichment.subtitle {
        meta.subtitle = Some(subtitle.clone());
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

pub fn recording_source(source: marin_player_core::library::RecordingSource) -> api::RecordingSource {
    use marin_player_core::library::RecordingSource as S;
    match source {
        S::Local => api::RecordingSource::Local,
        S::EpgStation => api::RecordingSource::Epgstation,
        S::KonomiTv => api::RecordingSource::Konomitv,
    }
}

/// A library entry as `Marin.recordings()` lists it: a local file by its path, a recorder's by
/// the recorder's id.
pub fn recording(entry: &marin_player_core::library::RecordingEntry) -> api::Recording {
    use marin_player_core::library::RecordingTarget;
    let id = match &entry.target {
        RecordingTarget::Local(path) => path.display().to_string(),
        RecordingTarget::Remote(program) => program.id.clone(),
    };
    api::Recording {
        id,
        source: recording_source(entry.source),
        title: entry.title.clone(),
        series_title: entry.series_title.clone(),
        channel: entry.channel.clone(),
        start_at_ms: entry.at as f64,
        duration_ms: entry.duration_ms.map(|d| d as f64),
        size_bytes: entry.size_bytes.map(|b| b as f64),
        chapters: entry.chapter_count as u32,
        playable: entry.playable,
    }
}

pub fn capture_file(entry: &marin_player_core::library::CaptureEntry) -> api::CaptureFile {
    let meta = &entry.meta;
    api::CaptureFile {
        path: entry.path.display().to_string(),
        series_title: entry.series_title.clone(),
        modified_ms: entry.modified_ms as f64,
        work: meta.work.clone(),
        episode: meta.episode.clone(),
        program: meta.program.clone(),
        service: meta.service.clone(),
        captured_at: meta.captured_at.clone(),
    }
}

pub fn reservation(r: &marin_source::Reservation) -> api::Reservation {
    let parts = r.program_id.map(marin_source::ProgramId::parts);
    let service = r.service_id.map(|s| ((s.0 / 100_000) as u32, (s.0 % 100_000) as u32));
    api::Reservation {
        id: r.id.clone(),
        network_id: parts.map(|(n, _, _)| u32::from(n.0)).or_else(|| service.map(|(n, _)| n)),
        service_id: parts.map(|(_, s, _)| u32::from(s.0)).or_else(|| service.map(|(_, s)| s)),
        event_id: parts.map(|(_, _, e)| u32::from(e.0)),
        channel: r.channel_name.clone(),
        title: r.title.clone(),
        start_at_ms: r.start_at as f64,
        end_at_ms: r.end_at as f64,
        by_rule: r.is_rule,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_read_the_volume_as_it_is_saved() {
        let settings = marin_player_core::state::Settings { volume: 0.3, ..Default::default() };
        assert_eq!(app_settings(&settings)["volume"], serde_json::json!(0.3));
        assert_eq!(decimal(0.3), 0.3);
    }

    #[test]
    fn the_state_event_follows_changes_but_time_only_once_a_second() {
        let last = State {
            title: "a".into(),
            position_ms: Some(1000.0),
            broadcast_time_ms: Some(1_000_000.0),
            timeshift: Some(api::Timeshift { oldest_ms: 0.0, live_ms: 60_000.0, at_ms: 59_000.0, at_live: false }),
            ..State::default()
        };
        assert!(!worth_emitting(&last, &State { position_ms: Some(1500.0), broadcast_time_ms: Some(1_000_500.0), ..last.clone() }));
        assert!(worth_emitting(&last, &State { position_ms: Some(2000.0), ..last.clone() }));
        assert!(worth_emitting(&last, &State { broadcast_time_ms: Some(940_000.0), ..last.clone() }), "a seek back");
        assert!(worth_emitting(&last, &State { broadcast_time_ms: None, ..last.clone() }));
        let live = |live_ms| Some(api::Timeshift { oldest_ms: 0.0, live_ms, at_ms: 59_000.0, at_live: false });
        assert!(!worth_emitting(&last, &State { timeshift: live(60_400.0), ..last.clone() }));
        assert!(worth_emitting(&last, &State { timeshift: live(61_000.0), ..last.clone() }));
        assert!(worth_emitting(&last, &State { paused: true, ..last.clone() }));
    }

    #[test]
    fn enrichers_merge_first_wins_and_override_extracted_meta() {
        let mut all = Enrichment { work: Some("A".into()), tags: vec!["x".into()], ..Enrichment::default() };
        merge(&mut all, Enrichment { work: Some("B".into()), episode: Some("3".into()), tags: vec!["x".into(), "y".into()], ..Enrichment::default() });
        assert_eq!((all.work.as_deref(), all.episode.as_deref(), all.tags.clone()), (Some("A"), Some("3"), vec!["x".to_owned(), "y".to_owned()]));
        let mut meta = Meta { work: Some("extracted".into()), episode: Some("1".into()), ..Meta::default() };
        fill_meta(&mut meta, &all);
        assert_eq!((meta.work.as_deref(), meta.episode.as_deref(), meta.tags.len()), (Some("A"), Some("3"), 2));
        let partial = Enrichment { work: Some("C".into()), ..Enrichment::default() };
        fill_meta(&mut meta, &partial);
        assert_eq!((meta.work.as_deref(), meta.episode.as_deref()), (Some("C"), Some("3")));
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
