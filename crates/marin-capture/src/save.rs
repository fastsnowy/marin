//! Writing a captured frame: 1920x1080 PNG with the capture metadata as iTXt JSON, and the
//! clipboard copy.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use marin_core::{Pts90k, VideoFrame};
use marin_image::{RenderOptions, RgbImage};
use marin_plugin_host::types::{Capture, CaptureMeta, ProgramInfo};
use marin_plugin_host::{Failure, Pipeline};
use serde_json::json;

use crate::Error;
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
    /// Smaller files at quality 95 (4:4:4). JPEG has no place for the metadata, so it is left
    /// out; sinks still receive it.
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
    pub tags: Vec<String>,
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
    /// The metadata as written, after enrichers filled it.
    pub meta: Meta,
    /// Plugin steps that failed. The capture was saved without them.
    pub plugin_failures: Vec<Failure>,
}

/// Outcome of [`send_with`], which sends a capture to sink plugins via a temporary file without
/// writing to the user's capture folder.
pub struct Sent {
    pub image: RgbImage,
    /// The metadata as sent, after enrichers filled it.
    pub meta: Meta,
    /// Plugin steps that failed.
    pub plugin_failures: Vec<Failure>,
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
    save_with(frame, meta, dir, &SaveOptions::default(), &Pipeline::default())
}

/// [`save`] with options and plugins, in this order:
/// 1. enrichers fill `work`, `episode` and `tags` where `meta` leaves them empty (fields the
///    caller set win; among enrichers the first non-empty answer wins, tags are the union);
/// 2. yuv420p processors run on the decoded frame;
/// 3. the frame is converted to RGB and resized according to `options.size`;
/// 4. rgb8 processors run on that image;
/// 5. the file is written in `options.format` at the path from `options.template`;
/// 6. sinks receive the written file and its metadata.
///
/// A failing plugin step is skipped and reported in [`Saved::plugin_failures`]; only I/O and
/// image errors fail the save.
pub fn save_with(
    frame: &VideoFrame,
    meta: &Meta,
    dir: &Path,
    options: &SaveOptions,
    pipeline: &Pipeline,
) -> Result<Saved, Error> {
    let mut failures = Vec::new();
    let mut meta = meta.clone();
    if !pipeline.is_empty() {
        let (found, failed) = pipeline.enrich(&ProgramInfo {
            name: meta.program.clone(),
            service: meta.service.clone(),
            broadcast_time: meta.broadcast_time.map(time),
        });
        failures.extend(failed);
        meta.work = meta.work.or(found.work);
        meta.episode = meta.episode.or(found.episode);
        for tag in found.tags {
            if !meta.tags.contains(&tag) {
                meta.tags.push(tag);
            }
        }
    }

    let (image, failed) = render_with(frame, options, pipeline)?;
    failures.extend(failed);

    let captured = Timestamp::now();
    let path = std::path::absolute(dir.join(file_name(
        &meta,
        frame.pts,
        captured,
        options.format,
        &options.template,
    )))
    .map_err(Error::Io)?;
    let json = json!({
        "format": "marin-capture/1",
        "work": meta.work,
        "episode": meta.episode,
        "tags": meta.tags,
        "program": meta.program,
        "service": meta.service,
        "source": meta.source,
        "pts90k": frame.pts.ticks(),
        "broadcast_time": meta.broadcast_time.map(time),
        "captured_at": time(captured),
        "size": [image.width, image.height],
        "source_size": [frame.width, frame.height],
        "deinterlace": "bwdif send_field",
    });
    let quality = options.jpeg_quality.clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY);
    let data = match options.format {
        Format::Png => marin_image::encode_png(&image, &json.to_string()),
        Format::Jpeg => marin_image::encode_jpeg(&image, quality),
    }
    .map_err(Error::Image)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(Error::Io)?;
    }
    std::fs::write(&path, &data).map_err(Error::Io)?;

    failures.extend(pipeline.send(&Capture {
        path: path.to_string_lossy().into_owned(),
        mime: options.format.mime().into(),
        data,
        meta: CaptureMeta {
            work: meta.work.clone(),
            episode: meta.episode.clone(),
            tags: meta.tags.clone(),
            program: meta.program.clone(),
            service: meta.service.clone(),
            source: meta.source.clone(),
            pts90k: frame.pts.ticks(),
            broadcast_time: meta.broadcast_time.map(time),
            captured_at: time(captured),
            width: image.width,
            height: image.height,
        },
    }));
    Ok(Saved {
        path,
        image,
        meta,
        plugin_failures: failures,
    })
}

/// Runs enrichers and processors, encodes the frame to a temporary file (named using
/// `options.template`'s file name so sinks receive a clean item name), invokes the pipeline's
/// sinks, and removes the temporary file before returning. Nothing is written to the user's
/// capture directory, avoiding duplicate saves for library sinks such as Eagle.
pub fn send_with(
    frame: &VideoFrame,
    meta: &Meta,
    options: &SaveOptions,
    pipeline: &Pipeline,
) -> Result<Sent, Error> {
    let mut failures = Vec::new();
    let mut meta = meta.clone();
    if !pipeline.is_empty() {
        let (found, failed) = pipeline.enrich(&ProgramInfo {
            name: meta.program.clone(),
            service: meta.service.clone(),
            broadcast_time: meta.broadcast_time.map(time),
        });
        failures.extend(failed);
        meta.work = meta.work.or(found.work);
        meta.episode = meta.episode.or(found.episode);
        for tag in found.tags {
            if !meta.tags.contains(&tag) {
                meta.tags.push(tag);
            }
        }
    }

    let (image, failed) = render_with(frame, options, pipeline)?;
    failures.extend(failed);

    let captured = Timestamp::now();
    let rel = file_name(&meta, frame.pts, captured, options.format, &options.template);
    let leaf = rel
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("capture.{}", options.format.extension())));

    let json = json!({
        "format": "marin-capture/1",
        "work": meta.work,
        "episode": meta.episode,
        "tags": meta.tags,
        "program": meta.program,
        "service": meta.service,
        "source": meta.source,
        "pts90k": frame.pts.ticks(),
        "broadcast_time": meta.broadcast_time.map(time),
        "captured_at": time(captured),
        "size": [image.width, image.height],
        "source_size": [frame.width, frame.height],
        "deinterlace": "bwdif send_field",
    });
    let quality = options.jpeg_quality.clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY);
    let data = match options.format {
        Format::Png => marin_image::encode_png(&image, &json.to_string()),
        Format::Jpeg => marin_image::encode_jpeg(&image, quality),
    }
    .map_err(Error::Image)?;

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let temp_dir = std::env::temp_dir().join(format!(
        "marin-sink-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&temp_dir).map_err(Error::Io)?;
    struct TempCleanup(PathBuf);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TempCleanup(temp_dir.clone());
    let path = std::path::absolute(temp_dir.join(leaf)).map_err(Error::Io)?;
    std::fs::write(&path, &data).map_err(Error::Io)?;

    failures.extend(pipeline.send(&Capture {
        path: path.to_string_lossy().into_owned(),
        mime: options.format.mime().into(),
        data,
        meta: CaptureMeta {
            work: meta.work.clone(),
            episode: meta.episode.clone(),
            tags: meta.tags.clone(),
            program: meta.program.clone(),
            service: meta.service.clone(),
            source: meta.source.clone(),
            pts90k: frame.pts.ticks(),
            broadcast_time: meta.broadcast_time.map(time),
            captured_at: time(captured),
            width: image.width,
            height: image.height,
        },
    }));

    Ok(Sent {
        image,
        meta,
        plugin_failures: failures,
    })
}

/// Steps 2 to 4 of [`save_with`]: the image a save would write, for copying it
/// without saving. Failed processors are skipped and returned.
pub fn render_with(
    frame: &VideoFrame,
    options: &SaveOptions,
    pipeline: &Pipeline,
) -> Result<(RgbImage, Vec<Failure>), Error> {
    let mut failures = Vec::new();
    let filtered;
    let frame = if pipeline.has_yuv_processors() {
        let mut f = frame.clone();
        failures.extend(pipeline.process_yuv(&mut f));
        filtered = f;
        &filtered
    } else {
        frame
    };
    let mut image = marin_image::render(
        frame,
        &RenderOptions {
            crop: None,
            size: options.size.dimensions(),
        },
    )
    .map_err(Error::Image)?;
    failures.extend(pipeline.process_rgb(&mut image));
    Ok((image, failures))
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
pub(crate) fn sanitize(name: &str) -> String {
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
    cleaned
        .trim()
        .trim_end_matches('.')
        .chars()
        .take(100)
        .collect()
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
