//! `color`: brightness, contrast, saturation and gamma on limited-range (16–235 / 16–240) yuv420p,
//! through one lookup table per plane.

use nsh_core::JsonValue;
use serde::Deserialize;

use super::{NativeFilter, YuvFrame};
use crate::api::Region;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Params {
    #[serde(default)]
    brightness: f64,
    #[serde(default = "hundred")]
    contrast: f64,
    #[serde(default = "hundred")]
    saturation: f64,
    #[serde(default = "one")]
    gamma: f64,
}

fn hundred() -> f64 {
    100.0
}

fn one() -> f64 {
    1.0
}

/// A plane whose parameters are neutral has no table, so its values (even outside the limited
/// range) stay as they are.
pub struct Color {
    luma: Option<[u8; 256]>,
    chroma: Option<[u8; 256]>,
}

impl Default for Color {
    fn default() -> Self {
        Color::new(0.0, 1.0, 1.0, 1.0)
    }
}

impl Color {
    /// `brightness` as a fraction of the luma range, `contrast` and `saturation` as factors.
    fn new(brightness: f64, contrast: f64, saturation: f64, gamma: f64) -> Color {
        let table = |f: &dyn Fn(f64) -> f64| std::array::from_fn(|i| f(i as f64).round() as u8);
        let luma = (brightness != 0.0 || contrast != 1.0 || gamma != 1.0).then(|| {
            table(&|y| {
                let n = ((y - 16.0) / 219.0 - 0.5) * contrast + 0.5 + brightness;
                16.0 + n.clamp(0.0, 1.0).powf(1.0 / gamma) * 219.0
            })
        });
        let chroma = (saturation != 1.0).then(|| table(&|c| (128.0 + (c - 128.0) * saturation).clamp(16.0, 240.0)));
        Color { luma, chroma }
    }
}

impl NativeFilter for Color {
    fn configure(&mut self, params: &JsonValue) -> Result<(), String> {
        let p = Params::deserialize(params).map_err(|e| e.to_string())?;
        if [p.brightness, p.contrast, p.saturation, p.gamma].iter().any(|v| !v.is_finite()) {
            return Err("parameters are finite numbers".into());
        }
        *self = Color::new(
            p.brightness.clamp(-100.0, 100.0) / 100.0,
            p.contrast.clamp(0.0, 200.0) / 100.0,
            p.saturation.clamp(0.0, 200.0) / 100.0,
            p.gamma.clamp(0.1, 10.0),
        );
        Ok(())
    }

    fn apply(&mut self, frame: &mut YuvFrame<'_>, region: Region) {
        let (x, y, w, h) = (region.x as usize, region.y as usize, region.width as usize, region.height as usize);
        if let Some(luma) = &self.luma {
            for row in y..y + h {
                for px in &mut frame.y[row * frame.y_stride + x..][..w] {
                    *px = luma[*px as usize];
                }
            }
        }
        if let Some(chroma) = &self.chroma {
            for plane in [&mut *frame.u, &mut *frame.v] {
                for row in y / 2..(y + h) / 2 {
                    for px in &mut plane[row * frame.uv_stride + x / 2..][..w / 2] {
                        *px = chroma[*px as usize];
                    }
                }
            }
        }
    }
}
