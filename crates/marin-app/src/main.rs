//! marin: plays an MPEG-TS file or a Mirakurun service in a GPUI window.
//!
//! Usage: `marin [FILE.ts]` or `marin --mirakurun http://host:40772 [--service NAME_OR_ID]`.

mod meter;
mod tune;
mod video;

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use gpui::{
    App, Bounds, Context, Corners, FocusHandle, KeyBinding, Render, SharedString, TitlebarOptions, Window, WindowBounds, WindowOptions, actions,
    canvas, div, prelude::*, px, rgb, size,
};
use marin_source::{BaseUrl, Client, Program, Service};

use meter::Meter;
use tune::{Source, Tuned};
use video::{Picture, fit};

actions!(marin, [TogglePause, PrevChannel, NextChannel]);

/// A service and its schedule, fetched once at startup.
struct Channel {
    service: Service,
    programs: Vec<Program>,
}

impl Channel {
    fn on_air(&self, now_ms: i64) -> Option<&str> {
        self.programs.iter().find(|p| p.start_at <= now_ms && now_ms < p.start_at + p.duration).and_then(|p| p.name.as_deref())
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// What the window plays from. Only a Mirakurun has channels to switch between.
enum Origin {
    File(PathBuf),
    Mirakurun { client: Client, channels: Vec<Channel>, selected: usize },
}

impl Origin {
    fn source(&self) -> Source {
        match self {
            Origin::File(path) => Source::File(path.clone()),
            Origin::Mirakurun { client, channels, selected } => Source::Mirakurun { client: client.clone(), service: channels[*selected].service.clone() },
        }
    }
}

struct Marin {
    origin: Origin,
    tuned: Option<Tuned>,
    /// A tune in progress on a background thread. Replacing it drops the old receiver, and the
    /// stale result is dropped on its own thread.
    tuning: Option<mpsc::Receiver<Result<Tuned, String>>>,
    status: Option<String>,
    current: Option<Picture>,
    focus: FocusHandle,
    meter: Meter,
}

impl Marin {
    fn tune(&mut self, window: &mut Window) {
        self.tuned = None;
        if let Some(old) = self.current.take() {
            let _ = window.drop_image(old.image);
        }
        let source = self.origin.source();
        println!("tune: start {}", source.describe());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Tuned::start(source));
        });
        self.tuning = Some(rx);
        self.status = Some("tuning".into());
    }

    fn step_channel(&mut self, delta: isize, window: &mut Window) {
        let Origin::Mirakurun { channels, selected, .. } = &mut self.origin else { return };
        *selected = (*selected as isize + delta).rem_euclid(channels.len() as isize) as usize;
        self.tune(window);
    }

    fn select_channel(&mut self, index: usize, window: &mut Window) {
        let Origin::Mirakurun { selected, .. } = &mut self.origin else { return };
        *selected = index;
        self.tune(window);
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
        let Origin::Mirakurun { channels, selected, .. } = &self.origin else { return None };
        let now = now_ms();
        let rows = channels.iter().enumerate().map(|(i, ch)| {
            let program: SharedString = ch.on_air(now).unwrap_or("").to_owned().into();
            div()
                .id(("channel", i))
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(rgb(0x2a2a2a))
                .when(i == *selected, |d| d.bg(rgb(0x1f3d66)))
                .when(i != *selected, |d| d.hover(|d| d.bg(rgb(0x262626))))
                .on_click(cx.listener(move |this, _, window, _| this.select_channel(i, window)))
                .child(div().text_sm().child(SharedString::from(ch.service.name.clone())))
                .child(div().text_xs().text_color(rgb(0xa0a0a0)).child(program))
        });
        Some(div().w(px(PANEL_WIDTH)).h_full().flex_none().bg(rgb(0x161616)).text_color(rgb(0xf0f0f0)).children(rows))
    }
}

const PANEL_WIDTH: f32 = 260.;

impl Render for Marin {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.poll_tuning();
        let mut fresh = false;
        if let Some(tuned) = &self.tuned {
            if let Some(due) = tuned.player.frame_for_display() {
                fresh = true;
                self.meter.frame(due.pts, due.clock, due.epoch, due.dropped);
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
        let video = div()
            .flex_1()
            .h_full()
            .relative()
            .child(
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
            )
            .when_some(self.status.clone(), |d, status| {
                d.child(div().absolute().top_2().left_2().px_2().py_1().bg(rgb(0x000000)).text_color(rgb(0xf0f0f0)).text_sm().child(status))
            });
        div()
            .size_full()
            .flex()
            .flex_row()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &TogglePause, _, _| {
                if let Some(t) = &this.tuned {
                    t.player.set_paused(!t.player.is_paused());
                }
            }))
            .on_action(cx.listener(|this, _: &PrevChannel, window, _| this.step_channel(-1, window)))
            .on_action(cx.listener(|this, _: &NextChannel, window, _| this.step_channel(1, window)))
            .children(self.channel_list(cx))
            .child(video)
    }
}

struct Args {
    mirakurun: Option<String>,
    service: Option<String>,
    file: PathBuf,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args { mirakurun: None, service: None, file: "fixtures/sample.ts".into() };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--mirakurun" => args.mirakurun = Some(value()?),
            "--service" => args.service = Some(value()?),
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => args.file = arg.into(),
        }
    }
    Ok(args)
}

/// Fetches the services and their programs. A Mirakurun on the LAN answers in milliseconds, so
/// startup waits for it rather than opening an empty window.
fn fetch_channels(client: &Client) -> Result<Vec<Channel>, marin_source::Error> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    runtime.block_on(async {
        let mut channels = Vec::new();
        for service in client.services().await? {
            let programs = client.programs(service.network_id, service.service_id).await?;
            channels.push(Channel { service, programs });
        }
        Ok(channels)
    })
}

fn open_origin(args: &Args) -> Result<Origin, String> {
    let Some(url) = &args.mirakurun else { return Ok(Origin::File(args.file.clone())) };
    let client = Client::new(BaseUrl::parse(url).map_err(|e| e.to_string())?);
    let channels = fetch_channels(&client).map_err(|e| e.to_string())?;
    if channels.is_empty() {
        return Err(format!("{url} lists no services"));
    }
    let selected = match &args.service {
        None => 0,
        Some(want) => channels.iter().position(|c| c.service.name == *want || c.service.id.to_string() == *want).ok_or(format!("no service {want}"))?,
    };
    Ok(Origin::Mirakurun { client, channels, selected })
}

fn main() {
    let origin = parse_args().and_then(|args| open_origin(&args)).unwrap_or_else(|e| {
        eprintln!("marin: {e}");
        std::process::exit(1);
    });
    let width = if matches!(origin, Origin::Mirakurun { .. }) { 960. + PANEL_WIDTH } else { 960. };
    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("space", TogglePause, None),
            KeyBinding::new("up", PrevChannel, None),
            KeyBinding::new("down", NextChannel, None),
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
                let mut marin = Marin { origin, tuned: None, tuning: None, status: None, current: None, focus, meter: Meter::new() };
                marin.tune(window);
                marin
            })
        });
        opened.expect("open window");
        cx.activate(true);
    });
}
