//! The capture picker: a big preview of the selected field, a strip of its neighbours, and
//! saving on a background thread.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;

use gpui::{Corners, Window, canvas, div, prelude::*, px, rgb};
use marin_capture::{Meta, Session};
use marin_core::{Plane, VideoFrame};

use crate::video::{Picture, fit, picture_of};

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
    saving: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    note: Option<String>,
}

pub enum Move {
    Frame(isize),
    Second(i64),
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
        };
        println!("capture: select index={} pts={}", self.selected, self.session.frames[self.selected].pts.ticks());
    }

    /// Renders, saves and copies the selected field on a background thread.
    pub fn save(&mut self, mut meta: Meta, dir: PathBuf) {
        if self.saving.is_some() {
            return;
        }
        let frame = self.session.frames[self.selected].clone();
        meta.broadcast_time = self.session.broadcast_time(self.selected);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = marin_capture::save(&frame, &meta, &dir).and_then(|saved| {
                println!("capture: saved path={} pts={}", saved.path.display(), frame.pts.ticks());
                marin_capture::copy_to_clipboard(&saved.image)?;
                println!("capture: copied to clipboard");
                Ok(saved.path)
            });
            let _ = tx.send(result.map_err(|e| e.to_string()));
        });
        self.saving = Some(rx);
        self.note = Some("saving".into());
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
                Ok(path) => format!("saved and copied {}", path.file_name().unwrap_or_default().to_string_lossy()),
                Err(e) => {
                    eprintln!("marin: capture: {e}");
                    format!("save failed: {e}")
                }
            });
            self.saving = None;
        }
    }

    pub fn render(&mut self, window: &mut Window) -> impl IntoElement + use<> {
        self.sync(window);
        let preview = self.preview.as_ref().map(|(_, p)| (p.image.clone(), p.aspect));
        let thumbs = self.strip_range().map(|i| {
            let picture = &self.thumbs[&i];
            let image = (picture.image.clone(), picture.aspect);
            div()
                .w(px(128.))
                .h(px(72.))
                .flex_none()
                .border_2()
                .border_color(if i == self.selected { rgb(0x4a90e2) } else { rgb(0x202020) })
                .child(image_canvas(Some(image)))
        });
        let frame = &self.session.frames[self.selected];
        let status = format!(
            "field {}/{}  pts {}  ←/→ 1 field  PgUp/PgDn 1 s  Enter save + copy  Esc back{}",
            self.selected + 1,
            self.session.frames.len(),
            frame.pts.ticks(),
            self.note.as_ref().map(|n| format!("  ·  {n}")).unwrap_or_default(),
        );
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .h_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(image_canvas(preview)))
            .child(div().h(px(84.)).flex_none().overflow_hidden().flex().flex_row().justify_center().items_center().gap_1().bg(rgb(0x101010)).children(thumbs))
            .child(div().px_2().py_1().bg(rgb(0x101010)).text_color(rgb(0xd0d0d0)).text_xs().child(status))
    }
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
