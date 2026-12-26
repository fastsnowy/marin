//! What plugins read of marin beyond its state (the guide, the commands, the settings) and what
//! they ask it to do (`Marin.run`): each action goes where the user's own would, the core thread
//! for playback and the window of a built-in command for the rest.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use marin_guide::Guide;
use marin_player_core::keymap::{self, COMMANDS, Command as Key};
use marin_player_core::library::{RecordingEntry, RecordingTarget, scan_captures, scan_local_recordings};
use marin_player_core::player::Command;
use marin_player_core::state::Settings;
use marin_player_core::timeshift::Goal;
use marin_plugins::api::{Action, AppUpdate, AppWindow, CaptureFile, CommandInfo, NotifyLevel, PlaybackMode, Program, Recording, RecordingSource, Reservation, Service};
use marin_plugins::{HostData, HostReply};
use marin_source::{EventId, NetworkId, ProgramId, RecorderClient, ServiceId};

use super::{convert, host};
use crate::core::{CoreHandle, Msg};
use crate::present::Pick;
use crate::settings::model::Category;

/// The answers to plugins' queries: a copy of the guide the core thread refreshes, and the core's
/// settings and the plugin listing, read when asked.
pub struct Data {
    core: CoreHandle,
    guide: Mutex<Option<Arc<Guide>>>,
    /// The recorders' recordings `recordings()` last listed, by source and id, for `playRecording`.
    recorded: Arc<Mutex<HashMap<(RecordingSource, String), RecordingEntry>>>,
}

impl Data {
    pub fn new(core: CoreHandle) -> Arc<Data> {
        Arc::new(Data { core, guide: Mutex::default(), recorded: Arc::default() })
    }

    pub fn set_guide(&self, guide: Arc<Guide>) {
        *self.guide.lock().unwrap() = Some(guide);
    }

    fn guide(&self) -> Option<Arc<Guide>> {
        self.guide.lock().unwrap().clone()
    }

    fn find(&self, network_id: u32, service_id: u32) -> Option<marin_source::Service> {
        let guide = self.guide()?;
        guide.services().iter().find(|s| u32::from(s.network_id.0) == network_id && u32::from(s.service_id.0) == service_id).cloned()
    }

    /// The recorder `source` lists from; `None` for the recording folder.
    fn recorder(&self, source: RecordingSource) -> Result<Option<RecorderClient>, String> {
        let settings = &self.core.settings().settings;
        match source {
            RecordingSource::Local => Ok(None),
            RecordingSource::Epgstation => settings.epgstation_client().map(Some).ok_or("EPGStation が設定されていません".to_owned()),
            RecordingSource::Konomitv => settings.konomitv_client().map(Some).ok_or("KonomiTV が設定されていません".to_owned()),
        }
    }

    fn reservation_client(&self) -> Result<RecorderClient, String> {
        self.core.settings().settings.reservation_client().ok_or("録画予約できるサーバーが設定されていません".to_owned())
    }

    /// The library entries of `source`, newest first; a recorder's are kept for `playRecording`.
    fn list(&self, source: RecordingSource) -> Result<impl FnOnce() -> Result<Vec<RecordingEntry>, String> + Send + 'static, String> {
        let record_dir = self.core.settings().settings.resolved_record_dir();
        let client = self.recorder(source)?;
        let recorded = self.recorded.clone();
        Ok(move || {
            let mut entries = match client {
                None => {
                    let mut found = scan_local_recordings(&record_dir);
                    super::titles::apply_to_recordings(&mut found);
                    found
                }
                Some(client) => {
                    let mut programs = marin_player_core::tokio_runtime().block_on(client.recorded(crate::library::REMOTE_LIMIT, 0)).map_err(|e| e.to_string())?;
                    super::titles::apply_to_programs(&mut programs);
                    let entries: Vec<_> = programs.into_iter().map(RecordingEntry::from_recorded).collect();
                    let mut kept = recorded.lock().unwrap();
                    kept.retain(|(s, _), _| *s != source);
                    kept.extend(entries.iter().map(|e| ((source, convert::recording(e).id), e.clone())));
                    entries
                }
            };
            entries.sort_by_key(|e| std::cmp::Reverse(e.at));
            Ok(entries)
        })
    }

    /// Plays recording `id` of `source` in a new player window, whose own marin process looks the
    /// recording up.
    fn play_in_new_window(&self, source: RecordingSource, id: &str) -> Result<(), String> {
        use marin_player_core::library::RecordingSource as S;
        static LAST_LAUNCH: Mutex<Option<Instant>> = Mutex::new(None);
        self.recorder(source)?;
        check_new_window_rate_limit(&LAST_LAUNCH, Instant::now())?;
        let source = match source {
            RecordingSource::Local => S::Local,
            RecordingSource::Epgstation => S::EpgStation,
            RecordingSource::Konomitv => S::KonomiTv,
        };
        crate::start::play_in_new_process(source, id, crate::capture::out()).map_err(|e| format!("新しいウインドウを開けません: {e}"))
    }

    /// Plays recording `id` of `source`, listing the recorder's recordings first when
    /// `recordings()` has not listed it.
    fn play(&self, plugin: &str, source: RecordingSource, id: String) -> Result<(), String> {
        if source == RecordingSource::Local {
            self.core.command(Command::OpenFile(PathBuf::from(id)));
            return Ok(());
        }
        let list = self.list(source)?;
        let (core, recorded, plugin) = (self.core.clone(), self.recorded.clone(), plugin.to_owned());
        std::thread::spawn(move || {
            let known = || recorded.lock().unwrap().get(&(source, id.clone())).cloned();
            let entry = known().or_else(|| list().ok().and_then(|_| known()));
            let command = match entry {
                Some(RecordingEntry { playable: true, target: RecordingTarget::Remote(program), .. }) => Ok(Command::OpenRecorded(program)),
                Some(_) => Err(format!("{id}: marin で再生できない形式です")),
                None => Err(format!("{id}: その録画はありません")),
            };
            match command {
                Ok(command) => core.command(command),
                Err(e) => {
                    if let Some(h) = host() {
                        h.notice(&plugin, e, NotifyLevel::Error);
                    }
                }
            }
        });
        Ok(())
    }
}

const NEW_WINDOW_COOLDOWN: Duration = Duration::from_secs(1);

fn check_new_window_rate_limit(last: &Mutex<Option<Instant>>, now: Instant) -> Result<(), String> {
    let mut guard = last.lock().unwrap();
    if guard.is_some_and(|prev| now.duration_since(prev) < NEW_WINDOW_COOLDOWN) {
        return Err("新しいウインドウの起動が連続しています".into());
    }
    *guard = Some(now);
    Ok(())
}

/// Runs `work` on a thread of its own, where it may block on the Tokio runtime, and answers with it.
fn answer<T: Send + 'static>(reply: HostReply<T>, work: impl FnOnce() -> Result<T, String> + Send + 'static) {
    std::thread::spawn(move || reply(work()));
}

/// Has the guide, when it is open, fetch its reservations again after a plugin changed them.
fn refresh_reservations() {
    crate::windows::on_main(|| {
        if let Some(view) = crate::windows::view_of(crate::guide::KIND) {
            let _ = view.host().send("reserves", serde_json::Value::Null);
        }
    });
}

impl HostData for Data {
    fn services(&self) -> Vec<Service> {
        self.guide().map(|g| g.services().iter().map(convert::service).collect()).unwrap_or_default()
    }

    fn programs(&self, network_id: u32, service_id: u32) -> Vec<Program> {
        let (Some(guide), Some(service)) = (self.guide(), self.find(network_id, service_id)) else { return Vec::new() };
        guide.programs(service.id).iter().map(|p| convert::guide_program(&service, p)).collect()
    }

    fn commands(&self) -> Vec<CommandInfo> {
        let settings = &self.core.settings().settings;
        let builtin = COMMANDS.iter().map(|spec| CommandInfo {
            id: command_id(spec.command),
            label: spec.label.to_owned(),
            group: Some(spec.group.to_owned()),
            plugin: None,
            shortcuts: keymap::effective_keys(settings, spec.command),
        });
        let plugins = host().map(|h| h.listing().bindings()).unwrap_or_default().into_iter().map(|b| CommandInfo {
            shortcuts: keymap::effective_plugin_command_keys(settings, &b),
            id: b.command,
            label: b.label,
            group: None,
            plugin: Some(b.plugin),
        });
        builtin.chain(plugins).collect()
    }

    fn plugin_order(&self) -> Vec<String> {
        self.core.plugin_order()
    }

    fn sample_frames(&self, request: marin_plugins::filter::SampleRequest, reply: marin_plugins::filter::SampleReply) {
        println!("plugins: sample {} frames of {:?}", request.count, request.region);
        self.core.sampler().add(request, reply);
    }

    fn capture_images(&self, caption: Option<marin_plugins::api::CaptureCaption>, single: bool, reply: marin_plugins::CaptureImagesReply) {
        crate::capture::request_images(caption, single, reply);
    }

    fn window_always_on_top(&self, plugin: &str, id: &str) -> Option<bool> {
        super::window::always_on_top(plugin, id)
    }

    fn app_settings(&self) -> serde_json::Value {
        convert::app_settings(&self.core.settings().settings)
    }

    fn recordings(&self, source: RecordingSource, reply: HostReply<Vec<Recording>>) {
        match self.list(source) {
            Ok(list) => answer(reply, move || Ok(list()?.iter().map(convert::recording).collect())),
            Err(e) => reply(Err(e)),
        }
    }

    fn captures(&self, reply: HostReply<Vec<CaptureFile>>) {
        let dir = self.core.settings().settings.capture_dir.clone().unwrap_or_else(marin_capture::default_dir);
        answer(reply, move || {
            let mut found = scan_captures(&dir);
            super::titles::apply_to_captures(&mut found);
            found.sort_by_key(|c| std::cmp::Reverse(c.modified_ms));
            Ok(found.iter().map(convert::capture_file).collect())
        });
    }

    fn reservations(&self, reply: HostReply<Vec<Reservation>>) {
        match self.reservation_client() {
            Ok(client) => answer(reply, move || {
                let list = marin_player_core::tokio_runtime().block_on(client.reserves()).map_err(|e| e.to_string())?;
                Ok(list.iter().map(convert::reservation).collect())
            }),
            Err(e) => reply(Err(e)),
        }
    }

    fn reserve(&self, network_id: u32, service_id: u32, event_id: u32, reply: HostReply<Reservation>) {
        let (Ok(n), Ok(s), Ok(e)) = (u16::try_from(network_id), u16::try_from(service_id), u16::try_from(event_id)) else {
            return reply(Err(format!("no programme {network_id}/{service_id}/{event_id}")));
        };
        let program = ProgramId::new(NetworkId(n), ServiceId(s), EventId(e));
        match self.reservation_client() {
            Ok(client) => answer(reply, move || {
                let made = marin_player_core::tokio_runtime().block_on(client.add_reserve(program)).map_err(|e| e.to_string())?;
                println!("plugins: reserved program {program} as {}", made.id);
                refresh_reservations();
                Ok(convert::reservation(&made))
            }),
            Err(e) => reply(Err(e)),
        }
    }

    fn check_update(&self, reply: HostReply<AppUpdate>) {
        answer(reply, crate::update::check);
    }

    fn install_update(&self, reply: HostReply<bool>) {
        let core = self.core.clone();
        answer(reply, move || {
            let installed = crate::update::install(|| core.snapshot().record_label.is_some())?;
            println!("plugins: install update: {}", installed.message());
            Ok(matches!(installed, crate::update::Installed::Restarting(_)))
        });
    }

    fn cancel_reservation(&self, id: String, reply: HostReply<()>) {
        match self.reservation_client() {
            Ok(client) => answer(reply, move || {
                marin_player_core::tokio_runtime().block_on(client.delete_reserve(&id)).map_err(|e| e.to_string())?;
                println!("plugins: cancelled reservation {id}");
                refresh_reservations();
                Ok(())
            }),
            Err(e) => reply(Err(e)),
        }
    }
}

fn command_id(command: Key) -> String {
    serde_json::to_value(command).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// Does `action` for plugin `plugin`, as the user would in marin's windows.
pub fn run(core: &CoreHandle, data: &Data, mode: PlaybackMode, plugin: &str, action: Action) -> Result<(), String> {
    match action {
        Action::Command { command, plugin: Some(plugin) } => {
            let p = host().and_then(|h| h.plugin(&plugin)).ok_or_else(|| format!("no plugin `{plugin}`"))?;
            p.run_command(&command)?;
        }
        Action::Command { command, plugin: None } => {
            let key: Key = serde_json::from_value(serde_json::Value::String(command.clone())).map_err(|_| format!("no built-in command `{command}`"))?;
            run_key(plugin, key);
        }
        Action::SetPaused { paused } => core.command(Command::SetPaused(paused)),
        Action::SetVolume { volume } => {
            let volume = volume.clamp(0.0, 1.0) as f32;
            core.edit(false, move |s| {
                s.volume = volume;
                s.muted = volume <= 0.001;
            });
            save_soon(core);
        }
        Action::SetMuted { muted } => {
            core.edit(false, move |s| s.muted = muted);
            save_soon(core);
        }
        Action::ToggleFullscreen => crate::windows::toggle_fullscreen(crate::player::KIND),
        Action::Retry => core.command(Command::Retry),
        Action::SeekTo { position_ms } => {
            if !position_ms.is_finite() {
                return Err(format!("seek position {position_ms}"));
            }
            if mode == PlaybackMode::Live {
                core.command(Command::SeekTimeshift(Goal::At((position_ms * 90.0) as i64)));
            } else {
                core.command(Command::SeekTo(position_ms.max(0.0) as u64));
            }
        }
        Action::SeekBy { ms } => {
            if !ms.is_finite() {
                return Err(format!("seek offset {ms}"));
            }
            core.command(Command::SeekRelativeMs(ms as i64));
        }
        Action::GoLive => core.command(Command::SeekTimeshift(Goal::Live)),
        Action::Tune { network_id, service_id } => {
            let service = data.find(network_id, service_id).ok_or_else(|| format!("no service {network_id}/{service_id}"))?;
            core.send(Msg::SelectService(service.id));
        }
        Action::OpenFile { path } => core.command(Command::OpenFile(PathBuf::from(path))),
        Action::SelectTracks { video_pid, audio_pid, dual_mono, caption_pid, caption_language } => {
            if let Some(pid) = video_pid {
                core.send(Msg::Pick(Pick::Video(marin_ts::Pid::new(pid as u16))));
            }
            if let Some(pid) = audio_pid {
                core.send(Msg::Pick(Pick::Audio(marin_ts::Pid::new(pid as u16))));
            }
            if let Some(mode) = dual_mono {
                core.send(Msg::Pick(Pick::DualMono(match mode {
                    marin_plugins::api::DualMono::Main => marin_media::DualMono::Main,
                    marin_plugins::api::DualMono::Sub => marin_media::DualMono::Sub,
                    marin_plugins::api::DualMono::Both => marin_media::DualMono::Both,
                })));
            }
            if let Some(tag) = caption_language {
                core.send(Msg::Pick(Pick::CaptionLanguage(tag as u8)));
            }
            match caption_pid {
                Some(Some(pid)) => {
                    core.send(Msg::Pick(Pick::Caption(marin_ts::Pid::new(pid as u16))));
                    core.edit(true, |s| s.captions = true);
                }
                Some(None) => core.edit(true, |s| s.captions = false),
                None => {}
            }
        }
        Action::SetAppSetting { key, value } => {
            let current = core.settings().settings.clone();
            with_setting(&current, &key, value.clone())?;
            core.edit(false, move |s| {
                if let Ok(next) = with_setting(s, &key, value) {
                    *s = next;
                }
            });
            save_soon(core);
        }
        Action::OpenSettings { page } => {
            let page = page.as_deref().map_or(Some(Category::Appearance), Category::parse).ok_or("no such settings page")?;
            crate::settings::open(core.clone(), page);
        }
        Action::SetAlwaysOnTop { window, always_on_top } => match window {
            AppWindow::Player => core.edit(true, move |s| s.always_on_top = always_on_top),
            AppWindow::Capture => {
                crate::capture::selection().ok_or("キャプチャウインドウが開いていません")?;
                crate::windows::set_on_top(crate::capture::KIND, always_on_top);
            }
            AppWindow::Settings => {
                crate::settings::window_state().ok_or("設定ウインドウが開いていません")?;
                crate::windows::set_on_top(crate::settings::KIND, always_on_top);
            }
        },
        Action::SetPluginOrder { order } => {
            host().ok_or("no plugin host")?.set_plugin_order(order);
        }
        Action::PlayRecording { source, id, new_window: true } => data.play_in_new_window(source, &id)?,
        Action::PlayRecording { source, id, new_window: false } => data.play(plugin, source, id)?,
        Action::CaptureNow => core.send(Msg::CaptureImmediate),
        Action::SelectCaptureFrame { index } => {
            let count = crate::capture::selection().ok_or("キャプチャウインドウが開いていません")?.count;
            if index >= count {
                return Err(format!("frame {index} of {count}"));
            }
            crate::windows::on_main(move || {
                if let Some(view) = crate::windows::view_of(crate::capture::KIND) {
                    let _ = view.host().send("select", serde_json::json!(index));
                }
            });
        }
        Action::SeekCapture { position_ms } => {
            if !position_ms.is_finite() || (mode != PlaybackMode::Live && position_ms < 0.0) {
                return Err(format!("capture position {position_ms}"));
            }
            crate::capture::selection().ok_or("キャプチャウインドウが開いていません")?;
            crate::windows::on_main(move || {
                if let Some(view) = crate::windows::view_of(crate::capture::KIND) {
                    let _ = view.host().send("seek", serde_json::json!(position_ms));
                }
            });
        }
        Action::QuickCapture { copy_only } => core.send(Msg::QuickCapture { copy_only }),
        Action::SetCaptureZoom { span_ms, start_ms } => {
            if let Some(ms) = span_ms
                && (!ms.is_finite() || ms <= 0.0)
            {
                return Err(format!("capture zoom {ms}"));
            }
            if let Some(start) = start_ms
                && !start.is_finite()
            {
                return Err(format!("capture viewport start {start}"));
            }
            crate::capture::selection().ok_or("キャプチャウインドウが開いていません")?;
            crate::windows::on_main(move || {
                if let Some(view) = crate::windows::view_of(crate::capture::KIND) {
                    let _ = view
                        .host()
                        .send("zoom", serde_json::json!({ "spanMs": span_ms, "startMs": start_ms }));
                }
            });
        }
        Action::PanCapture { delta_ms } => {
            if !delta_ms.is_finite() {
                return Err(format!("capture pan {delta_ms}"));
            }
            crate::capture::selection().ok_or("キャプチャウインドウが開いていません")?;
            crate::windows::on_main(move || {
                if let Some(view) = crate::windows::view_of(crate::capture::KIND) {
                    let _ = view.host().send("pan", serde_json::json!(delta_ms));
                }
            });
        }
        Action::SetCaptureShuttle { rate } => {
            if !rate.is_finite() {
                return Err(format!("shuttle rate {rate}"));
            }
            crate::capture::selection().ok_or("キャプチャウインドウが開いていません")?;
            crate::windows::on_main(move || {
                if let Some(view) = crate::windows::view_of(crate::capture::KIND) {
                    let _ = view.host().send("shuttle", serde_json::json!(rate));
                }
            });
        }
        Action::SeekGuide { at_ms, network_id, service_id, event_id } => {
            marin_plugins::api::validate_seek_guide(at_ms, network_id, service_id, event_id)?;
            if let (Some(n), Some(s)) = (network_id, service_id)
                && data.find(n, s).is_none()
            {
                return Err(format!("no service {n}/{s}"));
            }
            if let (Some(n), Some(s), Some(e)) = (network_id, service_id, event_id)
                && let Some(guide) = data.guide()
            {
                let id = ProgramId::new(NetworkId(n as u16), ServiceId(s as u16), EventId(e as u16));
                if guide.find(id).is_none() {
                    return Err(format!("no programme {n}/{s}/{e}"));
                }
            }
            let plugin = plugin.to_owned();
            let payload = serde_json::json!({
                "atMs": at_ms,
                "networkId": network_id,
                "serviceId": service_id,
                "eventId": event_id,
            });
            crate::windows::on_main(move || match crate::windows::view_of(crate::guide::KIND) {
                Some(view) => {
                    let _ = view.host().send("seek", payload);
                }
                None => {
                    if let Some(h) = host() {
                        h.notice(&plugin, "seekGuide: 番組表ウインドウが開いていません".into(), NotifyLevel::Warn);
                    }
                }
            });
        }
    }
    Ok(())
}

/// Saves the settings once plugins stop changing them for a moment, so a plugin's volume slider
/// writes `settings.json` once rather than on every step.
fn save_soon(core: &CoreHandle) {
    static LATEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let me = LATEST.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let core = core.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if LATEST.load(std::sync::atomic::Ordering::SeqCst) == me {
            core.send(Msg::SaveSettings);
        }
    });
}

/// `settings` with `key` set to `value`, when `key` is one of its fields and `value` fits it.
fn with_setting(settings: &Settings, key: &str, value: serde_json::Value) -> Result<Settings, String> {
    let mut json = serde_json::to_value(settings).map_err(|e| e.to_string())?;
    let field = json.get_mut(key).ok_or_else(|| format!("no setting `{key}`"))?;
    *field = value;
    let next: Settings = serde_json::from_value(json).map_err(|e| format!("setting `{key}`: {e}"))?;
    Ok(next)
}

/// Runs `key` in the window its context belongs to; while that window is closed, says so as a
/// notice rather than doing nothing, as a key press would.
fn run_key(plugin: &str, key: Key) {
    let context = keymap::spec(key).context;
    let kind = if context.starts_with("Capture") {
        crate::capture::KIND
    } else if context.starts_with("Guide") {
        crate::guide::KIND
    } else {
        crate::player::KIND
    };
    let name = command_id(key);
    let plugin = plugin.to_owned();
    crate::windows::on_main(move || match crate::windows::view_of(kind) {
        Some(view) => {
            let _ = view.host().send("run", serde_json::Value::String(name));
        }
        None => {
            if let Some(h) = host() {
                h.notice(&plugin, format!("{name}: そのウインドウが開いていません"), marin_plugins::api::NotifyLevel::Warn);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::model::Category;

    /// How a plugin does what a message to the core does: the `Action` that does it, or why no
    /// plugin needs one. The matches have no wildcard, so a new message or command does not
    /// compile until it is placed here, and an `Action` that is gone does not compile either.
    enum Reach {
        By(Action),
        Internal(&'static str),
    }

    fn builtin(command: &str) -> Reach {
        Reach::By(Action::Command { command: command.into(), plugin: None })
    }

    fn reach_msg(msg: &Msg) -> Reach {
        match msg {
            Msg::Command(command) => reach_command(command),
            Msg::CaptureImmediate => Reach::By(Action::CaptureNow),
            Msg::QuickCapture { copy_only } => Reach::By(Action::QuickCapture { copy_only: *copy_only }),
            Msg::Presented { .. } => Reach::Internal("the video thread's report of a frame drawn"),
            Msg::Pick(pick) => reach_pick(pick),
            Msg::SelectService(_) => Reach::By(Action::Tune { network_id: 0, service_id: 0 }),
            Msg::Band(_) => Reach::Internal("the band the player's channel list shows; `services()` lists every band"),
            Msg::SeekChapter(_) => Reach::By(Action::SeekTo { position_ms: 0.0 }),
            Msg::Settings { .. } => Reach::By(Action::SetAppSetting { key: String::new(), value: serde_json::Value::Null }),
            Msg::SaveSettings => Reach::Internal("`setAppSetting` saves on its own"),
            Msg::Shutdown(_) => Reach::Internal("app shutdown cleanup"),
        }
    }

    fn reach_command(command: &Command) -> Reach {
        match command {
            Command::TogglePause => builtin("toggle-pause"),
            Command::SetPaused(_) => Reach::By(Action::SetPaused { paused: false }),
            Command::SeekRelative(_) | Command::SeekRelativeMs(_) => Reach::By(Action::SeekBy { ms: 0.0 }),
            Command::SeekTo(_) | Command::SeekFraction(_) | Command::SeekChapter(_) => Reach::By(Action::SeekTo { position_ms: 0.0 }),
            Command::SeekTimeshift(_) => Reach::By(Action::GoLive),
            Command::JumpChapter { .. } => builtin("next-chapter"),
            Command::StepChannel(_) => builtin("next-channel"),
            Command::SelectService(_) | Command::Tune => Reach::By(Action::Tune { network_id: 0, service_id: 0 }),
            Command::OpenFile(_) => Reach::By(Action::OpenFile { path: String::new() }),
            Command::OpenRecorded(_) => Reach::By(Action::PlayRecording { source: RecordingSource::Epgstation, id: String::new(), new_window: false }),
            Command::Retry => Reach::By(Action::Retry),
            Command::ToggleRecording { .. } => builtin("toggle-recording"),
            Command::Capture => builtin("capture"),
            Command::SelectTracks(_) => Reach::By(Action::SelectTracks { video_pid: None, audio_pid: None, dual_mono: None, caption_pid: None, caption_language: None }),
            Command::Reconnect(_) => Reach::By(Action::SetAppSetting { key: "mirakurun".into(), value: serde_json::Value::Null }),
            Command::SetChapters { .. } => Reach::Internal("what a plugin's `provideChapters` answers"),
            Command::Notify { .. } => Reach::Internal("what a plugin's `notify` shows"),
            Command::ResetAutoCmSkip => Reach::By(Action::SetAppSetting { key: "auto_skip_cm".into(), value: serde_json::Value::Null }),
        }
    }

    fn reach_pick(pick: &Pick) -> Reach {
        let tracks = |video_pid, audio_pid, dual_mono, caption_pid, caption_language| {
            Reach::By(Action::SelectTracks { video_pid, audio_pid, dual_mono, caption_pid, caption_language })
        };
        match pick {
            Pick::Video(_) => tracks(Some(0), None, None, None, None),
            Pick::Audio(_) => tracks(None, Some(0), None, None, None),
            Pick::DualMono(_) => tracks(None, None, Some(marin_plugins::api::DualMono::Main), None, None),
            Pick::Caption(_) => tracks(None, None, None, Some(Some(0)), None),
            Pick::CaptionLanguage(_) => tracks(None, None, None, None, Some(0)),
        }
    }

    #[test]
    fn every_message_a_window_sends_the_core_has_a_plugin_action_or_a_reason() {
        let pid = marin_ts::Pid::new(0x111);
        for msg in [Msg::CaptureImmediate, Msg::Pick(Pick::Video(pid)), Msg::Command(Command::OpenFile(PathBuf::new())), Msg::SaveSettings] {
            match reach_msg(&msg) {
                Reach::By(action) => assert!(serde_json::to_value(&action).is_ok()),
                Reach::Internal(why) => assert!(!why.is_empty()),
            }
        }
    }

    #[test]
    fn every_settings_page_opens_from_plugins() {
        let pages: Vec<_> = marin_plugins::api::SETTINGS_PAGES.iter().map(|p| Category::parse(p)).collect();
        assert_eq!(pages, Category::ALL.map(Some));
    }

    #[test]
    fn every_builtin_command_is_offered_to_plugins_by_its_keymap_id() {
        let ids: Vec<String> = COMMANDS.iter().map(|s| command_id(s.command)).collect();
        assert_eq!(ids, marin_plugins::api::BUILTIN_COMMANDS);
        for spec in COMMANDS {
            let back: Key = serde_json::from_value(serde_json::Value::String(command_id(spec.command))).unwrap();
            assert_eq!(back, spec.command, "a window's `run` handler reads the id back");
        }
    }

    #[test]
    fn seek_capture_serializes_its_position_ms() {
        let action = Action::SeekCapture { position_ms: 1234.0 };
        let json = serde_json::json!({ "type": "seekCapture", "positionMs": 1234.0 });
        assert_eq!(serde_json::to_value(&action).unwrap(), json);
        assert_eq!(serde_json::from_value::<Action>(json).unwrap(), action);
    }

    #[test]
    fn quick_capture_zoom_and_shuttle_actions_roundtrip() {
        for copy_only in [false, true] {
            match reach_msg(&Msg::QuickCapture { copy_only }) {
                Reach::By(action) => assert!(serde_json::to_value(&action).is_ok()),
                Reach::Internal(why) => assert!(!why.is_empty()),
            }
        }

        let quick_save = Action::QuickCapture { copy_only: false };
        let quick_save_json = serde_json::json!({ "type": "quickCapture" });
        assert_eq!(serde_json::to_value(&quick_save).unwrap(), quick_save_json);
        assert_eq!(serde_json::from_value::<Action>(quick_save_json).unwrap(), quick_save);

        let quick_copy = Action::QuickCapture { copy_only: true };
        let quick_copy_json = serde_json::json!({ "type": "quickCapture", "copyOnly": true });
        assert_eq!(serde_json::to_value(&quick_copy).unwrap(), quick_copy_json);
        assert_eq!(serde_json::from_value::<Action>(quick_copy_json).unwrap(), quick_copy);

        let zoom_fit = Action::SetCaptureZoom { span_ms: None, start_ms: None };
        let zoom_fit_json = serde_json::json!({ "type": "setCaptureZoom" });
        assert_eq!(serde_json::to_value(&zoom_fit).unwrap(), zoom_fit_json);
        assert_eq!(serde_json::from_value::<Action>(zoom_fit_json).unwrap(), zoom_fit);
        assert_eq!(serde_json::from_value::<Action>(serde_json::json!({ "type": "setCaptureZoom", "spanMs": null })).unwrap(), zoom_fit);

        let zoom_ms = Action::SetCaptureZoom { span_ms: Some(5000.0), start_ms: Some(12000.0) };
        let zoom_ms_json = serde_json::json!({ "type": "setCaptureZoom", "spanMs": 5000.0, "startMs": 12000.0 });
        assert_eq!(serde_json::to_value(&zoom_ms).unwrap(), zoom_ms_json);
        assert_eq!(serde_json::from_value::<Action>(zoom_ms_json).unwrap(), zoom_ms);

        let pan = Action::PanCapture { delta_ms: -2500.0 };
        let pan_json = serde_json::json!({ "type": "panCapture", "deltaMs": -2500.0 });
        assert_eq!(serde_json::to_value(&pan).unwrap(), pan_json);
        assert_eq!(serde_json::from_value::<Action>(pan_json).unwrap(), pan);

        let shuttle = Action::SetCaptureShuttle { rate: -2.0 };
        let shuttle_json = serde_json::json!({ "type": "setCaptureShuttle", "rate": -2.0 });
        assert_eq!(serde_json::to_value(&shuttle).unwrap(), shuttle_json);
        assert_eq!(serde_json::from_value::<Action>(shuttle_json).unwrap(), shuttle);

        let guide_time = Action::SeekGuide { at_ms: Some(1_797_768_000_000.0), network_id: None, service_id: None, event_id: None };
        let guide_time_json = serde_json::json!({ "type": "seekGuide", "atMs": 1_797_768_000_000.0 });
        assert_eq!(serde_json::to_value(&guide_time).unwrap(), guide_time_json);
        assert_eq!(serde_json::from_value::<Action>(guide_time_json).unwrap(), guide_time);

        let guide_prog = Action::SeekGuide { at_ms: None, network_id: Some(32736), service_id: Some(1024), event_id: Some(11718) };
        let guide_prog_json = serde_json::json!({ "type": "seekGuide", "networkId": 32736, "serviceId": 1024, "eventId": 11718 });
        assert_eq!(serde_json::to_value(&guide_prog).unwrap(), guide_prog_json);
        assert_eq!(serde_json::from_value::<Action>(guide_prog_json).unwrap(), guide_prog);
    }

    #[test]
    fn an_app_setting_changes_only_when_its_key_and_value_fit() {
        let settings = Settings::default();
        let next = with_setting(&settings, "copy_on_save", serde_json::json!(!settings.copy_on_save)).unwrap();
        assert_eq!(next.copy_on_save, !settings.copy_on_save);
        assert!(with_setting(&settings, "no_such_key", serde_json::json!(1)).unwrap_err().contains("no setting"));
        assert!(with_setting(&settings, "copy_on_save", serde_json::json!("yes")).is_err());
    }

    #[test]
    fn set_always_on_top_names_a_window_of_marin() {
        for (window, name) in [(AppWindow::Player, "player"), (AppWindow::Capture, "capture"), (AppWindow::Settings, "settings")] {
            let action = Action::SetAlwaysOnTop { window, always_on_top: true };
            let json = serde_json::json!({ "type": "setAlwaysOnTop", "window": name, "alwaysOnTop": true });
            assert_eq!(serde_json::to_value(&action).unwrap(), json);
            assert_eq!(serde_json::from_value::<Action>(json).unwrap(), action);
        }
        assert!(serde_json::from_value::<Action>(serde_json::json!({ "type": "setAlwaysOnTop", "window": "tone", "alwaysOnTop": true })).is_err());
    }

    #[test]
    fn new_window_launch_enforces_cooldown() {
        let last = Mutex::new(None);
        let t0 = Instant::now();
        assert!(check_new_window_rate_limit(&last, t0).is_ok());
        assert_eq!(
            check_new_window_rate_limit(&last, t0 + Duration::from_millis(500)).unwrap_err(),
            "新しいウインドウの起動が連続しています"
        );
        assert!(check_new_window_rate_limit(&last, t0 + NEW_WINDOW_COOLDOWN).is_ok());
    }
}
