//! Capture image pipeline: decoded YUV frame to a display-size RGB still, written as PNG or JPEG.
//!
//! Stages run in a fixed order and each is public, so callers can insert their own:
//! YUV filters such as delogo (mutate the [`VideoFrame`] first) → [`yuv_to_rgb`] → [`crop`] →
//! [`resize`] → [`encode_png`] / [`encode_jpeg`]. [`render`] runs the middle three.
//! No FFmpeg here, so the stages stay testable without the media stack.

mod color;
mod encode;

pub use color::yuv_to_rgb;
pub use encode::{ExifTime, MARIN_KEYWORD, encode_jpeg, encode_png};

use std::fmt;

use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image, images::ImageRef,
};
use marin_core::VideoFrame;

/// Tightly packed RGB8, row-major, `data.len() == width * height * 3`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// A rectangle in source pixels (before the SAR stretch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderOptions {
    pub crop: Option<Rect>,
    /// Output size. `None` means the display size of the (cropped) picture: width stretched by SAR.
    pub size: Option<(u32, u32)>,
}

#[derive(Debug)]
pub enum Error {
    /// Bad input: plane sizes or strides that do not fit the frame, or an image too large for JPEG.
    Invalid(&'static str),
    CropOutOfBounds {
        rect: Rect,
        width: u32,
        height: u32,
    },
    Resize(String),
    Png(png::EncodingError),
    Jpeg(jpeg_encoder::EncodingError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Invalid(why) => write!(f, "invalid input: {why}"),
            Error::CropOutOfBounds {
                rect,
                width,
                height,
            } => write!(f, "crop {rect:?} is outside {width}x{height}"),
            Error::Resize(e) => write!(f, "resize: {e}"),
            Error::Png(e) => write!(f, "png: {e}"),
            Error::Jpeg(e) => write!(f, "jpeg: {e}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// YUV to RGB, then optional crop, then Lanczos3 resize to `opts.size` or the display size.
pub fn render(frame: &VideoFrame, opts: &RenderOptions) -> Result<RgbImage> {
    let mut img = yuv_to_rgb(frame)?;
    if let Some(rect) = opts.crop {
        img = crop(&img, rect)?;
    }
    let (sar_n, sar_d) = (frame.sar.0.max(1) as u64, frame.sar.1.max(1) as u64);
    let display = (
        ((img.width as u64 * sar_n + sar_d / 2) / sar_d) as u32,
        img.height,
    );
    let (w, h) = opts.size.unwrap_or(display);
    if (w, h) == (img.width, img.height) {
        Ok(img)
    } else {
        resize(&img, w, h)
    }
}

pub fn crop(img: &RgbImage, rect: Rect) -> Result<RgbImage> {
    let fits = rect.width > 0
        && rect.height > 0
        && rect
            .x
            .checked_add(rect.width)
            .is_some_and(|r| r <= img.width)
        && rect
            .y
            .checked_add(rect.height)
            .is_some_and(|b| b <= img.height);
    if !fits {
        return Err(Error::CropOutOfBounds {
            rect,
            width: img.width,
            height: img.height,
        });
    }
    let row = img.width as usize * 3;
    let (x0, len) = (rect.x as usize * 3, rect.width as usize * 3);
    let mut data = Vec::with_capacity(len * rect.height as usize);
    for y in rect.y as usize..(rect.y + rect.height) as usize {
        data.extend_from_slice(&img.data[y * row + x0..][..len]);
    }
    Ok(RgbImage {
        width: rect.width,
        height: rect.height,
        data,
    })
}

/// Lanczos3 resize on the gamma-encoded values, as FFmpeg's swscale does.
pub fn resize(img: &RgbImage, width: u32, height: u32) -> Result<RgbImage> {
    let err = |e: &dyn fmt::Display| Error::Resize(e.to_string());
    let src =
        ImageRef::new(img.width, img.height, &img.data, PixelType::U8x3).map_err(|e| err(&e))?;
    let mut dst = Image::new(width, height, PixelType::U8x3);
    let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    Resizer::new()
        .resize(&src, &mut dst, &opts)
        .map_err(|e| err(&e))?;
    Ok(RgbImage {
        width,
        height,
        data: dst.into_vec(),
    })
}
