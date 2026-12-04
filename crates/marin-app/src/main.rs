//! marin: plays an MPEG-TS stream in a GPUI window.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, Corners, FocusHandle, KeyBinding, Pixels, Render, RenderImage, TitlebarOptions, Window, WindowBounds,
    WindowOptions, actions, canvas, div, point, prelude::*, px, size,
};
use marin_core::{ColorMatrix, ColorRange, VideoFrame};
use marin_media::{Player, Pts90k, Stats};
use yuvutils_rs::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

actions!(marin, [TogglePause]);

/// A frame ready to draw: BGRA pixels in a GPUI image, and the display aspect ratio.
struct Picture {
    image: Arc<RenderImage>,
    aspect: f32,
}

/// Runs on the video thread for every deinterlaced frame.
fn to_picture(frame: VideoFrame) -> Picture {
    let (w, h) = (frame.width, frame.height);
    let [y, u, v] = &frame.planes;
    let planar = YuvPlanarImage {
        y_plane: &y.data,
        y_stride: y.stride as u32,
        u_plane: &u.data,
        u_stride: u.stride as u32,
        v_plane: &v.data,
        v_stride: v.stride as u32,
        width: w,
        height: h,
    };
    let range = match frame.color.range {
        ColorRange::Limited => YuvRange::Limited,
        ColorRange::Full => YuvRange::Full,
    };
    let matrix = match frame.color.matrix {
        ColorMatrix::Bt709 => YuvStandardMatrix::Bt709,
        ColorMatrix::Bt601 => YuvStandardMatrix::Bt601,
    };
    let mut bgra = vec![0u8; w as usize * h as usize * 4];
    yuvutils_rs::yuv420_to_bgra(&planar, &mut bgra, w * 4, range, matrix).expect("planes cover the frame");
    let buffer = image::RgbaImage::from_raw(w, h, bgra).expect("buffer is w*h*4 bytes");
    Picture { image: Arc::new(RenderImage::new([image::Frame::new(buffer)])), aspect: frame.display_width() as f32 / h as f32 }
}

/// The largest rectangle of `aspect` (width / height) centred in `bounds`.
fn fit(bounds: Bounds<Pixels>, aspect: f32) -> Bounds<Pixels> {
    let (bw, bh) = (bounds.size.width, bounds.size.height);
    let fitted = if bw / bh > aspect { size(bh * aspect, bh) } else { size(bw, bw / aspect) };
    Bounds { origin: bounds.origin + point((bw - fitted.width) / 2., (bh - fitted.height) / 2.), size: fitted }
}

/// Prints one line of playback numbers per second.
struct Meter {
    start: Instant,
    last: Instant,
    last_stats: Stats,
    shown: u32,
    dropped: u32,
    dropped_total: u64,
    offset_sum: f64,
    offset_min: f64,
    offset_max: f64,
    shown_pts: Option<Pts90k>,
    /// Main-thread time spent painting each new frame, which is when GPUI uploads it to the atlas.
    upload: Rc<Cell<Duration>>,
}

impl Meter {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            start: now,
            last: now,
            last_stats: Stats::default(),
            shown: 0,
            dropped: 0,
            dropped_total: 0,
            offset_sum: 0.0,
            offset_min: f64::MAX,
            offset_max: f64::MIN,
            shown_pts: None,
            upload: Rc::default(),
        }
    }

    fn frame(&mut self, pts: Pts90k, clock: Pts90k, dropped: u32) {
        let offset = pts.since(clock) as f64 / 90.0;
        self.shown += 1;
        self.dropped += dropped;
        self.dropped_total += dropped as u64;
        self.offset_sum += offset;
        self.offset_min = self.offset_min.min(offset);
        self.offset_max = self.offset_max.max(offset);
        self.shown_pts = Some(pts);
    }

    fn tick<T>(&mut self, player: &Player<T>) {
        if self.last.elapsed() < Duration::from_secs(1) {
            return;
        }
        let s = player.stats();
        let frames = s.frames - self.last_stats.frames;
        let per_frame = |ns: u64| if frames == 0 { 0.0 } else { ns as f64 / frames as f64 / 1e6 };
        let secs = |p: Option<Pts90k>| p.map_or(f64::NAN, |p| p.ticks() as f64 / Pts90k::HZ as f64);
        let (avg, min, max, upload) = if self.shown == 0 {
            (f64::NAN, f64::NAN, f64::NAN, f64::NAN)
        } else {
            let shown = self.shown as f64;
            (self.offset_sum / shown, self.offset_min, self.offset_max, self.upload.take().as_secs_f64() * 1e3 / shown)
        };
        println!(
            "t={:6.1}s pts={:.3} clock={:.3} av_ms={avg:+.1} av_min={min:+.1} av_max={max:+.1} shown={} dropped={} dropped_total={} decoded={frames} decode_ms={:.2} convert_ms={:.2} upload_ms={upload:.2} vq={} aq_ms={} out_latency_ms={:.1}{}",
            self.start.elapsed().as_secs_f64(),
            secs(self.shown_pts),
            secs(player.clock()),
            self.shown,
            self.dropped,
            self.dropped_total,
            per_frame(s.decode_ns - self.last_stats.decode_ns),
            per_frame(s.present_ns - self.last_stats.present_ns),
            s.queued_frames,
            s.queued_audio_ms,
            s.output_latency_us as f64 / 1000.0,
            if player.is_paused() { " paused" } else { "" },
        );
        *self = Self {
            start: self.start,
            dropped_total: self.dropped_total,
            last_stats: s,
            shown_pts: self.shown_pts,
            upload: self.upload.clone(),
            ..Self::new()
        };
    }
}

struct PlayerView {
    player: Player<Picture>,
    current: Option<Picture>,
    focus: FocusHandle,
    meter: Meter,
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let due = self.player.frame_for_display();
        let fresh = due.is_some();
        if let Some(due) = due {
            self.meter.frame(due.pts, due.clock, due.dropped);
            if let Some(old) = self.current.replace(due.frame) {
                // Every frame is a new atlas texture; without this the atlas keeps them all.
                let _ = window.drop_image(old.image);
            }
        }
        self.meter.tick(&self.player);
        window.request_animation_frame();

        let picture = self.current.as_ref().map(|p| (p.image.clone(), p.aspect));
        let upload = self.meter.upload.clone();
        div()
            .size_full()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &TogglePause, _, _| this.player.set_paused(!this.player.is_paused())))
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
    }
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "fixtures/sample.ts".into());
    let player = Player::open_path(&path, to_picture).unwrap_or_else(|e| {
        eprintln!("marin: {path}: {e}");
        std::process::exit(1);
    });
    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys([KeyBinding::new("space", TogglePause, None)]);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(960.), px(540.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("marin".into()), ..Default::default() }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                PlayerView { player, current: None, focus, meter: Meter::new() }
            })
        });
        opened.expect("open window");
        cx.activate(true);
    });
}
