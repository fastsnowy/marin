//! Direct capture from the player: decodes a single frame at full resolution, extracts any active
//! caption, and saves or copies it without opening the capture window.

use std::path::PathBuf;

use marin_buffer::RingBuffer;
use marin_capture::{FrameFilter, Meta, Target};
use marin_player_core::picker::{build_burn_options, burns_caption, copy_note, save_note};
use marin_player_core::player::{Command, NotifyLevel};
use marin_player_core::prefs::{Prefs, effective_caption_font};
use marin_player_core::state::{CaptureCaptionMode, Settings};
use marin_ts::Pid;

use crate::core::CoreHandle;

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn(
    handle: CoreHandle,
    meta: Meta,
    buffer: RingBuffer,
    target: Target,
    caption_track: (Option<Pid>, u8),
    settings: Settings,
    out: Option<PathBuf>,
    filter: Option<FrameFilter>,
    copy_only: bool,
) {
    std::thread::Builder::new()
        .name("marin-quick-capture".into())
        .spawn(move || {
            let result = execute(&meta, &buffer, target, caption_track, &settings, out, filter.as_ref(), copy_only);
            match result {
                Ok(text) => handle.command(Command::Notify { text, level: NotifyLevel::Info }),
                Err(e) => handle.command(Command::Notify { text: format!("キャプチャ失敗: {e}"), level: NotifyLevel::Error }),
            }
        })
        .expect("spawn quick capture thread");
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute(
    meta: &Meta,
    buffer: &RingBuffer,
    target: Target,
    caption_track: (Option<Pid>, u8),
    settings: &Settings,
    out: Option<PathBuf>,
    filter: Option<&FrameFilter>,
    copy_only: bool,
) -> Result<String, String> {
    let frame = marin_capture::decode_frame_with(buffer, target, filter).map_err(|e| e.to_string())?;
    let caption = (settings.capture_caption_mode != CaptureCaptionMode::None)
        .then(|| marin_capture::extract_caption_at(buffer, target, caption_track.0, caption_track.1))
        .flatten()
        .filter(|s| !s.runs.is_empty());

    if copy_only {
        let caption_ref = caption.as_deref().filter(|c| burns_caption(settings.capture_caption_mode.into(), Some(c)));
        let image = marin_capture::render_with_caption(&frame, &settings.save_options(), caption_ref, effective_caption_font(settings))
            .map_err(|e| e.to_string())?;
        marin_capture::copy_to_clipboard(&image).map_err(|e| e.to_string())?;
        println!("capture: copied to clipboard");
        return Ok(copy_note(caption_ref.is_some()));
    }

    let burn = build_burn_options(settings.capture_caption_mode, settings);
    let dir = Prefs::new(settings.clone(), out).capture_dir();
    let saved = marin_capture::save_with_caption(&frame, meta, &dir, &settings.save_options(), caption.as_deref(), &burn)
        .map_err(|e| e.to_string())?;
    for file in &saved {
        println!("capture: saved path={} pts={}", file.path.display(), frame.pts.ticks());
        #[cfg(feature = "js")]
        if let Some(plugins) = crate::plugins::host() {
            let mime = if matches!(settings.format, marin_player_core::state::Format::Jpeg) { "image/jpeg" } else { "image/png" };
            plugins.capture_saved(&file.path, mime, (file.image.width, file.image.height), std::fs::read(&file.path).ok());
        }
    }
    if settings.copy_on_save
        && let Some(last) = saved.last()
    {
        marin_capture::copy_to_clipboard(&last.image).map_err(|e| e.to_string())?;
        println!("capture: copied to clipboard");
    }
    let names: Vec<String> = saved
        .iter()
        .map(|f| f.path.file_name().unwrap_or_default().to_string_lossy().into_owned())
        .collect();
    Ok(save_note(&names, settings.copy_on_save, burns_caption(burn.mode, caption.as_deref())))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;
    use std::path::Path;

    use marin_buffer::Writer;
    use marin_ts::PACKET_LEN;

    use super::*;

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("marin-quick-cap-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_buffer(dir: &Path, ts: &[u8]) -> (Writer, RingBuffer, u64) {
        let packets = (ts.len() / PACKET_LEN + 1) as u64;
        let (mut w, buf) = marin_buffer::create(&dir.join("ring.buf"), NonZeroU64::new(packets).unwrap()).unwrap();
        ts.chunks(50_000).for_each(|c| w.append(c).unwrap());
        (w, buf, ts.len() as u64)
    }

    fn load_buffer(dir: &Path, fixture_name: &str) -> (Writer, RingBuffer, u64) {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(fixture_name);
        let ts = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        write_buffer(dir, &ts)
    }

    fn test_meta(source: &str) -> Meta {
        Meta {
            service: Some("テスト局".into()),
            program: Some("テスト番組".into()),
            source: source.into(),
            ..Meta::default()
        }
    }

    fn collect_files(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                out.extend(collect_files(&p));
            } else {
                out.push(p);
            }
        }
        out.sort();
        out
    }

    #[test]
    fn quick_capture_saves_frame_from_sample_ts() {
        let scratch = ScratchDir::new("sample");
        let out_dir = scratch.0.join("out");
        let (_w, buf, len) = load_buffer(&scratch.0, "sample.ts");
        let pts = buf.with_index(|i| i.frames().next().unwrap().pts);
        let target = Target { pts, read_before: len };
        let settings = Settings { copy_on_save: false, capture_caption_mode: CaptureCaptionMode::None, ..Settings::default() };

        let note = execute(&test_meta("fixtures/sample.ts"), &buf, target, (None, 0), &settings, Some(out_dir.clone()), None, false).unwrap();
        assert!(note.starts_with("保存完了: "), "{note}");
        assert!(!note.contains("字幕付き"), "{note}");

        let files = collect_files(&out_dir);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].extension().and_then(|e| e.to_str()), Some("png"));
        assert!(std::fs::metadata(&files[0]).unwrap().len() > 0);
    }

    #[test]
    fn quick_capture_with_both_and_burned_caption_modes_on_captioned_sample_ts() {
        let scratch = ScratchDir::new("captioned");
        let ts = crate::capture::captioned_sample_ts();
        let (_w, buf, len) = write_buffer(&scratch.0, &ts);
        let first_pts = buf.with_index(|i| i.frames().next().unwrap().pts);
        let pts = buf.with_index(|i| i.frames().find(|f| f.pts.since(first_pts) >= 90_000).unwrap().pts);
        let target = Target { pts, read_before: len };
        let meta = test_meta("fixtures/sample.ts");

        let both_dir = scratch.0.join("both");
        let both_settings = Settings { copy_on_save: false, capture_caption_mode: CaptureCaptionMode::Both, ..Settings::default() };
        let both_note = execute(&meta, &buf, target, (None, 0), &both_settings, Some(both_dir.clone()), None, false).unwrap();
        assert!(both_note.starts_with("保存完了: "), "{both_note}");
        assert!(both_note.contains(" + "), "{both_note}");
        let both_files = collect_files(&both_dir);
        assert_eq!(both_files.len(), 2);
        assert!(both_files.iter().any(|p| p.to_string_lossy().ends_with("_sub.png")));

        let burned_dir = scratch.0.join("burned");
        let burned_settings = Settings { copy_on_save: false, capture_caption_mode: CaptureCaptionMode::Burned, ..Settings::default() };
        let burned_note = execute(&meta, &buf, target, (None, 0), &burned_settings, Some(burned_dir.clone()), None, false).unwrap();
        assert!(burned_note.starts_with("保存完了: "), "{burned_note}");
        assert!(burned_note.ends_with(" (字幕付き)"), "{burned_note}");
        assert_eq!(collect_files(&burned_dir).len(), 1);
    }

    #[test]
    fn quick_capture_returns_error_when_target_is_missing() {
        let scratch = ScratchDir::new("missing");
        let (_w, buf, len) = load_buffer(&scratch.0, "sample.ts");
        let first_pts = buf.with_index(|i| i.frames().next().unwrap().pts);
        let target = Target { pts: first_pts.add_ticks(9_000_000), read_before: len };
        let settings = Settings { copy_on_save: false, ..Settings::default() };

        let err = execute(&test_meta("fixtures/sample.ts"), &buf, target, (None, 0), &settings, Some(scratch.0.join("out")), None, false).unwrap_err();
        assert!(!err.is_empty());
    }
}
