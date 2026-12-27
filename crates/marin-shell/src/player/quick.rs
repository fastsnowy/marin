//! Direct capture from the player: decodes a single frame at full resolution, extracts any active
//! caption, and saves or copies it without opening the capture window.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{self, TrySendError};
use std::thread::JoinHandle;

use marin_buffer::RingBuffer;
use marin_capture::{FrameFilter, Meta, Target};
use marin_player_core::picker::{build_burn_options, burns_caption, copy_note, save_note};
use marin_player_core::player::{Command, NotifyLevel};
use marin_player_core::prefs::{Prefs, effective_caption_font};
use marin_player_core::state::{CaptureCaptionMode, Settings};
use marin_ts::Pid;

use crate::core::CoreHandle;

const QUEUE_CAPACITY: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuickOutcome {
    pub text: String,
    pub level: NotifyLevel,
}

struct QuickJob {
    handle: CoreHandle,
    meta: Meta,
    buffer: RingBuffer,
    target: Target,
    video_pid: Option<Pid>,
    caption_track: (Option<Pid>, u8),
    settings: Settings,
    out: Option<PathBuf>,
    copy_only: bool,
}

struct Worker {
    tx: mpsc::SyncSender<QuickJob>,
    join: Option<JoinHandle<()>>,
}

static WORKER: Mutex<Option<Worker>> = Mutex::new(None);

fn ensure_worker(slot: &mut Option<Worker>) -> &mpsc::SyncSender<QuickJob> {
    slot.get_or_insert_with(|| {
        let (tx, rx) = mpsc::sync_channel::<QuickJob>(QUEUE_CAPACITY);
        let join = std::thread::Builder::new()
            .name("marin-quick-capture".into())
            .spawn(move || worker_loop(rx))
            .expect("spawn quick capture worker");
        Worker { tx, join: Some(join) }
    });
    &slot.as_ref().unwrap().tx
}

fn worker_loop(rx: mpsc::Receiver<QuickJob>) {
    let mut filter: Option<FrameFilter> = None;
    for job in rx {
        if filter.is_none() {
            filter = job.handle.capture_filter();
        }
        let outcome = match execute(
            &job.meta,
            &job.buffer,
            job.target,
            job.video_pid,
            job.caption_track,
            &job.settings,
            job.out,
            filter.as_ref(),
            job.copy_only,
        ) {
            Ok(outcome) => outcome,
            Err(e) => QuickOutcome {
                text: format!("キャプチャ失敗: {e}"),
                level: NotifyLevel::Error,
            },
        };
        job.handle.command(Command::Notify { text: outcome.text, level: outcome.level });
    }
}

/// Drains and stops the quick-capture worker so any in-progress save finishes before exit.
pub(crate) fn shutdown() {
    let worker = WORKER.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(Worker { tx, join }) = worker else { return };
    drop(tx);
    if let Some(join) = join {
        let _ = join.join();
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn(
    handle: CoreHandle,
    meta: Meta,
    buffer: RingBuffer,
    target: Target,
    video_pid: Option<Pid>,
    caption_track: (Option<Pid>, u8),
    settings: Settings,
    out: Option<PathBuf>,
    copy_only: bool,
) {
    let job = QuickJob {
        handle: handle.clone(),
        meta,
        buffer,
        target,
        video_pid,
        caption_track,
        settings,
        out,
        copy_only,
    };
    let send_result = {
        let mut slot = WORKER.lock().unwrap_or_else(|e| e.into_inner());
        let tx = ensure_worker(&mut slot);
        match tx.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(TrySendError::Full(())),
            Err(TrySendError::Disconnected(job)) => {
                if let Some(mut old) = slot.take()
                    && let Some(join) = old.join.take()
                {
                    let _ = join.join();
                }
                let tx = ensure_worker(&mut slot);
                tx.try_send(job).map_err(|e| match e {
                    TrySendError::Full(_) => TrySendError::Full(()),
                    TrySendError::Disconnected(_) => TrySendError::Disconnected(()),
                })
            }
        }
    };
    match send_result {
        Ok(()) => {}
        Err(TrySendError::Full(())) => {
            handle.command(Command::Notify {
                text: "キャプチャ処理が混み合っています".into(),
                level: NotifyLevel::Warn,
            });
        }
        Err(TrySendError::Disconnected(())) => {
            handle.command(Command::Notify {
                text: "キャプチャ処理を開始できませんでした".into(),
                level: NotifyLevel::Error,
            });
        }
    }
}

enum Clipboard {
    System,
    #[cfg(test)]
    Mock(fn() -> Result<(), marin_capture::Error>),
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute(
    meta: &Meta,
    buffer: &RingBuffer,
    target: Target,
    video_pid: Option<Pid>,
    caption_track: (Option<Pid>, u8),
    settings: &Settings,
    out: Option<PathBuf>,
    filter: Option<&FrameFilter>,
    copy_only: bool,
) -> Result<QuickOutcome, String> {
    execute_with_clipboard(meta, buffer, target, video_pid, caption_track, settings, out, filter, copy_only, Clipboard::System)
}

#[allow(clippy::too_many_arguments)]
fn execute_with_clipboard(
    meta: &Meta,
    buffer: &RingBuffer,
    target: Target,
    video_pid: Option<Pid>,
    caption_track: (Option<Pid>, u8),
    settings: &Settings,
    out: Option<PathBuf>,
    filter: Option<&FrameFilter>,
    copy_only: bool,
    clipboard: Clipboard,
) -> Result<QuickOutcome, String> {
    let frame = marin_capture::decode_frame_with_video(buffer, target, video_pid, filter).map_err(|e| e.to_string())?;
    let caption = (settings.capture_caption_mode != CaptureCaptionMode::None)
        .then(|| marin_capture::extract_caption_at_with_video(buffer, target, video_pid, caption_track.0, caption_track.1))
        .flatten()
        .filter(|s| !s.runs.is_empty());

    if copy_only {
        let caption_ref = caption.as_deref().filter(|c| burns_caption(settings.capture_caption_mode.into(), Some(c)));
        let image = marin_capture::render_with_caption(&frame, &settings.save_options(), caption_ref, effective_caption_font(settings))
            .map_err(|e| e.to_string())?;
        let copy_res = match clipboard {
            Clipboard::System => marin_capture::copy_to_clipboard(&image),
            #[cfg(test)]
            Clipboard::Mock(f) => f(),
        };
        copy_res.map_err(|e| e.to_string())?;
        println!("capture: copied to clipboard");
        return Ok(QuickOutcome {
            text: copy_note(caption_ref.is_some()),
            level: NotifyLevel::Info,
        });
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
    let names: Vec<String> = saved
        .iter()
        .map(|f| f.path.file_name().unwrap_or_default().to_string_lossy().into_owned())
        .collect();
    let burned = burns_caption(burn.mode, caption.as_deref());
    if settings.copy_on_save
        && let Some(last) = saved.last()
    {
        let copy_res = match clipboard {
            Clipboard::System => marin_capture::copy_to_clipboard(&last.image),
            #[cfg(test)]
            Clipboard::Mock(f) => f(),
        };
        if let Err(e) = copy_res {
            return Ok(QuickOutcome {
                text: format!("{} (コピー失敗: {e})", save_note(&names, false, burned)),
                level: NotifyLevel::Warn,
            });
        }
        println!("capture: copied to clipboard");
    }
    Ok(QuickOutcome {
        text: save_note(&names, settings.copy_on_save, burned),
        level: NotifyLevel::Info,
    })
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

        let outcome = execute(&test_meta("fixtures/sample.ts"), &buf, target, None, (None, 0), &settings, Some(out_dir.clone()), None, false).unwrap();
        assert_eq!(outcome.level, NotifyLevel::Info);
        assert!(outcome.text.starts_with("保存完了: "), "{}", outcome.text);
        assert!(!outcome.text.contains("字幕付き"), "{}", outcome.text);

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
        let both = execute(&meta, &buf, target, None, (None, 0), &both_settings, Some(both_dir.clone()), None, false).unwrap();
        assert_eq!(both.level, NotifyLevel::Info);
        assert!(both.text.starts_with("保存完了: "), "{}", both.text);
        assert!(both.text.contains(" + "), "{}", both.text);
        let both_files = collect_files(&both_dir);
        assert_eq!(both_files.len(), 2);
        assert!(both_files.iter().any(|p| p.to_string_lossy().ends_with("_sub.png")));

        let burned_dir = scratch.0.join("burned");
        let burned_settings = Settings { copy_on_save: false, capture_caption_mode: CaptureCaptionMode::Burned, ..Settings::default() };
        let burned = execute(&meta, &buf, target, None, (None, 0), &burned_settings, Some(burned_dir.clone()), None, false).unwrap();
        assert_eq!(burned.level, NotifyLevel::Info);
        assert!(burned.text.starts_with("保存完了: "), "{}", burned.text);
        assert!(burned.text.ends_with(" (字幕付き)"), "{}", burned.text);
        assert_eq!(collect_files(&burned_dir).len(), 1);
    }

    #[test]
    fn quick_capture_warns_when_copy_on_save_fails_after_saving() {
        let scratch = ScratchDir::new("copy-fail");
        let out_dir = scratch.0.join("out");
        let (_w, buf, len) = load_buffer(&scratch.0, "sample.ts");
        let pts = buf.with_index(|i| i.frames().next().unwrap().pts);
        let target = Target { pts, read_before: len };
        let settings = Settings { copy_on_save: true, capture_caption_mode: CaptureCaptionMode::None, ..Settings::default() };
        fn fail_copy() -> Result<(), marin_capture::Error> {
            Err(marin_capture::Error::Clipboard("unavailable".into()))
        }

        let outcome = execute_with_clipboard(
            &test_meta("fixtures/sample.ts"),
            &buf,
            target,
            None,
            (None, 0),
            &settings,
            Some(out_dir.clone()),
            None,
            false,
            Clipboard::Mock(fail_copy),
        )
        .unwrap();
        assert_eq!(outcome.level, NotifyLevel::Warn);
        assert!(outcome.text.starts_with("保存完了: "), "{}", outcome.text);
        assert!(outcome.text.contains("(コピー失敗: clipboard: unavailable)"), "{}", outcome.text);
        assert_eq!(collect_files(&out_dir).len(), 1);

        // copy_only still surfaces Err when clipboard fails since nothing was saved.
        let err = execute_with_clipboard(
            &test_meta("fixtures/sample.ts"),
            &buf,
            target,
            None,
            (None, 0),
            &settings,
            Some(out_dir),
            None,
            true,
            Clipboard::Mock(fail_copy),
        )
        .unwrap_err();
        assert!(err.contains("unavailable"), "{err}");
    }

    #[test]
    fn quick_capture_saves_the_picked_second_video() {
        let scratch = ScratchDir::new("sub-video");
        let (_w, buf, len) = load_buffer(&scratch.0, "tracks.ts");
        let settings = Settings { copy_on_save: false, capture_caption_mode: CaptureCaptionMode::None, capture_size: marin_player_core::state::CaptureSize::Source, ..Settings::default() };
        let sub = Pid::new(0x101);
        for (name, pid, size) in [("main", None, (1920, 1080)), ("sub", Some(sub), (640, 480))] {
            let pts = buf.with_index(|i| i.frames_for_pid(pid).nth(30).unwrap().pts);
            let out_dir = scratch.0.join(name);
            let target = Target { pts, read_before: len };
            execute(&test_meta("fixtures/tracks.ts"), &buf, target, pid, (None, 0), &settings, Some(out_dir.clone()), None, false).unwrap();
            let png = std::fs::read(&collect_files(&out_dir)[0]).unwrap();
            let dim = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            assert_eq!((dim(16), dim(20)), size, "{name}");
        }
    }

    #[test]
    fn quick_capture_shutdown_is_safe_when_idle_or_repeated() {
        shutdown();
        shutdown();
    }

    #[test]
    fn quick_capture_returns_error_when_target_is_missing() {
        let scratch = ScratchDir::new("missing");
        let (_w, buf, len) = load_buffer(&scratch.0, "sample.ts");
        let first_pts = buf.with_index(|i| i.frames().next().unwrap().pts);
        let target = Target { pts: first_pts.add_ticks(9_000_000), read_before: len };
        let settings = Settings { copy_on_save: false, ..Settings::default() };

        let err = execute(&test_meta("fixtures/sample.ts"), &buf, target, None, (None, 0), &settings, Some(scratch.0.join("out")), None, false).unwrap_err();
        assert!(!err.is_empty());
    }
}
