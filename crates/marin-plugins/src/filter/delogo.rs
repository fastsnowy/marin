//! `delogo`: removes a semi-transparent broadcaster logo described by an AviUtl `.lgd` (ver 0.1) or
//! `.lgd2` (ver 0.2) file, by inverting its alpha blend in AviUtl's YC48 colour space. The maths is
//! plugins/lgd-delogo's, so a frame comes out byte for byte as the JS plugin left it.

use std::io::Read;
use std::path::PathBuf;

use nsh_core::JsonValue;
use serde::Deserialize;

use super::{NativeFilter, YuvFrame};
use crate::api::Region;

const MAGIC_V1: &[u8] = b"<Logo Data File ver 0.1>";
const MAGIC_V2: &[u8] = b"<Logo Data File ver 0.2>";
const FILE_HEADER_LEN: usize = 36;
const NAME_LEN_V1: usize = 32;
const NAME_LEN_V2: usize = 256;
const PIXEL_BYTES: usize = 12;
const LOGO_MAX_DP: f64 = 1000.0;
const MAX_EFFECTIVE_DP: f64 = LOGO_MAX_DP - 1.0;
const MAX_LGD_BYTES: u64 = 8 * 1024 * 1024;
const MAX_OFFSET: f64 = 16_384.0;

/// One logo of an `.lgd` file: where it sits and, per pixel, the depth (alpha, 0..=1000) and
/// colour of Y, Cb and Cr in YC48.
#[derive(Debug, Clone, PartialEq)]
pub struct Logo {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// `width * height` entries of `[dp_y, y, dp_cb, cb, dp_cr, cr]`.
    pub pixels: Vec<[i16; 6]>,
}

/// Reads logo `index` of an `.lgd` / `.lgd2` file.
pub fn parse_lgd(data: &[u8], index: usize) -> Result<Logo, String> {
    if data.len() < FILE_HEADER_LEN {
        return Err("lgd: file shorter than 36-byte header".into());
    }
    let trailing_zero = data[24..32].iter().all(|&b| b == 0);
    let name_len = match &data[..24] {
        m if m == MAGIC_V1 && trailing_zero => NAME_LEN_V1,
        m if m == MAGIC_V2 && trailing_zero => NAME_LEN_V2,
        _ => return Err("lgd: unrecognized magic header (expected ver 0.1 or ver 0.2)".into()),
    };
    let count = u32::from_be_bytes(data[32..36].try_into().expect("4 bytes")) as usize;
    if count == 0 {
        return Err("lgd: file contains 0 logos".into());
    }
    if index >= count {
        return Err(format!("lgd: logo_index {index} out of range (file has {count} logos)"));
    }
    let i16_at = |at: usize| i16::from_le_bytes([data[at], data[at + 1]]);
    let mut offset = FILE_HEADER_LEN;
    for idx in 0..=index {
        let meta = offset.checked_add(name_len).ok_or_else(|| format!("lgd: truncated header at logo {idx}"))?;
        let header_end = meta.checked_add(16).ok_or_else(|| format!("lgd: truncated header at logo {idx}"))?;
        if header_end > data.len() {
            return Err(format!("lgd: truncated header at logo {idx}"));
        }
        let (x, y) = (i16_at(meta), i16_at(meta + 2));
        // AviUtl's LOGO_HEADER stores the height before the width.
        let (height, width) = (i16_at(meta + 4), i16_at(meta + 6));
        if width < 0 || height < 0 {
            return Err(format!("lgd: negative dimensions ({width}x{height}) at logo {idx}"));
        }
        let pixel_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(PIXEL_BYTES))
            .ok_or_else(|| format!("lgd: pixel data overflow at logo {idx}"))?;
        let pixels_end = header_end.checked_add(pixel_bytes).ok_or_else(|| format!("lgd: truncated pixel data at logo {idx}"))?;
        if pixels_end > data.len() {
            return Err(format!("lgd: truncated pixel data at logo {idx}"));
        }
        if idx == index {
            let pixels = data[header_end..pixels_end]
                .as_chunks::<PIXEL_BYTES>()
                .0
                .iter()
                .map(|p| std::array::from_fn(|k| i16::from_le_bytes([p[2 * k], p[2 * k + 1]])))
                .collect();
            return Ok(Logo { x: x.into(), y: y.into(), width: width.into(), height: height.into(), pixels });
        }
        offset = pixels_end;
    }
    unreachable!("the loop returns at `index`")
}

/// `delogo`'s parameters, as a plugin passes them to `setFilters`. Numbers are JS numbers,
/// truncated to integers.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Params {
    /// The `.lgd` / `.lgd2` file.
    lgd: PathBuf,
    #[serde(default)]
    logo_index: f64,
    /// 0..=100; values outside are clamped.
    #[serde(default = "full_strength")]
    strength: f64,
    #[serde(default)]
    offset_x: f64,
    #[serde(default)]
    offset_y: f64,
}

fn full_strength() -> f64 {
    100.0
}

/// The configured filter: the logo and how strongly and where to remove it.
#[derive(Debug, Default)]
pub struct Delogo {
    logo: Option<Logo>,
    strength: f64,
    offset_x: i32,
    offset_y: i32,
}

impl Delogo {
    /// A filter removing `logo` at `strength` (0..=1), moved by the offsets.
    pub fn new(logo: Logo, strength: f64, offset_x: i32, offset_y: i32) -> Self {
        Delogo { logo: Some(logo), strength, offset_x, offset_y }
    }
}

fn validate_params(p: &Params) -> Result<(usize, f64, i32, i32), String> {
    if [p.logo_index, p.strength, p.offset_x, p.offset_y].iter().any(|v| !v.is_finite()) {
        return Err("parameters are finite numbers".into());
    }
    if !(0.0..=f64::from(u32::MAX)).contains(&p.logo_index) {
        return Err("logoIndex must be a non-negative integer".into());
    }
    let index = p.logo_index.trunc() as usize;
    let strength = p.strength.trunc().clamp(0.0, 100.0) / 100.0;
    let offset_x = p.offset_x.trunc().clamp(-MAX_OFFSET, MAX_OFFSET) as i32;
    let offset_y = p.offset_y.trunc().clamp(-MAX_OFFSET, MAX_OFFSET) as i32;
    Ok((index, strength, offset_x, offset_y))
}

impl NativeFilter for Delogo {
    fn configure(&mut self, params: &JsonValue) -> Result<(), String> {
        let p = Params::deserialize(params).map_err(|e| e.to_string())?;
        let (index, strength, offset_x, offset_y) = validate_params(&p)?;
        let logo = read_logo(&p.lgd, index)?;
        *self = Delogo::new(logo, strength, offset_x, offset_y);
        Ok(())
    }

    fn apply(&mut self, frame: &mut YuvFrame<'_>, region: Region) {
        let Some(logo) = &self.logo else { return };
        if !self.strength.is_finite() || self.strength <= 0.0 || logo.width <= 0 || logo.height <= 0 {
            return;
        }
        let Some(expected) = (logo.width as usize).checked_mul(logo.height as usize) else { return };
        if logo.pixels.len() < expected {
            return;
        }
        let ox = i64::from(logo.x) + i64::from(self.offset_x);
        let oy = i64::from(logo.y) + i64::from(self.offset_y);
        remove(frame, region, logo, self.strength, (ox, oy));
    }
}

/// Logo `index` of the `.lgd` file at `path`. The last few files read are kept, by path, size
/// and modification time, so a plugin setting its filters often (a slider) parses each once.
fn read_logo(path: &std::path::Path, index: usize) -> Result<Logo, String> {
    type Key = (PathBuf, u64, Option<std::time::SystemTime>, usize);
    static READ: std::sync::Mutex<Vec<(Key, Logo)>> = std::sync::Mutex::new(Vec::new());
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{}: not a regular file", path.display()));
    }
    if meta.len() > MAX_LGD_BYTES {
        return Err(format!("{}: file too large (max {MAX_LGD_BYTES} bytes)", path.display()));
    }
    let key = (path.to_path_buf(), meta.len(), meta.modified().ok(), index);
    if let Some((_, logo)) = READ.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return Ok(logo.clone());
    }
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let opened = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?;
    if !opened.is_file() {
        return Err(format!("{}: not a regular file", path.display()));
    }
    let mut data = Vec::with_capacity(opened.len().min(MAX_LGD_BYTES) as usize);
    file.take(MAX_LGD_BYTES + 1).read_to_end(&mut data).map_err(|e| format!("{}: {e}", path.display()))?;
    if data.len() as u64 > MAX_LGD_BYTES {
        return Err(format!("{}: file too large (max {MAX_LGD_BYTES} bytes)", path.display()));
    }
    let logo = parse_lgd(&data, index)?;
    let key = (path.to_path_buf(), opened.len(), opened.modified().ok(), index);
    let mut read = READ.lock().unwrap();
    read.retain(|(k, _)| k.0 != key.0 || k.3 != key.3);
    read.push((key, logo.clone()));
    if read.len() > 4 {
        read.remove(0);
    }
    Ok(logo)
}

fn y8_to_yc48(y: u8) -> f64 {
    (f64::from(y) - 16.0) * (4096.0 / 219.0)
}

fn c8_to_yc48(c: u8) -> f64 {
    (f64::from(c) - 128.0) * (4096.0 / 224.0)
}

/// JavaScript's `Math.round`: the nearest integer, halves towards +∞.
fn js_round(v: f64) -> f64 {
    let floor = v.floor();
    if v - floor >= 0.5 { floor + 1.0 } else { floor }
}

fn yc48_to_y8(yc: f64) -> u8 {
    js_round(yc * (219.0 / 4096.0) + 16.0).clamp(16.0, 235.0) as u8
}

fn yc48_to_c8(yc: f64) -> u8 {
    js_round(yc * (224.0 / 4096.0) + 128.0).clamp(16.0, 240.0) as u8
}

/// The colour before a logo of depth `dp` and colour `logo` was blended over it.
fn unblend(out: f64, logo: f64, dp: f64) -> f64 {
    (out * LOGO_MAX_DP - logo * dp) / (LOGO_MAX_DP - dp)
}

fn remove(frame: &mut YuvFrame<'_>, region: Region, logo: &Logo, strength: f64, (ox, oy): (i64, i64)) {
    let (width, height) = (i64::from(frame.width), i64::from(frame.height));
    let (rx, ry) = (i64::from(region.x), i64::from(region.y));
    let (rr, rb) = (rx + i64::from(region.width), ry + i64::from(region.height));
    let (lw, lh) = (i64::from(logo.width), i64::from(logo.height));

    let row_start = oy.max(0).max(ry);
    let row_end = (oy + lh).min(height).max(0).min(rb);
    let col_start = ox.max(0).max(rx);
    let col_end = (ox + lw).min(width).max(0).min(rr);
    if row_start < row_end && col_start < col_end {
        for fy in row_start..row_end {
            let Some(row) = (fy as usize).checked_mul(frame.y_stride) else { break };
            if row.saturating_add(col_end as usize) > frame.y.len() {
                break;
            }
            let logo_row = (fy - oy) as usize * logo.width as usize;
            for fx in col_start..col_end {
                let p = &logo.pixels[logo_row + (fx - ox) as usize];
                let dp = (f64::from(p[0]) * strength).min(MAX_EFFECTIVE_DP);
                if dp > 0.0 {
                    let px = &mut frame.y[row + fx as usize];
                    *px = yc48_to_y8(unblend(y8_to_yc48(*px), f64::from(p[1]), dp));
                }
            }
        }
    }

    let (chroma_w, chroma_h) = (width >> 1, height >> 1);
    let c_row_start = (oy.max(0) >> 1).max(ry / 2);
    let c_row_end = chroma_h.min(((oy + lh).min(height).max(0) + 1) / 2).min(rb / 2);
    let c_col_start = (ox.max(0) >> 1).max(rx / 2);
    let c_col_end = chroma_w.min(((ox + lw).min(width).max(0) + 1) / 2).min(rr / 2);
    if c_row_start < c_row_end && c_col_start < c_col_end {
        for cy in c_row_start..c_row_end {
            let Some(row) = (cy as usize).checked_mul(frame.uv_stride) else { break };
            if row.saturating_add(c_col_end as usize) > frame.u.len().min(frame.v.len()) {
                break;
            }
            for cx in c_col_start..c_col_end {
                let (mut dp_cb, mut cb_weighted, mut dp_cr, mut cr_weighted) = (0i64, 0i64, 0i64, 0i64);
                for dy in 0..2 {
                    let ly = cy * 2 + dy - oy;
                    if ly < 0 || ly >= lh {
                        continue;
                    }
                    for dx in 0..2 {
                        let lx = cx * 2 + dx - ox;
                        if lx < 0 || lx >= lw {
                            continue;
                        }
                        let p = &logo.pixels[ly as usize * logo.width as usize + lx as usize];
                        if p[2] > 0 {
                            dp_cb += i64::from(p[2]);
                            cb_weighted += i64::from(p[2]) * i64::from(p[3]);
                        }
                        if p[4] > 0 {
                            dp_cr += i64::from(p[4]);
                            cr_weighted += i64::from(p[4]) * i64::from(p[5]);
                        }
                    }
                }
                let at = row + cx as usize;
                for (plane, sum_dp, weighted) in [(&mut *frame.u, dp_cb, cb_weighted), (&mut *frame.v, dp_cr, cr_weighted)] {
                    if sum_dp > 0 {
                        let avg = weighted as f64 / sum_dp as f64;
                        let dp = (sum_dp as f64 * 0.25 * strength).min(MAX_EFFECTIVE_DP);
                        plane[at] = yc48_to_c8(unblend(c8_to_yc48(plane[at]), avg, dp));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_follows_javascript() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(-2.6), -3.0);
        assert_eq!(js_round(0.49999999999999994), 0.0);
    }

    #[test]
    fn a_malformed_file_is_refused() {
        assert!(parse_lgd(b"short", 0).unwrap_err().contains("shorter"));
        let mut data = vec![0u8; 64];
        data[..24].copy_from_slice(b"<Logo Data File ver 9.9>");
        assert!(parse_lgd(&data, 0).unwrap_err().contains("magic"));
        data[..24].copy_from_slice(MAGIC_V1);
        assert!(parse_lgd(&data, 0).unwrap_err().contains("0 logos"));
        data[35] = 1;
        assert!(parse_lgd(&data, 1).unwrap_err().contains("out of range"));
        assert!(parse_lgd(&data, 0).unwrap_err().contains("truncated header"));
    }

    #[test]
    fn unknown_or_missing_params_are_refused() {
        let mut filter = Delogo::default();
        assert!(filter.configure(&serde_json::json!({})).unwrap_err().contains("lgd"));
        assert!(filter.configure(&serde_json::json!({ "lgd": "x.lgd", "size": 1 })).unwrap_err().contains("size"));
        assert!(filter.configure(&serde_json::json!({ "lgd": "/nonexistent.lgd" })).is_err());
    }

    #[test]
    fn non_finite_and_out_of_range_params_are_refused_or_clamped() {
        let base = || Params { lgd: PathBuf::from("x.lgd"), logo_index: 0.0, strength: 100.0, offset_x: 0.0, offset_y: 0.0 };
        for bad in [
            Params { logo_index: f64::NAN, ..base() },
            Params { strength: f64::INFINITY, ..base() },
            Params { offset_x: f64::NEG_INFINITY, ..base() },
            Params { offset_y: f64::NAN, ..base() },
        ] {
            assert!(validate_params(&bad).unwrap_err().contains("finite"));
        }
        assert!(validate_params(&Params { logo_index: -1.0, ..base() }).unwrap_err().contains("logoIndex"));
        assert!(validate_params(&Params { logo_index: 1e30, ..base() }).unwrap_err().contains("logoIndex"));
        let (_, _, ox, oy) = validate_params(&Params { offset_x: 1e300, offset_y: -1e300, ..base() }).unwrap();
        assert_eq!((ox, oy), (MAX_OFFSET as i32, -(MAX_OFFSET as i32)));
    }

    #[test]
    fn extreme_offsets_and_non_finite_strength_never_overflow_or_panic() {
        let logo = Logo { x: 10, y: 10, width: 2, height: 2, pixels: vec![[500, 2000, 500, 0, 500, 0]; 4] };
        let region = Region { x: 0, y: 0, width: 8, height: 8 };
        for (strength, ox, oy) in [(1.0, i32::MAX, i32::MIN), (1.0, i32::MIN, i32::MAX), (f64::NAN, 0, 0), (f64::INFINITY, 0, 0)] {
            let mut y = vec![100u8; 64];
            let (mut u, mut v) = (vec![128u8; 16], vec![128u8; 16]);
            let mut frame = YuvFrame { width: 8, height: 8, y: &mut y, u: &mut u, v: &mut v, y_stride: 8, uv_stride: 4 };
            let mut filter = Delogo::new(logo.clone(), strength, ox, oy);
            filter.apply(&mut frame, region);
            assert_eq!(y, vec![100u8; 64]);
        }
    }

    #[test]
    fn non_regular_and_oversized_files_are_refused() {
        assert!(read_logo(&std::env::temp_dir(), 0).unwrap_err().contains("regular file"));
        #[cfg(unix)]
        assert!(read_logo(std::path::Path::new("/dev/zero"), 0).unwrap_err().contains("regular file"));

        let big = std::env::temp_dir().join(format!("marin-delogo-big-{}.lgd", std::process::id()));
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_LGD_BYTES + 1).unwrap();
        drop(file);
        let err = read_logo(&big, 0).unwrap_err();
        let _ = std::fs::remove_file(&big);
        assert!(err.contains("too large"), "{err}");
    }
}
