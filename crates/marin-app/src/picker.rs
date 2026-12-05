//! The capture picker: a large preview of the selected field, a clickable strip of neighbours,
//! mouse buttons for stepping / saving / copying, and plugin pipeline execution on a background
//! thread.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use gpui::{AnyElement, Context, Corners, FontWeight, SharedString, Window, canvas, div, prelude::*, px};
use marin_capture::{Format, Meta, Session};
use marin_core::{Plane, VideoFrame};
use marin_plugin_host::{Host, Pipeline, PipelineConfig};

use crate::icons::Icon;
use crate::theme::{self, ACCENT, BODY, BORDER, CAPTION, FILL, FILL_HOVER, R_MD, R_SM, SMALL, TEXT, TEXT_2, WARN};
use crate::video::{Picture, fit, picture_of};
use crate::Marin;

/// Neighbours shown each side of the selection in the strip.
const STRIP_SIDE: usize = 3;
/// Thumbnails take every Nth pixel: 1440x1080 becomes 360x270.
const THUMB_STEP: usize = 4;
/// One second at 59.94 fields per second, in 90 kHz ticks.
const SECOND_TICKS: i64 = 90_000;

pub struct Picker {
    session: Session,
    selected: usize,
    /// The GPU images on screen, rebuilt when the selection moves. Every image replaced or left
    /// behind must go through `Window::drop_image`, or the atlas keeps it.
    preview: Option<(usize, Picture)>,
    thumbs: HashMap<usize, Picture>,
    saving: Option<mpsc::Receiver<Result<String, String>>>,
    note: Option<String>,
}

pub enum Move {
    Frame(isize),
    Second(i64),
    Index(usize),
}

impl Picker {
    pub fn new(session: Session) -> Self {
        let selected = session.selected;
        Self { session, selected, preview: None, thumbs: HashMap::new(), saving: None, note: None }
    }

    pub fn step(&mut self, by: Move) {
        let last = self.session.frames.len() - 1;
        self.selected = match by {
            Move::Frame(n) => self.selected.saturating_add_signed(n).min(last),
            Move::Second(n) => self.session.step_by_time(self.selected, n * SECOND_TICKS),
            Move::Index(i) => i.min(last),
        };
        println!("capture: select index={} pts={}", self.selected, self.session.frames[self.selected].pts.ticks());
    }

    /// Renders, runs plugins, saves and copies the selected field on a background thread.
    pub fn save(&mut self, mut meta: Meta, dir: PathBuf, format: Format, host: Option<Arc<Host>>, pipeline_cfg: PipelineConfig) {
        if self.saving.is_some() {
            return;
        }
        let frame = self.session.frames[self.selected].clone();
        meta.broadcast_time = self.session.broadcast_time(self.selected);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let pipeline = resolve_pipeline(host.as_deref(), &pipeline_cfg);
            let result = marin_capture::save_with(&frame, &meta, &dir, format, &pipeline).and_then(|saved| {
                println!("capture: saved path={} pts={}", saved.path.display(), frame.pts.ticks());
                for f in &saved.plugin_failures {
                    eprintln!("marin: plugin step {} failed: {}", f.step, f.error);
                }
                marin_capture::copy_to_clipboard(&saved.image)?;
                println!("capture: copied to clipboard");
                let name = saved.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let warn = if saved.plugin_failures.is_empty() {
                    String::new()
                } else {
                    format!(" (プラグイン失敗 {}件)", saved.plugin_failures.len())
                };
                Ok(format!("保存＆コピー完了: {name}{warn}"))
            });
            let _ = tx.send(result.map_err(|e| e.to_string()));
        });
        self.saving = Some(rx);
        self.note = Some("保存中...".into());
    }

    /// Renders with plugins and copies to clipboard without saving a file.
    pub fn copy_only(&mut self, host: Option<Arc<Host>>, pipeline_cfg: PipelineConfig) {
        if self.saving.is_some() {
            return;
        }
        let frame = self.session.frames[self.selected].clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let pipeline = resolve_pipeline(host.as_deref(), &pipeline_cfg);
            let result = marin_capture::render_with(&frame, &pipeline).and_then(|(image, failures)| {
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
        let images = self.preview.into_iter().map(|(_, p)| p).chain(self.thumbs.into_values());
        for picture in images {
            let _ = window.drop_image(picture.image);
        }
    }

    fn strip_range(&self) -> std::ops::RangeInclusive<usize> {
        let last = self.session.frames.len() - 1;
        self.selected.saturating_sub(STRIP_SIDE)..=(self.selected + STRIP_SIDE).min(last)
    }

    /// Brings the GPU images in line with the selection and picks up a finished save.
    fn sync(&mut self, window: &mut Window) {
        if self.preview.as_ref().is_none_or(|(i, _)| *i != self.selected) {
            let picture = picture_of(&self.session.frames[self.selected]);
            if let Some((_, old)) = self.preview.replace((self.selected, picture)) {
                let _ = window.drop_image(old.image);
            }
        }
        let range = self.strip_range();
        let stale: Vec<usize> = self.thumbs.keys().copied().filter(|i| !range.contains(i)).collect();
        for i in stale {
            let _ = window.drop_image(self.thumbs.remove(&i).expect("key listed above").image);
        }
        for i in range {
            self.thumbs.entry(i).or_insert_with(|| picture_of(&thumbnail(&self.session.frames[i])));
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

    pub fn render(&mut self, format: Format, window: &mut Window, cx: &mut Context<Marin>) -> AnyElement {
        self.sync(window);
        let preview = self.preview.as_ref().map(|(_, p)| (p.image.clone(), p.aspect));
        let selected = self.selected;
        let total = self.session.frames.len();
        let pts = self.session.frames[selected].pts.ticks();
        let busy = self.saving.is_some();

        let thumbs = self.strip_range().map(|i| {
            let picture = &self.thumbs[&i];
            let image = (picture.image.clone(), picture.aspect);
            let is_sel = i == selected;
            div()
                .id(("thumb", i))
                .w(px(124.))
                .h(px(70.))
                .flex_none()
                .rounded(px(R_SM))
                .overflow_hidden()
                .cursor_pointer()
                .border_2()
                .border_color(theme::c(if is_sel { ACCENT } else { BORDER }))
                .when(!is_sel, |d| d.opacity(0.7).hover(|d| d.opacity(1.0).border_color(theme::c(FILL_HOVER))))
                .on_click(cx.listener(move |this, _, _, _| this.step_picker(Move::Index(i))))
                .child(image_canvas(Some(image)))
        });

        let top_bar = div()
            .flex_none()
            .h(px(48.))
            .px(px(16.))
            .pl(px(if cfg!(target_os = "macos") { 78. } else { 16. }))
            .bg(theme::c(0x0B0C10E6))
            .border_b_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(theme::icon(Icon::Camera, 16., ACCENT))
                    .child(div().text_size(px(BODY)).font_weight(FontWeight::SEMIBOLD).text_color(theme::c(TEXT)).child("キャプチャ"))
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .bg(theme::c(FILL))
                            .text_size(px(CAPTION))
                            .text_color(theme::c(TEXT_2))
                            .child(format!("{} / {}  ·  PTS {}", selected + 1, total, pts)),
                    )
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(2.))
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
                    .gap(px(10.))
                    .children(self.note.clone().map(|n| {
                        let color = if n.contains("失敗") { WARN } else { ACCENT };
                        div().text_size(px(SMALL)).text_color(theme::c(color)).child(SharedString::from(n))
                    }))
                    .child(theme::icon_button("picker-close", Icon::Close, 30.).on_click(cx.listener(|this, _, window, _| {
                        this.close_capture(window);
                    }))),
            );

        let controls = div()
            .flex_none()
            .px(px(16.))
            .py(px(10.))
            .bg(theme::c(0x0B0C10F2))
            .border_t_1()
            .border_color(theme::c(BORDER))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().h(px(76.)).overflow_hidden().flex().flex_row().justify_center().items_center().gap(px(6.)).children(thumbs))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child(theme::button("step-back-s", "-1秒", Some(Icon::ChevronsLeft), false).on_click(cx.listener(|this, _, _, _| {
                                this.step_picker(Move::Second(-1));
                            })))
                            .child(theme::button("step-back-f", "-1F", Some(Icon::ChevronLeft), false).on_click(cx.listener(|this, _, _, _| {
                                this.step_picker(Move::Frame(-1));
                            })))
                            .child(theme::button("step-fwd-f", "+1F", Some(Icon::ChevronRight), false).on_click(cx.listener(|this, _, _, _| {
                                this.step_picker(Move::Frame(1));
                            })))
                            .child(theme::button("step-fwd-s", "+1秒", Some(Icon::ChevronsRight), false).on_click(cx.listener(|this, _, _, _| {
                                this.step_picker(Move::Second(1));
                            }))),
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
                                    .on_click(cx.listener(|this, _, _, _| this.copy_capture())),
                            )
                            .child(
                                theme::button("picker-save", "保存してコピー", Some(Icon::Save), true)
                                    .when(busy, |d| d.opacity(0.5))
                                    .on_click(cx.listener(|this, _, _, _| this.save_capture())),
                            ),
                    ),
            );

        div()
            .absolute()
            .inset_0()
            .bg(theme::c(0x090A0EFF))
            .flex()
            .flex_col()
            .child(top_bar)
            .child(div().flex_1().min_h_0().p(px(8.)).rounded(px(R_MD)).child(image_canvas(preview)))
            .child(controls)
            .into_any_element()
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

fn image_canvas(image: Option<(std::sync::Arc<gpui::RenderImage>, f32)>) -> impl IntoElement {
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

/// Every `THUMB_STEP`th pixel of each plane. Aliasing is fine at strip size.
fn thumbnail(frame: &VideoFrame) -> VideoFrame {
    let sample = |plane: &Plane, width: usize, height: usize| {
        let (w, h) = (width / THUMB_STEP, height / THUMB_STEP);
        let data = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| plane.data[y * THUMB_STEP * plane.stride + x * THUMB_STEP]).collect();
        Plane { data, stride: w }
    };
    let (w, h) = (frame.width as usize, frame.height as usize);
    let [y, u, v] = &frame.planes;
    VideoFrame {
        pts: frame.pts,
        width: (w / THUMB_STEP) as u32,
        height: (h / THUMB_STEP) as u32,
        sar: frame.sar,
        color: frame.color,
        planes: [sample(y, w, h), sample(u, w / 2, h / 2), sample(v, w / 2, h / 2)],
    }
}
