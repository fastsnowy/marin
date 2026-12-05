//! Two processors whose effect is easy to check.
//! - `invert` (rgb8): every byte becomes 255 - byte.
//! - `blank-rect` (yuv420p): paints a rectangle black, a stand-in for delogo. The rectangle is
//!   `settings.rect = [x, y, width, height]` in luma pixels; the default covers the top right
//!   corner of a 1440x1080 frame, where a station logo sits.

use std::sync::OnceLock;

use marin_plugin::processor::{self, exports::marin::plugin::processor as api};
use marin_plugin::types::{Frame, PixelFormat};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default = "default_rect")]
    rect: [u32; 4],
}

fn default_rect() -> [u32; 4] {
    [1200, 40, 200, 100]
}

static SETTINGS: OnceLock<Settings> = OnceLock::new();

struct Filters;

impl processor::Guest for Filters {
    fn configure(settings: String) -> Result<(), String> {
        let parsed = serde_json::from_str(&settings).map_err(|e| format!("settings: {e}"))?;
        SETTINGS
            .set(parsed)
            .map_err(|_| "configured twice".to_string())
    }
}

impl api::Guest for Filters {
    fn accepts(id: String) -> Vec<PixelFormat> {
        match id.as_str() {
            "invert" => vec![PixelFormat::Rgb8],
            "blank-rect" => vec![PixelFormat::Yuv420p],
            _ => vec![],
        }
    }

    fn process(id: String, mut frame: Frame) -> Result<Frame, String> {
        match (id.as_str(), frame.format) {
            ("invert", PixelFormat::Rgb8) => {
                frame.planes[0].data.iter_mut().for_each(|b| *b = 255 - *b);
                Ok(frame)
            }
            ("blank-rect", PixelFormat::Yuv420p) => {
                let rect = SETTINGS.get().map_or_else(default_rect, |s| s.rect);
                blank(&mut frame, rect);
                Ok(frame)
            }
            (id, format) => Err(format!("{id} does not take {format:?}")),
        }
    }
}

/// Y to 16 and U, V to 128 (limited-range black) inside `[x, y, w, h]`, clipped to the frame.
fn blank(frame: &mut Frame, [x, y, w, h]: [u32; 4]) {
    let x1 = (x + w).min(frame.width) as usize;
    let y1 = (y + h).min(frame.height) as usize;
    let (x0, y0) = (x as usize, y as usize);
    for (i, plane) in frame.planes.iter_mut().enumerate() {
        let (value, shift) = if i == 0 { (16, 0) } else { (128, 1) };
        let (cx0, cx1) = (x0 >> shift, (x1 + shift) >> shift);
        let (cy0, cy1) = (y0 >> shift, (y1 + shift) >> shift);
        let stride = plane.stride as usize;
        for row in cy0..cy1 {
            plane.data[row * stride + cx0..row * stride + cx1].fill(value);
        }
    }
}

marin_plugin::processor::export_processor!(Filters);
