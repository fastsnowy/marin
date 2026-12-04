use jpeg_encoder::{ColorType, SamplingFactor};

use crate::{Error, Result, RgbImage};

/// iTXt keyword that carries the caller's capture metadata (a JSON string).
pub const MARIN_KEYWORD: &str = "marin";

/// Lossless PNG with one uncompressed iTXt chunk `marin` holding `metadata_json` verbatim.
pub fn encode_png(img: &RgbImage, metadata_json: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, img.width, img.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    enc.add_itxt_chunk(MARIN_KEYWORD.to_owned(), metadata_json.to_owned())
        .map_err(Error::Png)?;
    let mut writer = enc.write_header().map_err(Error::Png)?;
    writer.write_image_data(&img.data).map_err(Error::Png)?;
    writer.finish().map_err(Error::Png)?;
    Ok(out)
}

/// Baseline JPEG at `quality` (1..=100), always 4:4:4 so chroma edges survive.
pub fn encode_jpeg(img: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let (w, h) = (u16::try_from(img.width), u16::try_from(img.height));
    let (Ok(w), Ok(h)) = (w, h) else {
        return Err(Error::Invalid("JPEG is limited to 65535 pixels per side"));
    };
    let mut out = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
    enc.set_sampling_factor(SamplingFactor::R_4_4_4);
    enc.encode(&img.data, w, h, ColorType::Rgb)
        .map_err(Error::Jpeg)?;
    Ok(out)
}
