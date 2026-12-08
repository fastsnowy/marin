//! The player's side of the plugin API that needs the window: drawing what plugins are told from
//! the player's state, applying the [`HostEffect`]s drained every frame, and running commands.

use std::sync::Arc;

use gpui::{App, ClipboardItem, Context, Window};
use marin_core::chapter::{self, Chapter};
pub use marin_player_core::plugin_bridge::*;
use marin_plugin_host::types::{ChapterInfo, HostEffect, MediaInfo, NotifyLevel, PlaybackMode, PlaybackState, PlayerCommand, PlayerContext, ProgramInfo};
use marin_plugin_host::{Host, StepRef};
use marin_source::ServiceItemId;

use crate::playback::PlaybackOrigin;
use crate::timeshift::{self, Goal};
use crate::{Marin, jst, plugins, prefs};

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

    /// Sends the guide to the plugin host when either changed.
    pub(crate) fn sync_plugin_guide(&mut self, host: &Arc<Host>) {
        let Some(live) = self.mirakurun.as_deref() else { return };
        self.plugin_bridge.sync_guide(host, &live.guide, live.guide_generation);
    }

    /// Hooks, chapter answers, command results and plugin effects: the per-frame plugin work that
    /// is not drawing.
    pub(crate) fn poll_plugins(&mut self, host: Option<&Arc<Host>>, window: &mut Window, cx: &mut Context<Self>) {
        self.poll_plugin_chapters();
        while let Some((level, text)) = self.plugin_bridge.try_notice() {
            self.show_notice(text, level);
        }
        let Some(host) = host else { return };
        self.sync_plugin_guide(host);
        let pipeline = &prefs::get(cx).pipeline;
        if self.plugin_bridge.chapter_steps_changed(&pipeline.chapters) {
            self.refresh_plugin_chapters(cx);
        }
        if !host.has_event_callbacks() {
            self.plugin_bridge.hooks.disable();
        } else if self.plugin_bridge.hooks.due() {
            let ctx = self.current_player_context();
            let chapter = self.current_chapter_info();
            let caption_pts90k = self.tuned.as_ref().and_then(|t| t.head.player.clock()).map(|pts| pts.ticks());
            self.plugin_bridge.hooks.poll(host, &ctx, chapter.as_ref(), caption_pts90k);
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
        let notices = self.plugin_bridge.notice_sender();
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
        let label = host.extension(step).map_or_else(|| step.to_string(), |e| e.label);
        let ctx = self.current_player_context();
        let notices = self.plugin_bridge.notice_sender();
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
