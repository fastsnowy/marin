//! Writing a captured frame: 1920x1080 PNG with the capture metadata as iTXt JSON, and the
//! clipboard copy.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use marin_caption::Screen;
use marin_core::{Pts90k, VideoFrame};
use marin_image::{RenderOptions, RgbImage};
#[cfg(not(feature = "legacy-plugins"))]
use crate::no_plugins::{Capture, CaptureMeta, Failure, Pipeline, ProgramInfo};
#[cfg(feature = "legacy-plugins")]
use marin_plugin_host::types::{Capture, CaptureMeta, ProgramInfo};
#[cfg(feature = "legacy-plugins")]
use marin_plugin_host::{Failure, Pipeline};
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

/// Subdirectory under the OS temp folder that holds temporary files handed to sink plugins.
const SINK_TEMP_DIR: &str = "marin-sink";
/// How long temporary sink files stay on disk so async library sinks (such as Eagle's
/// `/api/item/addFromPath`) finish copying before cleanup removes them.
pub const DEFAULT_SINK_TEMP_TTL: Duration = Duration::from_secs(5 * 60);
/// Maximum character length for a temporary sink file stem, leaving room for Windows' MAX_PATH
/// (both in `%TEMP%` and in downstream libraries such as Eagle's `<id>.info/<name>_thumbnail.png`).
const MAX_SINK_STEM_CHARS: usize = 80;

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
    /// What plugins are told about the program: its name, service and broadcast time.
    pub fn program_info(&self) -> ProgramInfo {
        ProgramInfo {
            name: self.program.clone(),
            service: self.service.clone(),
            broadcast_time: self.broadcast_time.map(time),
            ..ProgramInfo::default()
        }
    }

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
/// 1. enrichers fill `work`, `episode`, `subtitle`, `tags` and `extra` where `meta` leaves them
///    empty (fields the caller set win; among enrichers the first non-empty answer wins, tags
///    are the union);
/// 2. yuv420p processors run on the decoded frame, seeing the program as `ctx.program`;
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
    let meta = enrich(meta, pipeline, &mut failures);
    let (image, failed) = render_program(frame, options, pipeline, Some(&meta.program_info()))?;
    failures.extend(failed);
    let captured = Timestamp::now();
    let rel = file_name(
        &meta,
        frame.pts,
        captured,
        options.format,
        &options.template,
    );
    let out = Output {
        frame,
        options,
        pipeline,
        captured,
    };
    out.save(dir, &rel, meta, image, false, failures)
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

/// How [`save_with_caption`] and [`send_with_caption`] treat the caption.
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

/// What a caption-aware save or send writes: the clean image, plus whether and where the burned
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
/// enrichers and the render run once, then by `burn.mode`
/// - `None`, or no caption shown: the clean image at the template's path;
/// - `Burned`: the image with the caption burned in on top of the processed picture, as a TV
///   draws captions over the broadcast, at the template's path;
/// - `Both`: the clean image at the template's path and the captioned one next to it with
///   `burn.suffix` before the extension (`foo.png` and `foo_sub.png`).
///
/// A captioned file records `"caption": true` in its PNG metadata and carries [`CAPTION_TAG`] in
/// its tags, also for sinks. Failures of the shared steps (enrichers, processors) are reported
/// on the first [`Saved`].
pub fn save_with_caption(
    frame: &VideoFrame,
    meta: &Meta,
    dir: &Path,
    options: &SaveOptions,
    pipeline: &Pipeline,
    caption: Option<&Screen>,
    burn: &CaptionBurnOptions,
) -> Result<Vec<Saved>, Error> {
    let mut failures = Vec::new();
    let meta = enrich(meta, pipeline, &mut failures);
    let (image, failed) = render_program(frame, options, pipeline, Some(&meta.program_info()))?;
    failures.extend(failed);
    let captured = Timestamp::now();
    let rel = file_name(
        &meta,
        frame.pts,
        captured,
        options.format,
        &options.template,
    );
    let out = Output {
        frame,
        options,
        pipeline,
        captured,
    };
    let font = burn.font_family.as_deref();
    Ok(match Plan::new(caption, burn.mode) {
        Plan::Clean => vec![out.save(dir, &rel, meta, image, false, failures)?],
        Plan::Burned(screen) => {
            let mut image = image;
            burn_caption(&mut image, screen, font);
            vec![out.save(dir, &rel, meta, image, true, failures)?]
        }
        Plan::Both(screen) => {
            let mut burned = image.clone();
            burn_caption(&mut burned, screen, font);
            let sub_rel = with_suffix(&rel, &burn.file_suffix(), options.format.extension());
            let clean = out.save(dir, &rel, meta.clone(), image, false, failures)?;
            let captioned = out.save(dir, &sub_rel, meta, burned, true, Vec::new())?;
            vec![clean, captioned]
        }
    })
}

/// Runs enrichers and processors, encodes the frame to a temporary file (named using
/// `options.template`'s file name so sinks receive a clean item name), and invokes the pipeline's
/// sinks without writing to the user's capture directory (avoiding duplicate saves for library
/// sinks such as Eagle).
///
/// The temporary file is intentionally retained briefly rather than deleted immediately on return:
/// external sinks like Eagle's `/api/item/addFromPath` acknowledge the HTTP request before
/// finishing their asynchronous file copy, so immediate deletion caused `ENOENT` on Windows.
/// Expired temporary directories are pruned automatically via [`cleanup_stale_sink_files`].
pub fn send_with(
    frame: &VideoFrame,
    meta: &Meta,
    options: &SaveOptions,
    pipeline: &Pipeline,
) -> Result<Sent, Error> {
    cleanup_stale_sink_files(DEFAULT_SINK_TEMP_TTL);
    let mut failures = Vec::new();
    let meta = enrich(meta, pipeline, &mut failures);
    let (image, failed) = render_program(frame, options, pipeline, Some(&meta.program_info()))?;
    failures.extend(failed);
    let captured = Timestamp::now();
    let rel = file_name(
        &meta,
        frame.pts,
        captured,
        options.format,
        &options.template,
    );
    let leaf = clamp_sink_leaf(rel.file_name(), options.format.extension());
    let out = Output {
        frame,
        options,
        pipeline,
        captured,
    };
    out.send(&leaf, meta, image, false, failures)
}

/// [`send_with`] with the caption that was on screen, in the modes of [`save_with_caption`].
/// Enrichers and the render run once. A captioned image carries [`CAPTION_TAG`] in its tags;
/// in `Both` mode its temporary file name has `burn.suffix` before the extension, so a library
/// sink imports the two as distinct items (`foo` and `foo_sub`).
pub fn send_with_caption(
    frame: &VideoFrame,
    meta: &Meta,
    options: &SaveOptions,
    pipeline: &Pipeline,
    caption: Option<&Screen>,
    burn: &CaptionBurnOptions,
) -> Result<Vec<Sent>, Error> {
    cleanup_stale_sink_files(DEFAULT_SINK_TEMP_TTL);
    let mut failures = Vec::new();
    let meta = enrich(meta, pipeline, &mut failures);
    let (image, failed) = render_program(frame, options, pipeline, Some(&meta.program_info()))?;
    failures.extend(failed);
    let captured = Timestamp::now();
    let rel = file_name(
        &meta,
        frame.pts,
        captured,
        options.format,
        &options.template,
    );
    let ext = options.format.extension();
    let leaf = clamp_sink_leaf(rel.file_name(), ext);
    let out = Output {
        frame,
        options,
        pipeline,
        captured,
    };
    let font = burn.font_family.as_deref();
    Ok(match Plan::new(caption, burn.mode) {
        Plan::Clean => vec![out.send(&leaf, meta, image, false, failures)?],
        Plan::Burned(screen) => {
            let mut image = image;
            burn_caption(&mut image, screen, font);
            vec![out.send(&leaf, meta, image, true, failures)?]
        }
        Plan::Both(screen) => {
            let mut burned = image.clone();
            burn_caption(&mut burned, screen, font);
            let sub_leaf = with_suffix(&leaf, &burn.file_suffix(), ext);
            let clean = out.send(&leaf, meta.clone(), image, false, failures)?;
            let captioned = out.send(&sub_leaf, meta, burned, true, Vec::new())?;
            vec![clean, captioned]
        }
    })
}

/// [`render_with`], then `caption` burned on top in `font_family`, the way a TV draws captions
/// over the broadcast picture: processors such as delogo see the clean frame.
pub fn render_with_caption(
    frame: &VideoFrame,
    options: &SaveOptions,
    pipeline: &Pipeline,
    caption: Option<&Screen>,
    font_family: Option<&str>,
) -> Result<(RgbImage, Vec<Failure>), Error> {
    let (mut image, failures) = render_with(frame, options, pipeline)?;
    if let Some(screen) = caption {
        burn_caption(&mut image, screen, font_family);
    }
    Ok((image, failures))
}

/// Step 1 of [`save_with`]: `meta` with the enrichers' answers where it leaves fields empty.
fn enrich(meta: &Meta, pipeline: &Pipeline, failures: &mut Vec<Failure>) -> Meta {
    let mut meta = meta.clone();
    if pipeline.is_empty() {
        return meta;
    }
    let (found, failed) = pipeline.enrich(&meta.program_info());
    failures.extend(failed);
    meta.work = meta.work.or(found.work);
    meta.episode = meta.episode.or(found.episode);
    meta.subtitle = meta.subtitle.or(found.subtitle);
    for (key, value) in found.extra {
        meta.extra.entry(key).or_insert(value);
    }
    for tag in found.tags {
        if !meta.tags.contains(&tag) {
            meta.tags.push(tag);
        }
    }
    meta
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

/// What every file of one capture shares: the frame, the options, the plugins and the time.
struct Output<'a> {
    frame: &'a VideoFrame,
    options: &'a SaveOptions,
    pipeline: &'a Pipeline,
    captured: Timestamp,
}

impl Output<'_> {
    /// Steps 5 and 6 of [`save_with`] for one image.
    fn save(
        &self,
        dir: &Path,
        rel: &Path,
        mut meta: Meta,
        image: RgbImage,
        captioned: bool,
        mut failures: Vec<Failure>,
    ) -> Result<Saved, Error> {
        if captioned {
            tag_captioned(&mut meta);
        }
        let path = std::path::absolute(dir.join(rel)).map_err(Error::Io)?;
        let data = self.encode(&meta, &image, captioned)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(Error::Io)?;
        }
        std::fs::write(&path, &data).map_err(Error::Io)?;
        let sink_path = normalize_host_path(&path);
        failures.extend(
            self.pipeline
                .send(&self.capture(&sink_path, data, &meta, &image)),
        );
        Ok(Saved {
            path,
            image,
            meta,
            plugin_failures: failures,
        })
    }

    /// Writes one image to its own temporary folder as `leaf` and hands it to the sinks.
    fn send(
        &self,
        leaf: &Path,
        mut meta: Meta,
        image: RgbImage,
        captioned: bool,
        mut failures: Vec<Failure>,
    ) -> Result<Sent, Error> {
        if captioned {
            tag_captioned(&mut meta);
        }
        let data = self.encode(&meta, &image, captioned)?;
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let temp_dir = std::env::temp_dir().join(SINK_TEMP_DIR).join(format!(
            "{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&temp_dir).map_err(Error::Io)?;
        let raw_path = temp_dir.join(leaf);
        std::fs::write(&raw_path, &data).map_err(Error::Io)?;
        let path = normalize_host_path(&raw_path);
        failures.extend(
            self.pipeline
                .send(&self.capture(&path, data, &meta, &image)),
        );
        Ok(Sent {
            image,
            meta,
            plugin_failures: failures,
        })
    }

    /// The file bytes in `options.format`; a PNG carries the metadata as iTXt JSON.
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
        match self.options.format {
            Format::Png => marin_image::encode_png(image, &json.to_string()),
            Format::Jpeg => marin_image::encode_jpeg(image, quality),
        }
        .map_err(Error::Image)
    }

    fn capture(&self, path: &Path, data: Vec<u8>, meta: &Meta, image: &RgbImage) -> Capture {
        Capture {
            path: path.to_string_lossy().into_owned(),
            mime: self.options.format.mime().into(),
            data,
            meta: CaptureMeta {
                work: meta.work.clone(),
                episode: meta.episode.clone(),
                subtitle: meta.subtitle.clone(),
                tags: meta.tags.clone(),
                extra: meta.extra.clone(),
                program: meta.program.clone(),
                service: meta.service.clone(),
                source: meta.source.clone(),
                pts90k: self.frame.pts.ticks(),
                broadcast_time: meta.broadcast_time.map(time),
                captured_at: time(self.captured),
                width: image.width,
                height: image.height,
            },
        }
    }
}

fn tag_captioned(meta: &mut Meta) {
    if !meta.tags.iter().any(|t| t == CAPTION_TAG) {
        meta.tags.push(CAPTION_TAG.into());
    }
}

/// Removes temporary directories created by [`send_with`] that are older than `max_age`.
/// Best effort: I/O errors are ignored so a locked or missing entry never breaks capture.
pub fn cleanup_stale_sink_files(max_age: Duration) {
    cleanup_stale_sink_files_in(&std::env::temp_dir(), max_age);
}

pub(crate) fn cleanup_stale_sink_files_in(base_temp: &Path, max_age: Duration) {
    let now = SystemTime::now();
    let is_expired = |path: &Path| {
        if max_age.is_zero() {
            return true;
        }
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= max_age)
    };

    let root = base_temp.join(SINK_TEMP_DIR);
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if is_expired(&p) {
                if p.is_dir() {
                    let _ = std::fs::remove_dir_all(&p);
                } else {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }

    // Also prune legacy `marin-sink-<pid>-<n>` directories directly under `base_temp`.
    if let Ok(entries) = std::fs::read_dir(base_temp) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("marin-sink-") {
                let p = entry.path();
                if p.is_dir() && is_expired(&p) {
                    let _ = std::fs::remove_dir_all(&p);
                }
            }
        }
    }
}

/// Canonicalizes an existing path so Windows 8.3 short paths (such as `FASTSN~1` from
/// `GetTempPath`) expand to full names, while stripping the `\\?\` verbatim prefix that
/// Node.js/Electron apps such as Eagle can reject with `ENOENT`.
fn normalize_host_path(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    PathBuf::from(strip_windows_verbatim_prefix(&resolved.to_string_lossy()).into_owned())
}

fn strip_windows_verbatim_prefix(path: &str) -> Cow<'_, str> {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        Cow::Owned(format!(r"\\{unc}"))
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        Cow::Borrowed(rest)
    } else {
        Cow::Borrowed(path)
    }
}

fn clamp_sink_leaf(file_name: Option<&std::ffi::OsStr>, ext: &str) -> PathBuf {
    let fallback = format!("capture.{ext}");
    let Some(name) = file_name.and_then(|n| n.to_str()) else {
        return PathBuf::from(fallback);
    };
    let stem = name
        .strip_suffix(&format!(".{ext}"))
        .unwrap_or(name)
        .trim()
        .trim_end_matches('.');
    if stem.is_empty() {
        return PathBuf::from(fallback);
    }
    let clamped: String = stem.chars().take(MAX_SINK_STEM_CHARS).collect();
    let clamped = clamped.trim_end_matches([' ', '.']);
    if clamped.is_empty() {
        return PathBuf::from(fallback);
    }
    PathBuf::from(format!("{clamped}.{ext}"))
}

/// Steps 2 to 4 of [`save_with`]: the image a save would write, for copying it
/// without saving. Failed processors are skipped and returned.
pub fn render_with(
    frame: &VideoFrame,
    options: &SaveOptions,
    pipeline: &Pipeline,
) -> Result<(RgbImage, Vec<Failure>), Error> {
    render_program(frame, options, pipeline, None)
}

/// [`render_with`] where processors see `program` as `ctx.program`.
fn render_program(
    frame: &VideoFrame,
    options: &SaveOptions,
    pipeline: &Pipeline,
    program: Option<&ProgramInfo>,
) -> Result<(RgbImage, Vec<Failure>), Error> {
    let mut failures = Vec::new();
    let filtered;
    let frame = if pipeline.has_yuv_processors() {
        let mut f = frame.clone();
        failures.extend(pipeline.process_yuv(&mut f, program));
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
    failures.extend(pipeline.process_rgb(&mut image, program));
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

    #[test]
    fn strip_windows_verbatim_prefix_handles_drive_unc_and_plain_paths() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\C:\Users\alice\AppData\Local\Temp\a.png"),
            r"C:\Users\alice\AppData\Local\Temp\a.png"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\fileserver\share\cap.png"),
            r"\\fileserver\share\cap.png"
        );
        assert_eq!(
            strip_windows_verbatim_prefix("/tmp/marin/cap.png"),
            "/tmp/marin/cap.png"
        );
    }

    #[test]
    fn sanitize_avoids_windows_reserved_device_names_and_clamp_bounds_sink_leaf() {
        assert_eq!(sanitize("CON"), "CON_");
        assert_eq!(sanitize("nul.txt"), "nul.txt_");
        assert_eq!(sanitize("com9"), "com9_");
        assert_eq!(sanitize("control"), "control");

        let long_stem = "あ".repeat(120);
        let long_name = format!("{long_stem}.png");
        let clamped = clamp_sink_leaf(Some(std::ffi::OsStr::new(&long_name)), "png");
        let stem = clamped.file_stem().unwrap().to_str().unwrap();
        assert_eq!(stem.chars().count(), MAX_SINK_STEM_CHARS);
        assert_eq!(clamped.extension().unwrap(), "png");
    }

    #[test]
    fn cleanup_stale_sink_files_prunes_expired_entries_and_keeps_fresh_ones() {
        let root = std::env::temp_dir().join(format!("marin-sink-prune-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let fresh_dir = root.join(SINK_TEMP_DIR).join("fresh");
        let legacy_dir = root.join("marin-sink-legacy-1");
        std::fs::create_dir_all(&fresh_dir).unwrap();
        std::fs::create_dir_all(&legacy_dir).unwrap();
        std::fs::write(fresh_dir.join("a.png"), b"png").unwrap();
        std::fs::write(legacy_dir.join("b.png"), b"png").unwrap();

        // With a long TTL, fresh entries remain so async sinks like Eagle can read them.
        cleanup_stale_sink_files_in(&root, Duration::from_secs(600));
        assert!(fresh_dir.exists());
        assert!(legacy_dir.exists());

        // With zero TTL, both current and legacy temp directories are removed.
        cleanup_stale_sink_files_in(&root, Duration::ZERO);
        assert!(!fresh_dir.exists());
        assert!(!legacy_dir.exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
