//! `--bars <file.ts>`: renders the file's first frame offscreen with the video shader under every
//! matrix and range, reads it back, and compares flat areas with yuvutils' conversion.

use std::ffi::c_void;
use std::fs::File;
use std::process::ExitCode;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use marin_core::{ColorInfo, ColorMatrix, ColorRange, VideoFrame};
use objc2_metal::{MTLCommandBuffer, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSize, MTLTexture, MTLTextureUsage};
use yuvutils_rs::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

use crate::render::Renderer;

const LIMIT: u8 = 2;

pub fn check(path: &str) -> ExitCode {
    let input = File::open(path).expect("open input");
    let frame = marin_media::decode_first_frame(input, Arc::new(AtomicBool::new(false)))
        .expect("decode")
        .expect("a frame");
    let mut renderer = Renderer::new().expect("Metal");
    let mut ok = true;
    for matrix in [ColorMatrix::Bt709, ColorMatrix::Bt601] {
        for range in [ColorRange::Limited, ColorRange::Full] {
            let frame = VideoFrame { color: ColorInfo { matrix, range }, ..frame.clone() };
            let (max, mean, samples) = compare(&mut renderer, &frame);
            let pass = max <= LIMIT;
            ok &= pass;
            println!(
                "bars: {matrix:?} {range:?} max_diff={max} mean_diff={mean:.3} flat_samples={samples} {}",
                if pass { "pass" } else { "FAIL" }
            );
        }
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Largest and mean per-channel difference over pixels whose 9x9 neighbourhood is one colour in
/// the reference, so chroma upsampling and scaling at edges do not count.
fn compare(renderer: &mut Renderer, frame: &VideoFrame) -> (u8, f64, usize) {
    let reference = reference(frame);
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (dw, dh) = (frame.display_width() as usize, h);
    renderer.upload(frame);
    let target = renderer.texture(
        MTLPixelFormat::BGRA8Unorm,
        dw as u32,
        dh as u32,
        MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
    );
    let buffer = renderer.encode(&target);
    buffer.commit();
    buffer.waitUntilCompleted();
    let mut shown = vec![0u8; dw * dh * 4];
    let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: dw, height: dh, depth: 1 } };
    let bytes = NonNull::new(shown.as_mut_ptr().cast::<c_void>()).expect("buffer");
    unsafe { target.getBytes_bytesPerRow_fromRegion_mipmapLevel(bytes, dw * 4, region, 0) };

    let px = |x: usize, y: usize| &reference[(y * w + x) * 4..][..3];
    let flat = |x: usize, y: usize| {
        let c = px(x, y);
        [(-4i64, 0i64), (4, 0), (0, -4), (0, 4), (-4, -4), (4, 4), (-4, 4), (4, -4)]
            .iter()
            .all(|&(dx, dy)| px((x as i64 + dx) as usize, (y as i64 + dy) as usize) == c)
    };
    let (mut max, mut sum, mut n) = (0u8, 0u64, 0usize);
    for sy in (8..dh - 8).step_by(3) {
        for sx in (8..dw - 8).step_by(3) {
            let x = (sx * w / dw).clamp(4, w - 5);
            let y = sy.clamp(4, h - 5);
            if !flat(x, y) {
                continue;
            }
            let got = &shown[(sy * dw + sx) * 4..][..3];
            for (a, b) in got.iter().zip(px(x, y)) {
                let d = a.abs_diff(*b);
                max = max.max(d);
                sum += d as u64;
            }
            n += 1;
        }
    }
    (max, sum as f64 / (n * 3).max(1) as f64, n)
}

fn reference(frame: &VideoFrame) -> Vec<u8> {
    let [y, u, v] = &frame.planes;
    let planar = YuvPlanarImage {
        y_plane: &y.data,
        y_stride: y.stride as u32,
        u_plane: &u.data,
        u_stride: u.stride as u32,
        v_plane: &v.data,
        v_stride: v.stride as u32,
        width: frame.width,
        height: frame.height,
    };
    let range = match frame.color.range {
        ColorRange::Limited => YuvRange::Limited,
        ColorRange::Full => YuvRange::Full,
    };
    let matrix = match frame.color.matrix {
        ColorMatrix::Bt709 => YuvStandardMatrix::Bt709,
        ColorMatrix::Bt601 => YuvStandardMatrix::Bt601,
    };
    let mut bgra = vec![0u8; frame.width as usize * frame.height as usize * 4];
    yuvutils_rs::yuv420_to_bgra(&planar, &mut bgra, frame.width * 4, range, matrix).expect("planes cover the frame");
    bgra
}
