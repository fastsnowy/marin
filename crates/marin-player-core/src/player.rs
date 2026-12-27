//! The player controller: what plays, and the background work around it (tuning, seeking,
//! recording, capture sessions, the server connection and its guide feed). A UI sends
//! [`Command`]s, calls [`PlayerCore::tick`] once per frame, reacts to the [`CoreEvent`]s it
//! returns, and draws from [`PlayerCore::view`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use marin_buffer::RingBuffer;
use marin_capture::{Meta, Session, Target};
use marin_core::Pts90k;
use marin_core::chapter::Chapter;
use marin_core::title::{extract_episode, extract_series_title};
use marin_guide::{Guide, Millis};
use marin_media::{Due, FrameTap, Pid, Selection, Startup, Tracks, VideoFrame};
use marin_source::{Backend, HttpRangeReader, Program, RecordedProgram, ServerUrl, Service};
use marin_ts::seek::{TsProbe, TsSource};

use crate::feed::{self, Feed, FeedHandle};
use crate::jst::now_ms;
use crate::meter::Meter;
use crate::model::Playback;
use crate::playback::{self, PlaybackOrigin};
use crate::record::{self, Recording};
use crate::state::{self, DEFAULT_CAPTURE_WINDOW_MS, Settings};
use crate::timeshift::{self, Goal, Timeline};
use crate::tune::{Playhead, Source, Tuned};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotifyLevel {
    #[default]
    Info,
    Warn,
    Error,
}

static GUIDE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn next_guide_generation() -> u64 {
    GUIDE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub const NOTICE_FOR: Duration = Duration::from_secs(6);

/// Once a dead stream's buffer is read to its end, playback stops when no frame has shown for this
/// long: the player still holds decoded frames then.
const DRAINED_AFTER: Duration = Duration::from_millis(500);

/// How long quitting waits for a tune in progress to stop.
const CANCELLED_TUNE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub struct Notice {
    pub text: String,
    pub at: Instant,
    pub level: NotifyLevel,
}

/// A Mirakurun or an EDCB: the service playing and the guide, which fills in on a background thread.
pub struct Live {
    pub client: Backend,
    /// Starts with services only; programmes arrive from `feed`.
    pub guide: Guide,
    pub guide_state: GuideState,
    feed: FeedHandle,
    /// Changes whenever `guide` does, so the plugin host's copy is replaced only then.
    pub guide_generation: u64,
    /// The service tuned. Kept by value, so a reloaded guide cannot leave it dangling.
    pub service: Service,
}

pub enum GuideState {
    Loading,
    Ready,
    Failed(String),
}

impl Live {
    /// Lists the services of the server at `url` and starts following its guide. Plays
    /// `want_service` (a name or an id), else the service last played there, else the first.
    pub fn connect(url: &str, want_service: Option<&str>, launched: Instant) -> Result<Live, String> {
        let client = open_backend(url)?;
        let services = crate::tokio_runtime().block_on(client.services()).map_err(|e| e.to_string())?;
        let guide = Guide::new(services, Vec::new());
        let services = guide.services();
        let found = |want: &str| services.iter().find(|s| s.name == want || s.id.to_string() == want);
        let service = match want_service {
            Some(want) => found(want).ok_or(format!("no service {want}"))?,
            None => state::last_service(&client.url())
                .and_then(|id| services.iter().find(|s| s.id == id))
                .or(services.first())
                .ok_or(format!("{url} lists no TV services"))?,
        }
        .clone();
        let feed = feed::spawn(client.clone(), launched);
        Ok(Live { client, guide, guide_state: GuideState::Loading, feed, guide_generation: next_guide_generation(), service })
    }

    /// Takes in what the feed thread sent since the last call.
    pub fn poll_feed(&mut self) {
        let mut events = Vec::new();
        for feed in self.feed.try_iter() {
            match feed {
                Feed::Loaded(guide) => {
                    self.guide = guide;
                    self.guide_state = GuideState::Ready;
                    self.guide_generation = next_guide_generation();
                    events.clear();
                }
                Feed::Event(event) => events.push(event),
                Feed::Failed(e) => self.guide_state = GuideState::Failed(e),
            }
        }
        if self.guide.apply(&events) {
            println!("guide: applied {} events", events.len());
            self.guide_generation = next_guide_generation();
        }
    }

    pub fn on_air_program(&self, service: &Service) -> Option<&Program> {
        self.guide.now_next(service.id, now_ms()).now
    }
}

fn open_backend(url: &str) -> Result<Backend, String> {
    Ok(Backend::new(ServerUrl::parse(url).map_err(|e| e.to_string())?, state::edcb_tuner_id))
}

/// Asks a server for its services, to test a connection. Returns how many TV services it lists.
pub fn probe_server(url: &str) -> Result<usize, String> {
    let client = open_backend(url)?;
    let services = crate::tokio_runtime().block_on(client.services()).map_err(|e| e.to_string())?;
    Ok(Guide::new(services, Vec::new()).services().len())
}

pub fn should_reconnect(wanted: &ServerUrl, playing: Option<&ServerUrl>) -> bool {
    playing != Some(wanted)
}

pub fn file_window_title(path: &Path) -> String {
    match path.file_name().map(|n| n.to_string_lossy()) {
        Some(name) if !name.is_empty() => format!("{name} - marin"),
        _ => "marin".into(),
    }
}

#[derive(Clone)]
pub enum OpenRequest {
    Live,
    File(PathBuf),
    Recorded(Box<RecordedProgram>),
}

pub enum Command {
    TogglePause,
    SetPaused(bool),
    /// Skips seconds back (negative) or forward: in the timeshift buffer for live TV, anywhere
    /// in a recording.
    SeekRelative(i64),
    /// Like [`Command::SeekRelative`], in ms.
    SeekRelativeMs(i64),
    /// Seeks a recording to a position in ms. Does nothing for live TV.
    SeekTo(u64),
    /// Seeks to a fraction of the seek bar: the recording, or the timeshift buffer.
    SeekFraction(f32),
    SeekTimeshift(Goal),
    JumpChapter { forward: bool },
    SeekChapter(Chapter),
    /// Tunes the service `delta` places away in the guide, while live TV plays.
    StepChannel(isize),
    /// Tunes a service on the connected server, returning to live TV from a recording.
    SelectService(Service),
    /// Tunes the connected server's current service.
    Tune,
    OpenFile(PathBuf),
    OpenRecorded(Box<RecordedProgram>),
    /// Opens again what the last tune or open asked for.
    Retry,
    /// Starts recording live TV from the frame on screen, or stops the recording.
    /// `series_hint` (an enrichment's work title) names the series folder.
    ToggleRecording { series_hint: Option<String> },
    /// Decodes the session around the frame on screen; [`CoreEvent::CaptureReady`] follows.
    Capture,
    SelectTracks(Selection),
    /// Connects to the Mirakurun or EDCB at the URL, replacing the connected one.
    Reconnect(String),
    /// Chapters from elsewhere (a plugin) for the media `source` names. An empty list, or one
    /// for other media, changes nothing.
    SetChapters { source: String, chapters: Vec<Chapter> },
    Notify { text: String, level: NotifyLevel },
    /// Lets automatic CM skip jump over the CM it last skipped again.
    ResetAutoCmSkip,
}

/// The recording behind a capture session, so the capture window can show and seek a position
/// in the whole recording, not only in the player's buffer. Only for a recording with a known
/// duration (`probe.duration_ms > 0`).
#[derive(Clone)]
pub struct CaptureRecording {
    pub source: Arc<dyn TsSource>,
    pub probe: TsProbe,
    pub chapters: Vec<Chapter>,
    /// Recording time in ms (`0..=probe.duration_ms`) of `elapsed == 0` in `buffer`.
    pub base_elapsed_ms: u64,
}

/// Parameters for Phase 2 background expansion of a target-first capture session.
#[derive(Clone, Copy, Debug)]
pub struct CaptureExpand {
    pub target: Target,
    pub window: Duration,
    pub wait_after: bool,
}

/// A capture session decoded around the frame that was on screen.
pub struct CaptureReady {
    pub session: Session,
    pub meta: Meta,
    pub buffer: RingBuffer,
    /// The video `session` is of; `None` is the main one.
    pub video_pid: Option<Pid>,
    pub caption_pid: Option<Pid>,
    pub caption_language: u8,
    pub recording: Option<CaptureRecording>,
    pub expand: Option<CaptureExpand>,
}

/// What happened since the last [`PlayerCore::tick`].
pub enum CoreEvent {
    StatusChanged(Option<String>),
    NoticeChanged,
    TitleChanged(String),
    TuneFailed(String),
    /// A tune or open finished. `live` is false for a recording, whose chapters a plugin may
    /// now be asked for.
    Opened { live: bool },
    /// What played stopped: the picture on screen and per-playback UI state belong to it.
    PlaybackStopped,
    /// [`PlayerCore::frame_source`] changed: a tune, seek or timeshift swapped the player.
    FrameSourceChanged,
    FirstFrame,
    /// A new server connection replaced the old one.
    Connected,
    ServiceChanged(Service),
    RecordingStarted { path: PathBuf },
    RecordingFinished { path: PathBuf, duration_ms: u64 },
    CaptureReady(Box<CaptureReady>),
}

/// The recording as the UI shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordingView {
    pub elapsed: Duration,
    pub stopping: bool,
    /// When the recording stops by itself at the programme's end.
    pub stop_at: Option<Millis>,
}

/// A plain-data snapshot of what the UI draws, refreshed by every tick and command.
#[derive(Clone, Debug, Default)]
pub struct PlayerView {
    pub status: Option<String>,
    pub notice: Option<Notice>,
    pub title: String,
    /// A player is open.
    pub playing: bool,
    pub busy_tuning: bool,
    /// Nothing plays and nothing is being opened: the last tune or open failed.
    pub failed: bool,
    pub paused: bool,
    /// The source has a live edge (live TV).
    pub live_source: bool,
    pub at_live: bool,
    pub timeline: Option<Timeline>,
    /// Position and duration in ms of the recording playing. `None` for live TV.
    pub position_ms: Option<(u64, u64)>,
    pub chapters: Vec<Chapter>,
    pub has_commercials: bool,
    pub tracks: Option<Tracks>,
    pub selection: Selection,
    pub has_server: bool,
    /// The connected server's service.
    pub service: Option<Service>,
    pub recording: Option<RecordingView>,
    pub capturing: bool,
}

/// Sets its flag on drop so a superseded background thread can stop early instead of leaking
/// tuners, buffers, or decoders.
struct CancelOnDrop(Arc<AtomicBool>);

impl CancelOnDrop {
    fn new() -> (Self, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        (Self(flag.clone()), flag)
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct PendingCapture {
    meta: Meta,
    buffer: RingBuffer,
    video_pid: Option<Pid>,
    caption_pid: Option<Pid>,
    caption_language: u8,
    recording: Option<CaptureRecording>,
    expand: CaptureExpand,
    rx: mpsc::Receiver<Result<Session, marin_capture::Error>>,
    _cancel: CancelOnDrop,
}

/// Background work that ends with a `T` or an error message; dropping it signals cancellation.
struct PendingJob<T> {
    rx: mpsc::Receiver<Result<T, String>>,
    _cancel: CancelOnDrop,
}

impl<T> PendingJob<T> {
    fn new(rx: mpsc::Receiver<Result<T, String>>, cancel: CancelOnDrop) -> Self {
        Self { rx, _cancel: cancel }
    }

    fn try_recv(&self) -> Result<Result<T, String>, mpsc::TryRecvError> {
        self.rx.try_recv()
    }
}

type Pending<T> = Option<PendingJob<T>>;

/// Turns each decoded frame into what the UI paints.
pub type Present<F> = Arc<dyn Fn(VideoFrame) -> F + Send + Sync>;

pub struct PlayerCore<F> {
    present: Present<F>,
    /// What captures run their frames through, so they match what playback showed.
    capture_filter: Option<marin_capture::FrameFilter>,
    settings: Settings,
    launched: Instant,
    /// The connected server. It stays while a recording plays, so the guide, the channel
    /// drawer and returning to live TV keep working.
    live: Option<Box<Live>>,
    /// What plays: the live service, a local file, or a recorder's recording.
    playback: PlaybackOrigin,
    tuned: Option<Tuned<F>>,
    reconnecting: Pending<Live>,
    /// A tune of a service, or the opening of a recording, in progress on a background thread.
    tuning: Pending<(PlaybackOrigin, Tuned<F>)>,
    last_request: Option<OpenRequest>,
    /// The file or recording `tuning` opens while something else plays; it becomes
    /// `last_request` only once it opens, so a failure leaves Retry on what plays.
    opening_request: Option<OpenRequest>,
    /// A timeshift seek opening a new playhead on the existing buffer.
    seeking: Pending<Playhead<F>>,
    /// A seek in a recording outside the buffer: a new buffer filled from the keyframe found.
    relocating: Pending<Tuned<F>>,
    /// The start of the CM chapter last skipped automatically (see `playback::auto_cm_skip`).
    last_auto_skipped_cm_ms: Option<u64>,
    /// The position a recording seek went to, reported until the new player shows a frame: the
    /// picture on screen until then is from before the seek.
    seek_hold_ms: Option<u64>,
    opening_capture: Option<PendingCapture>,
    /// Copies the tuned buffer to a file. It outlives a tune and ends when the buffer closes.
    recording: Option<Recording>,
    status: Option<String>,
    notice: Option<Notice>,
    selection: Selection,
    /// The PTS of the frame on screen.
    shown_pts: Option<Pts90k>,
    first_shown: bool,
    /// When a frame was last shown, or playback last resumed.
    advanced_at: Instant,
    meter: Meter,
    title: String,
    events: Vec<CoreEvent>,
    view: PlayerView,
}

impl<F: Send + 'static> PlayerCore<F> {
    pub fn new(present: Present<F>, settings: Settings, live: Option<Box<Live>>, launched: Instant) -> Self {
        let mut core = PlayerCore {
            present,
            capture_filter: None,
            settings,
            launched,
            live,
            playback: PlaybackOrigin::Live,
            tuned: None,
            reconnecting: None,
            tuning: None,
            last_request: None,
            opening_request: None,
            seeking: None,
            relocating: None,
            last_auto_skipped_cm_ms: None,
            seek_hold_ms: None,
            opening_capture: None,
            recording: None,
            status: None,
            notice: None,
            selection: Selection::default(),
            shown_pts: None,
            first_shown: false,
            advanced_at: Instant::now(),
            meter: Meter::new(),
            title: String::new(),
            events: Vec::new(),
            view: PlayerView::default(),
        };
        core.title = core.window_title();
        core.refresh_view();
        core
    }

    /// Runs every frame of later captures through `filter`, as the presenter ran the frames shown.
    pub fn set_capture_filter(&mut self, filter: marin_capture::FrameFilter) {
        self.capture_filter = Some(filter);
    }

    pub fn command(&mut self, command: Command) {
        match command {
            Command::TogglePause => self.toggle_pause(),
            Command::SetPaused(paused) => {
                if self.is_paused() != paused && self.tuned.is_some() {
                    self.toggle_pause();
                }
            }
            Command::SeekRelative(delta_secs) => {
                if let Some((pos, duration)) = self.playback_position_ms() {
                    self.last_auto_skipped_cm_ms = None;
                    self.seek_playback_ms(playback::relative_target(pos, delta_secs, duration));
                } else if let Some(t) = self.current_timeline() {
                    let target = (t.at + delta_secs * timeshift::SECOND).clamp(t.oldest, t.live);
                    self.seek_timeshift(Goal::At(target));
                }
            }
            Command::SeekRelativeMs(delta) => {
                if let Some((at, duration)) = self.playback_position_ms() {
                    self.last_auto_skipped_cm_ms = None;
                    self.seek_playback_ms(at.saturating_add_signed(delta).min(duration));
                } else if let Some(t) = self.current_timeline() {
                    let target = (t.at + delta * (timeshift::SECOND / 1000)).clamp(t.oldest, t.live);
                    self.seek_timeshift(Goal::At(target));
                }
            }
            Command::SeekTo(ms) => {
                if self.playback.duration_ms().is_some() {
                    self.last_auto_skipped_cm_ms = None;
                    self.seek_playback_ms(ms);
                }
            }
            Command::SeekFraction(frac) => {
                self.last_auto_skipped_cm_ms = None;
                match self.playback.duration_ms() {
                    Some(duration) => self.seek_playback_ms((f64::from(frac) * duration as f64) as u64),
                    None => {
                        if let Some(t) = self.current_timeline() {
                            self.seek_timeshift(Goal::At(t.at_fraction(frac)));
                        }
                    }
                }
            }
            Command::SeekTimeshift(goal) => self.seek_timeshift(goal),
            Command::JumpChapter { forward } => {
                if let Some((pos, _)) = self.playback_position_ms()
                    && let Some(chapter) = playback::chapter_jump(self.playback.chapters(), pos, forward).cloned()
                {
                    self.seek_to_chapter(&chapter);
                }
            }
            Command::SeekChapter(chapter) => self.seek_to_chapter(&chapter),
            Command::StepChannel(delta) => self.step_channel(delta),
            Command::SelectService(service) => self.select_service(service),
            Command::Tune => self.tune(),
            Command::OpenFile(path) => self.open_file(path),
            Command::OpenRecorded(program) => self.open_recorded(*program),
            Command::Retry => self.retry(),
            Command::ToggleRecording { series_hint } => self.toggle_recording(series_hint.as_deref()),
            Command::Capture => self.capture(),
            Command::SelectTracks(selection) => {
                self.selection = selection;
                self.apply_selection();
            }
            Command::Reconnect(url) => self.start_reconnect(url),
            Command::SetChapters { source, chapters } => {
                if !chapters.is_empty() && self.playback.describe().as_deref() == Some(source.as_str()) {
                    println!("plugin: {} chapters for {source}", chapters.len());
                    self.playback = self.playback.with_chapters(chapters);
                    self.last_auto_skipped_cm_ms = None;
                }
            }
            Command::Notify { text, level } => self.notify(text, level),
            Command::ResetAutoCmSkip => self.last_auto_skipped_cm_ms = None,
        }
        self.refresh_view();
    }

    /// Takes in what the background work finished since the last call, and returns what changed.
    pub fn tick(&mut self, now: Instant) -> Vec<CoreEvent> {
        self.poll_reconnecting();
        self.poll_tuning();
        self.poll_seeking();
        self.poll_relocating();
        self.poll_receive_error();
        self.poll_capture();
        let recorded = self.tick_recording();
        self.events.extend(recorded);
        self.poll_auto_cm_skip();
        if let Some(live) = &mut self.live {
            live.poll_feed();
        }
        if self.notice.as_ref().is_some_and(|n| now.saturating_duration_since(n.at) > NOTICE_FOR) {
            self.notice = None;
            self.events.push(CoreEvent::NoticeChanged);
        }
        let title = self.window_title();
        if title != self.title {
            self.title = title.clone();
            self.events.push(CoreEvent::TitleChanged(title));
        }
        if let Some(t) = &self.tuned {
            self.meter.tick(&t.head.player);
        }
        self.refresh_view();
        std::mem::take(&mut self.events)
    }

    /// Stops the recording at the programme's end and reaps a finished one. [`Self::tick`] does
    /// this too; a UI calls it on a timer while it gets no frames (a minimized window).
    pub fn tick_recording(&mut self) -> Vec<CoreEvent> {
        let mut events = Vec::new();
        let (end, enabled) = (self.recording_program_end(), self.settings.record_stop_at_program_end);
        if let Some(recording) = self.recording.as_mut().filter(|r| !r.is_stopping())
            && record::should_stop(now_ms(), end, enabled)
        {
            recording.stop_at_program_end();
        }
        if !self.recording.as_ref().is_some_and(Recording::is_finished) {
            return events;
        }
        let recording = self.recording.take().expect("checked above");
        let duration_ms = u64::try_from(recording.elapsed().as_millis()).unwrap_or(u64::MAX);
        match recording.finish() {
            Ok(summary) => {
                let name = summary.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let mut size = record::format_size(summary.bytes);
                if summary.skipped > 0 {
                    size = format!("{size}、欠落 {}", record::format_size(summary.skipped));
                }
                events.push(CoreEvent::RecordingFinished { path: summary.path.clone(), duration_ms });
                self.notice = Some(Notice { text: format!("録画を保存しました: {name} ({size})"), at: Instant::now(), level: NotifyLevel::Info });
                events.push(CoreEvent::NoticeChanged);
            }
            Err(e) => {
                let text = format!("録画エラー: {e}");
                self.status = Some(text.clone());
                events.push(CoreEvent::StatusChanged(self.status.clone()));
                self.notice = Some(Notice { text, at: Instant::now(), level: NotifyLevel::Error });
                events.push(CoreEvent::NoticeChanged);
            }
        }
        self.refresh_view();
        events
    }

    /// Takes the frame due now, if a new one is, and notes it as on screen.
    pub fn present(&mut self) -> Option<F> {
        let due = self.tuned.as_ref()?.head.player.frame_for_display();
        due.map(|due| {
            self.presented(&due);
            due.frame
        })
    }

    /// Notes `due`, taken from [`Self::frame_source`], as the frame on screen. Only its timing is
    /// read, so a thread that drew the frame can report it without handing the frame back.
    pub fn presented<T>(&mut self, due: &Due<T>) {
        if !self.first_shown {
            self.first_shown = true;
            println!("frame: first shown {} ms after launch", self.launched.elapsed().as_millis());
            self.events.push(CoreEvent::FirstFrame);
        }
        if let Some(clock) = due.clock {
            self.meter.frame(due.pts, clock, due.epoch, due.dropped);
        }
        self.shown_pts = Some(due.pts);
        self.advanced_at = Instant::now();
        if self.seeking.is_none() && self.relocating.is_none() {
            self.seek_hold_ms = None;
        }
    }

    /// The current player's frames. It changes with [`CoreEvent::FrameSourceChanged`].
    pub fn frame_source(&self) -> Option<FrameTap<F>> {
        self.tuned.as_ref().map(|t| t.head.player.tap())
    }

    /// Follows changed settings: the volume, and the saved server, which the player switches
    /// to when it differs from the one connected.
    pub fn set_settings(&mut self, settings: Settings) {
        let server_changed = settings.mirakurun != self.settings.mirakurun;
        self.settings = settings;
        self.apply_volume();
        if server_changed
            && let Some(url) = self.settings.mirakurun.clone()
            && let Ok(wanted) = ServerUrl::parse(&url)
            && should_reconnect(&wanted, self.live().map(|l| l.client.url()).as_ref())
        {
            self.start_reconnect(url);
        }
        self.refresh_view();
    }

    pub fn view(&self) -> &PlayerView {
        &self.view
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn live(&self) -> Option<&Live> {
        self.live.as_deref()
    }

    pub fn live_mut(&mut self) -> Option<&mut Live> {
        self.live.as_deref_mut()
    }

    pub fn playback(&self) -> &PlaybackOrigin {
        &self.playback
    }

    pub fn tuned(&self) -> Option<&Tuned<F>> {
        self.tuned.as_ref()
    }

    pub fn recording(&self) -> Option<&Recording> {
        self.recording.as_ref()
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub fn meter(&self) -> &Meter {
        &self.meter
    }

    pub fn is_busy_tuning(&self) -> bool {
        self.tuning.is_some() || self.reconnecting.is_some()
    }

    pub fn is_paused(&self) -> bool {
        self.tuned.as_ref().is_some_and(|t| t.head.player.is_paused())
    }

    pub fn is_capturing(&self) -> bool {
        self.opening_capture.is_some()
    }

    /// Whether a frame of what plays is on screen.
    pub fn has_shown(&self) -> bool {
        self.shown_pts.is_some()
    }

    pub fn current_tracks(&self) -> Option<Tracks> {
        self.tuned.as_ref().map(|t| t.head.player.tracks())
    }

    /// The PTS on screen and a buffer offset its frame was read before.
    fn shown(&self, tuned: &Tuned<F>) -> Option<(Pts90k, u64)> {
        self.shown_pts.map(|pts| (pts, tuned.head.read_position.load(Ordering::Acquire)))
    }

    pub fn current_timeline(&self) -> Option<Timeline> {
        let tuned = self.tuned.as_ref()?;
        Timeline::read(&tuned.buffer, self.shown(tuned))
    }

    /// The position in the recording playing and its duration, in ms. `None` for live TV.
    pub fn playback_position_ms(&self) -> Option<(u64, u64)> {
        let duration = self.playback.duration_ms()?;
        if let Some(held) = self.seek_hold_ms {
            return Some((held.min(duration), duration));
        }
        let base = self.tuned.as_ref()?.base_elapsed_ms;
        // Until its first frame shows, the player is where its buffer starts; the timeline's
        // fallback, the newest data, is only how far the file was read ahead.
        let at = self.current_timeline().map_or(0, |t| playback::ticks_to_ms(if self.has_shown() { t.at } else { t.oldest }));
        Some(((base + at).min(duration), duration))
    }

    /// When the frame on screen went on air, in Unix ms, from the stream's TOT.
    pub fn broadcast_time_ms(&self) -> Option<i64> {
        let tuned = self.tuned.as_ref()?;
        let pts = self.shown_pts?;
        tuned.buffer.with_index(|index| index.broadcast_time(pts)).map(|t| t.as_millisecond())
    }

    /// Service, programme, extracted work/episode, and broadcast time (the fallback for a stream
    /// without TOT) for capture metadata. A file has none of these; its name stands in for the
    /// programme.
    pub fn capture_meta(&self) -> Meta {
        let (service, program, work, episode, broadcast_time) = match &self.playback {
            PlaybackOrigin::File(f) => {
                let program = f.path.file_stem().map(|s| s.to_string_lossy().into_owned());
                let (work, episode) = program.as_deref().map_or((None, None), Self::extract_work_and_episode);
                (None, program, work, episode, None)
            }
            PlaybackOrigin::Recorded(r) => return Self::recorded_capture_meta(&r.program, self.media_source().unwrap_or_default()),
            PlaybackOrigin::Live => match self.live() {
                Some(live) => {
                    let on = live.on_air_program(&live.service);
                    let prog = on.and_then(|p| p.name.clone());
                    let (work, episode) = prog.as_deref().map_or((None, None), Self::extract_work_and_episode);
                    let time = on.and_then(|p| marin_capture::Timestamp::from_millisecond(p.start_at).ok());
                    (Some(live.service.name.clone()), prog, work, episode, time)
                }
                None => (None, None, None, None, None),
            },
        };
        let source = self.media_source().unwrap_or_default();
        Meta { work, episode, service, program, broadcast_time, source, ..Meta::default() }
    }

    fn extract_work_and_episode(title: &str) -> (Option<String>, Option<String>) {
        (Some(extract_series_title(title)), extract_episode(title))
    }

    fn recorded_capture_meta(p: &RecordedProgram, source: String) -> Meta {
        let series = p.series_title.trim();
        let work = Some(if series.is_empty() { extract_series_title(&p.title) } else { series.to_owned() });
        let episode = p.episode.clone().or_else(|| extract_episode(&p.title));
        Meta {
            work,
            episode,
            service: p.channel_name.clone(),
            program: Some(p.title.clone()),
            broadcast_time: marin_capture::Timestamp::from_millisecond(p.start_at).ok(),
            source,
            ..Meta::default()
        }
    }

    /// What is playing as capture metadata and plugins name it: a file path or a live stream
    /// URL.
    pub fn media_source(&self) -> Option<String> {
        match (&self.playback, self.live()) {
            (PlaybackOrigin::Live, Some(live)) => Some(live.client.stream_name(live.service.id)),
            (playback, _) => playback.describe(),
        }
    }

    /// The end of the programme being recorded, per the guide as it is now: SSE updates can move it.
    pub fn recording_program_end(&self) -> Option<Millis> {
        let id = self.recording.as_ref()?.program?;
        self.live()?.guide.find(id).and_then(record::program_end)
    }

    /// The source, buffer and frame on screen, for opening or updating a capture.
    pub fn current_capture_snapshot(&self) -> Option<(Meta, RingBuffer, Target)> {
        let (Some(tuned), Some(pts)) = (&self.tuned, self.shown_pts) else { return None };
        let target = Target { pts, read_before: tuned.head.read_position.load(Ordering::Acquire) };
        Some((self.capture_meta(), tuned.buffer.clone(), target))
    }

    /// The video a capture decodes: the track the viewer picked, or `None` for the main video.
    pub fn capture_video_track(&self) -> Option<Pid> {
        let tracks = self.tuned.as_ref()?.head.player.tracks();
        let main = tracks.video_for(None)?.pid;
        tracks.video_for(self.selection.video).map(|t| t.pid).filter(|&pid| pid != main)
    }

    /// The caption stream and language a capture reads: the track the viewer picked, or `None`
    /// to let `marin-capture` take the first caption stream, in the language shown on screen.
    pub fn capture_caption_track(&self) -> (Option<Pid>, u8) {
        let language = self.selection.caption_language;
        let Some(tuned) = &self.tuned else { return (None, language) };
        let tracks = tuned.head.player.tracks();
        let picked = self.selection.caption.and_then(|pid| tracks.captions.iter().find(|t| t.pid == pid));
        let language = tracks.caption_for(self.selection.caption).map_or(language, |t| t.language_for(language));
        (picked.map(|t| t.pid), language)
    }

    /// Title shown by the OS window switcher / taskbar for the player window.
    fn window_title(&self) -> String {
        match &self.playback {
            PlaybackOrigin::File(f) => file_window_title(&f.path),
            PlaybackOrigin::Recorded(r) if !r.program.title.is_empty() => format!("{} - marin", r.program.title),
            PlaybackOrigin::Recorded(_) => "marin".into(),
            PlaybackOrigin::Live => match self.live() {
                Some(live) => match live.on_air_program(&live.service).and_then(|p| p.name.as_deref()).filter(|s| !s.is_empty()) {
                    Some(prog) => format!("{prog} · {} - marin", live.service.name),
                    None if !live.service.name.is_empty() => format!("{} - marin", live.service.name),
                    None => "marin".into(),
                },
                None => match &self.last_request {
                    Some(OpenRequest::File(path)) => file_window_title(path),
                    _ => "marin".into(),
                },
            },
        }
    }

    fn refresh_view(&mut self) {
        let tuned = self.tuned.as_ref();
        let busy_tuning = self.is_busy_tuning();
        self.view = PlayerView {
            status: self.status.clone(),
            notice: self.notice.clone(),
            title: self.title.clone(),
            playing: tuned.is_some(),
            busy_tuning,
            failed: !busy_tuning && tuned.is_none(),
            paused: self.is_paused(),
            live_source: tuned.is_some_and(|t| t.live),
            at_live: tuned.is_none_or(|t| t.live && t.head.mode == Playback::Live),
            timeline: self.current_timeline(),
            position_ms: self.playback_position_ms(),
            chapters: self.playback.chapters().to_vec(),
            has_commercials: self.playback.has_commercials(),
            tracks: self.current_tracks(),
            selection: self.selection,
            has_server: self.live.is_some(),
            service: self.live().map(|l| l.service.clone()),
            recording: self.recording.as_ref().map(|r| RecordingView {
                elapsed: r.elapsed(),
                stopping: r.is_stopping(),
                stop_at: record::stop_at(self.settings.record_stop_at_program_end, self.recording_program_end()),
            }),
            capturing: self.opening_capture.is_some(),
        };
    }

    fn set_status(&mut self, status: Option<String>) {
        if self.status != status {
            self.status = status.clone();
            self.events.push(CoreEvent::StatusChanged(status));
        }
    }

    fn notify(&mut self, text: String, level: NotifyLevel) {
        self.notice = Some(Notice { text, at: Instant::now(), level });
        self.events.push(CoreEvent::NoticeChanged);
    }

    fn set_tuned(&mut self, tuned: Option<Tuned<F>>) {
        self.tuned = tuned;
        self.events.push(CoreEvent::FrameSourceChanged);
    }

    fn presenter(&self) -> impl FnMut(VideoFrame) -> F + Send + 'static {
        let present = self.present.clone();
        move |frame| present(frame)
    }

    fn buffer_config(&self) -> (u64, PathBuf) {
        (u64::from(self.settings.clamped_timeshift_buffer_mb()) * (1 << 20), self.settings.resolved_buffer_dir())
    }

    /// Stops what plays: the tune, seeks, the capture being prepared and the picture.
    fn stop_playback(&mut self) {
        self.opening_capture = None;
        if self.tuned.is_some() {
            self.set_tuned(None);
        }
        self.tuning = None;
        self.opening_request = None;
        self.seeking = None;
        self.relocating = None;
        self.last_auto_skipped_cm_ms = None;
        self.seek_hold_ms = None;
        self.selection = Selection::default();
        self.shown_pts = None;
        self.events.push(CoreEvent::PlaybackStopped);
    }

    fn retry(&mut self) {
        if self.is_busy_tuning() {
            return;
        }
        match self.last_request.clone() {
            Some(OpenRequest::File(path)) => self.open_file(path),
            Some(OpenRequest::Recorded(program)) => self.open_recorded(*program),
            Some(OpenRequest::Live) | None => self.tune(),
        }
    }

    /// Tunes the server's service: live playback.
    fn tune(&mut self) {
        let requested = Instant::now();
        self.stop_playback();
        self.last_request = Some(OpenRequest::Live);
        let Some(live) = &self.live else { return };
        // The reconnect releases this EDCB: a tuner opened now could outlive that, or be closed
        // under the new connection, which has the same tuner id.
        if self.reconnecting.is_some() && matches!(live.client, Backend::Edcb(_)) {
            self.set_status(Some("接続中...".into()));
            return;
        }
        state::save_last_service(&live.client.url(), live.service.id);
        let source = Source::Live { backend: Box::new(live.client.clone()), service: live.service.clone() };
        let (buffer_bytes, buffer_dir) = self.buffer_config();
        let present = self.presenter();
        println!("tune: start {} at {} ms after launch, {} ms after the request", source.describe(), self.launched.elapsed().as_millis(), requested.elapsed().as_millis());
        let (tx, rx) = mpsc::channel();
        let (cancel, bg_cancel) = CancelOnDrop::new();
        std::thread::Builder::new()
            .name("marin-tune".into())
            .spawn(move || {
                let _ = tx.send(
                    Tuned::start_cancellable(source, buffer_bytes, buffer_dir, Selection::default(), present, bg_cancel)
                        .map(|t| (PlaybackOrigin::Live, t)),
                );
            })
            .expect("spawn tune thread");
        self.tuning = Some(PendingJob::new(rx, cancel));
        self.set_status(Some("選局中...".into()));
    }

    /// Opens a recording on a background thread: `open` probes it, then a buffer starts filling
    /// from its start. What plays now goes on until it is ready.
    fn open_seekable(&mut self, request: OpenRequest, open: impl FnOnce() -> Result<PlaybackOrigin, String> + Send + 'static) {
        if self.tuned.is_none() {
            self.last_request = Some(request.clone());
        }
        self.opening_request = Some(request);
        self.relocating = None;
        self.seeking = None;
        let (buffer_bytes, buffer_dir) = self.buffer_config();
        let present = self.presenter();
        let (tx, rx) = mpsc::channel();
        let (cancel, bg_cancel) = CancelOnDrop::new();
        std::thread::Builder::new()
            .name("marin-open".into())
            .spawn(move || {
                let result = open().and_then(|origin| {
                    if bg_cancel.load(Ordering::Acquire) {
                        return Err("cancelled".into());
                    }
                    let source = origin.seekable_source(0, Vec::new(), 0).ok_or("not seekable")?;
                    let tuned = Tuned::start_cancellable(source, buffer_bytes, buffer_dir, Selection::default(), present, bg_cancel)?;
                    Ok((origin, tuned))
                });
                let _ = tx.send(result);
            })
            .expect("spawn open thread");
        self.tuning = Some(PendingJob::new(rx, cancel));
        self.set_status(Some("読み込み中...".into()));
    }

    fn open_file(&mut self, path: PathBuf) {
        println!("open: file {}", path.display());
        if self.shown_pts.is_none() {
            self.stop_playback();
        }
        let opened = path.clone();
        self.open_seekable(OpenRequest::File(path), move || playback::open_file(&opened).map(|f| PlaybackOrigin::File(Arc::new(f))));
    }

    fn open_recorded(&mut self, program: RecordedProgram) {
        println!("open: recorded {} {}", program.id, program.stream_url);
        if self.shown_pts.is_none() {
            self.stop_playback();
        }
        let http = self.settings.recorder_client_for(program.backend).map(|c| c.http_client().clone());
        let request = OpenRequest::Recorded(Box::new(program.clone()));
        self.open_seekable(request, move || {
            let reader = match http {
                Some(http) => HttpRangeReader::open(http, crate::tokio_runtime().handle().clone(), program.stream_url.clone()).map_err(|e| e.to_string()),
                None => Err("録画サーバーが設定されていません".into()),
            };
            playback::open_recorded(program, reader).map(|r| PlaybackOrigin::Recorded(Arc::new(r)))
        });
    }

    fn start_reconnect(&mut self, url: String) {
        let playing_live = self.playback.is_live();
        if playing_live {
            self.stop_playback();
        }
        let launched = self.launched;
        let replaced = self.live().map(|l| l.client.clone());
        let (tx, rx) = mpsc::channel();
        let (cancel, bg_cancel) = CancelOnDrop::new();
        std::thread::Builder::new()
            .name("marin-reconnect".into())
            .spawn(move || {
                if bg_cancel.load(Ordering::Acquire) {
                    return;
                }
                let live = Live::connect(&url, None, launched);
                if bg_cancel.load(Ordering::Acquire) {
                    return;
                }
                if let (Ok(_), Some(replaced)) = (&live, replaced) {
                    crate::tokio_runtime().block_on(replaced.release());
                }
                let _ = tx.send(live);
            })
            .expect("spawn reconnect thread");
        self.reconnecting = Some(PendingJob::new(rx, cancel));
        if playing_live {
            self.set_status(Some("接続中...".into()));
        }
    }

    fn poll_reconnecting(&mut self) {
        let Some(rx) = &self.reconnecting else { return };
        match rx.try_recv() {
            Ok(Ok(live)) => {
                self.reconnecting = None;
                self.events.push(CoreEvent::ServiceChanged(live.service.clone()));
                self.live = Some(Box::new(live));
                self.events.push(CoreEvent::Connected);
                if self.playback.is_live() {
                    self.tune();
                }
            }
            Ok(Err(e)) => {
                self.reconnecting = None;
                eprintln!("marin: {e}");
                if self.playback.is_live() {
                    self.set_status(Some(format!("接続エラー: {e}")));
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => self.reconnecting = None,
        }
    }

    fn poll_tuning(&mut self) {
        let Some(rx) = &self.tuning else { return };
        match rx.try_recv() {
            Ok(Ok((origin, tuned))) => {
                if let Some(request) = self.opening_request.take() {
                    self.last_request = Some(request);
                }
                let live = origin.is_live();
                if !live {
                    // A recording opened while something else played: the old picture and tracks
                    // belong to that.
                    self.stop_playback();
                }
                self.playback = origin;
                self.set_tuned(Some(tuned));
                self.apply_volume();
                self.apply_selection();
                self.set_status(None);
                self.events.push(CoreEvent::Opened { live });
            }
            Ok(Err(e)) => {
                eprintln!("marin: {e}");
                let request = self.opening_request.take();
                if self.tuned.is_some() {
                    self.set_status(None);
                    self.notify(e.clone(), NotifyLevel::Error);
                } else {
                    if request.is_some() {
                        self.last_request = request;
                    }
                    self.set_status(Some(e.clone()));
                }
                self.events.push(CoreEvent::TuneFailed(e));
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => self.opening_request = None,
        }
        self.tuning = None;
    }

    /// Stops playback once the stream has failed for good, but not before a paused or timeshifted
    /// viewer has seen what the buffer holds and a recording has copied it.
    fn poll_receive_error(&mut self) {
        if self.is_busy_tuning() || self.relocating.is_some() || self.seeking.is_some() {
            return;
        }
        let Some(tuned) = &mut self.tuned else { return };
        let Some(err) = tuned.receive_error() else { return };
        let msg = format!("受信エラー: {err}");
        let shifted = tuned.head.mode == Playback::Shifted && (tuned.has_unread() || self.advanced_at.elapsed() < DRAINED_AFTER);
        if tuned.head.player.is_paused() || shifted || self.recording.is_some() {
            if !std::mem::replace(&mut tuned.receive_error_notified, true) {
                eprintln!("marin: {msg}");
                self.notify(msg, NotifyLevel::Error);
            }
            return;
        }
        eprintln!("marin: {msg}");
        self.stop_playback();
        self.set_status(Some(msg.clone()));
        self.events.push(CoreEvent::TuneFailed(msg));
    }

    fn apply_volume(&self) {
        if let Some(t) = &self.tuned {
            t.head.player.set_volume(if self.settings.muted { 0.0 } else { self.settings.clamped_volume() });
        }
    }

    fn apply_selection(&self) {
        if let Some(t) = &self.tuned {
            t.head.player.select(self.selection);
        }
    }

    fn toggle_pause(&mut self) {
        if let Some(t) = &mut self.tuned {
            let paused = !t.head.player.is_paused();
            t.head.player.set_paused(paused);
            self.advanced_at = Instant::now();
            if paused && t.live {
                t.head.mode = Playback::Shifted;
            }
        }
    }

    fn toggle_recording(&mut self, series_hint: Option<&str>) {
        if let Some(recording) = &self.recording {
            recording.stop();
            return;
        }
        let Some(tuned) = self.tuned.as_ref().filter(|t| t.live) else { return };
        let start = record::start_point(&tuned.buffer, self.shown(tuned));
        let meta = self.capture_meta();
        let program = self.live().and_then(|live| live.on_air_program(&live.service)).map(|p| p.id);
        let path = record::file_path(
            &self.settings.resolved_record_dir(),
            self.settings.record_by_series,
            series_hint,
            start.broadcast_ms.unwrap_or_else(now_ms),
            meta.service.as_deref(),
            meta.program.as_deref(),
        );
        match Recording::start(&tuned.buffer, start.offset, path) {
            Ok(mut recording) => {
                recording.program = program;
                self.events.push(CoreEvent::RecordingStarted { path: recording.path.clone() });
                self.recording = Some(recording);
            }
            Err(e) => {
                eprintln!("marin: record: {e}");
                self.set_status(Some(format!("録画を開始できません: {e}")));
            }
        }
    }

    /// Seeks a recording to `target_ms`: on the buffer when it holds that time, else from the
    /// keyframe found in the source with a new buffer.
    fn seek_playback_ms(&mut self, target_ms: u64) {
        let (Some(tuned), Some(duration)) = (&self.tuned, self.playback.duration_ms()) else { return };
        let target_ms = target_ms.min(duration);
        self.seek_hold_ms = Some(target_ms);
        let base = tuned.base_elapsed_ms;
        let span = tuned.buffer.with_index(|index| index.elapsed_span());
        if let Some((oldest, newest)) = span
            && target_ms >= base
            && playback::in_buffer(target_ms, base + playback::ticks_to_ms(oldest), base + playback::ticks_to_ms(newest))
            && let Some(offset) = timeshift::keyframe_at_or_before(&tuned.buffer, playback::ms_to_ticks(target_ms - base))
        {
            println!("seek: {target_ms} ms in the buffer at {offset}");
            let buffer = tuned.buffer.clone();
            let (selection, present) = (self.selection, self.presenter());
            let (tx, rx) = mpsc::channel();
            let (cancel, bg_cancel) = CancelOnDrop::new();
            std::thread::Builder::new()
                .name("marin-seek-buf".into())
                .spawn(move || {
                    let _ = tx.send(Playhead::open_cancellable(&buffer, offset, Playback::Live, Startup::new(Instant::now()), selection, present, bg_cancel));
                })
                .expect("spawn seek thread");
            self.relocating = None;
            self.seeking = Some(PendingJob::new(rx, cancel));
            self.set_status(Some("シーク中...".into()));
            return;
        }
        self.relocate_ms(target_ms);
    }

    /// Seeks a recording to `target_ms` with a new buffer from the keyframe found in the source.
    fn relocate_ms(&mut self, target_ms: u64) {
        let (Some(source), Some(probe)) = (self.playback.source().cloned(), self.playback.probe().cloned()) else { return };
        let origin = self.playback.clone();
        println!("seek: {target_ms} ms from the source");
        let (buffer_bytes, buffer_dir) = self.buffer_config();
        let (selection, present) = (self.selection, self.presenter());
        let (tx, rx) = mpsc::channel();
        let (cancel, bg_cancel) = CancelOnDrop::new();
        std::thread::Builder::new()
            .name("marin-seek".into())
            .spawn(move || {
                let result = marin_ts::seek::seek_keyframe(&*source, &probe, target_ms).map_err(|e| e.to_string()).and_then(|target| {
                    if bg_cancel.load(Ordering::Acquire) {
                        return Err("cancelled".into());
                    }
                    println!("seek: keyframe at {} ms, offset {}", target.actual_ms, target.byte_offset);
                    let source = origin.seekable_source(target.byte_offset, target.psi_packets, target.actual_ms).ok_or("not seekable")?;
                    Tuned::start_cancellable(source, buffer_bytes, buffer_dir, selection, present, bg_cancel)
                });
                let _ = tx.send(result);
            })
            .expect("spawn seek thread");
        self.seeking = None;
        self.relocating = Some(PendingJob::new(rx, cancel));
        self.set_status(Some("シーク中...".into()));
    }

    fn poll_relocating(&mut self) {
        let Some(rx) = &self.relocating else { return };
        match rx.try_recv() {
            Ok(Ok(tuned)) => {
                tuned.head.player.set_paused(self.is_paused());
                self.set_tuned(Some(tuned));
                self.apply_volume();
                self.apply_selection();
                self.set_status(None);
            }
            Ok(Err(e)) => {
                eprintln!("marin: seek: {e}");
                self.set_status(Some(format!("シーク失敗: {e}")));
                self.seek_hold_ms = None;
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => self.seek_hold_ms = None,
        }
        self.relocating = None;
    }

    fn seek_to_chapter(&mut self, chapter: &Chapter) {
        self.last_auto_skipped_cm_ms = None;
        self.seek_playback_ms(chapter.start_ms);
        self.notify(format!("チャプター: {}", chapter.title), NotifyLevel::Info);
    }

    /// Jumps over the CM playing when automatic CM skip is on.
    fn poll_auto_cm_skip(&mut self) {
        if !self.settings.auto_skip_cm || self.seeking.is_some() || self.relocating.is_some() || self.seek_hold_ms.is_some() || self.tuning.is_some() || self.shown_pts.is_none() {
            return;
        }
        if self.tuned.as_ref().is_none_or(|t| t.head.player.is_paused()) {
            return;
        }
        let Some((pos, _)) = self.playback_position_ms() else { return };
        let mut skipped = self.last_auto_skipped_cm_ms;
        let target = playback::auto_cm_skip(self.playback.chapters(), pos, &mut skipped);
        self.last_auto_skipped_cm_ms = skipped;
        if let Some(end) = target {
            println!("seek: auto CM skip {pos} -> {end} ms");
            self.seek_playback_ms(end);
            self.notify("CMをスキップしました".into(), NotifyLevel::Info);
        }
    }

    fn seek_timeshift(&mut self, goal: Goal) {
        let Some(tuned) = &self.tuned else { return };
        let Some((offset, _, mode)) = timeshift::resolve(&tuned.buffer, goal) else { return };
        let buffer = tuned.buffer.clone();
        let (selection, present) = (self.selection, self.presenter());
        let (tx, rx) = mpsc::channel();
        let (cancel, bg_cancel) = CancelOnDrop::new();
        std::thread::Builder::new()
            .name("marin-timeshift".into())
            .spawn(move || {
                let _ = tx.send(Playhead::open_cancellable(&buffer, offset, mode, Startup::new(Instant::now()), selection, present, bg_cancel));
            })
            .expect("spawn timeshift thread");
        self.seeking = Some(PendingJob::new(rx, cancel));
        self.set_status(Some("シーク中...".into()));
    }

    fn poll_seeking(&mut self) {
        let Some(rx) = &self.seeking else { return };
        match rx.try_recv() {
            Ok(Ok(head)) => {
                if let Some(tuned) = &mut self.tuned {
                    // Going live resumes; any other seek stays paused.
                    if !tuned.live || head.mode == Playback::Shifted {
                        head.player.set_paused(tuned.head.player.is_paused());
                    }
                    tuned.replace_head(head);
                    self.events.push(CoreEvent::FrameSourceChanged);
                    self.apply_volume();
                    self.apply_selection();
                }
                self.set_status(None);
            }
            Ok(Err(e)) => {
                eprintln!("marin: seek: {e}");
                self.set_status(Some(format!("シーク失敗: {e}")));
                self.seek_hold_ms = None;
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => self.seek_hold_ms = None,
        }
        self.seeking = None;
    }

    fn step_channel(&mut self, delta: isize) {
        if !self.playback.is_live() {
            return;
        }
        let Some(live) = &self.live else { return };
        let services = live.guide.services();
        if services.is_empty() {
            return;
        }
        let at = services.iter().position(|s| s.id == live.service.id).unwrap_or(0);
        let next = services[(at as isize + delta).rem_euclid(services.len() as isize) as usize].clone();
        self.select_service(next);
    }

    fn select_service(&mut self, service: Service) {
        let Some(live) = &mut self.live else { return };
        live.service = service.clone();
        self.events.push(CoreEvent::ServiceChanged(service));
        self.playback = PlaybackOrigin::Live;
        self.tune();
    }

    /// Opens a capture session on the frame on screen without waiting for the window after it to
    /// arrive: for a capture window that is already open, where a wait would only delay it.
    pub fn capture_immediate(&mut self) {
        self.start_capture(true);
    }

    fn capture(&mut self) {
        self.start_capture(false);
    }

    /// The recording behind what plays, for a capture, when it has a known duration.
    fn capture_recording(&self) -> Option<CaptureRecording> {
        if self.playback.is_live() || self.playback.probe().is_none_or(|p| p.duration_ms == 0) {
            return None;
        }
        let tuned = self.tuned.as_ref()?;
        Some(CaptureRecording {
            source: self.playback.source()?.clone(),
            probe: self.playback.probe()?.clone(),
            chapters: self.playback.chapters().to_vec(),
            base_elapsed_ms: tuned.base_elapsed_ms,
        })
    }

    fn start_capture(&mut self, immediate: bool) {
        if self.opening_capture.is_some() {
            return;
        }
        let Some((meta, buffer, target)) = self.current_capture_snapshot() else { return };
        let recording = self.capture_recording();
        println!("capture: shown pts={} read_before={}", target.pts.ticks(), target.read_before);
        let capture_window = Duration::from_millis(u64::from(DEFAULT_CAPTURE_WINDOW_MS));
        let video_pid = self.capture_video_track();
        let (caption_pid, caption_language) = self.capture_caption_track();
        let bg_buffer = buffer.clone();
        let filter = self.capture_filter.clone();
        let (tx, rx) = mpsc::channel();
        let (cancel, bg_cancel) = CancelOnDrop::new();
        let expand = CaptureExpand { target, window: capture_window, wait_after: !immediate };
        std::thread::Builder::new()
            .name("marin-capture".into())
            .spawn(move || {
                let session = marin_capture::open_target_preview_with_tracks(&bg_buffer, target, bg_cancel, video_pid, caption_pid, caption_language, filter.as_ref());
                let _ = tx.send(session);
            })
            .expect("spawn capture thread");
        self.opening_capture = Some(PendingCapture { meta, buffer, video_pid, caption_pid, caption_language, recording, expand, rx, _cancel: cancel });
    }

    fn poll_capture(&mut self) {
        let Some(pending) = &self.opening_capture else { return };
        let result = match pending.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.opening_capture = None;
                return;
            }
        };
        let PendingCapture { meta, buffer, video_pid, caption_pid, caption_language, recording, mut expand, .. } = self.opening_capture.take().expect("checked above");
        match result {
            Ok(session) => {
                if let Some(first) = session.frames.first() {
                    expand.target.pts = first.pts;
                    expand.target.read_before = session.read_before();
                }
                self.events.push(CoreEvent::CaptureReady(Box::new(CaptureReady { session, meta, buffer, video_pid, caption_pid, caption_language, recording, expand: Some(expand) })));
            }
            Err(marin_capture::Error::Cancelled) => {}
            Err(e) => {
                eprintln!("marin: capture: {e}");
                self.set_status(Some(format!("capture failed: {e}")));
            }
        }
    }
}

impl<F> Drop for PlayerCore<F> {
    /// Closes the EDCB tuner in use, which nothing else closes once marin has exited.
    fn drop(&mut self) {
        let Some(client @ Backend::Edcb(_)) = self.live.as_ref().map(|l| l.client.clone()) else { return };
        // Stops the guide feed, whose requests the server would answer before the close.
        self.live = None;
        self.tuned = None;
        if let Some(PendingJob { rx, _cancel: cancel }) = self.tuning.take() {
            drop(cancel);
            // The cancelled tune may be about to open a tuner; its result comes once it cannot.
            drop(rx.recv_timeout(CANCELLED_TUNE_TIMEOUT));
        }
        crate::tokio_runtime().block_on(client.release());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder for one test's buffers and files, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("marin-player-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture_path() -> PathBuf {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/sample.ts");
        assert!(path.exists(), "{}: missing. Run scripts/make-fixture.sh first.", path.display());
        path
    }

    fn player(scratch: &Scratch) -> PlayerCore<()> {
        let settings = Settings { buffer_dir: Some(scratch.0.clone()), timeshift_buffer_mb: 0, muted: true, ..Settings::default() };
        PlayerCore::new(Arc::new(|_| ()), settings, None, Instant::now())
    }

    /// Ticks (and presents frames) until an event matches, returning every event seen.
    fn run_until(core: &mut PlayerCore<()>, mut done: impl FnMut(&PlayerCore<()>, &CoreEvent) -> bool) -> Vec<CoreEvent> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen = Vec::new();
        loop {
            let _ = core.present();
            for event in core.tick(Instant::now()) {
                let hit = done(core, &event);
                seen.push(event);
                if hit {
                    return seen;
                }
            }
            assert!(Instant::now() < deadline, "timed out; status {:?}", core.status());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Ticks until the open settles, returning `None` (and skipping) when it failed for want of an audio device.
    fn run_until_opened(core: &mut PlayerCore<()>) -> Option<Vec<CoreEvent>> {
        let events = run_until(core, |_, e| matches!(e, CoreEvent::Opened { .. } | CoreEvent::TuneFailed(_)));
        if let Some(CoreEvent::TuneFailed(e)) = events.last()
            && e.contains("audio output:")
        {
            eprintln!("skipping player test (no audio device: {e})");
            return None;
        }
        Some(events)
    }

    #[test]
    fn a_failed_open_reports_the_error_and_retry_opens_it_again() {
        let scratch = Scratch::new("retry");
        let mut core = player(&scratch);
        let path = scratch.0.join("late.ts");

        core.command(Command::OpenFile(path.clone()));
        assert!(core.view().busy_tuning);
        assert_eq!(core.view().status.as_deref(), Some("読み込み中..."));
        let events = run_until(&mut core, |_, e| matches!(e, CoreEvent::TuneFailed(_)));
        let Some(CoreEvent::TuneFailed(error)) = events.last() else { unreachable!() };
        assert!(core.view().failed);
        assert!(core.frame_source().is_none());
        assert_eq!(core.view().status.as_deref(), Some(error.as_str()));

        std::fs::copy(fixture_path(), &path).unwrap();
        core.command(Command::Retry);
        assert!(core.view().busy_tuning);
        let Some(events) = run_until_opened(&mut core) else { return };
        assert!(matches!(events.last(), Some(CoreEvent::Opened { live: false })), "{:?}", core.status());
        assert!(events.iter().any(|e| matches!(e, CoreEvent::FrameSourceChanged)));
        let view = core.view();
        assert!(view.playing && !view.failed && !view.busy_tuning);
        assert_eq!(view.status, None);
        assert_eq!(view.title, "late.ts - marin");
        assert!(core.frame_source().is_some());
    }

    #[test]
    fn a_file_is_at_its_start_until_its_first_frame_shows_however_far_it_was_read() {
        let scratch = Scratch::new("start");
        let mut core = player(&scratch);
        core.command(Command::OpenFile(fixture_path()));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let events = core.tick(Instant::now());
            if events.iter().any(|e| matches!(e, CoreEvent::TuneFailed(e) if e.contains("audio output:"))) {
                return;
            }
            if core.current_timeline().is_some_and(|t| t.live > 2 * timeshift::SECOND) {
                break;
            }
            assert!(Instant::now() < deadline, "the file was not read; status {:?}", core.status());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!core.has_shown());
        assert_eq!(core.playback_position_ms().map(|(at, _)| at), Some(0));
    }

    #[test]
    fn a_seek_holds_its_target_until_the_new_player_shows_a_frame() {
        let scratch = Scratch::new("seek");
        let mut core = player(&scratch);
        core.command(Command::OpenFile(fixture_path()));
        if run_until_opened(&mut core).is_none() {
            return;
        }
        run_until(&mut core, |_, e| matches!(e, CoreEvent::FirstFrame));
        let duration = core.playback().duration_ms().unwrap();

        core.command(Command::SeekTo(6_000));
        assert_eq!(core.view().position_ms, Some((6_000, duration)));
        assert_eq!(core.view().status.as_deref(), Some("シーク中..."));
        let old_frame = Due { pts: Pts90k::new(0), clock: None, epoch: 0, frame: (), dropped: 0 };
        core.presented(&old_frame);
        assert_eq!(core.playback_position_ms(), Some((6_000, duration)), "a frame from the old player must not end the hold");

        run_until(&mut core, |_, e| matches!(e, CoreEvent::FrameSourceChanged));
        assert_eq!(core.view().status, None);
        assert_eq!(core.view().position_ms, Some((6_000, duration)), "the hold lasts until the new player shows a frame");
        let deadline = Instant::now() + Duration::from_secs(20);
        while core.present().is_none() {
            assert!(Instant::now() < deadline, "the new player showed no frame");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(core.seek_hold_ms.is_none());
        assert_eq!(core.view().status, None);
        let (at, _) = core.playback_position_ms().unwrap();
        assert!((3_000..=7_000).contains(&at), "{at}");
    }

    #[test]
    fn a_capture_is_of_the_video_the_viewer_picked() {
        let scratch = Scratch::new("capture-video");
        let mut core = player(&scratch);
        core.command(Command::OpenFile(fixture_path().with_file_name("tracks.ts")));
        assert_eq!(core.capture_video_track(), None, "nothing plays yet");
        if run_until_opened(&mut core).is_none() {
            return;
        }
        let (main, sub) = (Pid::new(0x100), Pid::new(0x101));
        for (pick, expected, size) in [(None, None, (720, 540)), (Some(sub), Some(sub), (360, 240)), (Some(main), None, (720, 540)), (Some(Pid::new(0x1AA)), None, (720, 540))] {
            core.command(Command::SelectTracks(Selection { video: pick, ..core.selection() }));
            assert_eq!(core.capture_video_track(), expected, "{pick:?}");
            let deadline = Instant::now() + Duration::from_secs(20);
            while core.present().is_none() {
                assert!(Instant::now() < deadline, "the player showed no frame");
                std::thread::sleep(Duration::from_millis(5));
            }
            core.command(Command::Capture);
            let events = run_until(&mut core, |_, e| matches!(e, CoreEvent::CaptureReady(_)));
            let Some(CoreEvent::CaptureReady(ready)) = events.last() else { unreachable!() };
            assert_eq!(ready.video_pid, expected);
            let frame = &ready.session.frames[0];
            assert_eq!((frame.width, frame.height), size, "{pick:?}");
        }
    }

    /// Captures the frame on screen once the player shows one, returning its recording.
    fn capture_recording_now(core: &mut PlayerCore<()>) -> CaptureRecording {
        let deadline = Instant::now() + Duration::from_secs(20);
        while core.present().is_none() {
            assert!(Instant::now() < deadline, "the player showed no frame");
            std::thread::sleep(Duration::from_millis(5));
        }
        core.command(Command::Capture);
        let events = run_until(core, |_, e| matches!(e, CoreEvent::CaptureReady(_)));
        let Some(CoreEvent::CaptureReady(ready)) = events.last() else { unreachable!() };
        ready.recording.clone().expect("a file capture carries its recording")
    }

    #[test]
    fn a_capture_of_a_file_carries_the_whole_recording_and_its_buffer_base() {
        let scratch = Scratch::new("capture-recording");
        let mut core = player(&scratch);
        core.command(Command::OpenFile(fixture_path()));
        if run_until_opened(&mut core).is_none() {
            return;
        }
        run_until(&mut core, |_, e| matches!(e, CoreEvent::FirstFrame));
        let duration = core.playback().duration_ms().unwrap();
        assert!(duration > 9_000, "{duration}");

        let recording = capture_recording_now(&mut core);
        assert_eq!(recording.probe.duration_ms, duration);
        assert_eq!(recording.base_elapsed_ms, 0, "the buffer starts at the recording's start");

        // The whole fixture fits in any buffer, so a seek stays in it; reading from the source
        // starts a buffer at the seek's keyframe.
        core.relocate_ms(6_000);
        run_until(&mut core, |_, e| matches!(e, CoreEvent::FrameSourceChanged));
        let base = core.tuned().unwrap().base_elapsed_ms;
        assert!((3_000..=6_000).contains(&base), "relocated base {base}");
        let recording = capture_recording_now(&mut core);
        assert_eq!(recording.probe.duration_ms, duration);
        assert_eq!(recording.base_elapsed_ms, base);
    }

    #[test]
    fn should_reconnect_compares_against_the_server_playing() {
        let a = ServerUrl::parse("http://localhost:40772").unwrap();
        let a_slash = ServerUrl::parse("http://localhost:40772/api/").unwrap();
        let b = ServerUrl::parse("http://192.168.0.10:40772").unwrap();
        let edcb = ServerUrl::parse("tcp://localhost").unwrap();
        let edcb_port = ServerUrl::parse("tcp://localhost:4510/").unwrap();
        assert!(!should_reconnect(&a, Some(&a_slash)));
        assert!(should_reconnect(&b, Some(&a)));
        assert!(should_reconnect(&a, None));
        assert!(!should_reconnect(&edcb, Some(&edcb_port)));
        assert!(should_reconnect(&edcb, Some(&a)));
    }

    #[test]
    fn file_window_title_includes_file_name_and_app_name() {
        assert_eq!(file_window_title(Path::new("/tmp/recording.ts")), "recording.ts - marin");
        assert_eq!(file_window_title(Path::new("")), "marin");
    }

    #[test]
    fn capture_meta_extracts_work_and_episode_from_file_and_program() {
        let scratch = Scratch::new("capture-meta");
        let ts_path = scratch.0.join("[新]灯台守のマリン #01「はじまりの光」[字].ts");
        std::fs::copy(fixture_path(), &ts_path).unwrap();
        let mut core = player(&scratch);
        core.command(Command::OpenFile(ts_path));
        if run_until_opened(&mut core).is_some() {
            let meta = core.capture_meta();
            assert_eq!(meta.program.as_deref(), Some("[新]灯台守のマリン #01「はじまりの光」[字]"));
            assert_eq!(meta.work.as_deref(), Some("灯台守のマリン"));
            assert_eq!(meta.episode.as_deref(), Some("#01「はじまりの光」"));
        }

        let (work, episode) = PlayerCore::<()>::extract_work_and_episode("[新]灯台守のマリン #01「はじまりの光」[字]");
        assert_eq!(work.as_deref(), Some("灯台守のマリン"));
        assert_eq!(episode.as_deref(), Some("#01「はじまりの光」"));

        let recorded = RecordedProgram {
            id: "1".into(),
            title: "[新]別作品 #02".into(),
            series_title: "公式シリーズ名".into(),
            episode: None,
            description: None,
            extended: None,
            channel_name: Some("BS11".into()),
            start_at: 1_700_000_000_000,
            duration_ms: 1_800_000,
            size_bytes: None,
            stream_url: String::new(),
            is_mpeg_ts: true,
            thumbnail_url: None,
            chapters: Vec::new(),
            backend: marin_source::RecorderKind::EpgStation,
        };
        let rec_meta = PlayerCore::<()>::recorded_capture_meta(&recorded, "epgstation:1".into());
        assert_eq!(rec_meta.work.as_deref(), Some("公式シリーズ名"));
        assert_eq!(rec_meta.episode.as_deref(), Some("#02"));
    }

    /// Yields `data` up to `hold_at`, then waits for `fail_now` and fails.
    struct FailingSource {
        data: Vec<u8>,
        hold_at: usize,
        fail_now: Arc<AtomicBool>,
    }

    impl TsSource for FailingSource {
        fn len(&self) -> u64 {
            self.data.len() as u64
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
            let offset = offset as usize;
            if offset < self.hold_at {
                let end = (offset + buf.len()).min(self.hold_at).min(self.data.len());
                let n = end.saturating_sub(offset);
                buf[..n].copy_from_slice(&self.data[offset..offset + n]);
                return Ok(n);
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while !self.fail_now.load(Ordering::Acquire) {
                if Instant::now() >= deadline {
                    return Ok(0);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(std::io::Error::other("simulated disk full"))
        }
    }

    #[test]
    fn mid_playback_receive_error_transitions_to_failed_and_retry_recovers() {
        struct TriggerOnDrop(Arc<AtomicBool>);
        impl Drop for TriggerOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let scratch = Scratch::new("receive-error");
        let data = std::fs::read(fixture_path()).unwrap();
        let fail_now = Arc::new(AtomicBool::new(false));
        let mut core = player(&scratch);
        let _guard = TriggerOnDrop(fail_now.clone());

        let source = Source::Seekable {
            source: Arc::new(FailingSource { data, hold_at: 188 * 5000, fail_now: fail_now.clone() }),
            describe: "test://failing".into(),
            max_ahead: None,
            start_offset: 0,
            start_psi: Vec::new(),
            start_ms: 0,
        };
        let tuned = Tuned::start(source, 4 << 20, scratch.0.clone(), Selection::default(), |_| ())
            .expect("Tuned::start should succeed before receive error");

        core.last_request = Some(OpenRequest::File(fixture_path()));
        core.set_tuned(Some(tuned));
        run_until(&mut core, |_, e| matches!(e, CoreEvent::FirstFrame));
        assert!(core.has_shown());
        assert!(core.view().playing && !core.view().failed && core.view().status.is_none());

        fail_now.store(true, Ordering::Release);
        let events = run_until(&mut core, |_, e| matches!(e, CoreEvent::TuneFailed(_)));
        assert!(events.iter().any(|e| matches!(e, CoreEvent::PlaybackStopped)));
        assert!(events.iter().any(|e| matches!(e, CoreEvent::FrameSourceChanged)));
        let view = core.view();
        assert!(view.failed);
        assert!(!view.playing);
        assert!(!core.has_shown());
        assert!(core.frame_source().is_none());
        assert_eq!(view.status.as_deref(), Some("受信エラー: simulated disk full"));

        core.command(Command::Retry);
        assert!(core.view().busy_tuning);
        let Some(events) = run_until_opened(&mut core) else { return };
        assert!(matches!(events.last(), Some(CoreEvent::Opened { live: false })), "{:?}", core.status());
        let view = core.view();
        assert!(view.playing && !view.failed && !view.busy_tuning);
        assert_eq!(view.status, None);
    }

    #[test]
    fn a_failed_open_over_playback_keeps_playing_and_retry_stays_on_it() {
        let scratch = Scratch::new("open-over-playback");
        let mut core = player(&scratch);
        let source = Source::Seekable {
            source: Arc::new(marin_ts::seek::SliceTsSource(std::fs::read(fixture_path()).unwrap())),
            describe: "test://playing".into(),
            max_ahead: None,
            start_offset: 0,
            start_psi: Vec::new(),
            start_ms: 0,
        };
        let tuned = match Tuned::start(source, 4 << 20, scratch.0.clone(), Selection::default(), |_| ()) {
            Ok(tuned) => tuned,
            Err(e) if e.contains("audio output:") => return eprintln!("skipping player test (no audio device: {e})"),
            Err(e) => panic!("{e}"),
        };
        core.last_request = Some(OpenRequest::File(fixture_path()));
        core.set_tuned(Some(tuned));
        run_until(&mut core, |_, e| matches!(e, CoreEvent::FirstFrame));

        core.command(Command::OpenFile(scratch.0.join("missing.ts")));
        assert_eq!(core.view().status.as_deref(), Some("読み込み中..."));
        let events = run_until(&mut core, |_, e| matches!(e, CoreEvent::TuneFailed(_)));
        let Some(CoreEvent::TuneFailed(error)) = events.last() else { unreachable!() };
        let view = core.view();
        assert!(view.playing && !view.failed);
        assert_eq!(view.status, None);
        let notice = view.notice.as_ref().expect("the failure is a notice");
        assert_eq!((notice.text.as_str(), notice.level), (error.as_str(), NotifyLevel::Error));
        assert!(matches!(&core.last_request, Some(OpenRequest::File(p)) if *p == fixture_path()));
    }

    #[test]
    fn poll_capture_updates_expand_target_pts_and_read_before_from_session() {
        let scratch = Scratch::new("poll-capture-expand");
        let ts = std::fs::read(fixture_path()).unwrap();
        let packets = (ts.len() / marin_ts::PACKET_LEN + 1) as u64;
        let (mut writer, buf) = marin_buffer::create(&scratch.0.join("ring.buf"), std::num::NonZeroU64::new(packets).unwrap()).unwrap();
        ts.chunks(50_000).for_each(|c| writer.append(c).unwrap());

        let first_pts = buf.with_index(|i| i.frames().next().unwrap().pts);
        let original_target = Target { pts: first_pts.add_ticks(1502), read_before: ts.len() as u64 };
        let session = marin_capture::open_target_preview_with_caption(
            &buf,
            original_target,
            Arc::new(AtomicBool::new(false)),
            None,
            0,
            None,
        )
        .unwrap();
        let expected_pts = session.frames[0].pts;
        let expected_read_before = session.read_before();

        let (tx, rx) = mpsc::channel();
        tx.send(Ok(session)).unwrap();
        let (cancel, _bg_cancel) = CancelOnDrop::new();
        let mut core = player(&scratch);
        core.opening_capture = Some(PendingCapture {
            meta: Meta::default(),
            buffer: buf,
            video_pid: None,
            caption_pid: None,
            caption_language: 0,
            recording: None,
            expand: CaptureExpand {
                target: Target { pts: first_pts, read_before: 1 },
                window: Duration::from_secs(1),
                wait_after: false,
            },
            rx,
            _cancel: cancel,
        });

        core.poll_capture();
        assert!(core.opening_capture.is_none());
        let ready = core.events.iter().find_map(|e| match e {
            CoreEvent::CaptureReady(ready) => Some(ready),
            _ => None,
        }).expect("CaptureReady event");
        let expand = ready.expand.expect("expand present");
        assert_eq!(expand.target.pts, expected_pts);
        assert_eq!(expand.target.read_before, expected_read_before);
    }

    /// A player on a live-like stream of the fixture's first `hold_at` bytes, all received, that
    /// fails once the flag is set. `None` (and skipping) without an audio device.
    fn live_player(scratch: &Scratch, hold_at: usize) -> Option<(PlayerCore<()>, Arc<AtomicBool>)> {
        let data = std::fs::read(fixture_path()).unwrap();
        let hold_at = hold_at.min(data.len());
        let fail_now = Arc::new(AtomicBool::new(false));
        let source = Source::Seekable {
            source: Arc::new(FailingSource { data, hold_at, fail_now: fail_now.clone() }),
            describe: "test://live".into(),
            max_ahead: None,
            start_offset: 0,
            start_psi: Vec::new(),
            start_ms: 0,
        };
        let mut tuned = match Tuned::start(source, 16 << 20, scratch.0.clone(), Selection::default(), |_| ()) {
            Ok(tuned) => tuned,
            Err(e) if e.contains("audio output:") => {
                eprintln!("skipping player test (no audio device: {e})");
                return None;
            }
            Err(e) => panic!("{e}"),
        };
        tuned.live = true;
        let mut core = player(scratch);
        core.set_tuned(Some(tuned));
        run_until(&mut core, |_, e| matches!(e, CoreEvent::FirstFrame));
        let deadline = Instant::now() + Duration::from_secs(10);
        while core.tuned().unwrap().buffer.retained().end < hold_at as u64 {
            assert!(Instant::now() < deadline, "the stream was not received");
            std::thread::sleep(Duration::from_millis(5));
        }
        Some((core, fail_now))
    }

    fn notices(events: &[CoreEvent]) -> usize {
        events.iter().filter(|e| matches!(e, CoreEvent::NoticeChanged)).count()
    }

    #[test]
    fn a_receive_error_while_paused_keeps_the_buffer_until_it_is_played_out() {
        let scratch = Scratch::new("error-paused");
        let Some((mut core, fail_now)) = live_player(&scratch, 1 << 20) else { return };
        core.command(Command::SetPaused(true));
        fail_now.store(true, Ordering::Release);

        let mut events = run_until(&mut core, |_, e| matches!(e, CoreEvent::NoticeChanged));
        let notice = core.notice().unwrap();
        assert_eq!((notice.text.as_str(), notice.level), ("受信エラー: simulated disk full", NotifyLevel::Error));
        for _ in 0..100 {
            events.extend(core.tick(Instant::now()));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(notices(&events), 1, "the viewer is told once");
        assert!(core.view().playing && core.view().paused);

        let live = core.current_timeline().unwrap().live;
        let mut shown = core.current_timeline().unwrap().at;
        assert!(live - shown > timeshift::SECOND, "{shown} of {live}");
        core.command(Command::SetPaused(false));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !core.tick(Instant::now()).iter().any(|e| matches!(e, CoreEvent::TuneFailed(_))) {
            assert!(Instant::now() < deadline, "playback did not stop");
            if core.present().is_some() {
                shown = core.current_timeline().unwrap().at;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(live - shown < timeshift::SECOND / 4, "stopped at {shown} of {live}");
        assert!(core.view().failed);
        assert_eq!(core.view().status.as_deref(), Some("受信エラー: simulated disk full"));
    }

    #[test]
    fn a_receive_error_waits_for_the_recording_to_copy_the_buffer() {
        let scratch = Scratch::new("error-recording");
        let Some((mut core, fail_now)) = live_player(&scratch, 1 << 20) else { return };
        let path = scratch.0.join("rec.ts");
        core.recording = Some(Recording::start(&core.tuned().unwrap().buffer, 0, path.clone()).unwrap());
        fail_now.store(true, Ordering::Release);
        let events = run_until(&mut core, |_, e| matches!(e, CoreEvent::TuneFailed(_)));
        let finished = events.iter().position(|e| matches!(e, CoreEvent::RecordingFinished { .. }));
        assert!(finished.is_some(), "the recording ends before playback stops");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 1 << 20);
    }

    #[test]
    fn a_failed_recording_is_an_error_notice() {
        let scratch = Scratch::new("record-error");
        let mut core = player(&scratch);
        core.recording = Some(Recording::failed("write: no space left"));
        let events = core.tick_recording();
        assert!(events.iter().any(|e| matches!(e, CoreEvent::NoticeChanged)));
        let notice = core.view().notice.as_ref().expect("a notice");
        assert_eq!((notice.text.as_str(), notice.level), ("録画エラー: write: no space left", NotifyLevel::Error));
        assert_eq!(core.status(), Some("録画エラー: write: no space left"));
    }

    #[test]
    fn a_timeshift_seek_while_paused_stays_paused_and_going_live_resumes() {
        let scratch = Scratch::new("shifted-pause");
        let Some((mut core, _fail_now)) = live_player(&scratch, usize::MAX) else { return };
        core.command(Command::SetPaused(true));
        let oldest = core.current_timeline().unwrap().oldest;
        core.command(Command::SeekTimeshift(Goal::At(oldest + timeshift::SECOND)));
        run_until(&mut core, |_, e| matches!(e, CoreEvent::FrameSourceChanged));
        assert!(core.view().paused && !core.view().at_live);

        core.command(Command::SeekTimeshift(Goal::Live));
        run_until(&mut core, |_, e| matches!(e, CoreEvent::FrameSourceChanged));
        assert!(!core.view().paused && core.view().at_live);
    }
}
