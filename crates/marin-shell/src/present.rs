//! What the player screen draws, as plain data the core thread builds from `PlayerCore` after
//! every tick: labels already formatted, choices paired with the action that picks them.

use std::collections::HashMap;
use std::sync::Arc;

use marin_core::chapter::{self, ChapterKind};
use marin_guide::{Band, Genre};
use marin_media::{DualMono, Pid, Selection, Tracks};
use marin_player_core::jst::{self, now_ms};
use marin_player_core::playback::{self, PlaybackOrigin};
use marin_player_core::player::{GuideState, NotifyLevel, PlayerCore};
use marin_player_core::state::{Settings, ToolbarItem};
use marin_player_core::{keymap, record, timeshift, tracks};
use marin_source::{Program, ServiceItemId};

pub type LogoUris = Arc<HashMap<ServiceItemId, Arc<str>>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub window_title: String,
    pub title: String,
    pub subtitle: String,
    pub logo: Option<Arc<str>>,
    pub status: Option<String>,
    pub failed: bool,
    pub shown: bool,
    pub notice: Option<(String, Level)>,
    pub capturing: bool,
    pub record_label: Option<String>,
    pub paused: bool,
    pub live_source: bool,
    pub at_live: bool,
    pub live_label: String,
    pub seek: Option<Seek>,
    pub position_ms: Option<(u64, u64)>,
    pub has_chapters: bool,
    pub has_commercials: bool,
    pub has_mirakurun: bool,
    pub playing_live: bool,
    pub band: Option<Band>,
    pub channels: Vec<Channel>,
    pub tracks: Vec<TrackSection>,
    pub info: Vec<Block>,
    pub prefs: Prefs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Info,
    Warn,
    Error,
}

impl From<NotifyLevel> for Level {
    fn from(level: NotifyLevel) -> Self {
        match level {
            NotifyLevel::Info => Level::Info,
            NotifyLevel::Warn => Level::Warn,
            NotifyLevel::Error => Level::Error,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prefs {
    pub volume: f32,
    pub muted: bool,
    pub captions: bool,
    pub always_on_top: bool,
    pub auto_skip_cm: bool,
    pub seek_step: i64,
    pub hide_ms: u64,
    pub keys: Vec<(String, marin_player_core::keymap::Command)>,
    /// The first key the settings give each player command, as they write it.
    pub shortcuts: Vec<(marin_player_core::keymap::Command, String)>,
    pub toolbar: Vec<ToolbarItem>,
    /// The user's keys for plugin commands and buttons, so the plugin bindings follow them.
    pub plugin_keys: std::collections::BTreeMap<String, Vec<String>>,
}

impl Prefs {
    pub fn of(s: &Settings) -> Self {
        Prefs {
            volume: s.volume,
            muted: s.muted,
            captions: s.captions,
            always_on_top: s.always_on_top,
            auto_skip_cm: s.auto_skip_cm,
            seek_step: i64::from(s.clamped_seek_step_secs()),
            hide_ms: u64::from(s.clamped_controls_hide_ms()),
            keys: crate::keys::player_bindings(s),
            shortcuts: keymap::COMMANDS
                .iter()
                .filter(|c| c.context.starts_with("Player"))
                .filter_map(|c| Some((c.command, keymap::effective_keys(s, c.command).into_iter().next()?)))
                .collect(),
            toolbar: s.visible_toolbar_items(),
            plugin_keys: s.plugin_command_keys.clone(),
        }
    }

    pub fn level(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume.clamp(0.0, 1.0) }
    }
}

/// The seek bar, as fractions of its width.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seek {
    /// Where the buffered span starts (0 for a recording).
    pub oldest: f32,
    pub at: f32,
    /// CM spans of a recording.
    pub commercials: Vec<(f32, f32)>,
    /// Chapter starts of a recording.
    pub ticks: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub id: ServiceItemId,
    pub band: Band,
    pub name: String,
    pub logo: Option<Arc<str>>,
    pub program: String,
    pub progress: Option<f32>,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackSection {
    pub label: &'static str,
    /// The captions switch, in the caption section.
    pub switch: Option<bool>,
    pub rows: Vec<Choice>,
    /// Mutually exclusive options shown side by side.
    pub segments: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub label: String,
    pub selected: bool,
    pub pick: Pick,
}

/// A track choice, applied to the current selection by [`Pick::apply`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Video(Pid),
    Audio(Pid),
    DualMono(DualMono),
    Caption(Pid),
    CaptionLanguage(u8),
}

impl Pick {
    pub fn apply(self, mut s: Selection) -> Selection {
        match self {
            Pick::Video(pid) => s.video = Some(pid),
            Pick::Audio(pid) => s.audio = Some(pid),
            Pick::DualMono(mode) => s.dual_mono = mode,
            Pick::Caption(pid) => s.caption = Some(pid),
            Pick::CaptionLanguage(tag) => s.caption_language = tag,
        }
        s
    }
}

/// One part of the programme details panel.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading(String),
    Note(String),
    Badges(Vec<(String, Level)>),
    Fields(Vec<(&'static str, String)>),
    Text(String),
    Labeled(String, String),
    Airtime { span: String, left: String, progress: f32 },
    Section(&'static str),
    Chapter { index: usize, at: String, title: String, active: bool, commercial: bool },
}

/// Builds the snapshot. `band` is the channel drawer's band, `None` for the service's.
pub fn snapshot<F: Send + 'static>(core: &PlayerCore<F>, band: Option<Band>, logos: &LogoUris) -> Snapshot {
    let view = core.view();
    let settings = core.settings();
    // Whole seconds, so the clock alone changes the snapshot once a second, not every tick.
    let now = now_ms() / 1000 * 1000;
    let program = current_program(core, now);
    let (title, subtitle) = top_bar(core, now);
    let position_ms = view.position_ms;
    let seek = match position_ms {
        Some((pos, duration)) => Some(recording_seek(pos, duration, &view.chapters)),
        None => view.timeline.map(|t| Seek { oldest: t.fraction(t.oldest), at: t.fraction(t.at), ..Seek::default() }),
    };
    let live_label = if view.at_live {
        "LIVE".to_owned()
    } else {
        let behind = view.timeline.map_or_else(|| "-0:00".into(), |t| timeshift::behind_label(t.behind()));
        format!("LIVE に戻る ({behind})")
    };
    let record_label = view.recording.as_ref().map(|r| match r.stop_at {
        _ if r.stopping => "保存中...".to_owned(),
        Some(end) => format!("録画中 {} · {} で停止", record::elapsed_label(r.elapsed), jst::hhmm(end)),
        None => format!("録画中 {}", record::elapsed_label(r.elapsed)),
    });
    let service_band = view.service.as_ref().map(Band::of);
    let band = band.or(service_band);
    Snapshot {
        window_title: view.title.clone(),
        title,
        subtitle,
        logo: core.live().filter(|_| core.playback().is_live()).and_then(|l| logos.get(&l.service.id).cloned()),
        status: view.status.clone(),
        failed: view.failed,
        shown: core.has_shown(),
        notice: view.notice.as_ref().map(|n| (n.text.clone(), n.level.into())),
        capturing: view.capturing,
        record_label,
        paused: view.paused,
        live_source: view.live_source,
        at_live: view.at_live,
        live_label,
        seek,
        position_ms,
        has_chapters: !view.chapters.is_empty(),
        has_commercials: view.has_commercials,
        has_mirakurun: view.has_mirakurun,
        playing_live: core.playback().is_live(),
        band,
        channels: channels(core, now, logos),
        tracks: view.tracks.as_ref().map_or_else(Vec::new, |t| track_sections(t, view.selection, settings.captions, program)),
        info: program_info(core, now),
        prefs: Prefs::of(settings),
    }
}

fn current_program<F: Send + 'static>(core: &PlayerCore<F>, now: i64) -> Option<&Program> {
    if !core.playback().is_live() {
        return None;
    }
    let live = core.live()?;
    live.guide.now_next(live.service.id, now).now
}

fn top_bar<F: Send + 'static>(core: &PlayerCore<F>, now: i64) -> (String, String) {
    match (core.playback(), core.live()) {
        (PlaybackOrigin::File(f), _) => (
            f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "ファイル再生".into()),
            "ローカルファイル".to_owned(),
        ),
        (PlaybackOrigin::Recorded(r), _) => {
            let p = &r.program;
            let mut sub = vec![playback::backend_label(p.backend).to_owned()];
            sub.extend(p.channel_name.clone());
            if p.start_at > 0 {
                sub.push(format!("{} {}", jst::date(p.start_at), jst::hhmm(p.start_at)));
            }
            (p.title.clone(), sub.join("  "))
        }
        (PlaybackOrigin::Live, None) => ("marin".to_owned(), String::new()),
        (PlaybackOrigin::Live, Some(live)) => {
            let on = live.guide.now_next(live.service.id, now);
            let sub = match (on.now, &live.guide_state) {
                (Some(p), _) => format!(
                    "{}–{}  {}  (残り{}分)",
                    jst::hhmm(p.start_at),
                    jst::hhmm(p.end_at()),
                    p.name.as_deref().unwrap_or("(番組名なし)"),
                    jst::minutes_left(now, p.end_at())
                ),
                (None, GuideState::Loading) => "番組情報を読み込み中...".into(),
                (None, GuideState::Failed(e)) => format!("番組情報エラー: {e}"),
                (None, GuideState::Ready) => "番組情報なし".into(),
            };
            (live.service.name.clone(), sub)
        }
    }
}

fn recording_seek(pos: u64, duration_ms: u64, chapters: &[chapter::Chapter]) -> Seek {
    let duration = duration_ms.max(1) as f32;
    let frac = |ms: u64| (ms as f32 / duration).clamp(0.0, 1.0);
    Seek {
        oldest: 0.0,
        at: frac(pos),
        commercials: chapters
            .iter()
            .filter(|c| c.kind == ChapterKind::Commercial)
            .map(|c| (frac(c.start_ms), frac(c.end_ms.unwrap_or(duration_ms))))
            .collect(),
        ticks: chapters.iter().filter(|c| c.start_ms > 0 && c.start_ms < duration_ms).map(|c| frac(c.start_ms)).collect(),
    }
}

fn channels<F: Send + 'static>(core: &PlayerCore<F>, now: i64, logos: &LogoUris) -> Vec<Channel> {
    let Some(live) = core.live() else { return Vec::new() };
    let playing_live = core.playback().is_live();
    live.guide
        .services()
        .iter()
        .map(|service| {
            let on = live.guide.now_next(service.id, now).now;
            Channel {
                id: service.id,
                band: Band::of(service),
                name: service.name.clone(),
                logo: logos.get(&service.id).cloned(),
                program: on.and_then(|p| p.name.clone()).unwrap_or_default(),
                progress: on.map(|p| ((now - p.start_at) as f32 / (p.end_at() - p.start_at).max(1) as f32).clamp(0.0, 1.0)),
                selected: playing_live && service.id == live.service.id,
            }
        })
        .collect()
}

/// The track menu's sections, each only when it offers a choice.
pub fn track_sections(tracks: &Tracks, selection: Selection, captions_on: bool, program: Option<&Program>) -> Vec<TrackSection> {
    let mut sections = Vec::new();
    if !tracks.has_choices(selection) {
        return sections;
    }
    if tracks.video.len() >= 2 {
        let active = tracks.video_for(selection.video).map(|t| t.pid);
        let rows = tracks
            .video
            .iter()
            .enumerate()
            .map(|(i, t)| Choice {
                label: tracks::video_label(t.component_tag, i, tracks.video.len(), program),
                selected: active == Some(t.pid),
                pick: Pick::Video(t.pid),
            })
            .collect();
        sections.push(TrackSection { label: "映像", switch: None, rows, segments: Vec::new() });
    }
    let active_index = tracks.audio_for(selection.audio).and_then(|a| tracks.audio.iter().position(|t| t.pid == a.pid));
    let active = active_index.map(|i| &tracks.audio[i]);
    let dual_mono = active.filter(|a| a.dual_mono);
    if tracks.audio.len() >= 2 || dual_mono.is_some() {
        let rows = if tracks.audio.len() >= 2 {
            tracks
                .audio
                .iter()
                .enumerate()
                .map(|(i, t)| Choice {
                    label: tracks::audio_label(t.component_tag, i, program),
                    selected: active.map(|a| a.pid) == Some(t.pid),
                    pick: Pick::Audio(t.pid),
                })
                .collect()
        } else {
            Vec::new()
        };
        let segments = match (active_index, dual_mono) {
            (Some(i), Some(t)) => tracks::dual_mono_labels(t.component_tag, i, program)
                .into_iter()
                .map(|(mode, label)| Choice { label, selected: selection.dual_mono == mode, pick: Pick::DualMono(mode) })
                .collect(),
            _ => Vec::new(),
        };
        sections.push(TrackSection { label: "音声", switch: None, rows, segments });
    }
    if !tracks.captions.is_empty() {
        let active = tracks.caption_for(selection.caption);
        let rows = if tracks.captions.len() >= 2 {
            tracks
                .captions
                .iter()
                .enumerate()
                .map(|(i, t)| Choice { label: format!("字幕{}", i + 1), selected: active.map(|c| c.pid) == Some(t.pid), pick: Pick::Caption(t.pid) })
                .collect()
        } else {
            Vec::new()
        };
        let segments = match active.filter(|c| c.languages.len() >= 2) {
            Some(cap) => {
                let lang = cap.language_for(selection.caption_language);
                cap.languages
                    .iter()
                    .map(|&l| Choice { label: tracks::caption_language_label(l), selected: lang == l.tag, pick: Pick::CaptionLanguage(l.tag) })
                    .collect()
            }
            None => Vec::new(),
        };
        sections.push(TrackSection { label: "字幕", switch: Some(captions_on), rows, segments });
    }
    sections
}

fn program_info<F: Send + 'static>(core: &PlayerCore<F>, now: i64) -> Vec<Block> {
    let mut out = Vec::new();
    match core.playback() {
        PlaybackOrigin::Live => live_details(core, now, &mut out),
        PlaybackOrigin::Recorded(r) => {
            let p = &r.program;
            out.push(Block::Heading(p.title.clone()));
            let mut badges = vec![(playback::backend_label(p.backend).to_owned(), Level::Info)];
            if core.playback().has_commercials() {
                badges.push(("CM情報あり".to_owned(), Level::Warn));
            }
            out.push(Block::Badges(badges));
            let mut rows = Vec::new();
            if !p.series_title.is_empty() && p.series_title != p.title {
                rows.push(("シリーズ", p.series_title.clone()));
            }
            if let Some(ep) = &p.episode {
                rows.push(("話数", ep.clone()));
            }
            if let Some(ch) = &p.channel_name {
                rows.push(("チャンネル", ch.clone()));
            }
            if p.start_at > 0 {
                rows.push(("放送日時", format!("{} {}", jst::date(p.start_at), jst::hhmm(p.start_at))));
            }
            rows.push(("長さ", playback::clock_label(r.probe.duration_ms)));
            out.push(Block::Fields(rows));
            description(p.description.as_deref(), p.extended.as_ref(), &mut out);
            stream_summary(core, None, &mut out);
            chapter_list(core, &mut out);
        }
        PlaybackOrigin::File(f) => {
            out.push(Block::Heading(f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            out.push(Block::Badges(vec![("ローカルファイル".to_owned(), Level::Info)]));
            let mut rows = Vec::new();
            if let Some(dir) = f.path.parent() {
                rows.push(("フォルダ", dir.display().to_string()));
            }
            rows.push(("長さ", playback::clock_label(f.probe.duration_ms)));
            rows.push(("サイズ", record::format_size(f.probe.total_bytes)));
            out.push(Block::Fields(rows));
            stream_summary(core, None, &mut out);
            chapter_list(core, &mut out);
        }
    }
    out
}

fn live_details<F: Send + 'static>(core: &PlayerCore<F>, now: i64, out: &mut Vec<Block>) {
    let Some(live) = core.live() else {
        out.push(Block::Note("再生中の番組はありません".into()));
        return;
    };
    let on = live.guide.now_next(live.service.id, now);
    out.push(Block::Note(live.service.name.clone()));
    match on.now {
        Some(p) => {
            out.push(Block::Heading(p.name.clone().unwrap_or_else(|| "(番組名なし)".into())));
            out.push(Block::Airtime {
                span: format!("{} {}–{}", jst::date(p.start_at), jst::hhmm(p.start_at), jst::hhmm(p.end_at())),
                left: format!("残り{}分", jst::minutes_left(now, p.end_at())),
                progress: ((now - p.start_at) as f32 / (p.end_at() - p.start_at).max(1) as f32).clamp(0.0, 1.0),
            });
            let mut genres: Vec<String> = Vec::new();
            for g in p.genres.iter().filter_map(|g| Genre::from_lv1(g.lv1)) {
                let label = g.label().to_owned();
                if !genres.contains(&label) {
                    genres.push(label);
                }
            }
            if !genres.is_empty() {
                out.push(Block::Badges(genres.into_iter().map(|g| (g, Level::Info)).collect()));
            }
            description(p.description.as_deref(), p.extended.as_ref(), out);
        }
        None => out.push(Block::Note(
            match &live.guide_state {
                GuideState::Loading => "番組情報を読み込み中...",
                GuideState::Failed(_) => "番組情報を取得できませんでした",
                GuideState::Ready => "番組情報なし",
            }
            .into(),
        )),
    }
    stream_summary(core, on.now, out);
    if let Some(next) = on.next {
        out.push(Block::Section("次の番組"));
        out.push(Block::Note(format!("{}–{}", jst::hhmm(next.start_at), jst::hhmm(next.end_at()))));
        out.push(Block::Text(next.name.clone().unwrap_or_else(|| "(番組名なし)".into())));
    }
}

fn description(text: Option<&str>, extended: Option<&std::collections::BTreeMap<String, String>>, out: &mut Vec<Block>) {
    if let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) {
        out.push(Block::Text(text.to_owned()));
    }
    for (key, value) in extended.into_iter().flatten() {
        if !value.trim().is_empty() {
            out.push(Block::Labeled(key.trim().to_owned(), value.trim().to_owned()));
        }
    }
}

fn stream_summary<F: Send + 'static>(core: &PlayerCore<F>, program: Option<&Program>, out: &mut Vec<Block>) {
    let Some(tracks) = core.current_tracks() else { return };
    let selection = core.selection();
    let mut rows = Vec::new();
    if let Some(video) = tracks.video_for(selection.video) {
        let index = tracks.video.iter().position(|t| t.pid == video.pid).unwrap_or(0);
        let mut label = tracks::video_label(video.component_tag, index, tracks.video.len(), program);
        if let Some(kind) = program.and_then(|p| p.video.as_ref()).and_then(|v| v.resolution.clone()) {
            label = format!("{label} ({kind})");
        }
        rows.push(("映像", label));
    }
    if let Some(audio) = tracks.audio_for(selection.audio) {
        let index = tracks.audio.iter().position(|t| t.pid == audio.pid).unwrap_or(0);
        let mut label = tracks::audio_label(audio.component_tag, index, program);
        if tracks.audio.len() > 1 {
            label = format!("{label}  ({}本中)", tracks.audio.len());
        }
        rows.push(("音声", label));
    }
    if !tracks.captions.is_empty() {
        rows.push(("字幕", format!("{}本", tracks.captions.len())));
    }
    if !rows.is_empty() {
        out.push(Block::Section("再生中のストリーム"));
        out.push(Block::Fields(rows));
    }
}

fn chapter_list<F: Send + 'static>(core: &PlayerCore<F>, out: &mut Vec<Block>) {
    let chapters = core.playback().chapters();
    if chapters.is_empty() {
        return;
    }
    let active = core.playback_position_ms().and_then(|(pos, _)| chapter::current_chapter_index(chapters, pos));
    out.push(Block::Section("チャプター一覧"));
    out.extend(chapters.iter().enumerate().map(|(index, ch)| Block::Chapter {
        index,
        at: playback::clock_label(ch.start_ms),
        title: ch.title.clone(),
        active: active == Some(index),
        commercial: ch.kind == ChapterKind::Commercial,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_change_only_their_part_of_the_selection() {
        let base = Selection { caption_language: 1, ..Selection::default() };
        let audio = Pick::Audio(Pid::new(0x111)).apply(base);
        assert_eq!(audio.audio, Some(Pid::new(0x111)));
        assert_eq!(audio.caption_language, 1);
        assert_eq!(Pick::CaptionLanguage(0).apply(base).caption_language, 0);
        assert_eq!(Pick::DualMono(DualMono::Sub).apply(base).dual_mono, DualMono::Sub);
    }

    #[test]
    fn a_recording_seek_bar_marks_cm_spans_and_chapter_starts() {
        let chapters = vec![
            chapter::Chapter { start_ms: 0, end_ms: Some(1000), title: "A".into(), kind: ChapterKind::Main },
            chapter::Chapter { start_ms: 1000, end_ms: Some(2000), title: "CM".into(), kind: ChapterKind::Commercial },
        ];
        let seek = recording_seek(500, 4000, &chapters);
        assert_eq!(seek.at, 0.125);
        assert_eq!(seek.commercials, vec![(0.25, 0.5)]);
        assert_eq!(seek.ticks, vec![0.25]);
    }

    #[test]
    fn prefs_reflect_visible_reordered_toolbar_items() {
        let mut s = Settings::default();
        assert_eq!(Prefs::of(&s).toolbar, ToolbarItem::ALL);
        s.move_toolbar_item(ToolbarItem::Capture, 0);
        s.set_toolbar_item_visible(ToolbarItem::OpenFile, false);
        let toolbar = Prefs::of(&s).toolbar;
        assert!(!toolbar.contains(&ToolbarItem::OpenFile));
        assert_eq!(toolbar[0], ToolbarItem::Capture);
    }
}
