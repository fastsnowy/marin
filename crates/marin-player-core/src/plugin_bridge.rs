//! The player's side of the plugin API outside the capture pipeline: what plugins are told (the
//! [`PlayerContext`] and the guide snapshot behind `marin.guide`), hooks and chapter providers.
//!
//! Every call into plugin JavaScript runs off the caller's thread. Hooks cost nothing while no
//! hook extension is enabled: the player context is not even built for them.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use marin_core::chapter::{Chapter, ChapterKind};
use marin_guide::Guide;
use marin_plugin_host::types::{
    ChapterInfo, ChapterKind as PluginChapterKind, Enrichment, GuideEntry, GuideSnapshot, MediaInfo, NotifyLevel, PlaybackState, PlayerContext,
    PluginEvent, ProgramInfo, ServiceInfo,
};
use marin_plugin_host::{Host, StepRef};
use marin_source::{ChannelType, Program, RecordedProgram, Service};

use crate::jst;

/// Event callbacks look for changes this often; captions and chapters last seconds, so this misses none.
pub const HOOK_POLL_EVERY: Duration = Duration::from_millis(250);
/// The guide snapshot is rebuilt at most this often while SSE events keep changing the guide.
pub const GUIDE_SYNC_EVERY: Duration = Duration::from_secs(10);

static GUIDE_GENERATION: AtomicU64 = AtomicU64::new(1);

/// A number no other guide state had, for telling the plugin host's snapshot is stale.
pub fn next_guide_generation() -> u64 {
    GUIDE_GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// Set while some hook extension is enabled, so events raised elsewhere are queued only then.
static HOOKS_ON: AtomicBool = AtomicBool::new(false);
static QUEUED: Mutex<Vec<PluginEvent>> = Mutex::new(Vec::new());

/// Queues an event raised outside the player's frame loop (a saved recording, a saved capture)
/// for the enabled hooks. Does nothing while no hook is enabled.
pub fn emit(event: PluginEvent) {
    if HOOKS_ON.load(Ordering::Relaxed) {
        QUEUED.lock().unwrap_or_else(PoisonError::into_inner).push(event);
    }
}

fn take_queued() -> Vec<PluginEvent> {
    std::mem::take(&mut *QUEUED.lock().unwrap_or_else(PoisonError::into_inner))
}

pub fn channel_type_label(kind: ChannelType) -> &'static str {
    match kind {
        ChannelType::GR => "GR",
        ChannelType::BS => "BS",
        ChannelType::CS => "CS",
        ChannelType::SKY => "SKY",
    }
}

/// ARIB STD-B10 main genre names, each once, in the programme's order.
pub fn genre_labels(genres: &[marin_source::Genre]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for label in genres.iter().filter_map(|g| marin_guide::Genre::from_lv1(g.lv1)).map(marin_guide::Genre::label) {
        if !out.iter().any(|l| l == label) {
            out.push(label.to_owned());
        }
    }
    out
}

/// What plugins are told about a guide programme. `broadcast_time` stays empty: it comes from the
/// stream, which only the programme playing has.
pub fn program_info(p: &Program, service: Option<&Service>) -> ProgramInfo {
    ProgramInfo {
        name: p.name.clone(),
        service: service.map(|s| s.name.clone()),
        broadcast_time: None,
        description: p.description.clone(),
        extended: p.extended.clone().unwrap_or_default(),
        genres: genre_labels(&p.genres),
        start_at: Some(jst::rfc3339(p.start_at)),
        duration_ms: u64::try_from(p.duration).ok(),
        service_id: Some(p.service_id.0),
        network_id: Some(p.network_id.0),
        event_id: Some(p.event_id.0),
        channel_type: service.and_then(|s| s.channel.as_ref()).map(|c| channel_type_label(c.kind).to_owned()),
    }
}

/// A service with nothing known to be on air.
pub fn service_only_info(service: &Service) -> ProgramInfo {
    ProgramInfo {
        service: Some(service.name.clone()),
        service_id: Some(service.service_id.0),
        network_id: Some(service.network_id.0),
        channel_type: service.channel.as_ref().map(|c| channel_type_label(c.kind).to_owned()),
        ..ProgramInfo::default()
    }
}

pub fn recorded_program_info(r: &RecordedProgram) -> ProgramInfo {
    ProgramInfo {
        name: Some(r.title.clone()).filter(|t| !t.is_empty()),
        service: r.channel_name.clone(),
        broadcast_time: (r.start_at > 0).then(|| jst::rfc3339(r.start_at)),
        description: r.description.clone(),
        extended: r.extended.clone().unwrap_or_default(),
        start_at: (r.start_at > 0).then(|| jst::rfc3339(r.start_at)),
        duration_ms: (r.duration_ms > 0).then_some(r.duration_ms),
        ..ProgramInfo::default()
    }
}

fn service_info(s: &Service) -> ServiceInfo {
    ServiceInfo {
        id: s.id.0,
        service_id: s.service_id.0,
        network_id: s.network_id.0,
        name: s.name.clone(),
        channel_type: s.channel.as_ref().map(|c| channel_type_label(c.kind).to_owned()),
        remote_control_key_id: s.remote_control_key_id.map(u16::from),
    }
}

/// Every TV service and every programme the guide holds.
pub fn guide_snapshot(guide: &Guide) -> GuideSnapshot {
    let services = guide.services();
    let entries = services
        .iter()
        .flat_map(|s| {
            guide.programs(s.id).iter().map(move |p| GuideEntry {
                service_item_id: s.id.0,
                start_ms: p.start_at,
                duration_ms: u64::try_from(p.duration).unwrap_or(0),
                program: program_info(p, Some(s)),
            })
        })
        .collect();
    GuideSnapshot { services: services.iter().map(service_info).collect(), entries }
}

pub fn chapter_info(c: &Chapter) -> ChapterInfo {
    ChapterInfo {
        start_ms: c.start_ms,
        end_ms: c.end_ms,
        kind: match c.kind {
            ChapterKind::Main => PluginChapterKind::Main,
            ChapterKind::Commercial => PluginChapterKind::Commercial,
            ChapterKind::Marker => PluginChapterKind::Marker,
        },
        title: Some(c.title.clone()).filter(|t| !t.is_empty()),
    }
}

/// A plugin's chapter in the player's model; an untitled one is named after its kind.
pub fn chapter_from_info(c: &ChapterInfo) -> Chapter {
    let (kind, default_title) = match c.kind {
        PluginChapterKind::Main => (ChapterKind::Main, "本編"),
        PluginChapterKind::Commercial => (ChapterKind::Commercial, "CM"),
        PluginChapterKind::Marker => (ChapterKind::Marker, "チャプター"),
    };
    Chapter { start_ms: c.start_ms, end_ms: c.end_ms, title: c.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| default_title.to_owned()), kind }
}

/// The caption on screen as plain text: one line per row, blank rows dropped.
pub fn caption_text(screen: &marin_media::Screen) -> Option<String> {
    let text = screen.text();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Only web links open; a plugin cannot launch `file:` or custom-scheme URLs.
pub fn is_web_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    (lower.starts_with("http://") && lower.len() > 7) || (lower.starts_with("https://") && lower.len() > 8)
}

/// What changes in playback, without the position that moves every frame.
fn playback_key(p: &PlaybackState) -> PlaybackState {
    PlaybackState { position_ms: None, ..p.clone() }
}

/// A notice from a thread that ran plugin code: a failed command, a saved file.
pub type PluginNotice = (NotifyLevel, String);

type HookJob = (Arc<Host>, PluginEvent, PlayerContext);

/// Watches the player for the changes plugins registered event callbacks for and delivers them,
/// in order, on one worker thread.
#[derive(Default)]
pub struct PluginHooks {
    seen: Option<Seen>,
    last_poll: Option<Instant>,
    worker: Option<mpsc::Sender<HookJob>>,
}

#[derive(Default)]
struct Seen {
    program: Option<ProgramInfo>,
    enrichment: Option<Enrichment>,
    playback: PlaybackState,
    caption: Option<String>,
    chapter: Option<ChapterInfo>,
}

impl PluginHooks {
    /// Turns hooks off: forgets what was seen, so turning them on again starts afresh, and drops
    /// queued events.
    pub fn disable(&mut self) {
        if HOOKS_ON.swap(false, Ordering::Relaxed) || self.seen.is_some() {
            self.seen = None;
            self.last_poll = None;
            take_queued();
        }
    }

    /// The events since the last call: changes in `ctx` and `chapter`, and queued events. The
    /// first call reports the program and playback as they are. A new
    /// caption carries `caption_pts90k`, the PTS being heard while it shows.
    fn events(&mut self, ctx: &PlayerContext, chapter: Option<&ChapterInfo>, caption_pts90k: Option<u64>) -> Vec<PluginEvent> {
        HOOKS_ON.store(true, Ordering::Relaxed);
        let mut events = Vec::new();
        let first = self.seen.is_none();
        let seen = self.seen.get_or_insert_with(Seen::default);
        if first || seen.program != ctx.program {
            seen.program = ctx.program.clone();
            events.push(PluginEvent::ProgramChanged { program: ctx.program.clone() });
        }
        if seen.enrichment != ctx.enrichment {
            seen.enrichment = ctx.enrichment.clone();
            if let Some(enrichment) = &ctx.enrichment {
                events.push(PluginEvent::EnrichmentChanged { enrichment: enrichment.clone() });
            }
        }
        let playback = playback_key(&ctx.playback);
        if first || seen.playback != playback {
            seen.playback = playback;
            events.push(PluginEvent::PlaybackChanged { playback: ctx.playback.clone() });
        }
        if seen.caption != ctx.caption_text {
            seen.caption = ctx.caption_text.clone();
            if let Some(text) = &ctx.caption_text {
                events.push(PluginEvent::Caption { text: text.clone(), pts90k: caption_pts90k });
            }
        }
        if seen.chapter.as_ref() != chapter {
            seen.chapter = chapter.cloned();
            events.push(PluginEvent::ChapterChanged { chapter: chapter.cloned() });
        }
        events.extend(take_queued());
        events
    }

    /// Whether it is time to look for changes again.
    pub fn due(&self) -> bool {
        self.last_poll.is_none_or(|t| t.elapsed() >= HOOK_POLL_EVERY)
    }

    /// Hands the events since the last poll to the worker thread. Never blocks on plugin code.
    pub fn poll(&mut self, host: &Arc<Host>, ctx: &PlayerContext, chapter: Option<&ChapterInfo>, caption_pts90k: Option<u64>) {
        let now = Instant::now();
        self.last_poll = Some(now);
        let events = self.events(ctx, chapter, caption_pts90k);
        for event in events {
            let mut job = (host.clone(), event, ctx.clone());
            if let Some(worker) = &self.worker {
                match worker.send(job) {
                    Ok(()) => continue,
                    Err(mpsc::SendError(back)) => job = back,
                }
            }
            match spawn_hook_worker() {
                Some(worker) => {
                    let _ = worker.send(job);
                    self.worker = Some(worker);
                }
                None => return,
            }
        }
    }
}

fn spawn_hook_worker() -> Option<mpsc::Sender<HookJob>> {
    let (tx, rx) = mpsc::channel::<HookJob>();
    std::thread::Builder::new()
        .name("marin-plugin-hooks".into())
        .spawn(move || {
            for (host, event, ctx) in rx {
                for (plugin, error) in host.dispatch_event(&event, &ctx) {
                    eprintln!("marin: plugin {plugin}: {:?} callback: {error}", event.kind());
                }
            }
        })
        .map_err(|e| eprintln!("marin: plugin hooks: {e}"))
        .ok()?;
    Some(tx)
}

/// Asks chapter extensions about the recording playing, on a background thread.
#[derive(Default)]
pub struct PluginChapters {
    /// The recording asked about (its `describe()`) and where the answer arrives.
    in_flight: Option<(String, mpsc::Receiver<Vec<ChapterInfo>>)>,
}

impl PluginChapters {
    pub fn request(&mut self, host: Arc<Host>, steps: Vec<StepRef>, media: MediaInfo) {
        let (tx, rx) = mpsc::channel();
        let source = media.source.clone();
        let spawned = std::thread::Builder::new().name("marin-plugin-chapters".into()).spawn(move || {
            let (chapters, failures) = host.provide_chapters(&steps, &media);
            for failure in failures {
                eprintln!("marin: plugin chapters {failure}");
            }
            let _ = tx.send(chapters);
        });
        self.in_flight = spawned.is_ok().then_some((source, rx));
    }

    /// The chapters for the recording named by the returned source, once they arrive.
    pub fn poll(&mut self) -> Option<(String, Vec<ChapterInfo>)> {
        let (source, rx) = self.in_flight.as_ref()?;
        match rx.try_recv() {
            Ok(chapters) => {
                let source = source.clone();
                self.in_flight = None;
                Some((source, chapters))
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.in_flight = None;
                None
            }
        }
    }
}

/// The player's plugin state that is not drawn: hooks, chapter requests, the guide the host has,
/// and messages from command threads.
pub struct PluginBridge {
    pub hooks: PluginHooks,
    pub chapters: PluginChapters,
    /// The host (by address) and guide generation last sent to `update_guide_snapshot`, and when.
    guide_synced: Option<(usize, u64, Instant)>,
    /// The chapter extensions enabled when last looked, so enabling one asks it at once.
    chapter_steps: Vec<StepRef>,
    notices: (mpsc::Sender<PluginNotice>, mpsc::Receiver<PluginNotice>),
}

impl Default for PluginBridge {
    fn default() -> Self {
        Self { hooks: PluginHooks::default(), chapters: PluginChapters::default(), guide_synced: None, chapter_steps: Vec::new(), notices: mpsc::channel() }
    }
}

impl PluginBridge {
    /// Sends `guide` to `host` when either changed: a new host, a loaded guide, or applied
    /// events (at most every [`GUIDE_SYNC_EVERY`] then).
    pub fn sync_guide(&mut self, host: &Arc<Host>, guide: &Guide, generation: u64) {
        let host_ptr = Arc::as_ptr(host) as usize;
        let due = match self.guide_synced {
            None => true,
            Some((ptr, synced, at)) => ptr != host_ptr || (synced != generation && at.elapsed() >= GUIDE_SYNC_EVERY),
        };
        if !due {
            return;
        }
        host.update_guide_snapshot(guide_snapshot(guide));
        self.guide_synced = Some((host_ptr, generation, Instant::now()));
    }

    /// Records the enabled chapter extensions. Returns whether they changed since the last call.
    pub fn chapter_steps_changed(&mut self, steps: &[StepRef]) -> bool {
        if self.chapter_steps == steps {
            return false;
        }
        self.chapter_steps = steps.to_vec();
        true
    }

    /// The next notice a command or save thread sent, if any.
    pub fn try_notice(&self) -> Option<PluginNotice> {
        self.notices.1.try_recv().ok()
    }

    /// Where a background thread sends its notice.
    pub fn notice_sender(&self) -> mpsc::Sender<PluginNotice> {
        self.notices.0.clone()
    }
}

/// How a plugin notification reads over the video: the plugin's name, then its message.
pub fn notice_text(plugin: &str, message: &str) -> String {
    let message = message.trim();
    if plugin.is_empty() { message.to_owned() } else { format!("{plugin}: {message}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(name: &str) -> PlayerContext {
        PlayerContext { program: Some(ProgramInfo { name: Some(name.into()), ..ProgramInfo::default() }), ..PlayerContext::default() }
    }

    fn kinds(events: &[PluginEvent]) -> Vec<marin_plugin_host::types::HookEventKind> {
        events.iter().map(PluginEvent::kind).collect()
    }

    #[test]
    fn hooks_report_changes_once() {
        use marin_plugin_host::types::HookEventKind as K;
        let mut hooks = PluginHooks::default();
        let first = hooks.events(&ctx("a"), None, None);
        assert_eq!(kinds(&first), [K::ProgramChanged, K::PlaybackChanged]);
        assert!(hooks.events(&ctx("a"), None, None).is_empty());

        let mut moved = ctx("a");
        moved.playback.position_ms = Some(5_000);
        assert!(hooks.events(&moved, None, None).is_empty(), "the position alone is no playback change");

        let mut changed = ctx("b");
        changed.playback.paused = true;
        changed.caption_text = Some("こんにちは".into());
        changed.enrichment = Some(Enrichment { work: Some("w".into()), ..Enrichment::default() });
        let chapter = ChapterInfo { start_ms: 0, ..ChapterInfo::default() };
        let events = hooks.events(&changed, Some(&chapter), Some(270_000));
        assert_eq!(kinds(&events), [K::ProgramChanged, K::EnrichmentChanged, K::PlaybackChanged, K::Caption, K::ChapterChanged]);
        assert_eq!(events[3], PluginEvent::Caption { text: "こんにちは".into(), pts90k: Some(270_000) });
        assert!(hooks.events(&changed, Some(&chapter), None).is_empty());
        hooks.disable();
    }

    #[test]
    fn caption_text_and_urls() {
        assert!(caption_text(&marin_media::Screen::default()).is_none());
        assert!(is_web_url("https://example.com/a"));
        assert!(is_web_url(" HTTP://example.com"));
        assert!(!is_web_url("file:///etc/passwd"));
        assert!(!is_web_url("javascript:alert(1)"));
        assert!(!is_web_url("https://"));
    }

    #[test]
    fn chapters_round_trip_and_untitled_ones_are_named_by_kind() {
        let c = Chapter { start_ms: 1_000, end_ms: Some(2_000), title: "OP".into(), kind: ChapterKind::Main };
        assert_eq!(chapter_from_info(&chapter_info(&c)), c);
        let cm = chapter_from_info(&ChapterInfo { start_ms: 5, end_ms: None, kind: PluginChapterKind::Commercial, title: None });
        assert_eq!((cm.title.as_str(), cm.kind), ("CM", ChapterKind::Commercial));
    }

    #[test]
    fn genres_are_named_once_in_order() {
        let g = |lv1| marin_source::Genre { lv1, lv2: 0, un1: 0, un2: 0 };
        assert_eq!(genre_labels(&[g(0x7), g(0x7), g(0x0), g(0xC)]), ["アニメ/特撮", "ニュース/報道"]);
    }

    #[test]
    fn notices_name_the_plugin() {
        assert_eq!(notice_text("Foo", " done "), "Foo: done");
        assert_eq!(notice_text("", "done"), "done");
    }
}
