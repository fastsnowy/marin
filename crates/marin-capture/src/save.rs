//! Writing a captured frame: 1920x1080 PNG with the capture metadata as iTXt JSON, and the
//! clipboard copy.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jiff::tz::{Offset, TimeZone};
use marin_core::{Pts90k, VideoFrame};
use marin_image::{RenderOptions, RgbImage};
use serde_json::json;

use crate::Error;

/// Capture output size: broadcast HD at square pixels.
const SIZE: (u32, u32) = (1920, 1080);

/// What is known about a capture besides its pixels.
#[derive(Clone, Debug, Default)]
pub struct Meta {
    /// The series, once a metadata source (しょぼいカレンダー) knows it.
    pub work: Option<String>,
    pub program: Option<String>,
    pub service: Option<String>,
    /// Where the stream came from: a file path or a Mirakurun stream URL.
    pub source: String,
    /// From the stream's TOT, when it has one.
    pub broadcast_time: Option<Timestamp>,
}

impl Meta {
    /// The folder and file name prefix: the work, else the program, else the service.
    fn title(&self) -> String {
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

/// `{title}/{title}_{time:%Y%m%d_%H%M%S}_{pts_ms}.png`, relative to the output folder. The time
/// is the broadcast time when known, else `captured`.
pub fn file_name(meta: &Meta, pts: Pts90k, captured: Timestamp) -> PathBuf {
    let title = meta.title();
    let time = meta
        .broadcast_time
        .unwrap_or(captured)
        .to_zoned_datetime(jst())
        .strftime("%Y%m%d_%H%M%S")
        .to_string();
    let pts_ms = pts.ticks() / (Pts90k::HZ / 1000);
    PathBuf::from(&title).join(format!("{title}_{time}_{pts_ms}.png"))
}

/// Renders `frame` at 1920x1080 through marin-image and writes it under `dir` as a PNG whose
/// iTXt chunk `marin` holds the metadata as JSON.
pub fn save(frame: &VideoFrame, meta: &Meta, dir: &Path) -> Result<Saved, Error> {
    let image = marin_image::render(
        frame,
        &RenderOptions {
            crop: None,
            size: Some(SIZE),
        },
    )
    .map_err(Error::Image)?;
    let captured = Timestamp::now();
    let path = dir.join(file_name(meta, frame.pts, captured));
    let time = |t: Timestamp| {
        t.to_zoned_datetime(jst())
            .strftime("%Y-%m-%dT%H:%M:%S%.3f%:z")
            .to_string()
    };
    let json = json!({
        "format": "marin-capture/1",
        "work": meta.work,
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
    let png = marin_image::encode_png(&image, &json.to_string()).map_err(Error::Image)?;
    std::fs::create_dir_all(path.parent().expect("file_name has a folder")).map_err(Error::Io)?;
    std::fs::write(&path, png).map_err(Error::Io)?;
    Ok(Saved { path, image })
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
fn sanitize(name: &str) -> String {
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
        let name = file_name(&meta, Pts90k::new(900_090), Timestamp::UNIX_EPOCH);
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
            file_name(&meta, Pts90k::new(90), captured),
            PathBuf::from("BS_CS_ 1/BS_CS_ 1_20261205_090000_1.png")
        );
        assert_eq!(
            file_name(&Meta::default(), Pts90k::new(0), captured),
            PathBuf::from("marin/marin_20261205_090000_0.png")
        );
    }
}
