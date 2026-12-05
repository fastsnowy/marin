//! AviUtl `.lgd` (ver 0.1) / `.lgd2` (ver 0.2) transparent logo removal processor.
//!
//! Operates on `yuv420p` frames using inverse alpha-blending in AviUtl's YC48 color space.

use std::sync::OnceLock;

use marin_plugin::processor::{self, exports::marin::plugin::processor as api};
use marin_plugin::types::{Frame, PixelFormat};
use serde::Deserialize;

const MAGIC_V1: &[u8; 24] = b"<Logo Data File ver 0.1>";
const MAGIC_V2: &[u8; 24] = b"<Logo Data File ver 0.2>";
const FILE_HEADER_LEN: usize = 36;
const NAME_LEN_V1: usize = 32;
const NAME_LEN_V2: usize = 256;
const PIXEL_BYTES: usize = 12; // 6 x i16

/// AviUtl `LOGO_MAX_DP`: opacity scale where 0 = transparent and 1000 = fully opaque.
const LOGO_MAX_DP: f64 = 1000.0;
/// Maximum effective opacity used in inverse blending to avoid division by zero.
const MAX_EFFECTIVE_DP: f64 = LOGO_MAX_DP - 1.0;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    lgd_base64: String,
    #[serde(default)]
    logo_index: usize,
    #[serde(default = "default_strength")]
    strength: i32,
    #[serde(default)]
    offset_x: i32,
    #[serde(default)]
    offset_y: i32,
}

fn default_strength() -> i32 {
    100
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LogoPixel {
    dp_y: i16,
    y: i16,
    dp_cb: i16,
    cb: i16,
    dp_cr: i16,
    cr: i16,
}

#[derive(Clone, Debug)]
struct LogoData {
    x: i32,
    y: i32,
    w: usize,
    h: usize,
    pixels: Vec<LogoPixel>,
}

struct Config {
    logo: Option<LogoData>,
    strength: f64,
    offset_x: i32,
    offset_y: i32,
}

impl Config {
    fn from_settings_json(settings: &str) -> Result<Self, String> {
        let parsed: Settings =
            serde_json::from_str(settings).map_err(|e| format!("settings: {e}"))?;
        let strength = f64::from(parsed.strength.clamp(0, 100)) / 100.0;

        let trimmed = parsed.lgd_base64.trim();
        let logo = if trimmed.is_empty() {
            None
        } else {
            let bytes = decode_base64(trimmed)?;
            Some(parse_lgd(&bytes, parsed.logo_index)?)
        };

        Ok(Self {
            logo,
            strength,
            offset_x: parsed.offset_x,
            offset_y: parsed.offset_y,
        })
    }

    fn apply(&self, frame: &mut Frame) -> Result<(), String> {
        if frame.planes.len() != 3 {
            return Err(format!(
                "yuv420p frame must have 3 planes, got {}",
                frame.planes.len()
            ));
        }

        let Some(logo) = &self.logo else {
            return Ok(());
        };
        if self.strength <= 0.0 || logo.w == 0 || logo.h == 0 {
            return Ok(());
        }

        let width = frame.width as usize;
        let height = frame.height as usize;
        let origin_x = logo.x + self.offset_x;
        let origin_y = logo.y + self.offset_y;

        // 1. Luma (Y) plane at full resolution.
        {
            let y_plane = &mut frame.planes[0];
            let stride = y_plane.stride as usize;
            let row_start = origin_y.max(0) as usize;
            let row_end = (origin_y + logo.h as i32).clamp(0, height as i32) as usize;
            let col_start = origin_x.max(0) as usize;
            let col_end = (origin_x + logo.w as i32).clamp(0, width as i32) as usize;

            for fy in row_start..row_end {
                let row_offset = fy * stride;
                if row_offset + col_end > y_plane.data.len() {
                    break;
                }
                let ly = (fy as i32 - origin_y) as usize;
                let logo_row = ly * logo.w;
                for fx in col_start..col_end {
                    let lx = (fx as i32 - origin_x) as usize;
                    let px = logo.pixels[logo_row + lx];
                    let eff_dp = (f64::from(px.dp_y) * self.strength).min(MAX_EFFECTIVE_DP);
                    if eff_dp > 0.0 {
                        let out_yc = y8_to_yc48(y_plane.data[row_offset + fx]);
                        let orig_yc =
                            (out_yc * LOGO_MAX_DP - f64::from(px.y) * eff_dp) / (LOGO_MAX_DP - eff_dp);
                        y_plane.data[row_offset + fx] = yc48_to_y8(orig_yc);
                    }
                }
            }
        }

        // 2. Chroma (U = Cb, V = Cr) planes at half resolution (2x2 luma block per chroma sample).
        let chroma_w = width / 2;
        let chroma_h = height / 2;
        let c_row_start = (origin_y.max(0) as usize) / 2;
        let c_row_end = ((origin_y + logo.h as i32).clamp(0, height as i32) as usize)
            .div_ceil(2)
            .min(chroma_h);
        let c_col_start = (origin_x.max(0) as usize) / 2;
        let c_col_end = ((origin_x + logo.w as i32).clamp(0, width as i32) as usize)
            .div_ceil(2)
            .min(chroma_w);

        let (u_planes, v_planes) = frame.planes[1..].split_at_mut(1);
        let u_plane = &mut u_planes[0];
        let v_plane = &mut v_planes[0];
        let u_stride = u_plane.stride as usize;
        let v_stride = v_plane.stride as usize;

        for cy in c_row_start..c_row_end {
            let u_row = cy * u_stride;
            let v_row = cy * v_stride;
            if u_row + c_col_end > u_plane.data.len() || v_row + c_col_end > v_plane.data.len() {
                break;
            }
            for cx in c_col_start..c_col_end {
                let mut sum_dp_cb = 0.0;
                let mut sum_cb_weighted = 0.0;
                let mut sum_dp_cr = 0.0;
                let mut sum_cr_weighted = 0.0;

                for dy in 0..2 {
                    let fy = (cy * 2 + dy) as i32;
                    let ly = fy - origin_y;
                    if ly < 0 || ly >= logo.h as i32 {
                        continue;
                    }
                    let logo_row = (ly as usize) * logo.w;
                    for dx in 0..2 {
                        let fx = (cx * 2 + dx) as i32;
                        let lx = fx - origin_x;
                        if lx < 0 || lx >= logo.w as i32 {
                            continue;
                        }
                        let px = logo.pixels[logo_row + lx as usize];
                        if px.dp_cb > 0 {
                            let dp = f64::from(px.dp_cb);
                            sum_dp_cb += dp;
                            sum_cb_weighted += dp * f64::from(px.cb);
                        }
                        if px.dp_cr > 0 {
                            let dp = f64::from(px.dp_cr);
                            sum_dp_cr += dp;
                            sum_cr_weighted += dp * f64::from(px.cr);
                        }
                    }
                }

                if sum_dp_cb > 0.0 {
                    let avg_cb = sum_cb_weighted / sum_dp_cb;
                    let eff_dp = (sum_dp_cb * 0.25 * self.strength).min(MAX_EFFECTIVE_DP);
                    let out_yc = c8_to_yc48(u_plane.data[u_row + cx]);
                    let orig_yc = (out_yc * LOGO_MAX_DP - avg_cb * eff_dp) / (LOGO_MAX_DP - eff_dp);
                    u_plane.data[u_row + cx] = yc48_to_c8(orig_yc);
                }

                if sum_dp_cr > 0.0 {
                    let avg_cr = sum_cr_weighted / sum_dp_cr;
                    let eff_dp = (sum_dp_cr * 0.25 * self.strength).min(MAX_EFFECTIVE_DP);
                    let out_yc = c8_to_yc48(v_plane.data[v_row + cx]);
                    let orig_yc = (out_yc * LOGO_MAX_DP - avg_cr * eff_dp) / (LOGO_MAX_DP - eff_dp);
                    v_plane.data[v_row + cx] = yc48_to_c8(orig_yc);
                }
            }
        }

        Ok(())
    }
}

/// Limited-range 8-bit luma (`16..=235`) to AviUtl YC48 (`0..=4096`).
#[inline]
fn y8_to_yc48(y: u8) -> f64 {
    (f64::from(y) - 16.0) * (4096.0 / 219.0)
}

/// AviUtl YC48 (`0..=4096`) to limited-range 8-bit luma (`16..=235`).
#[inline]
fn yc48_to_y8(yc: f64) -> u8 {
    (yc * (219.0 / 4096.0) + 16.0).round().clamp(16.0, 235.0) as u8
}

/// Limited-range 8-bit chroma (`16..=240`, centered at `128`) to AviUtl YC48 (`-2048..=2048`).
#[inline]
fn c8_to_yc48(c: u8) -> f64 {
    (f64::from(c) - 128.0) * (4096.0 / 224.0)
}

/// AviUtl YC48 (`-2048..=2048`) to limited-range 8-bit chroma (`16..=240`, centered at `128`).
#[inline]
fn yc48_to_c8(yc: f64) -> u8 {
    (yc * (224.0 / 4096.0) + 128.0).round().clamp(16.0, 240.0) as u8
}

/// Parses an AviUtl `.lgd` (ver 0.1) or `.lgd2` (ver 0.2) binary blob and returns the entry at
/// `logo_index`.
///
/// Binary layout (per AviUtl `logo.h`):
/// - File header (36 bytes):
///   - `str[32]`: `"<Logo Data File ver 0.1>"` or `"<Logo Data File ver 0.2>"`, NUL-padded
///   - `logonum`: 4-byte **big-endian** `u32`
/// - Repeated `logonum` times:
///   - `LOGO_HEADER`:
///     - `name`: 32 bytes (v0.1) or 256 bytes (v0.2)
///     - `x, y, h, w, fi, fo, start, end`: eight little-endian `i16` values
///       (note that `h` precedes `w` in AviUtl's `LOGO_HEADER`)
///   - `w * h` × `LOGO_PIXEL` (12 bytes each, little-endian `i16`):
///     - `dp_y, y, dp_cb, cb, dp_cr, cr`
fn parse_lgd(data: &[u8], logo_index: usize) -> Result<LogoData, String> {
    if data.len() < FILE_HEADER_LEN {
        return Err("lgd: file shorter than 36-byte header".into());
    }

    let name_len = if &data[..24] == MAGIC_V1 && data[24..32].iter().all(|&b| b == 0) {
        NAME_LEN_V1
    } else if &data[..24] == MAGIC_V2 && data[24..32].iter().all(|&b| b == 0) {
        NAME_LEN_V2
    } else {
        return Err("lgd: unrecognized magic header (expected ver 0.1 or ver 0.2)".into());
    };

    let logo_num = u32::from_be_bytes([data[32], data[33], data[34], data[35]]) as usize;
    if logo_num == 0 {
        return Err("lgd: file contains 0 logos".into());
    }
    if logo_index >= logo_num {
        return Err(format!(
            "lgd: logo_index {logo_index} out of range (file has {logo_num} logos)"
        ));
    }

    let header_len = name_len + 16;
    let mut offset = FILE_HEADER_LEN;

    for idx in 0..=logo_index {
        let header_end = offset
            .checked_add(header_len)
            .ok_or_else(|| "lgd: offset overflow".to_string())?;
        if header_end > data.len() {
            return Err(format!("lgd: truncated header at logo {idx}"));
        }

        let meta = &data[offset + name_len..header_end];
        let x = i16::from_le_bytes([meta[0], meta[1]]);
        let y = i16::from_le_bytes([meta[2], meta[3]]);
        // AviUtl LOGO_HEADER stores height (h) before width (w).
        let h = i16::from_le_bytes([meta[4], meta[5]]);
        let w = i16::from_le_bytes([meta[6], meta[7]]);
        // meta[8..16] are fi, fo, start, end (unused for static frame delogo).

        if w < 0 || h < 0 {
            return Err(format!("lgd: negative dimensions ({w}x{h}) at logo {idx}"));
        }
        let w = w as usize;
        let h = h as usize;
        let pixel_count = w
            .checked_mul(h)
            .ok_or_else(|| "lgd: pixel count overflow".to_string())?;
        let pixel_bytes = pixel_count
            .checked_mul(PIXEL_BYTES)
            .ok_or_else(|| "lgd: pixel byte size overflow".to_string())?;
        let pixels_end = header_end
            .checked_add(pixel_bytes)
            .ok_or_else(|| "lgd: offset overflow".to_string())?;
        if pixels_end > data.len() {
            return Err(format!("lgd: truncated pixel data at logo {idx}"));
        }

        if idx == logo_index {
            let mut pixels = Vec::with_capacity(pixel_count);
            for chunk in data[header_end..pixels_end].as_chunks::<PIXEL_BYTES>().0 {
                pixels.push(LogoPixel {
                    dp_y: i16::from_le_bytes([chunk[0], chunk[1]]),
                    y: i16::from_le_bytes([chunk[2], chunk[3]]),
                    dp_cb: i16::from_le_bytes([chunk[4], chunk[5]]),
                    cb: i16::from_le_bytes([chunk[6], chunk[7]]),
                    dp_cr: i16::from_le_bytes([chunk[8], chunk[9]]),
                    cr: i16::from_le_bytes([chunk[10], chunk[11]]),
                });
            }
            return Ok(LogoData {
                x: i32::from(x),
                y: i32::from(y),
                w,
                h,
                pixels,
            });
        }

        offset = pixels_end;
    }

    unreachable!("loop covers 0..=logo_index")
}

/// Decodes standard Base64 (ignoring ASCII whitespace).
fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut padding = false;

    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            padding = true;
            continue;
        }
        if padding {
            return Err("base64: unexpected character after padding".into());
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("base64: invalid byte 0x{b:02x}")),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }

    if bits == 6 {
        return Err("base64: invalid trailing quantum".into());
    }
    Ok(out)
}

static CONFIG: OnceLock<Config> = OnceLock::new();

struct Delogo;

impl processor::Guest for Delogo {
    fn configure(settings: String) -> Result<(), String> {
        let config = Config::from_settings_json(&settings)?;
        CONFIG
            .set(config)
            .map_err(|_| "configured twice".to_string())
    }
}

impl api::Guest for Delogo {
    fn accepts(id: String) -> Vec<PixelFormat> {
        match id.as_str() {
            "delogo" => vec![PixelFormat::Yuv420p],
            _ => vec![],
        }
    }

    fn process(id: String, mut frame: Frame) -> Result<Frame, String> {
        match (id.as_str(), frame.format) {
            ("delogo", PixelFormat::Yuv420p) => {
                if let Some(config) = CONFIG.get() {
                    config.apply(&mut frame)?;
                }
                Ok(frame)
            }
            (id, format) => Err(format!("{id} does not take {format:?}")),
        }
    }
}

marin_plugin::processor::export_processor!(Delogo);

#[cfg(test)]
mod tests {
    use super::*;
    use marin_plugin::types::Plane;

    fn encode_base64(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
            let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 0x3f) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(n & 0x3f) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    struct TestLogo<'a> {
        name: &'a str,
        x: i16,
        y: i16,
        w: i16,
        h: i16,
        pixels: &'a [LogoPixel],
    }

    fn build_lgd_blob(v2: bool, logos: &[TestLogo<'_>]) -> Vec<u8> {
        let mut blob = Vec::new();
        let magic = if v2 { MAGIC_V2 } else { MAGIC_V1 };
        blob.extend_from_slice(magic);
        blob.extend_from_slice(&[0u8; 8]);
        blob.extend_from_slice(&(logos.len() as u32).to_be_bytes());

        let name_len = if v2 { NAME_LEN_V2 } else { NAME_LEN_V1 };
        for logo in logos {
            assert_eq!(logo.pixels.len(), (logo.w as usize) * (logo.h as usize));
            let mut name_buf = vec![0u8; name_len];
            let copy_len = logo.name.len().min(name_len - 1);
            name_buf[..copy_len].copy_from_slice(&logo.name.as_bytes()[..copy_len]);
            blob.extend_from_slice(&name_buf);

            // LOGO_HEADER: x, y, h, w, fi, fo, start, end
            for field in [logo.x, logo.y, logo.h, logo.w, 0i16, 0i16, 0i16, 0i16] {
                blob.extend_from_slice(&field.to_le_bytes());
            }
            for px in logo.pixels {
                for field in [px.dp_y, px.y, px.dp_cb, px.cb, px.dp_cr, px.cr] {
                    blob.extend_from_slice(&field.to_le_bytes());
                }
            }
        }
        blob
    }

    fn make_synthetic_frame(width: u32, height: u32) -> Frame {
        let w = width as usize;
        let h = height as usize;
        let cw = w / 2;
        let ch = h / 2;

        let mut y_data = vec![0u8; w * h];
        for row in 0..h {
            for col in 0..w {
                // Smooth limited-range gradient in [32, 210]
                y_data[row * w + col] = (32 + ((row * 3 + col * 5) % 178)) as u8;
            }
        }

        let mut u_data = vec![0u8; cw * ch];
        let mut v_data = vec![0u8; cw * ch];
        for row in 0..ch {
            for col in 0..cw {
                u_data[row * cw + col] = (48 + ((row * 7 + col * 3) % 160)) as u8;
                v_data[row * cw + col] = (48 + ((row * 5 + col * 11) % 160)) as u8;
            }
        }

        Frame {
            width,
            height,
            format: PixelFormat::Yuv420p,
            planes: vec![
                Plane {
                    data: y_data,
                    stride: width,
                },
                Plane {
                    data: u_data,
                    stride: width / 2,
                },
                Plane {
                    data: v_data,
                    stride: width / 2,
                },
            ],
        }
    }

    fn forward_blend_logo(frame: &mut Frame, logo: &LogoData, offset_x: i32, offset_y: i32) {
        let width = frame.width as usize;
        let height = frame.height as usize;
        let ox = logo.x + offset_x;
        let oy = logo.y + offset_y;

        // Forward blend Y
        let y_stride = frame.planes[0].stride as usize;
        for ly in 0..logo.h {
            let fy = oy + ly as i32;
            if fy < 0 || fy >= height as i32 {
                continue;
            }
            for lx in 0..logo.w {
                let fx = ox + lx as i32;
                if fx < 0 || fx >= width as i32 {
                    continue;
                }
                let px = logo.pixels[ly * logo.w + lx];
                if px.dp_y > 0 {
                    let dp = f64::from(px.dp_y);
                    let idx = (fy as usize) * y_stride + (fx as usize);
                    let orig = y8_to_yc48(frame.planes[0].data[idx]);
                    let blended = (orig * (LOGO_MAX_DP - dp) + f64::from(px.y) * dp) / LOGO_MAX_DP;
                    frame.planes[0].data[idx] = yc48_to_y8(blended);
                }
            }
        }

        // Forward blend U & V (2x2 average)
        let cw = width / 2;
        let ch = height / 2;
        let u_stride = frame.planes[1].stride as usize;
        let v_stride = frame.planes[2].stride as usize;
        for cy in 0..ch {
            for cx in 0..cw {
                let mut sum_dp_cb = 0.0;
                let mut sum_cb_w = 0.0;
                let mut sum_dp_cr = 0.0;
                let mut sum_cr_w = 0.0;
                for dy in 0..2 {
                    let ly = (cy * 2 + dy) as i32 - oy;
                    if ly < 0 || ly >= logo.h as i32 {
                        continue;
                    }
                    for dx in 0..2 {
                        let lx = (cx * 2 + dx) as i32 - ox;
                        if lx < 0 || lx >= logo.w as i32 {
                            continue;
                        }
                        let px = logo.pixels[(ly as usize) * logo.w + (lx as usize)];
                        if px.dp_cb > 0 {
                            let dp = f64::from(px.dp_cb);
                            sum_dp_cb += dp;
                            sum_cb_w += dp * f64::from(px.cb);
                        }
                        if px.dp_cr > 0 {
                            let dp = f64::from(px.dp_cr);
                            sum_dp_cr += dp;
                            sum_cr_w += dp * f64::from(px.cr);
                        }
                    }
                }
                if sum_dp_cb > 0.0 {
                    let avg_dp = sum_dp_cb * 0.25;
                    let avg_cb = sum_cb_w / sum_dp_cb;
                    let idx = cy * u_stride + cx;
                    let orig = c8_to_yc48(frame.planes[1].data[idx]);
                    let blended = (orig * (LOGO_MAX_DP - avg_dp) + avg_cb * avg_dp) / LOGO_MAX_DP;
                    frame.planes[1].data[idx] = yc48_to_c8(blended);
                }
                if sum_dp_cr > 0.0 {
                    let avg_dp = sum_dp_cr * 0.25;
                    let avg_cr = sum_cr_w / sum_dp_cr;
                    let idx = cy * v_stride + cx;
                    let orig = c8_to_yc48(frame.planes[2].data[idx]);
                    let blended = (orig * (LOGO_MAX_DP - avg_dp) + avg_cr * avg_dp) / LOGO_MAX_DP;
                    frame.planes[2].data[idx] = yc48_to_c8(blended);
                }
            }
        }
    }

    fn plane_psnr_and_max_err(a: &[u8], b: &[u8]) -> (f64, u8) {
        assert_eq!(a.len(), b.len());
        let mut mse = 0.0f64;
        let mut max_err = 0u8;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let diff = x.abs_diff(y);
            max_err = max_err.max(diff);
            mse += f64::from(diff) * f64::from(diff);
        }
        mse /= a.len() as f64;
        let psnr = if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0_f64 * 255.0 / mse).log10()
        };
        (psnr, max_err)
    }

    fn make_sample_logo_pixels(w: usize, h: usize) -> Vec<LogoPixel> {
        let mut pixels = Vec::with_capacity(w * h);
        for row in 0..h {
            for col in 0..w {
                // Semi-transparent white-ish / tinted station logo with softer border
                let on_edge = row == 0 || col == 0 || row + 1 == h || col + 1 == w;
                let dp = if on_edge { 180 } else { 350 };
                pixels.push(LogoPixel {
                    dp_y: dp,
                    y: 3800,
                    dp_cb: dp,
                    cb: -400,
                    dp_cr: dp,
                    cr: 320,
                });
            }
        }
        pixels
    }

    #[test]
    fn roundtrip_lgd_v1_recovers_clean_frame() {
        let pixels = make_sample_logo_pixels(20, 12);
        let blob = build_lgd_blob(
            false,
            &[TestLogo {
                name: "BS11",
                x: 16,
                y: 10,
                w: 20,
                h: 12,
                pixels: &pixels,
            }],
        );
        let b64 = encode_base64(&blob);

        let settings = serde_json::json!({
            "lgd_base64": b64,
            "logo_index": 0,
            "strength": 100,
            "offset_x": 0,
            "offset_y": 0
        })
        .to_string();

        let config = Config::from_settings_json(&settings).unwrap();
        let clean = make_synthetic_frame(64, 48);
        let mut frame = clean.clone();

        forward_blend_logo(&mut frame, config.logo.as_ref().unwrap(), 0, 0);
        // Sanity check that the logo actually altered the frame.
        assert_ne!(frame.planes[0].data, clean.planes[0].data);

        config.apply(&mut frame).unwrap();

        for (i, name) in ["Y", "U", "V"].iter().enumerate() {
            let (psnr, max_err) = plane_psnr_and_max_err(&clean.planes[i].data, &frame.planes[i].data);
            assert!(
                psnr >= 45.0,
                "{name} plane PSNR too low: {psnr:.2} dB (max_err={max_err})"
            );
            assert!(
                max_err <= 2,
                "{name} plane max error too high: {max_err} (psnr={psnr:.2} dB)"
            );
        }
    }

    #[test]
    fn roundtrip_lgd2_v2_second_logo_with_offset() {
        let dummy = make_sample_logo_pixels(4, 4);
        let target = make_sample_logo_pixels(16, 10);
        let blob = build_lgd_blob(
            true,
            &[
                TestLogo {
                    name: "Channel A",
                    x: 0,
                    y: 0,
                    w: 4,
                    h: 4,
                    pixels: &dummy,
                },
                TestLogo {
                    name: "TOKYO MX HD",
                    x: 10,
                    y: 8,
                    w: 16,
                    h: 10,
                    pixels: &target,
                },
            ],
        );
        let b64 = encode_base64(&blob);

        let settings = serde_json::json!({
            "lgd_base64": b64,
            "logo_index": 1,
            "strength": 100,
            "offset_x": 3,
            "offset_y": -1
        })
        .to_string();

        let config = Config::from_settings_json(&settings).unwrap();
        let clean = make_synthetic_frame(64, 48);
        let mut frame = clean.clone();

        forward_blend_logo(&mut frame, config.logo.as_ref().unwrap(), 3, -1);
        assert_ne!(frame.planes[0].data, clean.planes[0].data);

        config.apply(&mut frame).unwrap();

        for (i, name) in ["Y", "U", "V"].iter().enumerate() {
            let (psnr, max_err) = plane_psnr_and_max_err(&clean.planes[i].data, &frame.planes[i].data);
            assert!(
                psnr >= 45.0,
                "{name} plane PSNR too low: {psnr:.2} dB (max_err={max_err})"
            );
            assert!(
                max_err <= 2,
                "{name} plane max error too high: {max_err} (psnr={psnr:.2} dB)"
            );
        }
    }

    #[test]
    fn bounds_clipping_partially_outside_frame() {
        let pixels = make_sample_logo_pixels(16, 12);
        // Logo starts at (-6, -4) and another test at bottom-right corner
        let blob = build_lgd_blob(
            false,
            &[TestLogo {
                name: "Edge",
                x: -6,
                y: -4,
                w: 16,
                h: 12,
                pixels: &pixels,
            }],
        );
        let b64 = encode_base64(&blob);

        let settings = serde_json::json!({ "lgd_base64": b64 }).to_string();
        let config = Config::from_settings_json(&settings).unwrap();
        let clean = make_synthetic_frame(32, 24);
        let mut frame = clean.clone();

        forward_blend_logo(&mut frame, config.logo.as_ref().unwrap(), 0, 0);
        config.apply(&mut frame).unwrap();

        for (i, name) in ["Y", "U", "V"].iter().enumerate() {
            let (psnr, max_err) = plane_psnr_and_max_err(&clean.planes[i].data, &frame.planes[i].data);
            assert!(psnr >= 45.0, "{name} plane PSNR too low: {psnr:.2} dB");
            assert!(max_err <= 2, "{name} plane max error too high: {max_err}");
        }

        // Bottom-right overflow
        let settings_br = serde_json::json!({
            "lgd_base64": b64,
            "offset_x": 30,
            "offset_y": 22
        })
        .to_string();
        let config_br = Config::from_settings_json(&settings_br).unwrap();
        let mut frame_br = clean.clone();
        forward_blend_logo(&mut frame_br, config_br.logo.as_ref().unwrap(), 30, 22);
        config_br.apply(&mut frame_br).unwrap();
        for (i, name) in ["Y", "U", "V"].iter().enumerate() {
            let (psnr, max_err) =
                plane_psnr_and_max_err(&clean.planes[i].data, &frame_br.planes[i].data);
            assert!(psnr >= 45.0, "{name} plane PSNR too low: {psnr:.2} dB");
            assert!(max_err <= 2, "{name} plane max error too high: {max_err}");
        }
    }

    #[test]
    fn strength_zero_leaves_frame_unchanged() {
        let pixels = make_sample_logo_pixels(12, 8);
        let blob = build_lgd_blob(
            false,
            &[TestLogo {
                name: "NoOp",
                x: 4,
                y: 4,
                w: 12,
                h: 8,
                pixels: &pixels,
            }],
        );
        let settings = serde_json::json!({
            "lgd_base64": encode_base64(&blob),
            "strength": 0
        })
        .to_string();

        let config = Config::from_settings_json(&settings).unwrap();
        let original = make_synthetic_frame(32, 24);
        let mut frame = original.clone();
        config.apply(&mut frame).unwrap();

        for i in 0..3 {
            assert_eq!(frame.planes[i].data, original.planes[i].data);
        }
    }

    #[test]
    fn empty_lgd_base64_is_passthrough() {
        let config = Config::from_settings_json("{}").unwrap();
        let original = make_synthetic_frame(32, 24);
        let mut frame = original.clone();
        config.apply(&mut frame).unwrap();

        for i in 0..3 {
            assert_eq!(frame.planes[i].data, original.planes[i].data);
        }
    }

    #[test]
    fn guest_accepts_and_configure_and_process() {
        assert_eq!(
            <Delogo as api::Guest>::accepts("delogo".into()),
            vec![PixelFormat::Yuv420p]
        );
        assert!(<Delogo as api::Guest>::accepts("unknown".into()).is_empty());

        let pixels = make_sample_logo_pixels(12, 8);
        let blob = build_lgd_blob(
            false,
            &[TestLogo {
                name: "GuestTest",
                x: 8,
                y: 6,
                w: 12,
                h: 8,
                pixels: &pixels,
            }],
        );
        let settings = serde_json::json!({
            "lgd_base64": encode_base64(&blob)
        })
        .to_string();
        <Delogo as processor::Guest>::configure(settings).unwrap();

        let clean = make_synthetic_frame(32, 24);
        let mut frame = clean.clone();
        forward_blend_logo(&mut frame, CONFIG.get().unwrap().logo.as_ref().unwrap(), 0, 0);

        let processed = <Delogo as api::Guest>::process("delogo".into(), frame).unwrap();
        for i in 0..3 {
            let (psnr, max_err) =
                plane_psnr_and_max_err(&clean.planes[i].data, &processed.planes[i].data);
            assert!(psnr >= 45.0, "plane {i} PSNR {psnr:.2} dB");
            assert!(max_err <= 2, "plane {i} max_err {max_err}");
        }

        // Unsupported format returns error.
        let rgb_frame = Frame {
            width: 4,
            height: 4,
            format: PixelFormat::Rgb8,
            planes: vec![Plane {
                data: vec![0; 48],
                stride: 12,
            }],
        };
        assert!(<Delogo as api::Guest>::process("delogo".into(), rgb_frame).is_err());
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert!(decode_base64("!!!invalid!!!").is_err());
        assert!(parse_lgd(b"too short", 0).is_err());

        let mut bad_magic = vec![0u8; 36];
        bad_magic[..5].copy_from_slice(b"hello");
        assert!(parse_lgd(&bad_magic, 0).is_err());

        let pixels = make_sample_logo_pixels(4, 4);
        let blob = build_lgd_blob(
            false,
            &[TestLogo {
                name: "One",
                x: 0,
                y: 0,
                w: 4,
                h: 4,
                pixels: &pixels,
            }],
        );
        assert!(parse_lgd(&blob, 1).is_err());
    }
}
