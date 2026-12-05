//! YUV 4:2:0 to RGB8 with Lanczos3 chroma upsampling at MPEG-2 chroma siting.
//!
//! Siting: chroma sample `i` sits on luma column `2i` (left / co-sited) and between luma rows
//! `2j` and `2j + 1` (interstitial). The frame is upsampled as one progressive picture. For
//! interlaced 4:2:0 the chroma rows alternate fields, so a frame with motion between fields
//! gets some cross-field chroma blending; FFmpeg's own progressive conversion does the same.

use marin_core::{ColorInfo, ColorMatrix, ColorRange, Plane, VideoFrame};

use crate::{Error, Result, RgbImage};

const TAPS: usize = 6;

/// Per output sample: the six source indices (clamped at the edges) and their normalised weights.
struct Filter {
    idx: Vec<[usize; TAPS]>,
    weight: Vec<[f32; TAPS]>,
}

fn lanczos3(x: f32) -> f32 {
    if x == 0.0 {
        return 1.0;
    }
    if x.abs() >= 3.0 {
        return 0.0;
    }
    let px = std::f32::consts::PI * x;
    3.0 * px.sin() * (px / 3.0).sin() / (px * px)
}

/// `pos(d)` is output sample `d`'s position in source sample units.
fn upsample_filter(dst_len: usize, src_len: usize, pos: impl Fn(usize) -> f32) -> Filter {
    let mut idx = Vec::with_capacity(dst_len);
    let mut weight = Vec::with_capacity(dst_len);
    for d in 0..dst_len {
        let p = pos(d);
        let first = p.floor() as i64 - (TAPS as i64 / 2 - 1);
        let mut i = [0; TAPS];
        let mut w = [0.0; TAPS];
        for k in 0..TAPS {
            let s = first + k as i64;
            i[k] = s.clamp(0, src_len as i64 - 1) as usize;
            w[k] = lanczos3(p - s as f32);
        }
        let sum: f32 = w.iter().sum();
        w.iter_mut().for_each(|w| *w /= sum);
        idx.push(i);
        weight.push(w);
    }
    Filter { idx, weight }
}

/// RGB = y_gain * (Y - y_off) + chroma terms on (C - 128), already scaled to 0..255 output.
struct Coeffs {
    y_gain: f32,
    y_off: f32,
    rv: f32,
    gu: f32,
    gv: f32,
    bu: f32,
}

impl Coeffs {
    fn new(color: ColorInfo) -> Self {
        let (kr, kb) = match color.matrix {
            ColorMatrix::Bt709 => (0.2126, 0.0722),
            ColorMatrix::Bt601 => (0.299, 0.114),
        };
        let kg = 1.0 - kr - kb;
        let (y_gain, y_off, c_gain) = match color.range {
            ColorRange::Limited => (255.0 / 219.0, 16.0, 255.0 / 224.0),
            ColorRange::Full => (1.0, 0.0, 1.0),
        };
        Coeffs {
            y_gain,
            y_off,
            rv: c_gain * 2.0 * (1.0 - kr),
            gu: -c_gain * 2.0 * kb * (1.0 - kb) / kg,
            gv: -c_gain * 2.0 * kr * (1.0 - kr) / kg,
            bu: c_gain * 2.0 * (1.0 - kb),
        }
    }
}

fn check_plane(p: &Plane, w: usize, h: usize, what: &'static str) -> Result<()> {
    if p.stride < w || p.data.len() < p.stride * (h - 1) + w {
        return Err(Error::Invalid(what));
    }
    Ok(())
}

/// Horizontal pass over one chroma plane: `ch` rows of `w` floats, centred on zero.
fn upsample_rows(p: &Plane, ch: usize, w: usize, f: &Filter) -> Vec<f32> {
    let mut out = vec![0.0; w * ch];
    for (y, row) in out.chunks_exact_mut(w).enumerate() {
        let src = &p.data[y * p.stride..];
        for (x, o) in row.iter_mut().enumerate() {
            let (i, wt) = (&f.idx[x], &f.weight[x]);
            *o = (0..TAPS).map(|k| wt[k] * src[i[k]] as f32).sum::<f32>() - 128.0;
        }
    }
    out
}

fn vertical(rows: &[f32], w: usize, i: &[usize; TAPS], wt: &[f32; TAPS], out: &mut [f32]) {
    out.fill(0.0);
    for k in 0..TAPS {
        let src = &rows[i[k] * w..][..w];
        out.iter_mut().zip(src).for_each(|(o, s)| *o += wt[k] * s);
    }
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 255.0) + 0.5) as u8
}

/// Converts a planar 4:2:0 frame to RGB8 at its coded size, using the frame's matrix and range.
pub fn yuv_to_rgb(frame: &VideoFrame) -> Result<RgbImage> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w == 0 || h == 0 {
        return Err(Error::Invalid("zero size"));
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let [yp, up, vp] = &frame.planes;
    check_plane(yp, w, h, "luma plane too small")?;
    check_plane(up, cw, ch, "U plane too small")?;
    check_plane(vp, cw, ch, "V plane too small")?;

    let hf = upsample_filter(w, cw, |x| x as f32 / 2.0);
    let vf = upsample_filter(h, ch, |y| (y as f32 - 0.5) / 2.0);
    let (u_rows, v_rows) = (upsample_rows(up, ch, w, &hf), upsample_rows(vp, ch, w, &hf));
    let c = Coeffs::new(frame.color);

    let mut data = vec![0u8; w * h * 3];
    let (mut u, mut v) = (vec![0.0f32; w], vec![0.0f32; w]);
    for (y, out) in data.chunks_exact_mut(w * 3).enumerate() {
        vertical(&u_rows, w, &vf.idx[y], &vf.weight[y], &mut u);
        vertical(&v_rows, w, &vf.idx[y], &vf.weight[y], &mut v);
        let luma = &yp.data[y * yp.stride..][..w];
        for (x, px) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let l = c.y_gain * (luma[x] as f32 - c.y_off);
            px[0] = to_u8(l + c.rv * v[x]);
            px[1] = to_u8(l + c.gu * u[x] + c.gv * v[x]);
            px[2] = to_u8(l + c.bu * u[x]);
        }
    }
    Ok(RgbImage {
        width: frame.width,
        height: frame.height,
        data,
    })
}
