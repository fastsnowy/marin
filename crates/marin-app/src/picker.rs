//! The capture window and picker: a separate GPUI window with a large preview of the selected
//! field, a video-editor style filmstrip timeline scrubber with time ruler and draggable playhead,
//! mouse-wheel frame nudging, keyboard shortcuts, and plugin pipeline execution on a background
//! thread.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, mpsc};

use gpui::{
    App, Bounds, Context, Corners, FocusHandle, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, ScrollDelta,
    ScrollEvent, SharedString, Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, canvas, div, point, prelude::*, px, size,
};
use marin_buffer::RingBuffer;
use marin_capture::{Format, Meta, Session, Target};
use marin_core::{Plane, VideoFrame};
use marin_plugin_host::{Host, Pipeline, PipelineConfig};

use crate::icons::Icon;
use crate::prefs::{self, Prefs};
use crate::plugins;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, R_MD, R_SM, SMALL, TEXT, TEXT_2, TEXT_3, WARN};
use crate::video::{Picture, fit, picture_of};
use crate::{BackSecond, CloseCapture, ForwardSecond, NextFrame, PrevFrame, SaveFrame};

/// Number of evenly spaced thumbnails rendered in the filmstrip track.
const FILMSTRIP_COUNT: usize = 10;
/// Target thumbnail width for the filmstrip strip; step adapts to preview or full-res frames.
const THUMB_TARGET_WIDTH: usize = 360;
/// One second at 59.94 fields per second, in 90 kHz ticks.
const SECOND_TICKS: i64 = 90_000;
/// Pixel threshold for smooth trackpad scroll to nudge by one frame.
const SCROLL_STEP_PX: f32 = 18.0;

/// What the player knew when the capture opened. The folder, format and plugins come from the
/// globals when a frame is saved.
pub struct CaptureConfig {
    pub meta: Meta,
    pub buffer: Option<RingBuffer>,
    pub read_before: u64,
}

pub enum Move {
    Frame(isize),
    Second(i64),
}

pub struct Picker {
    session: Session,
    selected: usize,
    /// The GPU images on screen. Every image replaced or left behind must go through
    /// `Window::drop_image`, or the atlas keeps it.
    preview: Option<(usize, Picture)>,
    /// Filmstrip thumbnails built once per session across `0..frames.len()`, released on close.
    thumbs: Vec<(usize, Picture)>,
    saving: Option<mpsc::Receiver<Result<String, String>>>,
    note: Option<String>,
}

impl Picker {
    pub fn new(session: Session) -> Self {
        let selected = session.selected;
        Self { session, selected, preview: None, thumbs: Vec::new(), saving: None, note: None }
    }

    pub fn step(&mut self, by: Move) {
        let last = self.session.frames.len().saturating_sub(1);
        self.selected = match by {
            Move::Frame(n) => self.selected.saturating_add_signed(n).min(last),
            Move::Second(n) => self.session.step_by_time(self.selected, n * SECOND_TICKS),
        };
        println!("capture: select index={} pts={}", self.selected, self.session.frames[self.selected].pts.ticks());
    }

    /// Moves selection to `index` if it differs from the current selection. Returns `true` when
    /// the selection changed.
    pub fn scrub_to(&mut self, index: usize) -> bool {
        let last = self.session.frames.len().saturating_sub(1);
        let next = index.min(last);
        if next == self.selected {
            return false;
        }
        self.selected = next;
        println!("capture: select index={} pts={}", self.selected, self.session.frames[self.selected].pts.ticks());
        true
    }

    pub fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Renders, runs plugins, saves and copies the selected field on a background thread.
    pub fn save(&mut self, config: &CaptureConfig, cx: &App) {
        if self.saving.is_some() {
            return;
        }
        let preview = self.session.frames[self.selected].clone();
        let mut meta = config.meta.clone();
        meta.broadcast_time = self.session.broadcast_time(self.selected);
        let dir = prefs::capture_dir(cx);
        let settings = prefs::get(cx);
        let options = settings.save_options();
        let copy_on_save = settings.copy_on_save;
        let host = plugins::host(cx);
        let pipeline_cfg = settings.pipeline.clone();
        let buffer = config.buffer.clone();
        let read_before = config.read_before;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let frame = decode_full_res(preview, buffer.as_ref(), read_before);
            let pipeline = resolve_pipeline(host.as_deref(), &pipeline_cfg);
            let result = marin_capture::save_with(&frame, &meta, &dir, &options, &pipeline).and_then(|saved| {
                println!("capture: saved path={} pts={}", saved.path.display(), frame.pts.ticks());
                for f in &saved.plugin_failures {
                    eprintln!("marin: plugin step {} failed: {}", f.step, f.error);
                }
                if copy_on_save {
                    marin_capture::copy_to_clipboard(&saved.image)?;
                    println!("capture: copied to clipboard");
                }
                let name = saved.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let warn = if saved.plugin_failures.is_empty() {
                    String::new()
                } else {
                    format!(" (プラグイン失敗 {}件)", saved.plugin_failures.len())
                };
                let prefix = if copy_on_save { "保存＆コピー完了" } else { "保存完了" };
                Ok(format!("{prefix}: {name}{warn}"))
            });
            let _ = tx.send(result.map_err(|e| e.to_string()));
        });
        self.saving = Some(rx);
        self.note = Some("保存中...".into());
    }

    /// Renders with plugins and copies to clipboard without saving a file.
    pub fn copy_only(&mut self, config: &CaptureConfig, cx: &App) {
        if self.saving.is_some() {
            return;
        }
        let preview = self.session.frames[self.selected].clone();
        let settings = prefs::get(cx);
        let options = settings.save_options();
        let host = plugins::host(cx);
        let pipeline_cfg = settings.pipeline.clone();
        let buffer = config.buffer.clone();
        let read_before = config.read_before;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let frame = decode_full_res(preview, buffer.as_ref(), read_before);
            let pipeline = resolve_pipeline(host.as_deref(), &pipeline_cfg);
            let result = marin_capture::render_with(&frame, &options, &pipeline).and_then(|(image, failures)| {
                for f in &failures {
                    eprintln!("marin: plugin step {} failed: {}", f.step, f.error);
                }
                marin_capture::copy_to_clipboard(&image)?;
                println!("capture: copied to clipboard");
                Ok("クリップボードにコピーしました".to_owned())
            });
            let _ = tx.send(result.map_err(|e| e.to_string()));
        });
        self.saving = Some(rx);
        self.note = Some("コピー中...".into());
    }

    /// Releases every GPU image the picker holds.
    pub fn close(self, window: &mut Window) {
        let images = self.preview.into_iter().map(|(_, p)| p).chain(self.thumbs.into_iter().map(|(_, p)| p));
        for picture in images {
            let _ = window.drop_image(picture.image);
        }
    }

    /// Brings the GPU images in line with the selection and picks up a finished save.
    fn sync(&mut self, window: &mut Window) {
        if self.preview.as_ref().is_none_or(|(i, _)| *i != self.selected) {
            let picture = picture_of(&self.session.frames[self.selected]);
            if let Some((_, old)) = self.preview.replace((self.selected, picture)) {
                let _ = window.drop_image(old.image);
            }
        }
        if self.thumbs.is_empty() {
            let indices = sample_indices(self.session.frames.len(), FILMSTRIP_COUNT);
            self.thumbs = indices
                .into_iter()
                .map(|i| (i, picture_of(&thumbnail(&self.session.frames[i]))))
                .collect();
        }
        if let Some(Ok(result)) = self.saving.as_ref().map(|rx| rx.try_recv()) {
            self.note = Some(match result {
                Ok(msg) => msg,
                Err(e) => {
                    eprintln!("marin: capture: {e}");
                    format!("保存失敗: {e}")
                }
            });
            self.saving = None;
        }
    }
}

/// Separate GPUI window hosting the capture picker so live TV playback continues uninterrupted.
pub struct CaptureWindow {
    picker: Option<Picker>,
    config: CaptureConfig,
    focus: FocusHandle,
    dragging_timeline: bool,
    timeline_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    scroll_accum: f32,
    /// Redraws the format shown when another window changes it.
    _prefs: Subscription,
}

impl CaptureWindow {
    pub fn open(session: Session, config: CaptureConfig, cx: &mut App) {
        let bounds = Bounds::centered(None, size(px(1080.), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("キャプチャ".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(16.))),
            }),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            let entity = cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                CaptureWindow {
                    picker: Some(Picker::new(session)),
                    config,
                    focus,
                    dragging_timeline: false,
                    timeline_bounds: Rc::default(),
                    scroll_accum: 0.0,
                    _prefs: cx.observe_global::<Prefs>(|_, cx| cx.notify()),
                }
            });
            let weak = entity.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let _ = weak.update(cx, |this, _| {
                    this.release(window);
                });
                true
            });
            entity
        });
        match opened {
            Ok(_) => cx.activate(true),
            Err(e) => eprintln!("marin: open capture window failed: {e}"),
        }
    }

    fn release(&mut self, window: &mut Window) {
        if let Some(picker) = self.picker.take() {
            picker.close(window);
            println!("capture: closed");
        }
    }

    fn close(&mut self, window: &mut Window) {
        self.release(window);
        window.remove_window();
    }

    fn step(&mut self, by: Move, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.picker {
            picker.step(by);
            cx.notify();
        }
    }

    fn scrub_from_x(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(bounds) = self.timeline_bounds.get() else { return };
        let Some(picker) = &mut self.picker else { return };
        let frac = x_to_fraction(f32::from(x), f32::from(bounds.origin.x), f32::from(bounds.size.width));
        let index = fraction_to_index(frac, picker.session.frames.len());
        if picker.scrub_to(index) {
            cx.notify();
        }
    }

    fn handle_scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let step: isize = match ev.delta {
            ScrollDelta::Lines(delta) => {
                let primary = if delta.x.abs() > delta.y.abs() { -delta.x } else { -delta.y };
                if primary > 0.0 {
                    1
                } else if primary < 0.0 {
                    -1
                } else {
                    0
                }
            }
            ScrollDelta::Pixels(delta) => {
                let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                let primary = if dx.abs() > dy.abs() { -dx } else { -dy };
                self.scroll_accum += primary;
                let n = (self.scroll_accum / SCROLL_STEP_PX).trunc() as isize;
                self.scroll_accum -= n as f32 * SCROLL_STEP_PX;
                n.clamp(-1, 1)
            }
        };
        if step != 0
            && let Some(picker) = &mut self.picker
        {
            let last = picker.session.frames.len().saturating_sub(1);
            let next = picker.selected.saturating_add_signed(step).min(last);
            if picker.scrub_to(next) {
                cx.notify();
            }
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.picker {
            picker.save(&self.config, cx);
            cx.notify();
        }
    }

    fn copy_only(&mut self, cx: &mut Context<Self>) {
        if let Some(picker) = &mut self.picker {
            picker.copy_only(&self.config, cx);
            cx.notify();
        }
    }
}

impl Render for CaptureWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(picker) = &mut self.picker else {
            return div().size_full().bg(theme::c(0x090A0EFF)).into_any_element();
        };

        picker.sync(window);
        if picker.is_saving() {
            window.request_animation_frame();
        }

        let preview = picker.preview.as_ref().map(|(_, p)| (p.image.clone(), p.aspect));
        let selected = picker.selected;
        let origin_index = picker.session.selected;
        let total = picker.session.frames.len();
        let pts = picker.session.frames[selected].pts.ticks();
        let origin_pts = picker.session.frames[origin_index].pts;
        let rel_ticks = picker.session.frames[selected].pts.since(origin_pts);
        let first_ticks = picker.session.frames[0].pts.since(origin_pts);
        let last_ticks = picker.session.frames[total - 1].pts.since(origin_pts);

        let playhead_frac = index_to_fraction(selected, total);
        let origin_frac = index_to_fraction(origin_index, total);
        let busy = picker.saving.is_some();
        let note = picker.note.clone();
        let settings = prefs::get(cx);
        let format: Format = settings.format.into();
        let save_label = if settings.copy_on_save { "保存してコピー" } else { "保存" };
        let subtitle: Option<String> = match (&self.config.meta.service, &self.config.meta.program) {
            (Some(s), Some(p)) => Some(format!("{s}  ·  {p}")),
            (Some(s), None) => Some(s.clone()),
            (None, Some(p)) => Some(p.clone()),
            (None, None) => None,
        };

        let thumb_count = picker.thumbs.len();
        let filmstrip_tiles = picker.thumbs.iter().enumerate().map(|(slot, (_, picture))| {
            let image = picture.image.clone();
            div()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .when(slot + 1 < thumb_count, |d| d.border_r_1().border_color(theme::c(0x00000044)))
                .child(fill_image_canvas(image))
        });

        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(theme::icon(Icon::Camera, 16., ACCENT))
            .child(div().flex_none().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT)).child("キャプチャ"))
            .when_some(subtitle, |d, sub| d.child(div().flex_1().min_w_0().text_size(px(SMALL)).text_color(theme::c(TEXT_2)).truncate().child(sub)));
        // Windows has its own close caption button at the end of the bar.
        let trailing = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .children(note.map(|n| {
                let color = if n.contains("失敗") { WARN } else { ACCENT };
                div().text_size(px(SMALL)).text_color(theme::c(color)).child(SharedString::from(n))
            }))
            .when(!cfg!(windows), |d| {
                d.child(theme::icon_button("picker-close", Icon::Close, 28.).on_click(cx.listener(|this, _, window, _| {
                    this.close(window);
                })))
            });
        let top_bar = theme::title_bar("capture-top-bar", window, None, title, Some(trailing.into_any_element()))
            .h(px(44.))
            .bg(theme::c(0x0B0C10E6))
            .border_b_1()
            .border_color(theme::c(BORDER));

        let show_origin_label = origin_frac > 0.12 && origin_frac < 0.88;
        let time_ruler = div()
            .relative()
            .w_full()
            .h(px(18.))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_size(px(CAPTION))
            .text_color(theme::c(TEXT_3))
            .child(div().child(format_ruler_time(first_ticks)))
            .when(show_origin_label, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(gpui::relative(origin_frac))
                        .ml(px(-16.))
                        .w(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme::c(TEXT_2))
                        .child("0.0s"),
                )
            })
            .child(div().child(format_ruler_time(last_ticks)));

        let timeline_bounds = self.timeline_bounds.clone();
        let filmstrip_track = div()
            .id("timeline-track")
            .relative()
            .w_full()
            .h(px(64.))
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.dragging_timeline = true;
                this.scrub_from_x(ev.position.x, cx);
            }))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                this.handle_scroll(ev, cx);
            }))
            // Filmstrip thumbnail strip
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(R_SM))
                    .overflow_hidden()
                    .bg(theme::c(0x12131AFF))
                    .border_1()
                    .border_color(theme::c(BORDER))
                    .flex()
                    .flex_row()
                    .children(filmstrip_tiles),
            )
            // Subtle marker at original captured frame (session.selected)
            .child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .bottom(px(-2.))
                    .left(gpui::relative(origin_frac))
                    .ml(px(-0.75))
                    .w(px(1.5))
                    .bg(theme::c(0xFFFFFF66)),
            )
            // Draggable playhead: vertical accent line + top handle
            .child(
                div()
                    .absolute()
                    .top(px(-5.))
                    .bottom(px(-4.))
                    .left(gpui::relative(playhead_frac))
                    .ml(px(-1.))
                    .w(px(2.))
                    .bg(theme::c(ACCENT))
                    .shadow(vec![theme::shadow(0x00000099, 0., 4.)])
                    .child(
                        div()
                            .absolute()
                            .top(px(-2.))
                            .left(px(-5.))
                            .w(px(12.))
                            .h(px(10.))
                            .rounded(px(3.))
                            .bg(theme::c(ACCENT))
                            .shadow(vec![theme::shadow(0x00000080, 1., 4.)]),
                    ),
            )
            // Capture bounds for pointer scrubbing
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), _, _| {
                        timeline_bounds.set(Some(bounds));
                    },
                )
                .absolute()
                .inset_0(),
            );

        let rel_label = format_rel_time(rel_ticks);
        let rel_color = if rel_ticks == 0 { TEXT_2 } else { ACCENT };
        let bottom_bar = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT))
                            .child(format!("{} / {}", selected + 1, total)),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::c(rel_color))
                            .child(rel_label),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_2))
                            .child(format!("PTS {pts}")),
                    )
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(3.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_2))
                            .child(format.extension().to_uppercase()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        theme::button("picker-copy", "コピーのみ", Some(Icon::Copy), false)
                            .when(busy, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.copy_only(cx))),
                    )
                    .child(
                        theme::button("picker-save", save_label, Some(Icon::Save), true)
                            .when(busy, |d| d.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            );

        let controls = div()
            .flex_none()
            .px(px(16.))
            .pt(px(8.))
            .pb(px(12.))
            .bg(theme::c(0x0B0C10F2))
            .border_t_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().flex_col().gap(px(4.)).child(time_ruler).child(filmstrip_track))
            .child(bottom_bar);

        div()
            .id("capture-root")
            .size_full()
            .bg(theme::c(0x090A0EFF))
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context("Capture")
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.dragging_timeline {
                    this.scrub_from_x(ev.position.x, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| {
                this.dragging_timeline = false;
            }))
            .on_action(cx.listener(|this, _: &PrevFrame, _, cx| this.step(Move::Frame(-1), cx)))
            .on_action(cx.listener(|this, _: &NextFrame, _, cx| this.step(Move::Frame(1), cx)))
            .on_action(cx.listener(|this, _: &BackSecond, _, cx| this.step(Move::Second(-1), cx)))
            .on_action(cx.listener(|this, _: &ForwardSecond, _, cx| this.step(Move::Second(1), cx)))
            .on_action(cx.listener(|this, _: &SaveFrame, _, cx| this.save(cx)))
            .on_action(cx.listener(|this, _: &CloseCapture, window, _| this.close(window)))
            .child(top_bar)
            .child(
                div()
                    .id("capture-preview")
                    .flex_1()
                    .min_h_0()
                    .p(px(10.))
                    .rounded(px(R_MD))
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                        this.handle_scroll(ev, cx);
                    }))
                    .child(image_canvas(preview)),
            )
            .child(controls)
            .into_any_element()
    }
}

/// Maps a normalised timeline position (`0.0..=1.0`) to a frame index in `0..len`.
pub fn fraction_to_index(frac: f32, len: usize) -> usize {
    if len <= 1 || frac.is_nan() {
        return 0;
    }
    let clamped = frac.clamp(0.0, 1.0);
    (clamped * (len - 1) as f32).round() as usize
}

/// Maps a frame index in `0..len` to a normalised timeline position (`0.0..=1.0`).
pub fn index_to_fraction(index: usize, len: usize) -> f32 {
    if len <= 1 {
        return 0.0;
    }
    index.min(len - 1) as f32 / (len - 1) as f32
}

/// Converts a pointer X coordinate inside a track `[origin_x, origin_x + width]` to `0.0..=1.0`.
pub fn x_to_fraction(x: f32, origin_x: f32, width: f32) -> f32 {
    if width <= 0.0 || !width.is_finite() {
        return 0.0;
    }
    ((x - origin_x) / width).clamp(0.0, 1.0)
}

/// Evenly spaced sample frame indices spanning `0..len` for the filmstrip.
pub fn sample_indices(len: usize, count: usize) -> Vec<usize> {
    if len == 0 || count == 0 {
        return Vec::new();
    }
    if len == 1 || count == 1 {
        return vec![0];
    }
    if len <= count {
        return (0..len).collect();
    }
    (0..count)
        .map(|i| ((i * (len - 1)) as f64 / (count - 1) as f64).round() as usize)
        .collect()
}

/// Formats a PTS delta (in 90 kHz ticks) relative to the original capture frame (e.g. `+0.03s`,
/// `-0.12s`, `0.00s`).
pub fn format_rel_time(delta_ticks: i64) -> String {
    let secs = delta_ticks as f64 / SECOND_TICKS as f64;
    if secs.abs() < 0.005 {
        "0.00s".to_owned()
    } else if secs > 0.0 {
        format!("+{secs:.2}s")
    } else {
        format!("{secs:.2}s")
    }
}

/// Formats a PTS delta for the time ruler (e.g. `-1.0s`, `0.0s`, `+1.0s`).
pub fn format_ruler_time(delta_ticks: i64) -> String {
    let secs = delta_ticks as f64 / SECOND_TICKS as f64;
    if secs.abs() < 0.05 {
        "0.0s".to_owned()
    } else if secs > 0.0 {
        format!("+{secs:.1}s")
    } else {
        format!("{secs:.1}s")
    }
}

fn decode_full_res(preview: VideoFrame, buffer: Option<&RingBuffer>, read_before: u64) -> VideoFrame {
    let Some(buffer) = buffer else {
        return preview;
    };
    match marin_capture::decode_frame(buffer, Target { pts: preview.pts, read_before }) {
        Ok(frame) => frame,
        Err(e) => {
            eprintln!("marin: capture: full-res re-decode failed ({e}); falling back to preview frame");
            preview
        }
    }
}

fn resolve_pipeline(host: Option<&Host>, cfg: &PipelineConfig) -> Pipeline {
    let Some(host) = host else { return Pipeline::default() };
    if cfg.processors.is_empty() && cfg.enrichers.is_empty() && cfg.sinks.is_empty() {
        return Pipeline::default();
    }
    let (pipeline, errors) = host.pipeline(cfg);
    for e in errors {
        eprintln!("marin: plugin pipeline resolve failed: {e}");
    }
    pipeline
}

fn image_canvas(image: Option<(Arc<gpui::RenderImage>, f32)>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            if let Some((image, aspect)) = image {
                let target = fit(bounds, aspect);
                let _ = window.paint_image(target, target, Corners::default(), image, 0, false);
            }
        },
    )
    .size_full()
}

fn fill_image_canvas(image: Arc<gpui::RenderImage>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
        },
    )
    .size_full()
}

/// Subsamples each plane down to ~`THUMB_TARGET_WIDTH` px wide with even YUV420p dimensions.
/// Aliasing is fine at strip size.
fn thumbnail(frame: &VideoFrame) -> VideoFrame {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let step = (w / THUMB_TARGET_WIDTH).max(1);
    let (tw, th) = ((w / step) & !1, (h / step) & !1);
    if tw == 0 || th == 0 {
        return frame.clone();
    }
    let sample = |plane: &Plane, out_w: usize, out_h: usize| {
        let data = (0..out_h).flat_map(|y| (0..out_w).map(move |x| (x, y))).map(|(x, y)| plane.data[y * step * plane.stride + x * step]).collect();
        Plane { data, stride: out_w }
    };
    let [y, u, v] = &frame.planes;
    VideoFrame {
        pts: frame.pts,
        width: tw as u32,
        height: th as u32,
        sar: frame.sar,
        color: frame.color,
        planes: [sample(y, tw, th), sample(u, tw / 2, th / 2), sample(v, tw / 2, th / 2)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_index_round_trip() {
        let len = 132;
        for i in [0, 1, 33, 65, 66, 130, 131] {
            let f = index_to_fraction(i, len);
            assert_eq!(fraction_to_index(f, len), i);
        }
    }

    #[test]
    fn fraction_index_clamping_and_edges() {
        assert_eq!(fraction_to_index(-0.5, 100), 0);
        assert_eq!(fraction_to_index(0.0, 100), 0);
        assert_eq!(fraction_to_index(1.0, 100), 99);
        assert_eq!(fraction_to_index(1.5, 100), 99);
        assert_eq!(fraction_to_index(f32::NAN, 100), 0);

        assert_eq!(index_to_fraction(0, 100), 0.0);
        assert_eq!(index_to_fraction(99, 100), 1.0);
        assert_eq!(index_to_fraction(500, 100), 1.0);
    }

    #[test]
    fn single_and_empty_frame_edge_cases() {
        assert_eq!(fraction_to_index(0.0, 1), 0);
        assert_eq!(fraction_to_index(0.5, 1), 0);
        assert_eq!(fraction_to_index(1.0, 1), 0);
        assert_eq!(index_to_fraction(0, 1), 0.0);

        assert_eq!(fraction_to_index(0.5, 0), 0);
        assert_eq!(index_to_fraction(0, 0), 0.0);

        assert_eq!(sample_indices(0, 10), Vec::<usize>::new());
        assert_eq!(sample_indices(1, 10), vec![0]);
        assert_eq!(sample_indices(5, 10), vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn sample_indices_spans_session() {
        let s = sample_indices(120, 10);
        assert_eq!(s.len(), 10);
        assert_eq!(*s.first().unwrap(), 0);
        assert_eq!(*s.last().unwrap(), 119);
        assert!(s.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn x_to_fraction_clamps() {
        assert_eq!(x_to_fraction(50.0, 100.0, 200.0), 0.0);
        assert_eq!(x_to_fraction(100.0, 100.0, 200.0), 0.0);
        assert_eq!(x_to_fraction(200.0, 100.0, 200.0), 0.5);
        assert_eq!(x_to_fraction(300.0, 100.0, 200.0), 1.0);
        assert_eq!(x_to_fraction(450.0, 100.0, 200.0), 1.0);
        assert_eq!(x_to_fraction(150.0, 100.0, 0.0), 0.0);
        assert_eq!(x_to_fraction(150.0, 100.0, -10.0), 0.0);
    }

    #[test]
    fn relative_time_formatting() {
        assert_eq!(format_rel_time(0), "0.00s");
        assert_eq!(format_rel_time(-100), "0.00s");
        assert_eq!(format_rel_time(100), "0.00s");
        assert_eq!(format_rel_time(3003), "+0.03s");
        assert_eq!(format_rel_time(-10800), "-0.12s");
        assert_eq!(format_rel_time(SECOND_TICKS), "+1.00s");
        assert_eq!(format_rel_time(-SECOND_TICKS), "-1.00s");

        assert_eq!(format_ruler_time(0), "0.0s");
        assert_eq!(format_ruler_time(-1000), "0.0s");
        assert_eq!(format_ruler_time(SECOND_TICKS), "+1.0s");
        assert_eq!(format_ruler_time(-SECOND_TICKS), "-1.0s");
        assert_eq!(format_ruler_time(-45_000), "-0.5s");
    }
}
