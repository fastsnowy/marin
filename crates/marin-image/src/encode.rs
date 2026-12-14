use jpeg_encoder::{ColorType, SamplingFactor};

use crate::{Error, Result, RgbImage};

/// iTXt keyword that carries the caller's capture metadata (a JSON string).
pub const MARIN_KEYWORD: &str = "marin";

/// When a JPEG's picture was taken, written as EXIF `DateTimeOriginal` and `OffsetTimeOriginal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExifTime<'a> {
    /// Local time as `YYYY:MM:DD HH:MM:SS`.
    pub local: &'a str,
    /// The local time's UTC offset as `+09:00`.
    pub offset: &'a str,
}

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

/// Baseline JPEG at `quality` (1..=100), always 4:4:4 so chroma edges survive. `metadata_json` is
/// written verbatim as a COM segment, the JPEG counterpart of the PNG iTXt chunk; `taken`, when
/// given, goes into an EXIF APP1 segment so photo viewers show it as the date taken.
pub fn encode_jpeg(
    img: &RgbImage,
    quality: u8,
    metadata_json: &str,
    taken: Option<ExifTime<'_>>,
) -> Result<Vec<u8>> {
    let (w, h) = (u16::try_from(img.width), u16::try_from(img.height));
    let (Ok(w), Ok(h)) = (w, h) else {
        return Err(Error::Invalid("JPEG is limited to 65535 pixels per side"));
    };
    let mut out = Vec::new();
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
    enc.set_sampling_factor(SamplingFactor::R_4_4_4);
    if let Some(taken) = taken {
        enc.add_exif_metadata(&exif(taken)?).map_err(Error::Jpeg)?;
    }
    enc.encode(&img.data, w, h, ColorType::Rgb)
        .map_err(Error::Jpeg)?;
    insert_comment(&mut out, metadata_json.as_bytes())?;
    Ok(out)
}

/// A big-endian TIFF block with IFD0 pointing to an Exif IFD that holds `ExifVersion`,
/// `DateTimeOriginal` and `OffsetTimeOriginal`.
fn exif(taken: ExifTime<'_>) -> Result<Vec<u8>> {
    if taken.local.len() != 19 || taken.offset.len() != 6 {
        return Err(Error::Invalid(
            "EXIF time must be YYYY:MM:DD HH:MM:SS and +HH:MM",
        ));
    }
    const ASCII: u16 = 2;
    const LONG: u16 = 4;
    const UNDEFINED: u16 = 7;
    const EXIF_IFD: u32 = 8 + 18;
    // Header (8) + IFD0 with 1 entry (18) + Exif IFD with 3 entries (42).
    const DATA: u32 = EXIF_IFD + 42;
    let entry = |out: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: [u8; 4]| {
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&value);
    };
    let mut out = b"MM\0\x2A".to_vec();
    out.extend_from_slice(&8u32.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    entry(&mut out, 0x8769, LONG, 1, EXIF_IFD.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&3u16.to_be_bytes());
    entry(&mut out, 0x9000, UNDEFINED, 4, *b"0232");
    entry(&mut out, 0x9003, ASCII, 20, DATA.to_be_bytes());
    entry(&mut out, 0x9011, ASCII, 7, (DATA + 20).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(taken.local.as_bytes());
    out.push(0);
    out.extend_from_slice(taken.offset.as_bytes());
    out.push(0);
    Ok(out)
}

/// Puts a COM segment after the APPn segments (JFIF, EXIF), which readers expect right after SOI.
fn insert_comment(jpeg: &mut Vec<u8>, text: &[u8]) -> Result<()> {
    let mut at = 2;
    while jpeg.get(at) == Some(&0xFF) && jpeg.get(at + 1).is_some_and(|m| (0xE0..=0xEF).contains(m))
    {
        let len = jpeg
            .get(at + 2..at + 4)
            .ok_or(Error::Invalid("truncated JPEG segment"))?;
        at += 2 + usize::from(u16::from_be_bytes([len[0], len[1]]));
    }
    // The length counts its own two bytes.
    let len = u16::try_from(text.len() + 2)
        .map_err(|_| Error::Invalid("JPEG comment is limited to 65533 bytes"))?;
    let mut segment = vec![0xFF, 0xFE];
    segment.extend_from_slice(&len.to_be_bytes());
    segment.extend_from_slice(text);
    jpeg.splice(at..at, segment);
    Ok(())
}
