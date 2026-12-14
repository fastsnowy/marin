//! `sharpen`: an unsharp mask on the luma, against a 3×3 Gaussian blur of the region.

use nsh_core::JsonValue;
use serde::Deserialize;

use super::{NativeFilter, YuvFrame};
use crate::api::Region;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Params {
    #[serde(default = "hundred")]
    amount: f64,
}

fn hundred() -> f64 {
    100.0
}

pub struct Sharpen {
    /// The detail (the luma minus its blur) added back, as a factor.
    amount: f64,
    /// The region's luma before this frame's pass, so each pixel blurs unsharpened neighbours.
    source: Vec<u8>,
    /// The source blurred across ([1 2 1]), one row per region row.
    across: Vec<u16>,
}

impl Default for Sharpen {
    fn default() -> Self {
        Sharpen { amount: 1.0, source: Vec::new(), across: Vec::new() }
    }
}

impl NativeFilter for Sharpen {
    fn configure(&mut self, params: &JsonValue) -> Result<(), String> {
        let p = Params::deserialize(params).map_err(|e| e.to_string())?;
        if !p.amount.is_finite() {
            return Err("amount is a finite number".into());
        }
        self.amount = p.amount.clamp(0.0, 300.0) / 100.0;
        Ok(())
    }

    fn apply(&mut self, frame: &mut YuvFrame<'_>, region: Region) {
        if self.amount == 0.0 {
            return;
        }
        let (x, y, w, h) = (region.x as usize, region.y as usize, region.width as usize, region.height as usize);
        self.source.clear();
        for row in y..y + h {
            self.source.extend_from_slice(&frame.y[row * frame.y_stride + x..][..w]);
        }
        // Edges repeat the region's outermost pixels.
        self.across.clear();
        self.across.resize(w * h, 0);
        for (src, out) in self.source.chunks_exact(w).zip(self.across.chunks_exact_mut(w)) {
            for c in 0..w {
                out[c] = u16::from(src[c.saturating_sub(1)]) + 2 * u16::from(src[c]) + u16::from(src[(c + 1).min(w - 1)]);
            }
        }
        let amount = (self.amount * 256.0).round() as i32;
        for r in 0..h {
            let row = |r: usize| &self.across[r * w..][..w];
            let (up, mid, down) = (row(r.saturating_sub(1)), row(r), row((r + 1).min(h - 1)));
            let src = &self.source[r * w..][..w];
            let out = &mut frame.y[(y + r) * frame.y_stride + x..][..w];
            for c in 0..w {
                let blur = (i32::from(up[c]) + 2 * i32::from(mid[c]) + i32::from(down[c]) + 8) >> 4;
                let value = i32::from(src[c]);
                let detail = (value - blur) * amount;
                out[c] = (value + ((detail + 128) >> 8)).clamp(0, 255) as u8;
            }
        }
    }
}
