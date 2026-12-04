//! Turning decoded frames into GPUI images, and fitting them into a box.

use std::sync::Arc;

use gpui::{Bounds, Pixels, RenderImage, point, size};
use marin_core::{ColorMatrix, ColorRange, Pts90k, VideoFrame};
use yuvutils_rs::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

/// A frame ready to draw: BGRA pixels in a GPUI image, the display aspect ratio, and the PTS of
/// the frame it came from.
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub aspect: f32,
    pub pts: Pts90k,
}

/// Converts on the calling thread: the video thread for playback, so the UI thread only uploads.
pub fn picture_of(frame: &VideoFrame) -> Picture {
    let (w, h) = (frame.width, frame.height);
    let [y, u, v] = &frame.planes;
    let planar = YuvPlanarImage {
        y_plane: &y.data,
        y_stride: y.stride as u32,
        u_plane: &u.data,
        u_stride: u.stride as u32,
        v_plane: &v.data,
        v_stride: v.stride as u32,
        width: w,
        height: h,
    };
    let range = match frame.color.range {
        ColorRange::Limited => YuvRange::Limited,
        ColorRange::Full => YuvRange::Full,
    };
    let matrix = match frame.color.matrix {
        ColorMatrix::Bt709 => YuvStandardMatrix::Bt709,
        ColorMatrix::Bt601 => YuvStandardMatrix::Bt601,
    };
    let mut bgra = vec![0u8; w as usize * h as usize * 4];
    yuvutils_rs::yuv420_to_bgra(&planar, &mut bgra, w * 4, range, matrix).expect("planes cover the frame");
    let buffer = image::RgbaImage::from_raw(w, h, bgra).expect("buffer is w*h*4 bytes");
    Picture { image: Arc::new(RenderImage::new([image::Frame::new(buffer)])), aspect: frame.display_width() as f32 / h as f32, pts: frame.pts }
}

/// The largest rectangle of `aspect` (width / height) centred in `bounds`.
pub fn fit(bounds: Bounds<Pixels>, aspect: f32) -> Bounds<Pixels> {
    let (bw, bh) = (bounds.size.width, bounds.size.height);
    let fitted = if bw / bh > aspect { size(bh * aspect, bh) } else { size(bw, bw / aspect) };
    Bounds { origin: bounds.origin + point((bw - fitted.width) / 2., (bh - fitted.height) / 2.), size: fitted }
}
