//! The player's side of the plugin API outside the capture pipeline: what plugins are told (the
//! [`PlayerContext`] and the guide snapshot behind `marin.guide`), what they ask for (the
//! [`HostEffect`]s drained every frame), commands, hooks and chapter providers.
//!
//! Every call into plugin JavaScript runs off the main thread. Hooks cost nothing while no hook
//! extension is enabled: the player context is not even built for them.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use gpui::{App, ClipboardItem, Context, Window};
use marin_core::chapter::{self, Chapter, ChapterKind};
use marin_guide::Guide;
use marin_plugin_host::types::{
    ChapterInfo, ChapterKind as PluginChapterKind, Enrichment, GuideEntry, GuideSnapshot, HostEffect, MediaInfo, NotifyLevel, PlaybackMode, PlaybackState,
    PlayerCommand, PlayerContext, PluginEvent, ProgramInfo, ServiceInfo,
};
use marin_plugin_host::{Host, StepRef};
use marin_source::{ChannelType, Program, RecordedProgram, Service, ServiceItemId};

use crate::playback::PlaybackOrigin;
use crate::timeshift::{self, Goal};
use crate::{Marin, jst, plugins, prefs};

/// How often hooks get a `tick` event.
const TICK_EVERY: Duration = Duration::from_secs(15);
/// Hooks look for changes this often; captions and chapters last seconds, so this misses none.
const HOOK_POLL_EVERY: Duration = Duration::from_millis(250);
/// The guide snapshot is rebuilt at most this often while SSE events keep changing the guide.
const GUIDE_SYNC_EVERY: Duration = Duration::from_secs(10);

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
fn service_only_info(service: &Service) -> ProgramInfo {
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
type PluginNotice = (NotifyLevel, String);

type HookJob = (Arc<Host>, Vec<StepRef>, PluginEvent, PlayerContext);

/// Watches the player for the changes hooks subscribe to and delivers them, in order, on one
/// worker thread.
#[derive(Default)]
pub struct PluginHooks {
    seen: Option<Seen>,
    last_tick: Option<Instant>,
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
            self.last_tick = None;
            self.last_poll = None;
            take_queued();
        }
    }

    /// The events since the last call: changes in `ctx` and `chapter`, queued events, and a tick
    /// every [`TICK_EVERY`]. The first call reports the program and playback as they are. A new
    /// caption carries `caption_pts90k`, the PTS being heard while it shows.
    fn events(&mut self, ctx: &PlayerContext, chapter: Option<&ChapterInfo>, caption_pts90k: Option<u64>, now: Instant) -> Vec<PluginEvent> {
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
        if self.last_tick.is_none_or(|t| now.duration_since(t) >= TICK_EVERY) {
            self.last_tick = Some(now);
            let now_ms = u64::try_from(jst::now_ms()).unwrap_or(0);
            events.push(PluginEvent::Tick { now_ms });
        }
        events
    }

    /// Whether it is time to look for changes again.
    pub fn due(&self) -> bool {
        self.last_poll.is_none_or(|t| t.elapsed() >= HOOK_POLL_EVERY)
    }

    /// Hands the events since the last poll to the worker thread. Never blocks on plugin code.
    pub fn poll(&mut self, host: &Arc<Host>, steps: &[StepRef], ctx: &PlayerContext, chapter: Option<&ChapterInfo>, caption_pts90k: Option<u64>) {
        let now = Instant::now();
        self.last_poll = Some(now);
        let events = self.events(ctx, chapter, caption_pts90k, now);
        for event in events {
            let mut job = (host.clone(), steps.to_vec(), event, ctx.clone());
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
            for (host, steps, event, ctx) in rx {
                for failure in host.dispatch_event(&steps, &event, &ctx) {
                    eprintln!("marin: plugin hook {failure}");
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
    fn poll(&mut self) -> Option<(String, Vec<ChapterInfo>)> {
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
    chapters: PluginChapters,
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

/// How a plugin notification reads over the video: the plugin's name, then its message.
pub fn notice_text(plugin: &str, message: &str) -> String {
    let message = message.trim();
    if plugin.is_empty() { message.to_owned() } else { format!("{plugin}: {message}") }
}

impl Marin {
    /// What plugins are told about the programme playing. Fields nothing knows stay empty.
    pub fn current_program_info(&self) -> ProgramInfo {
        let meta = self.capture_meta();
        let base = match &self.playback {
            PlaybackOrigin::Recorded(r) => recorded_program_info(&r.program),
            PlaybackOrigin::File(_) => ProgramInfo::default(),
            PlaybackOrigin::Live => match self.live() {
                Some(live) => match live.on_air_program(&live.service) {
                    Some(p) => program_info(p, Some(&live.service)),
                    None => service_only_info(&live.service),
                },
                None => ProgramInfo::default(),
            },
        };
        ProgramInfo { name: meta.program.or(base.name.clone()), service: meta.service.or(base.service.clone()), broadcast_time: meta.broadcast_time.map(|t| jst::rfc3339(t.as_millisecond())), ..base }
    }

    /// The programme after the one on air, for live TV.
    pub fn next_program_info(&self) -> Option<ProgramInfo> {
        if !self.playback.is_live() {
            return None;
        }
        let live = self.live()?;
        live.guide.now_next(live.service.id, jst::now_ms()).next.map(|p| program_info(p, Some(&live.service)))
    }

    pub fn plugin_playback_state(&self) -> PlaybackState {
        let mode = match (&self.tuned, &self.playback) {
            (None, _) => PlaybackMode::Idle,
            (Some(_), PlaybackOrigin::Live) => PlaybackMode::Live,
            (Some(_), PlaybackOrigin::File(_)) => PlaybackMode::File,
            (Some(_), PlaybackOrigin::Recorded(_)) => PlaybackMode::Recorded,
        };
        PlaybackState {
            mode,
            paused: self.tuned.as_ref().is_some_and(|t| t.head.player.is_paused()),
            position_ms: self.playback_position_ms().map(|(at, _)| at),
            duration_ms: self.playback.duration_ms(),
            service_item_id: self.playback.is_live().then(|| self.live().map(|l| l.service.id.0)).flatten(),
            recording: self.recording.is_some(),
            source: self.tuned.as_ref().and_then(|_| self.media_source()),
        }
    }

    /// The chapter at the playback position, if the recording has chapters.
    pub fn current_chapter_info(&self) -> Option<ChapterInfo> {
        let (at, _) = self.playback_position_ms()?;
        let chapters = self.playback.chapters();
        chapter::current_chapter_index(chapters, at).map(|i| chapter_info(&chapters[i]))
    }

    /// Everything overlays, panels, commands and hooks are told about the player.
    pub fn current_player_context(&self) -> PlayerContext {
        let playing = self.tuned.is_some();
        PlayerContext {
            program: playing.then(|| self.current_program_info()),
            next_program: self.next_program_info(),
            enrichment: self.enrich.enrichment().cloned(),
            playback: self.plugin_playback_state(),
            caption_text: self.tuned.as_ref().and_then(|t| t.head.player.caption()).and_then(|s| caption_text(&s)),
            chapters: self.playback.chapters().iter().map(chapter_info).collect(),
        }
    }

    /// Sends the guide to the plugin host when either changed: a new host, a loaded guide, or
    /// applied events (at most every [`GUIDE_SYNC_EVERY`] then).
    pub(crate) fn sync_plugin_guide(&mut self, host: &Arc<Host>) {
        let Some(live) = self.mirakurun.as_deref() else { return };
        let host_ptr = Arc::as_ptr(host) as usize;
        let due = match self.plugin_bridge.guide_synced {
            None => true,
            Some((ptr, generation, at)) => ptr != host_ptr || (generation != live.guide_generation && at.elapsed() >= GUIDE_SYNC_EVERY),
        };
        if !due {
            return;
        }
        host.update_guide_snapshot(guide_snapshot(&live.guide));
        self.plugin_bridge.guide_synced = Some((host_ptr, live.guide_generation, Instant::now()));
    }

    /// Hooks, chapter answers, command results and plugin effects: the per-frame plugin work that
    /// is not drawing.
    pub(crate) fn poll_plugins(&mut self, host: Option<&Arc<Host>>, window: &mut Window, cx: &mut Context<Self>) {
        self.poll_plugin_chapters();
        while let Ok((level, text)) = self.plugin_bridge.notices.1.try_recv() {
            self.show_notice(text, level);
        }
        let Some(host) = host else { return };
        self.sync_plugin_guide(host);
        let pipeline = &prefs::get(cx).pipeline;
        if pipeline.chapters != self.plugin_bridge.chapter_steps {
            self.plugin_bridge.chapter_steps = pipeline.chapters.clone();
            self.refresh_plugin_chapters(cx);
        }
        let hooks = &prefs::get(cx).pipeline.hooks;
        if hooks.is_empty() {
            self.plugin_bridge.hooks.disable();
        } else if self.plugin_bridge.hooks.due() {
            let steps = hooks.clone();
            let ctx = self.current_player_context();
            let chapter = self.current_chapter_info();
            let caption_pts90k = self.tuned.as_ref().and_then(|t| t.head.player.clock()).map(|pts| pts.ticks());
            self.plugin_bridge.hooks.poll(host, &steps, &ctx, chapter.as_ref(), caption_pts90k);
        }
        for effect in host.drain_effects() {
            self.apply_plugin_effect(host, effect, window, cx);
        }
    }

    fn apply_plugin_effect(&mut self, host: &Host, effect: HostEffect, window: &mut Window, cx: &mut Context<Self>) {
        let name = |id: &marin_plugin_host::PluginId| host.manifest(id).map_or_else(|| id.to_string(), |m| m.name.clone());
        match effect {
            HostEffect::Notify { plugin, level, message } => self.show_notice(notice_text(&name(&plugin), &message), level),
            HostEffect::CopyText { plugin, text } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.show_notice(notice_text(&name(&plugin), "クリップボードにコピーしました"), NotifyLevel::Info);
            }
            HostEffect::SaveFile { plugin, suggested_name, content, .. } => self.save_plugin_file(name(&plugin), suggested_name, content, cx),
            HostEffect::Player { plugin, command } => {
                println!("plugin: {plugin} asked the player to {command:?}");
                self.apply_player_command(command, window, cx);
            }
        }
    }

    /// Asks where to save a file a plugin made, then writes it off the main thread.
    fn save_plugin_file(&mut self, plugin: String, suggested_name: String, content: Vec<u8>, cx: &mut Context<Self>) {
        let dir = dirs_for_save(cx);
        let receiver = cx.prompt_for_new_path(&dir, Some(&suggested_name));
        let notices = self.plugin_bridge.notices.0.clone();
        let background = cx.background_executor().clone();
        cx.spawn(async move |_, _| {
            let Ok(Ok(Some(path))) = receiver.await else { return };
            let shown = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let result = background.spawn(async move { std::fs::write(&path, content) }).await;
            let notice = match result {
                Ok(()) => (NotifyLevel::Info, notice_text(&plugin, &format!("{shown} を保存しました"))),
                Err(e) => (NotifyLevel::Error, notice_text(&plugin, &format!("{shown} を保存できません: {e}"))),
            };
            let _ = notices.send(notice);
        })
        .detach();
    }

    fn set_paused(&mut self, paused: bool) {
        if self.tuned.as_ref().is_some_and(|t| t.head.player.is_paused() != paused) {
            self.toggle_pause();
        }
    }

    pub(crate) fn apply_player_command(&mut self, command: PlayerCommand, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            PlayerCommand::Pause => self.set_paused(true),
            PlayerCommand::Resume => self.set_paused(false),
            PlayerCommand::TogglePause => self.toggle_pause(),
            PlayerCommand::SeekMs(ms) => {
                if self.playback.duration_ms().is_some() {
                    self.last_auto_skipped_cm_ms = None;
                    self.seek_playback_ms(ms, cx);
                }
            }
            PlayerCommand::SeekRelativeMs(delta) => {
                if let Some((at, duration)) = self.playback_position_ms() {
                    self.last_auto_skipped_cm_ms = None;
                    let target = at.saturating_add_signed(delta).min(duration);
                    self.seek_playback_ms(target, cx);
                } else if let Some(t) = self.current_timeline() {
                    let target = (t.at + delta * (timeshift::SECOND / 1000)).clamp(t.oldest, t.live);
                    self.seek_timeshift(Goal::At(target));
                }
            }
            PlayerCommand::NextChapter => self.jump_chapter(true, cx),
            PlayerCommand::PrevChapter => self.jump_chapter(false, cx),
            PlayerCommand::NextChannel => self.step_channel(1, window, cx),
            PlayerCommand::PrevChannel => self.step_channel(-1, window, cx),
            PlayerCommand::TuneService(id) => {
                let service = self.live().and_then(|live| live.guide.service(ServiceItemId(id)).cloned());
                match service {
                    Some(service) => self.select_service(service, window, cx),
                    None => self.show_notice(format!("サービス {id} が見つかりません"), NotifyLevel::Warn),
                }
            }
            PlayerCommand::Capture => self.capture(cx),
            PlayerCommand::ToggleRecording => self.toggle_recording(cx),
            PlayerCommand::RefreshChapters => self.refresh_plugin_chapters(cx),
            PlayerCommand::RefreshEnrichment => self.enrich.invalidate(),
            PlayerCommand::OpenUrl(url) => {
                if is_web_url(&url) {
                    cx.open_url(url.trim());
                } else {
                    self.show_notice(format!("開けないURLです: {url}"), NotifyLevel::Warn);
                }
            }
        }
        cx.notify();
    }

    /// Runs a command extension on a background thread; a failure shows as a notice.
    pub fn run_plugin_command(&mut self, step: &StepRef, cx: &mut App) {
        let Some(host) = plugins::host(cx) else {
            self.show_notice("プラグインを読み込み中です".into(), NotifyLevel::Warn);
            return;
        };
        let label = host.manifest(&step.plugin).and_then(|m| m.extension(&step.extension)).map_or_else(|| step.to_string(), |e| e.label.clone());
        let ctx = self.current_player_context();
        let notices = self.plugin_bridge.notices.0.clone();
        let step = step.clone();
        let spawned = std::thread::Builder::new().name("marin-plugin-command".into()).spawn(move || {
            if let Err(e) = host.run_command(&step, &ctx) {
                eprintln!("marin: plugin command {step}: {e}");
                let _ = notices.send((NotifyLevel::Error, notice_text(&label, &e.to_string())));
            }
        });
        if let Err(e) = spawned {
            eprintln!("marin: plugin command: {e}");
        }
    }

    /// Asks the enabled chapter extensions about the recording playing. Their chapters replace
    /// the recording's own when they answer with any; an empty answer leaves them as they are.
    pub(crate) fn refresh_plugin_chapters(&mut self, cx: &App) {
        let steps = prefs::get(cx).pipeline.chapters.clone();
        if steps.is_empty() || self.playback.is_live() {
            return;
        }
        let (Some(host), Some(source)) = (plugins::host(cx), self.playback.describe()) else { return };
        let title = match &self.playback {
            PlaybackOrigin::File(f) => f.path.file_stem().map(|s| s.to_string_lossy().into_owned()),
            PlaybackOrigin::Recorded(r) => Some(r.program.title.clone()),
            PlaybackOrigin::Live => None,
        };
        let media = MediaInfo { source, title, duration_ms: self.playback.duration_ms(), program: Some(self.current_program_info()) };
        self.plugin_bridge.chapters.request(host, steps, media);
    }

    fn poll_plugin_chapters(&mut self) {
        let Some((source, chapters)) = self.plugin_bridge.chapters.poll() else { return };
        if chapters.is_empty() || self.playback.describe().as_deref() != Some(source.as_str()) {
            return;
        }
        let chapters: Vec<Chapter> = chapters.iter().map(chapter_from_info).collect();
        println!("plugin: {} chapters for {source}", chapters.len());
        self.playback = self.playback.with_chapters(chapters);
        self.last_auto_skipped_cm_ms = None;
    }
}

/// Where the save dialog for a plugin's file opens: the capture folder.
fn dirs_for_save(cx: &App) -> std::path::PathBuf {
    let dir = prefs::capture_dir(cx);
    if dir.is_dir() { dir } else { std::env::temp_dir() }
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
    fn hooks_report_changes_once_and_tick_every_fifteen_seconds() {
        use marin_plugin_host::types::HookEventKind as K;
        let mut hooks = PluginHooks::default();
        let t0 = Instant::now();
        let first = hooks.events(&ctx("a"), None, None, t0);
        assert_eq!(kinds(&first), [K::ProgramChanged, K::PlaybackChanged, K::Tick]);
        assert!(hooks.events(&ctx("a"), None, None, t0 + Duration::from_secs(1)).is_empty());

        let mut moved = ctx("a");
        moved.playback.position_ms = Some(5_000);
        assert!(hooks.events(&moved, None, None, t0 + Duration::from_secs(2)).is_empty(), "the position alone is no playback change");

        let mut changed = ctx("b");
        changed.playback.paused = true;
        changed.caption_text = Some("こんにちは".into());
        changed.enrichment = Some(Enrichment { work: Some("w".into()), ..Enrichment::default() });
        let chapter = ChapterInfo { start_ms: 0, ..ChapterInfo::default() };
        let events = hooks.events(&changed, Some(&chapter), Some(270_000), t0 + Duration::from_secs(3));
        assert_eq!(kinds(&events), [K::ProgramChanged, K::EnrichmentChanged, K::PlaybackChanged, K::Caption, K::ChapterChanged]);
        assert_eq!(events[3], PluginEvent::Caption { text: "こんにちは".into(), pts90k: Some(270_000) });
        assert_eq!(kinds(&hooks.events(&changed, Some(&chapter), None, t0 + TICK_EVERY)), [K::Tick]);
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
