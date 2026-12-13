//! What the capture window works on: the decoded session and where it came from, what the bars
//! show of it, and the saves and copies, which run on their own threads.

use std::path::PathBuf;
use std::sync::Arc;

use marin_buffer::RingBuffer;
use marin_capture::{FrameFilter, Meta, Screen as Caption, Session, Target};
#[cfg(feature = "js")]
use marin_player_core::state::CaptureCaptionMode;
#[cfg(feature = "js")]
use marin_plugins::api::{CaptureCaption, CaptureImage, Enrichment, Program};

/// How long a capture image's file is kept for the app it was handed to.
#[cfg(feature = "js")]
const ACTION_FILE_TTL: std::time::Duration = std::time::Duration::from_secs(600);
/// The most capture image files kept at once: full-size images add up when pressed often.
#[cfg(feature = "js")]
const ACTION_FILES_KEPT: usize = 8;
use marin_core::{Plane, VideoFrame};
use marin_player_core::keymap::{self, COMMANDS, Command as Key};
use marin_player_core::picker::{SECOND_TICKS, build_burn_options, burns_caption, copy_note, save_note};
use marin_player_core::player::CaptureReady;
use marin_player_core::prefs::{Prefs, effective_caption_font};
use marin_player_core::state::Settings;
use marin_player_core::timeshift::Timeline;
use marin_ts::Pid;
use yuvutils_rs::{YuvPlanarImage, YuvRange, YuvStandardMatrix};

pub const FILMSTRIP_COUNT: usize = 10;
const THUMB_TARGET_WIDTH: usize = 360;

pub struct Scene {
    pub session: Session,
    pub meta: Meta,
    pub buffer: RingBuffer,
    /// A buffer offset every frame of the session was read before.
    pub read_before: u64,
    pub caption_track: (Option<Pid>, u8),
    /// The filters' generation (`CoreHandle::filter_generation`) its frames were decoded through.
    pub filters: u64,
}

impl Scene {
    pub fn from_ready(ready: CaptureReady, filters: u64) -> Self {
        let CaptureReady { session, meta, buffer, caption_pid, caption_language } = ready;
        let read_before = session.read_before();
        Scene { session, meta, buffer, read_before, caption_track: (caption_pid, caption_language), filters }
    }

    /// Where frame `index` is in the buffer.
    pub fn target(&self, index: usize) -> Target {
        Target { pts: self.session.frames[index].pts, read_before: self.read_before }
    }

    pub fn len(&self) -> usize {
        self.session.frames.len()
    }

    /// The frame `by` away from `from`, kept inside the session.
    pub fn step(&self, from: usize, by: Move) -> usize {
        match by {
            Move::Frame(n) => step_frames(from, n, self.len()),
            Move::Second(n) => self.session.step_by_time(from, n * SECOND_TICKS),
        }
    }

    /// The caption shown with frame `index`, when it has text.
    pub fn caption(&self, index: usize) -> Option<Arc<Caption>> {
        let pts = self.session.frames.get(index)?.pts;
        self.session.captions().shared_at(pts).filter(|s| !s.runs.is_empty()).cloned()
    }

    /// The metadata a save of frame `index` writes: its own broadcast time when the stream has one.
    pub fn meta_at(&self, index: usize) -> Meta {
        let mut meta = self.meta.clone();
        meta.broadcast_time = self.session.broadcast_time(index).or(meta.broadcast_time);
        meta
    }

    /// Frame `index` as plugins see it (`State.capture`).
    #[cfg(feature = "js")]
    pub fn selection(&self, index: usize) -> marin_plugins::api::CaptureSelection {
        let info = self.info(index);
        marin_plugins::api::CaptureSelection {
            index: info.index as u32,
            count: info.total as u32,
            offset_ms: info.rel as f64 / 90.0,
            broadcast_time_ms: self.meta_at(index).broadcast_time.map(|t| t.as_millisecond() as f64),
        }
    }

    /// The buffer around frame `index`, for the timeshift bar.
    pub fn timeline(&self, index: usize) -> Option<Timeline> {
        Timeline::read(&self.buffer, Some((self.session.frames.get(index)?.pts, self.read_before)))
    }

    pub fn info(&self, index: usize) -> Info {
        let frames = &self.session.frames;
        let origin = self.session.selected;
        let origin_pts = frames[origin].pts;
        Info {
            index,
            total: frames.len(),
            origin,
            pts: frames[index].pts.ticks(),
            rel: frames[index].pts.since(origin_pts),
            first: frames[0].pts.since(origin_pts),
            last: frames[frames.len() - 1].pts.since(origin_pts),
            caption_here: self.caption(index).is_some(),
            any_captions: self.session.has_any_captions(),
        }
    }

    /// What a save or copy of frame `index` needs, with `settings` as they are now and the
    /// player's `filter`.
    pub fn job(&self, index: usize, settings: &Settings, out: Option<PathBuf>, filter: Option<FrameFilter>) -> Job {
        Job {
            frame: self.session.frames[index].clone(),
            filter,
            buffer: self.buffer.clone(),
            read_before: self.read_before,
            caption: self.caption(index),
            meta: self.meta_at(index),
            dir: Prefs::new(settings.clone(), out).capture_dir(),
            settings: settings.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub index: usize,
    pub total: usize,
    /// The frame that was on screen when the capture opened.
    pub origin: usize,
    pub pts: u64,
    /// Ticks from the origin to the selected frame, to the first and to the last.
    pub rel: i64,
    pub first: i64,
    pub last: i64,
    pub caption_here: bool,
    pub any_captions: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Frame(isize),
    Second(i64),
}

pub fn step_frames(from: usize, by: isize, len: usize) -> usize {
    from.saturating_add_signed(by).min(len.saturating_sub(1))
}

/// The capture window's shortcuts from `settings`: those of marin's `Capture && !Search` context.
pub fn bindings(settings: &Settings) -> Vec<(String, Key)> {
    COMMANDS
        .iter()
        .filter(|s| s.context.starts_with("Capture"))
        .flat_map(|s| keymap::effective_keys(settings, s.command).into_iter().filter_map(|k| crate::keys::translate(&k)).map(move |k| (k, s.command)))
        .collect()
}

/// A save or copy, taken off the engine thread.
pub struct Job {
    frame: VideoFrame,
    filter: Option<FrameFilter>,
    buffer: RingBuffer,
    read_before: u64,
    caption: Option<Arc<Caption>>,
    meta: Meta,
    dir: PathBuf,
    settings: Settings,
}

impl Job {
    /// The frame at full resolution, filtered as it was shown; the session holds what the preview
    /// decoded.
    fn full_frame(&self) -> VideoFrame {
        match marin_capture::decode_frame_with(&self.buffer, Target { pts: self.frame.pts, read_before: self.read_before }, self.filter.as_ref()) {
            Ok(frame) => frame,
            Err(e) => {
                eprintln!("marin: capture: full-res re-decode failed ({e}); falling back to preview frame");
                self.frame.clone()
            }
        }
    }

    /// Saves to the capture folder, burning the caption as the settings say, and copies the last
    /// image when `copy_on_save` is on. Returns the status line.
    pub fn save(self) -> Result<String, String> {
        let frame = self.full_frame();
        let s = &self.settings;
        let burn = build_burn_options(s.capture_caption_mode, s);
        let caption = self.caption.as_deref();
        let saved = marin_capture::save_with_caption(&frame, &self.meta, &self.dir, &s.save_options(), caption, &burn)
            .map_err(|e| e.to_string())?;
        for file in &saved {
            println!("capture: saved path={} pts={}", file.path.display(), frame.pts.ticks());
            #[cfg(feature = "js")]
            if let Some(plugins) = crate::plugins::host() {
                let mime = if matches!(s.format, marin_player_core::state::Format::Jpeg) { "image/jpeg" } else { "image/png" };
                plugins.capture_saved(&file.path, mime, (file.image.width, file.image.height), std::fs::read(&file.path).ok());
            }
        }
        if s.copy_on_save
            && let Some(last) = saved.last()
        {
            marin_capture::copy_to_clipboard(&last.image).map_err(|e| e.to_string())?;
            println!("capture: copied to clipboard");
        }
        let names: Vec<String> = saved.iter().map(|f| f.path.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        Ok(save_note(&names, s.copy_on_save, burns_caption(burn.mode, caption)))
    }

    /// Copies the image a save would write, without saving it.
    pub fn copy(self) -> Result<String, String> {
        let frame = self.full_frame();
        let s = &self.settings;
        let caption = self.caption.as_deref().filter(|c| burns_caption(s.capture_caption_mode.into(), Some(c)));
        let image = marin_capture::render_with_caption(&frame, &s.save_options(), caption, effective_caption_font(s))
            .map_err(|e| e.to_string())?;
        marin_capture::copy_to_clipboard(&image).map_err(|e| e.to_string())?;
        println!("capture: copied to clipboard");
        Ok(copy_note(caption.is_some()))
    }
}

#[cfg(feature = "js")]
pub struct PreparedJob {
    frame: VideoFrame,
    caption: Option<Arc<Caption>>,
    meta: Meta,
    settings: Settings,
}

#[cfg(feature = "js")]
impl PreparedJob {
    pub fn images(&self, program: Option<Program>, enrichment: Option<Enrichment>, mode: CaptureCaptionMode) -> Result<Vec<CaptureImage>, String> {
        let s = &self.settings;
        let options = s.save_options();
        let burn = build_burn_options(mode, s);
        let encoded = marin_capture::encode_all_with_caption(&self.frame, &self.meta, &options, self.caption.as_deref(), &burn).map_err(|e| e.to_string())?;
        let broadcast_time_ms = self.meta.broadcast_time.map(|t| t.as_millisecond() as f64);
        encoded
            .into_iter()
            .map(|item| {
                let path = write_action_file(&item.name, &item.data)?;
                Ok(CaptureImage {
                    data: item.data,
                    mime: options.format.mime().into(),
                    name: item.name,
                    path: path.display().to_string(),
                    width: item.width,
                    height: item.height,
                    captioned: item.captioned,
                    broadcast_time_ms,
                    program: program.clone(),
                    enrichment: enrichment.clone(),
                })
            })
            .collect()
    }
}

#[cfg(feature = "js")]
pub fn resolve_caption_mode(caption: Option<CaptureCaption>, single: bool, default: CaptureCaptionMode) -> CaptureCaptionMode {
    match caption {
        Some(CaptureCaption::None) => CaptureCaptionMode::None,
        Some(CaptureCaption::Burned) => CaptureCaptionMode::Burned,
        Some(CaptureCaption::Both) => CaptureCaptionMode::Both,
        None if single && default == CaptureCaptionMode::Both => CaptureCaptionMode::Burned,
        None => default,
    }
}

#[cfg(feature = "js")]
impl Job {
    /// Decodes the full-resolution frame once so multiple image variants can be encoded from it.
    pub fn prepare(self) -> PreparedJob {
        let frame = self.full_frame();
        PreparedJob { frame, caption: self.caption, meta: self.meta, settings: self.settings }
    }

    /// The image a copy would put on the clipboard, encoded as a save would write it, for a
    /// plugin's capture button. It is also written under `<temp>/marin-capture-actions/` for apps
    /// that import by path; that folder's files go once they are ten minutes old.
    pub fn image(self, program: Option<Program>, enrichment: Option<Enrichment>) -> Result<CaptureImage, String> {
        let mode = resolve_caption_mode(None, true, self.settings.capture_caption_mode);
        let images = self.prepare().images(program, enrichment, mode)?;
        images.into_iter().next().ok_or_else(|| "no capture image encoded".to_owned())
    }
}

/// Writes `data` as `<temp>/marin-capture-actions/<unique>/<name>`, removing older files first.
#[cfg(feature = "js")]
fn write_action_file(name: &str, data: &[u8]) -> Result<PathBuf, String> {
    let root = std::env::temp_dir().join("marin-capture-actions");
    let mut kept: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if modified.elapsed().is_ok_and(|age| age > ACTION_FILE_TTL) {
            let _ = std::fs::remove_dir_all(entry.path());
        } else {
            kept.push((modified, entry.path()));
        }
    }
    kept.sort();
    for (_, old) in kept.iter().rev().skip(ACTION_FILES_KEPT - 1) {
        let _ = std::fs::remove_dir_all(old);
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let dir = root.join(format!("{nanos:x}"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(marin_capture::sanitize(name));
    std::fs::write(&path, data).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// `frame` subsampled to about [`THUMB_TARGET_WIDTH`] pixels wide, as straight RGBA converted as
/// the player converts frames: (width, height, pixels).
pub fn thumbnail(frame: &VideoFrame) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let step = (w / THUMB_TARGET_WIDTH).max(1);
    let (tw, th) = ((w / step) & !1, (h / step) & !1);
    if tw == 0 || th == 0 {
        return None;
    }
    let sample = |plane: &Plane, out_w: usize, out_h: usize| -> Vec<u8> {
        (0..out_h).flat_map(|y| (0..out_w).map(move |x| plane.data[y * step * plane.stride + x * step])).collect()
    };
    let [y, u, v] = &frame.planes;
    let (y, u, v) = (sample(y, tw, th), sample(u, tw / 2, th / 2), sample(v, tw / 2, th / 2));
    let planar = YuvPlanarImage {
        y_plane: &y,
        y_stride: tw as u32,
        u_plane: &u,
        u_stride: (tw / 2) as u32,
        v_plane: &v,
        v_stride: (tw / 2) as u32,
        width: tw as u32,
        height: th as u32,
    };
    let range = match frame.color.range {
        marin_core::ColorRange::Limited => YuvRange::Limited,
        marin_core::ColorRange::Full => YuvRange::Full,
    };
    let matrix = match frame.color.matrix {
        marin_core::ColorMatrix::Bt709 => YuvStandardMatrix::Bt709,
        marin_core::ColorMatrix::Bt601 => YuvStandardMatrix::Bt601,
    };
    let mut rgba = vec![0u8; tw * th * 4];
    yuvutils_rs::yuv420_to_rgba(&planar, &mut rgba, tw as u32 * 4, range, matrix).ok()?;
    Some((tw as u32, th as u32, rgba))
}

#[cfg(test)]
mod tests {
    use marin_core::{ColorInfo, Pts90k};

    use super::*;

    #[test]
    fn frame_steps_stay_inside_the_session() {
        assert_eq!(step_frames(5, -1, 10), 4);
        assert_eq!(step_frames(0, -1, 10), 0);
        assert_eq!(step_frames(9, 1, 10), 9);
        assert_eq!(step_frames(3, 100, 10), 9);
        assert_eq!(step_frames(0, 1, 0), 0);
    }

    #[test]
    fn the_window_binds_the_capture_shortcuts_and_follows_overrides() {
        let mut settings = Settings::default();
        let keys = bindings(&settings);
        for want in [("left", Key::PrevFrame), ("right", Key::NextFrame), ("pageup", Key::BackSecond), ("pagedown", Key::ForwardSecond), ("enter", Key::SaveFrame), ("escape", Key::CloseCapture)] {
            assert!(keys.contains(&(want.0.into(), want.1)), "{want:?} in {keys:?}");
        }
        assert!(!keys.iter().any(|(_, k)| *k == Key::TogglePause));
        keymap::set_keys(&mut settings, Key::CopyFrame, vec!["secondary-c".into()]);
        let copy = if cfg!(target_os = "macos") { "cmd+c" } else { "ctrl+c" };
        assert!(bindings(&settings).contains(&(copy.into(), Key::CopyFrame)));
    }

    #[test]
    fn thumbnails_are_small_and_keep_the_colours() {
        let (w, h) = (1440usize, 1080usize);
        // BT.709 limited 75% white.
        let frame = VideoFrame {
            pts: Pts90k::new(0),
            width: w as u32,
            height: h as u32,
            sar: (4, 3),
            color: ColorInfo::BROADCAST_HD,
            planes: [
                Plane { data: vec![180; w * h], stride: w },
                Plane { data: vec![128; w * h / 4], stride: w / 2 },
                Plane { data: vec![128; w * h / 4], stride: w / 2 },
            ],
        };
        let (tw, th, rgba) = thumbnail(&frame).unwrap();
        assert_eq!((tw, th), (360, 270));
        assert_eq!(rgba.len(), 360 * 270 * 4);
        for px in rgba.as_chunks::<4>().0.iter().step_by(997) {
            for c in &px[..3] {
                assert!(c.abs_diff(191) <= 2, "{px:?}");
            }
            assert_eq!(px[3], 255);
        }
    }

    #[cfg(feature = "js")]
    #[test]
    fn resolve_caption_mode_keeps_capture_image_backwards_compatible() {
        assert_eq!(resolve_caption_mode(None, true, CaptureCaptionMode::Both), CaptureCaptionMode::Burned);
        assert_eq!(resolve_caption_mode(None, false, CaptureCaptionMode::Both), CaptureCaptionMode::Both);
        assert_eq!(resolve_caption_mode(None, true, CaptureCaptionMode::None), CaptureCaptionMode::None);
        assert_eq!(resolve_caption_mode(None, true, CaptureCaptionMode::Burned), CaptureCaptionMode::Burned);
        assert_eq!(resolve_caption_mode(Some(CaptureCaption::None), true, CaptureCaptionMode::Both), CaptureCaptionMode::None);
        assert_eq!(resolve_caption_mode(Some(CaptureCaption::Burned), true, CaptureCaptionMode::None), CaptureCaptionMode::Burned);
        assert_eq!(resolve_caption_mode(Some(CaptureCaption::Both), false, CaptureCaptionMode::None), CaptureCaptionMode::Both);
    }
}
