//! Writing a captured frame: 1920x1080 PNG or JPEG with the capture metadata as JSON, and the
//! clipboard copy.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use marin_caption::Screen;
use marin_core::{Pts90k, VideoFrame};
use marin_image::{RenderOptions, RgbImage};
use serde_json::json;

use crate::Error;
use crate::caption::burn_caption;
use crate::template::NameTemplate;

/// Output dimensions for a saved or copied capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputSize {
    /// 1920x1080, broadcast HD at square pixels.
    #[default]
    Fhd,
    /// 1280x720.
    Hd,
    /// 3840x2160.
    Uhd,
    /// The source frame's display size (width stretched by SAR).
    Source,
}

impl OutputSize {
    pub fn dimensions(self) -> Option<(u32, u32)> {
        match self {
            OutputSize::Fhd => Some((1920, 1080)),
            OutputSize::Hd => Some((1280, 720)),
            OutputSize::Uhd => Some((3840, 2160)),
            OutputSize::Source => None,
        }
    }
}

/// Default JPEG quality. High enough that line art shows no ringing at 1:1.
pub const DEFAULT_JPEG_QUALITY: u8 = 95;
pub const MIN_JPEG_QUALITY: u8 = 50;
pub const MAX_JPEG_QUALITY: u8 = 100;

/// Options controlling how a capture is rendered, encoded, and named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveOptions {
    pub format: Format,
    /// JPEG quality in `50..=100` (clamped when encoding).
    pub jpeg_quality: u8,
    pub size: OutputSize,
    pub template: NameTemplate,
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self {
            format: Format::Png,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            size: OutputSize::Fhd,
            template: NameTemplate::default(),
        }
    }
}

/// The file format of a saved capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// Lossless, with the capture metadata in an iTXt chunk.
    #[default]
    Png,
    /// Smaller files at quality 95 (4:4:4), with the capture metadata in a COM segment and the
    /// broadcast time as EXIF `DateTimeOriginal`.
    Jpeg,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
        }
    }
}

/// What is known about a capture besides its pixels.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    /// The series, once a metadata source (しょぼいカレンダー, an enricher plugin) knows it.
    pub work: Option<String>,
    /// Episode number or name, such as "9" or "SP".
    pub episode: Option<String>,
    /// The episode title, such as "霧の夜に".
    pub subtitle: Option<String>,
    pub tags: Vec<String>,
    /// Free-form facts enrichers add, keyed by a name they choose.
    pub extra: BTreeMap<String, String>,
    pub program: Option<String>,
    pub service: Option<String>,
    /// Where the stream came from: a file path or a Mirakurun stream URL.
    pub source: String,
    /// From the stream's TOT, when it has one.
    pub broadcast_time: Option<Timestamp>,
}

impl Meta {
    /// The folder and file name prefix: the work, else the program, else the service.
    pub(crate) fn title(&self) -> String {
        let title = [&self.work, &self.program, &self.service]
            .into_iter()
            .flatten()
            .map(|t| sanitize(t))
            .find(|t| !t.is_empty());
        title.unwrap_or_else(|| "marin".into())
    }
}

pub struct Saved {
    pub path: PathBuf,
    pub image: RgbImage,
    /// The metadata as written.
    pub meta: Meta,
}

/// `~/Pictures/marin`.
pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .unwrap_or_default();
    PathBuf::from(home).join("Pictures").join("marin")
}

/// Broadcast times are JST by definition (ARIB TOT), so names use JST wherever marin runs.
fn jst() -> TimeZone {
    TimeZone::fixed(Offset::constant(9))
}

/// Renders the relative output path using `template`. The time is the broadcast time when known,
/// else `captured`.
pub fn file_name(
    meta: &Meta,
    pts: Pts90k,
    captured: Timestamp,
    format: Format,
    template: &NameTemplate,
) -> PathBuf {
    template.render(meta, pts, captured, format)
}

/// Renders `frame` at 1920x1080 through marin-image and writes it under `dir` as a PNG whose
/// iTXt chunk `marin` holds the metadata as JSON.
pub fn save(frame: &VideoFrame, meta: &Meta, dir: &Path) -> Result<Saved, Error> {
    save_with(frame, meta, dir, &SaveOptions::default())
}

/// [`save`] with options: the frame is converted to RGB and resized according to `options.size`,
/// then written in `options.format` at the path from `options.template`.
pub fn save_with(frame: &VideoFrame, meta: &Meta, dir: &Path, options: &SaveOptions) -> Result<Saved, Error> {
    let image = render_with(frame, options)?;
    let captured = Timestamp::now();
    let rel = file_name(
        meta,
        frame.pts,
        captured,
        options.format,
        &options.template,
    );
    let out = Output {
        frame,
        options,
        captured,
    };
    out.save(dir, &rel, meta.clone(), image, false)
}

/// Tag added to the metadata of a capture with a caption burned in, so libraries such as Eagle
/// can filter captioned captures.
pub const CAPTION_TAG: &str = "字幕";
/// The default [`CaptionBurnOptions::suffix`].
pub const DEFAULT_CAPTION_SUFFIX: &str = "_sub";

/// Whether a capture is written with the caption that was on screen burned in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptionBurnMode {
    /// The clean picture only.
    #[default]
    None,
    /// The picture with the caption burned in, or the clean picture when none was shown.
    Burned,
    /// Both the clean picture and, when a caption was shown, a second one with it burned in.
    Both,
}

/// How [`save_with_caption`] treats the caption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionBurnOptions {
    pub mode: CaptionBurnMode,
    /// The font family for caption text; `None` uses the OS broadcast-style default.
    pub font_family: Option<String>,
    /// Suffix inserted before the extension for the captioned variant in `Both` mode (default: `"_sub"`).
    pub suffix: String,
}

impl Default for CaptionBurnOptions {
    fn default() -> Self {
        Self {
            mode: CaptionBurnMode::None,
            font_family: None,
            suffix: DEFAULT_CAPTION_SUFFIX.into(),
        }
    }
}

impl CaptionBurnOptions {
    /// The suffix as a file name fragment; never empty, so the two files of `Both` never collide.
    fn file_suffix(&self) -> String {
        let suffix = sanitize(&self.suffix);
        if suffix.is_empty() {
            DEFAULT_CAPTION_SUFFIX.into()
        } else {
            suffix
        }
    }
}

/// What a caption-aware save writes: the clean image, plus whether and where the burned
/// variant goes.
enum Plan<'a> {
    Clean,
    Burned(&'a Screen),
    Both(&'a Screen),
}

impl<'a> Plan<'a> {
    fn new(caption: Option<&'a Screen>, mode: CaptionBurnMode) -> Self {
        match (mode, caption.filter(|s| !s.runs.is_empty())) {
            (CaptionBurnMode::None, _) | (_, None) => Plan::Clean,
            (CaptionBurnMode::Burned, Some(s)) => Plan::Burned(s),
            (CaptionBurnMode::Both, Some(s)) => Plan::Both(s),
        }
    }
}

/// [`save_with`] with the caption that was on screen (such as [`crate::Session::caption_at`]):
/// the render runs once, then by `burn.mode`
/// - `None`, or no caption shown: the clean image at the template's path;
/// - `Burned`: the image with the caption burned in on top of the processed picture, as a TV
///   draws captions over the broadcast, at the template's path;
/// - `Both`: the clean image at the template's path and the captioned one next to it with
///   `burn.suffix` before the extension (`foo.png` and `foo_sub.png`).
///
/// A captioned file records `"caption": true` in its metadata and carries [`CAPTION_TAG`] in
/// its tags.
pub fn save_with_caption(
    frame: &VideoFrame,
    meta: &Meta,
    dir: &Path,
    options: &SaveOptions,
    caption: Option<&Screen>,
    burn: &CaptionBurnOptions,
) -> Result<Vec<Saved>, Error> {
    let (captured, variants) = render_variants(frame, meta, options, caption, burn)?;
    let out = Output {
        frame,
        options,
        captured,
    };
    variants
        .into_iter()
        .map(|variant| out.save(dir, &variant.rel, variant.meta, variant.image, variant.captioned))
        .collect()
}

struct Variant {
    rel: PathBuf,
    meta: Meta,
    image: RgbImage,
    captioned: bool,
}

fn render_variants(
    frame: &VideoFrame,
    meta: &Meta,
    options: &SaveOptions,
    caption: Option<&Screen>,
    burn: &CaptionBurnOptions,
) -> Result<(Timestamp, Vec<Variant>), Error> {
    let image = render_with(frame, options)?;
    let captured = Timestamp::now();
    let rel = file_name(
        meta,
        frame.pts,
        captured,
        options.format,
        &options.template,
    );
    let font = burn.font_family.as_deref();
    let captioned_meta = || {
        let mut m = meta.clone();
        tag_captioned(&mut m);
        m
    };
    let variants = match Plan::new(caption, burn.mode) {
        Plan::Clean => vec![Variant { rel, meta: meta.clone(), image, captioned: false }],
        Plan::Burned(screen) => {
            let mut image = image;
            burn_caption(&mut image, screen, font);
            vec![Variant { rel, meta: captioned_meta(), image, captioned: true }]
        }
        Plan::Both(screen) => {
            let mut burned = image.clone();
            burn_caption(&mut burned, screen, font);
            let sub_rel = with_suffix(&rel, &burn.file_suffix(), options.format.extension());
            vec![
                Variant { rel, meta: meta.clone(), image, captioned: false },
                Variant { rel: sub_rel, meta: captioned_meta(), image: burned, captioned: true },
            ]
        }
    };
    Ok((captured, variants))
}

/// [`render_with`], then `caption` burned on top in `font_family`, the way a TV draws captions
/// over the broadcast picture.
pub fn render_with_caption(
    frame: &VideoFrame,
    options: &SaveOptions,
    caption: Option<&Screen>,
    font_family: Option<&str>,
) -> Result<RgbImage, Error> {
    let mut image = render_with(frame, options)?;
    if let Some(screen) = caption {
        burn_caption(&mut image, screen, font_family);
    }
    Ok(image)
}

/// What a save of a frame would write, kept in memory.
#[derive(Debug, Clone)]
pub struct Encoded {
    /// The file's bytes, with the metadata a save writes.
    pub data: Vec<u8>,
    /// The file name the save would use, without its folder.
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Whether an ARIB caption was burned into this image.
    pub captioned: bool,
}

/// [`render_with_caption`], encoded as [`save_with_caption`] would write it, without writing it.
pub fn encode_with_caption(
    frame: &VideoFrame,
    meta: &Meta,
    options: &SaveOptions,
    caption: Option<&Screen>,
    font_family: Option<&str>,
) -> Result<Encoded, Error> {
    let burn = CaptionBurnOptions {
        mode: if caption.is_some() { CaptionBurnMode::Burned } else { CaptionBurnMode::None },
        font_family: font_family.map(str::to_owned),
        ..Default::default()
    };
    let encoded = encode_all_with_caption(frame, meta, options, caption, &burn)?;
    Ok(encoded.into_iter().next().expect("encode_all_with_caption returns at least one variant"))
}

/// Encodes one or two variants (`None`, `Burned`, or `Both`) as [`save_with_caption`] would write
/// them, without writing to the capture folder.
pub fn encode_all_with_caption(
    frame: &VideoFrame,
    meta: &Meta,
    options: &SaveOptions,
    caption: Option<&Screen>,
    burn: &CaptionBurnOptions,
) -> Result<Vec<Encoded>, Error> {
    let (captured, variants) = render_variants(frame, meta, options, caption, burn)?;
    let out = Output { frame, options, captured };
    variants
        .into_iter()
        .map(|variant| {
            let data = out.encode(&variant.meta, &variant.image, variant.captioned)?;
            let name = variant
                .rel
                .file_name()
                .map_or_else(|| format!("capture.{}", options.format.extension()), |n| n.to_string_lossy().into_owned());
            Ok(Encoded { data, name, width: variant.image.width, height: variant.image.height, captioned: variant.captioned })
        })
        .collect()
}

/// `path` with `suffix` inserted before `.ext`.
fn with_suffix(path: &Path, suffix: &str, ext: &str) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("capture");
    let stem = name.strip_suffix(&format!(".{ext}")).unwrap_or(name);
    path.with_file_name(format!("{stem}{suffix}.{ext}"))
}

/// What every file of one capture shares: the frame, the options and the time.
struct Output<'a> {
    frame: &'a VideoFrame,
    options: &'a SaveOptions,
    captured: Timestamp,
}

impl Output<'_> {
    /// Writes one image at `dir/rel`.
    fn save(&self, dir: &Path, rel: &Path, meta: Meta, image: RgbImage, captioned: bool) -> Result<Saved, Error> {
        let path = std::path::absolute(dir.join(rel)).map_err(Error::Io)?;
        let data = self.encode(&meta, &image, captioned)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(Error::Io)?;
        }
        std::fs::write(&path, &data).map_err(Error::Io)?;
        Ok(Saved { path, image, meta })
    }

    /// The file bytes in `options.format`, carrying the metadata as JSON: a PNG iTXt chunk or a
    /// JPEG COM segment.
    fn encode(&self, meta: &Meta, image: &RgbImage, captioned: bool) -> Result<Vec<u8>, Error> {
        let frame = self.frame;
        let mut json = json!({
            "format": "marin-capture/1",
            "work": meta.work,
            "episode": meta.episode,
            "subtitle": meta.subtitle,
            "tags": meta.tags,
            "extra": meta.extra,
            "program": meta.program,
            "service": meta.service,
            "source": meta.source,
            "pts90k": frame.pts.ticks(),
            "broadcast_time": meta.broadcast_time.map(time),
            "captured_at": time(self.captured),
            "size": [image.width, image.height],
            "source_size": [frame.width, frame.height],
            "deinterlace": "bwdif send_field",
        });
        if captioned {
            json["caption"] = json!(true);
        }
        let quality = self
            .options
            .jpeg_quality
            .clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY);
        let json = json.to_string();
        match self.options.format {
            Format::Png => marin_image::encode_png(image, &json),
            Format::Jpeg => {
                // EXIF's date taken is the broadcast time, else the capture time.
                let taken = meta
                    .broadcast_time
                    .unwrap_or(self.captured)
                    .to_zoned_datetime(jst());
                let local = taken.strftime("%Y:%m:%d %H:%M:%S").to_string();
                let offset = taken.strftime("%:z").to_string();
                let taken = marin_image::ExifTime {
                    local: &local,
                    offset: &offset,
                };
                marin_image::encode_jpeg(image, quality, &json, Some(taken))
            }
        }
        .map_err(Error::Image)
    }
}

fn tag_captioned(meta: &mut Meta) {
    if !meta.tags.iter().any(|t| t == CAPTION_TAG) {
        meta.tags.push(CAPTION_TAG.into());
    }
}

/// The image [`save_with`] would write, for copying it without saving.
pub fn render_with(frame: &VideoFrame, options: &SaveOptions) -> Result<RgbImage, Error> {
    marin_image::render(
        frame,
        &RenderOptions {
            crop: None,
            size: options.size.dimensions(),
        },
    )
    .map_err(Error::Image)
}

/// RFC 3339 in JST with milliseconds.
fn time(t: Timestamp) -> String {
    t.to_zoned_datetime(jst())
        .strftime("%Y-%m-%dT%H:%M:%S%.3f%:z")
        .to_string()
}

/// Puts the image on the system clipboard.
pub fn copy_to_clipboard(image: &RgbImage) -> Result<(), Error> {
    let rgba: Vec<u8> = image
        .data
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [r, g, b, 255])
        .collect();
    let data = arboard::ImageData {
        width: image.width as usize,
        height: image.height as usize,
        bytes: Cow::Owned(rgba),
    };
    let err = |e: arboard::Error| Error::Clipboard(e.to_string());
    arboard::Clipboard::new()
        .map_err(err)?
        .set_image(data)
        .map_err(err)
}

/// Makes `name` safe as a file name on macOS and Windows.
pub fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"/\:*?"<>|"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed: String = cleaned
        .trim()
        .trim_end_matches('.')
        .chars()
        .take(100)
        .collect();
    let trimmed = trimmed.trim_end_matches([' ', '.']);
    if is_windows_reserved_name(trimmed) {
        format!("{trimmed}_")
    } else {
        trimmed.to_owned()
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name);
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_uses_the_broadcast_time_in_jst_and_the_pts_in_ms() {
        let meta = Meta {
            program: Some("灯台守のマリン #7「霧の夜に」".into()),
            service: Some("マリンテレビ".into()),
            broadcast_time: Some("2026-12-05T12:00:01.5Z".parse().unwrap()),
            ..Meta::default()
        };
        let name = file_name(
            &meta,
            Pts90k::new(900_090),
            Timestamp::UNIX_EPOCH,
            Format::Png,
            &NameTemplate::default(),
        );
        assert_eq!(
            name,
            PathBuf::from(
                "灯台守のマリン #7「霧の夜に」/灯台守のマリン #7「霧の夜に」_20261205_210001_10001.png"
            )
        );
    }

    #[test]
    fn name_falls_back_to_the_service_and_the_capture_time() {
        let meta = Meta {
            service: Some("BS/CS: 1".into()),
            ..Meta::default()
        };
        let captured: Timestamp = "2026-12-05T00:00:00Z".parse().unwrap();
        assert_eq!(
            file_name(
                &meta,
                Pts90k::new(90),
                captured,
                Format::Png,
                &NameTemplate::default(),
            ),
            PathBuf::from("BS_CS_ 1/BS_CS_ 1_20261205_090000_1.png")
        );
        assert_eq!(
            file_name(
                &Meta::default(),
                Pts90k::new(0),
                captured,
                Format::Jpeg,
                &NameTemplate::default(),
            ),
            PathBuf::from("marin/marin_20261205_090000_0.jpg")
        );
    }
}
