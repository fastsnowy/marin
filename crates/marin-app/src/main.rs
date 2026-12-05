//! marin: plays an MPEG-TS file or a Mirakurun service in a GPUI window.
//!
//! Usage: `marin [--out DIR] [FILE.ts]` or
//! `marin [--out DIR] --mirakurun http://host:40772 [--service NAME_OR_ID]`.
//!
//! Space pauses, Up/Down switch channels, C opens the capture picker on the frame on screen,
//! G opens the programme guide (arrows and PgUp/PgDn scroll, Home goes to now, Tab switches
//! GR/BS/CS, A emphasises anime, / searches and Enter jumps to the next match, Esc or G
//! returns). Without --service a Mirakurun starts on the service watched last, else the first one.

mod feed;
mod grid;
mod jst;
mod meter;
mod picker;
mod search;
mod state;
mod tune;
mod video;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Corners, FocusHandle, KeyBinding, Render, SharedString, TitlebarOptions, Window, WindowBounds, WindowOptions, actions,
    canvas, div, prelude::*, px, rgb, size,
};
use marin_capture::{Meta, Session, Target};
use marin_guide::Guide;
use marin_source::{BaseUrl, Client, Service};

use feed::Feed;
use grid::{GuideView, Scroll};
use jst::now_ms;
use meter::Meter;
use picker::{Move, Picker};
use tune::{Source, Tuned};
use video::{Picture, fit};

actions!(marin, [TogglePause, PrevChannel, NextChannel, Capture, PrevFrame, NextFrame, BackSecond, ForwardSecond, SaveFrame, CloseCapture]);
actions!(guide, [OpenGuide, CloseGuide, GuideUp, GuideDown, GuidePageUp, GuidePageDown, GuideLeft, GuideRight, GuideNow, NextBand, ToggleAnime, OpenSearch, SearchNext, CloseSearch]);

/// How far either side of the shown frame a capture session decodes.
const CAPTURE_WINDOW: Duration = Duration::from_secs(1);

/// What the window plays from. Only a Mirakurun has channels to switch between.
enum Origin {
    File(PathBuf),
    Mirakurun(Box<Live>),
}

/// A Mirakurun: the service playing and the guide, which fills in on a background thread.
struct Live {
    client: Client,
    /// Starts with services only; programmes arrive from `feed`.
    guide: Guide,
    guide_state: GuideState,
    feed: mpsc::Receiver<Feed>,
    /// The service tuned. Kept by value, so a reloaded guide cannot leave it dangling.
    service: Service,
}

enum GuideState {
    Loading,
    Ready,
    Failed(String),
}

impl Live {
    /// Takes in what the feed thread sent since the last frame.
    fn poll_feed(&mut self) {
        let mut events = Vec::new();
        for feed in self.feed.try_iter() {
            match feed {
                Feed::Loaded(guide) => {
                    self.guide = guide;
                    self.guide_state = GuideState::Ready;
                    events.clear();
                }
                Feed::Event(event) => events.push(event),
                Feed::Failed(e) => self.guide_state = GuideState::Failed(e),
            }
        }
        if self.guide.apply(&events) {
            println!("guide: applied {} events", events.len());
        }
    }

    fn on_air(&self, service: &Service) -> Option<&str> {
        self.guide.now_next(service.id, now_ms()).now.and_then(|p| p.name.as_deref())
    }
}

impl Origin {
    /// Service and program for capture metadata. A file has neither; its name stands in for the
    /// program.
    fn capture_meta(&self) -> Meta {
        let (service, program) = match self {
            Origin::File(path) => (None, path.file_stem().map(|s| s.to_string_lossy().into_owned())),
            Origin::Mirakurun(live) => (Some(live.service.name.clone()), live.on_air(&live.service).map(str::to_owned)),
        };
        Meta { service, program, source: self.source().describe(), ..Meta::default() }
    }

    fn source(&self) -> Source {
        match self {
            Origin::File(path) => Source::File(path.clone()),
            Origin::Mirakurun(live) => Source::Mirakurun { client: live.client.clone(), service: live.service.clone() },
        }
    }
}

/// What the video area is doing.
enum Mode {
    Watching,
    /// C was pressed; the session around the frame on screen decodes on a background thread.
    Opening { rx: mpsc::Receiver<Result<Session, marin_capture::Error>> },
    Picking(Picker),
    /// The programme guide fills the window; playback goes on behind it.
    Guide(GuideView),
}

struct Marin {
    origin: Origin,
    out_dir: PathBuf,
    mode: Mode,
    tuned: Option<Tuned>,
    /// A tune in progress on a background thread. Replacing it drops the old receiver, and the
    /// stale result is dropped on its own thread.
    tuning: Option<mpsc::Receiver<Result<Tuned, String>>>,
    status: Option<String>,
    current: Option<Picture>,
    focus: FocusHandle,
    meter: Meter,
    /// Process start. Startup log lines say how long after it they happened.
    launched: Instant,
    first_shown: bool,
    /// The guide's アニメのみ強調 toggle, kept while the guide is closed.
    anime_emphasis: bool,
}

impl Marin {
    fn tune(&mut self, window: &mut Window) {
        let requested = Instant::now();
        self.close_capture(window);
        self.tuned = None;
        if let Some(old) = self.current.take() {
            let _ = window.drop_image(old.image);
        }
        if let Origin::Mirakurun(live) = &self.origin {
            state::save_last_service(live.client.base(), live.service.id);
        }
        let source = self.origin.source();
        println!("tune: start {} at {} ms after launch, {} ms after the request", source.describe(), self.launched.elapsed().as_millis(), requested.elapsed().as_millis());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Tuned::start(source));
        });
        self.tuning = Some(rx);
        self.status = Some("tuning".into());
    }

    fn step_channel(&mut self, delta: isize, window: &mut Window) {
        let Origin::Mirakurun(live) = &self.origin else { return };
        let services = live.guide.services();
        let at = services.iter().position(|s| s.id == live.service.id).unwrap_or(0);
        let next = services[(at as isize + delta).rem_euclid(services.len() as isize) as usize].clone();
        self.select_service(next, window);
    }

    fn select_service(&mut self, service: Service, window: &mut Window) {
        let Origin::Mirakurun(live) = &mut self.origin else { return };
        live.service = service;
        self.tune(window);
    }

    /// Pauses and decodes the session around the frame on screen.
    fn capture(&mut self) {
        let (Mode::Watching, Some(tuned), Some(current)) = (&self.mode, &self.tuned, &self.current) else { return };
        tuned.player.set_paused(true);
        let target = Target { pts: current.pts, read_before: tuned.read_position.load(Ordering::Acquire) };
        println!("capture: shown pts={} read_before={}", target.pts.ticks(), target.read_before);
        let buffer = tuned.buffer.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(marin_capture::open_session(&buffer, target, CAPTURE_WINDOW));
        });
        self.mode = Mode::Opening { rx };
        self.status = Some("decoding capture".into());
    }

    fn poll_capture(&mut self) {
        let Mode::Opening { rx } = &self.mode else { return };
        let Ok(result) = rx.try_recv() else { return };
        self.status = None;
        match result {
            Ok(session) => {
                let f = &session.frames;
                println!(
                    "capture: session frames={} first={} last={} selected={} pts={}",
                    f.len(),
                    f[0].pts.ticks(),
                    f[f.len() - 1].pts.ticks(),
                    session.selected,
                    f[session.selected].pts.ticks()
                );
                self.mode = Mode::Picking(Picker::new(session));
            }
            Err(e) => {
                eprintln!("marin: capture: {e}");
                self.status = Some(format!("capture failed: {e}"));
                self.mode = Mode::Watching;
                self.resume();
            }
        }
    }

    fn close_capture(&mut self, window: &mut Window) {
        if let Mode::Picking(picker) = std::mem::replace(&mut self.mode, Mode::Watching) {
            picker.close(window);
            println!("capture: closed");
        }
        self.resume();
    }

    fn resume(&self) {
        if let Some(t) = &self.tuned {
            t.player.set_paused(false);
        }
    }

    fn picker(&mut self) -> Option<&mut Picker> {
        match &mut self.mode {
            Mode::Picking(p) => Some(p),
            _ => None,
        }
    }

    fn step_picker(&mut self, by: Move) {
        if let Some(p) = self.picker() {
            p.step(by);
        }
    }

    fn poll_tuning(&mut self) {
        let Some(rx) = &self.tuning else { return };
        match rx.try_recv() {
            Ok(Ok(tuned)) => {
                self.tuned = Some(tuned);
                self.status = None;
            }
            Ok(Err(e)) => {
                eprintln!("marin: {e}");
                self.status = Some(e);
            }
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        self.tuning = None;
    }

    fn channel_list(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Origin::Mirakurun(live) = &self.origin else { return None };
        let rows = live.guide.services().iter().enumerate().map(|(i, service)| {
            let program: SharedString = live.on_air(service).unwrap_or("").to_owned().into();
            let selected = service.id == live.service.id;
            let target = service.clone();
            div()
                .id(("channel", i))
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(0x2a2a2a))
                .when(selected, |d| d.bg(rgb(0x1f3d66)))
                .when(!selected, |d| d.hover(|d| d.bg(rgb(0x262626))))
                .on_click(cx.listener(move |this, _, window, _| this.select_service(target.clone(), window)))
                .child(div().text_sm().child(SharedString::from(service.name.clone())))
                .child(div().text_xs().text_color(rgb(0xa0a0a0)).truncate().child(program))
        });
        Some(div().id("channels").w(px(PANEL_WIDTH)).h_full().flex_none().overflow_y_scroll().bg(rgb(0x161616)).text_color(rgb(0xf0f0f0)).children(rows))
    }

    /// The programme on air on the tuned service and the one after it.
    fn info_line(&self) -> Option<impl IntoElement + use<>> {
        let Origin::Mirakurun(live) = &self.origin else { return None };
        let now = now_ms();
        let on = live.guide.now_next(live.service.id, now);
        let current: SharedString = match (on.now, &live.guide_state) {
            (Some(p), _) => format!(
                "{}–{}  {}  残り{}分",
                jst::hhmm(p.start_at),
                jst::hhmm(p.end_at()),
                p.name.as_deref().unwrap_or("(番組名なし)"),
                jst::minutes_left(now, p.end_at())
            ),
            (None, GuideState::Loading) => "番組情報を読み込み中".into(),
            (None, GuideState::Failed(e)) => format!("番組情報を取得できません: {e}"),
            (None, GuideState::Ready) => "番組情報なし".into(),
        }
        .into();
        let next: Option<SharedString> = on.next.map(|p| format!("次 {}  {}", jst::hhmm(p.start_at), p.name.as_deref().unwrap_or("")).into());
        Some(
            div()
                .flex_none()
                .h(px(INFO_HEIGHT))
                .px_3()
                .flex()
                .flex_row()
                .items_center()
                .gap_4()
                .bg(rgb(0x161616))
                .text_color(rgb(0xf0f0f0))
                .text_sm()
                .child(div().flex_none().text_color(rgb(0x8ab4f8)).child(SharedString::from(live.service.name.clone())))
                .child(div().flex_1().min_w_0().truncate().child(current))
                .children(next.map(|n| div().flex_none().max_w(px(360.)).truncate().text_color(rgb(0xa0a0a0)).child(n))),
        )
    }
}

/// Height of the now/next line under the video.
const INFO_HEIGHT: f32 = 32.;
const PANEL_WIDTH: f32 = 260.;

impl Render for Marin {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame_start = Instant::now();
        self.poll_tuning();
        self.poll_capture();
        if let Origin::Mirakurun(live) = &mut self.origin {
            live.poll_feed();
        }
        let mut fresh = false;
        if let Some(tuned) = &self.tuned {
            if let Some(due) = tuned.player.frame_for_display() {
                fresh = true;
                if !self.first_shown {
                    self.first_shown = true;
                    println!("frame: first shown {} ms after launch", self.launched.elapsed().as_millis());
                }
                if let Some(clock) = due.clock {
                    self.meter.frame(due.pts, clock, due.epoch, due.dropped);
                }
                if let Some(old) = self.current.replace(due.frame) {
                    // Every frame is a new atlas texture; without this the atlas keeps them all.
                    let _ = window.drop_image(old.image);
                }
            }
            self.meter.tick(&tuned.player);
        }
        window.request_animation_frame();

        let picture = self.current.as_ref().map(|p| (p.image.clone(), p.aspect));
        let upload = self.meter.upload.clone();
        let picking = match &mut self.mode {
            Mode::Picking(picker) => Some(picker.render(window)),
            _ => None,
        };
        let watching = picking.is_none();
        let video = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .flex()
            .children(picking)
            .when(watching, |d| d.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        if let Some((image, aspect)) = picture {
                            let target = fit(bounds, aspect);
                            let start = Instant::now();
                            let _ = window.paint_image(target, target, Corners::default(), image, 0, false);
                            if fresh {
                                upload.set(upload.get() + start.elapsed());
                            }
                        }
                    },
                )
                .size_full(),
            ))
            .when_some(self.status.clone(), |d, status| {
                d.child(div().absolute().top_2().left_2().px_2().py_1().bg(rgb(0x000000)).text_color(rgb(0xf0f0f0)).text_sm().child(status))
            });
        self.tick_guide_meter();
        let guide = self.render_guide(frame_start, window, cx);
        let in_guide = guide.is_some();
        let info = self.info_line();
        let video = div().flex_1().min_w_0().h_full().flex().flex_col().child(video).children(info);
        div()
            .size_full()
            .flex()
            .flex_row()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .key_context(if in_guide { "Guide" } else { "Player" })
            .on_action(cx.listener(|this, _: &TogglePause, _, _| {
                if let (Mode::Watching, Some(t)) = (&this.mode, &this.tuned) {
                    t.player.set_paused(!t.player.is_paused());
                }
            }))
            .on_action(cx.listener(|this, _: &PrevChannel, window, _| this.step_channel(-1, window)))
            .on_action(cx.listener(|this, _: &NextChannel, window, _| this.step_channel(1, window)))
            .on_action(cx.listener(|this, _: &Capture, _, _| this.capture()))
            .on_action(cx.listener(|this, _: &PrevFrame, _, _| this.step_picker(Move::Frame(-1))))
            .on_action(cx.listener(|this, _: &NextFrame, _, _| this.step_picker(Move::Frame(1))))
            .on_action(cx.listener(|this, _: &BackSecond, _, _| this.step_picker(Move::Second(-1))))
            .on_action(cx.listener(|this, _: &ForwardSecond, _, _| this.step_picker(Move::Second(1))))
            .on_action(cx.listener(|this, _: &SaveFrame, _, _| {
                let (meta, dir) = (this.origin.capture_meta(), this.out_dir.clone());
                if let Some(p) = this.picker() {
                    p.save(meta, dir);
                }
            }))
            .on_action(cx.listener(|this, _: &CloseCapture, window, _| this.close_capture(window)))
            .on_action(cx.listener(|this, _: &OpenGuide, window, _| this.open_guide(window)))
            .on_action(cx.listener(|this, _: &CloseGuide, _, _| this.close_guide()))
            .on_action(cx.listener(|this, _: &GuideUp, window, _| this.guide_scroll(Scroll::Minutes(-30.), window)))
            .on_action(cx.listener(|this, _: &GuideDown, window, _| this.guide_scroll(Scroll::Minutes(30.), window)))
            .on_action(cx.listener(|this, _: &GuidePageUp, window, _| this.guide_scroll(Scroll::Page(-1.), window)))
            .on_action(cx.listener(|this, _: &GuidePageDown, window, _| this.guide_scroll(Scroll::Page(1.), window)))
            .on_action(cx.listener(|this, _: &GuideLeft, window, _| this.guide_scroll(Scroll::Columns(-1.), window)))
            .on_action(cx.listener(|this, _: &GuideRight, window, _| this.guide_scroll(Scroll::Columns(1.), window)))
            .on_action(cx.listener(|this, _: &GuideNow, window, _| this.guide_scroll(Scroll::Now, window)))
            .on_action(cx.listener(|this, _: &NextBand, _, _| this.next_band()))
            .on_action(cx.listener(|this, _: &ToggleAnime, _, _| this.toggle_anime()))
            .on_action(cx.listener(|this, _: &OpenSearch, window, cx| this.open_search(window, cx)))
            .on_action(cx.listener(|this, _: &SearchNext, window, cx| this.search_next(window, cx)))
            .on_action(cx.listener(|this, _: &CloseSearch, window, cx| this.close_search(window, cx)))
            .children(guide)
            .when(!in_guide, |d| d.children(self.channel_list(cx)).child(video))
    }
}

struct Args {
    mirakurun: Option<String>,
    service: Option<String>,
    out: PathBuf,
    file: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args { mirakurun: None, service: None, out: marin_capture::default_dir(), file: "fixtures/sample.ts".into() };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--mirakurun" => args.mirakurun = Some(value()?),
            "--service" => args.service = Some(value()?),
            "--out" => args.out = value()?.into(),
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => args.file = arg.into(),
        }
    }
    Ok(args)
}

/// Asks for the services only, which a Mirakurun answers in tens of milliseconds, so playback can
/// start at once. The programmes load on the feed thread.
fn open_origin(args: &Args, launched: Instant) -> Result<Origin, String> {
    let Some(url) = &args.mirakurun else { return Ok(Origin::File(args.file.clone())) };
    let client = Client::new(BaseUrl::parse(url).map_err(|e| e.to_string())?);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let services = runtime.block_on(client.services()).map_err(|e| e.to_string())?;
    let guide = Guide::new(services, Vec::new());
    let services = guide.services();
    let found = |want: &str| services.iter().find(|s| s.name == want || s.id.to_string() == want);
    let service = match &args.service {
        Some(want) => found(want).ok_or(format!("no service {want}"))?,
        None => state::last_service(client.base())
            .and_then(|id| services.iter().find(|s| s.id == id))
            .or(services.first())
            .ok_or(format!("{url} lists no TV services"))?,
    }
    .clone();
    let feed = feed::spawn(client.clone(), launched);
    Ok(Origin::Mirakurun(Box::new(Live { client, guide, guide_state: GuideState::Loading, feed, service })))
}

fn main() {
    let launched = Instant::now();
    let (origin, out_dir) = parse_args().and_then(|args| Ok((open_origin(&args, launched)?, args.out))).unwrap_or_else(|e| {
        eprintln!("marin: {e}");
        std::process::exit(1);
    });
    let width = if matches!(origin, Origin::Mirakurun(_)) { 960. + PANEL_WIDTH } else { 960. };
    gpui_platform::application().run(move |cx: &mut App| {
        let player = Some("Player");
        // Guide keys stand down while the search field has focus, so letters reach the field.
        let guide = Some("Guide && !Search");
        let search = Some("Search");
        cx.bind_keys([
            KeyBinding::new("space", TogglePause, player),
            KeyBinding::new("up", PrevChannel, player),
            KeyBinding::new("down", NextChannel, player),
            KeyBinding::new("c", Capture, player),
            KeyBinding::new("left", PrevFrame, player),
            KeyBinding::new("right", NextFrame, player),
            KeyBinding::new("pageup", BackSecond, player),
            KeyBinding::new("pagedown", ForwardSecond, player),
            KeyBinding::new("enter", SaveFrame, player),
            KeyBinding::new("escape", CloseCapture, player),
            KeyBinding::new("g", OpenGuide, player),
            KeyBinding::new("g", CloseGuide, guide),
            KeyBinding::new("escape", CloseGuide, guide),
            KeyBinding::new("up", GuideUp, guide),
            KeyBinding::new("down", GuideDown, guide),
            KeyBinding::new("pageup", GuidePageUp, guide),
            KeyBinding::new("pagedown", GuidePageDown, guide),
            KeyBinding::new("left", GuideLeft, guide),
            KeyBinding::new("right", GuideRight, guide),
            KeyBinding::new("home", GuideNow, guide),
            KeyBinding::new("tab", NextBand, guide),
            KeyBinding::new("a", ToggleAnime, guide),
            KeyBinding::new("/", OpenSearch, guide),
            KeyBinding::new("enter", SearchNext, search),
            KeyBinding::new("escape", CloseSearch, search),
            KeyBinding::new("backspace", search::Backspace, search),
        ]);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(width), px(540.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("marin".into()), ..Default::default() }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                let mut marin = Marin { origin, out_dir, mode: Mode::Watching, tuned: None, tuning: None, status: None, current: None, focus, meter: Meter::new(), launched, first_shown: false, anime_emphasis: false };
                marin.tune(window);
                marin
            })
        });
        opened.expect("open window");
        cx.activate(true);
    });
}
